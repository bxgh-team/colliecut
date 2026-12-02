//! Headless programmatic rendering & batch AI-cut pipeline (`colliecut --render` / `--auto-cut`).
//!
//! Enables CI/CD servers, podcast studios, and batch content factories to execute complete
//! end-to-end pipelines without a GUI window:
//! `import directory -> Multi-Agent Studio / AutoPlanner -> Visual Self-Critique -> Smart Auto-Reframe -> Hardware MP4/WAV & FCPXML/EDL export`.

use std::path::{Path, PathBuf};

use mcp_server::{SharedProjectHost, execute_tool, run_multi_agent_studio};
use media_analyzer::auto_reframe_project;
use media_engine::{DecodeBackend, ExportCodec, ExportQuality};
use project_model::{AspectPreset, Project, export_edl, export_fcpxml, load_project, save_project};
use serde_json::json;
use timeline_engine::{
    ProjectExportConfig, SmartExportReport, apply_self_critique_fixes,
    audit_project_visual_and_audio, export_project, smart_export_project,
};

/// Options for [`run_headless_pipeline`].
#[derive(Debug, Clone)]
pub struct HeadlessRenderOptions {
    pub project_path: Option<PathBuf>,
    pub auto_cut_dir: Option<PathBuf>,
    pub prompt: String,
    pub studio: bool,
    pub reframe: Option<AspectPreset>,
    pub critique_fix: bool,
    pub render_output: Option<PathBuf>,
    pub smart_render: bool,
    pub cache_dir: Option<PathBuf>,
    pub codec: ExportCodec,
    pub quality: ExportQuality,
    pub fcpxml_output: Option<PathBuf>,
    pub edl_output: Option<PathBuf>,
    pub save_project_output: Option<PathBuf>,
    pub backend: DecodeBackend,
}

/// Summary returned by [`run_headless_pipeline`].
#[derive(Debug, Clone)]
pub struct HeadlessPipelineSummary {
    pub clip_count: usize,
    pub duration_secs: f64,
    pub critique_score: Option<u32>,
    pub rendered_bytes: Option<u64>,
    pub smart_report: Option<SmartExportReport>,
    pub fcpxml_written: bool,
    pub edl_written: bool,
}

/// Parses CLI aspect flag strings (`9:16`, `16:9`, `1:1`, `4:5`).
pub fn parse_aspect_flag(raw: &str) -> Result<AspectPreset, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "9:16" | "vertical" | "portrait" => Ok(AspectPreset::Vertical9x16),
        "16:9" | "widescreen" | "landscape" | "horizontal" => Ok(AspectPreset::Widescreen16x9),
        "1:1" | "square" => Ok(AspectPreset::Square1x1),
        "4:5" => Ok(AspectPreset::Portrait4x5),
        other => Err(format!(
            "unsupported --reframe '{other}' (use 9:16, 16:9, 1:1, or 4:5)"
        )),
    }
}

/// Parses CLI codec flag strings (`h264`, `hevc`, `wav`).
pub fn parse_codec_flag(raw: &str) -> Result<ExportCodec, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "h264" => Ok(ExportCodec::H264),
        "hevc" | "h265" => Ok(ExportCodec::Hevc),
        "wav" => Ok(ExportCodec::Wav),
        other => Err(format!(
            "unsupported --codec '{other}' (use h264, hevc, or wav)"
        )),
    }
}

/// Parses CLI quality flag strings (`high`, `web`).
pub fn parse_quality_flag(raw: &str) -> Result<ExportQuality, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "high" => Ok(ExportQuality::High),
        "web" => Ok(ExportQuality::Web),
        other => Err(format!(
            "unsupported --quality '{other}' (use high or web)"
        )),
    }
}

/// Executes CollieCut's complete headless render / auto-cut pipeline without opening any window.
pub fn run_headless_pipeline(
    opts: &HeadlessRenderOptions,
) -> Result<HeadlessPipelineSummary, String> {
    let mut project = if let Some(ref p) = opts.project_path {
        load_project(p)
            .map_err(|e| format!("failed to load project '{}': {e}", p.display()))?
            .project
    } else {
        Project::new("CollieCut Headless")
    };

    // 1. Optional directory import + auto-cut
    if let Some(ref media_dir) = opts.auto_cut_dir {
        let host = SharedProjectHost::in_memory(project.clone())
            .map_err(|e| format!("failed to init host: {e}"))?;
        let import_res = execute_tool(
            &host,
            None,
            "import_media",
            &json!({ "paths": [media_dir.to_string_lossy()] }),
        );
        if import_res.is_error {
            return Err(format!("headless import failed: {import_res:?}"));
        }
        if !opts.studio {
            let auto_res = execute_tool(
                &host,
                None,
                "auto_edit",
                &json!({ "request": opts.prompt }),
            );
            if auto_res.is_error {
                return Err(format!("headless auto_edit failed: {auto_res:?}"));
            }
        }
        project = (*host.project_snapshot()).clone();
    }

    // 2. Optional 5-specialist Multi-Agent Studio run
    let mut critique_score: Option<u32> = None;
    if opts.studio {
        let rep = run_multi_agent_studio(
            &mut project,
            &opts.prompt,
            opts.reframe,
            opts.critique_fix,
            opts.backend,
            None,
        );
        critique_score = rep.critique_after.or(rep.critique_before);
    } else {
        // 3. Optional standalone Smart Subject-Tracking Auto-Reframe
        if let Some(aspect) = opts.reframe {
            let _ = auto_reframe_project(&mut project, aspect, true, opts.backend);
        }
        // 4. Optional standalone Visual Self-Critique + Auto-Repair
        if opts.critique_fix
            && let Ok(before) = audit_project_visual_and_audio(&project, None, opts.backend, 6)
        {
            let _ = apply_self_critique_fixes(&mut project, &before, None);
            critique_score = audit_project_visual_and_audio(&project, None, opts.backend, 6)
                .ok()
                .map(|r| r.score)
                .or(Some(before.score));
        }
    }

    // 5. Optional save updated `.ccut.json` project
    if let Some(ref save_path) = opts.save_project_output {
        save_project(&project, save_path)
            .map_err(|e| format!("failed to save project '{}': {e}", save_path.display()))?;
    }

    // 6. Optional FCPXML / EDL interchange exports
    let mut fcpxml_written = false;
    if let Some(ref xml_path) = opts.fcpxml_output {
        ensure_parent_dir(xml_path)?;
        let xml = export_fcpxml(&project);
        std::fs::write(xml_path, xml.as_bytes())
            .map_err(|e| format!("failed to write FCPXML '{}': {e}", xml_path.display()))?;
        fcpxml_written = true;
    }
    let mut edl_written = false;
    if let Some(ref edl_path) = opts.edl_output {
        ensure_parent_dir(edl_path)?;
        let edl = export_edl(&project);
        std::fs::write(edl_path, edl.as_bytes())
            .map_err(|e| format!("failed to write EDL '{}': {e}", edl_path.display()))?;
        edl_written = true;
    }

    // 7. Optional hardware MP4 / HEVC / WAV render (full or Smart Segment Render)
    let mut rendered_bytes = None;
    let mut smart_report = None;
    if let Some(ref out_path) = opts.render_output {
        ensure_parent_dir(out_path)?;
        let cfg = ProjectExportConfig {
            output_path: out_path.clone(),
            codec: opts.codec,
            quality: opts.quality,
            use_in_out: false,
            backend: opts.backend,
        };
        if opts.smart_render {
            let srep = smart_export_project(&project, &cfg, opts.cache_dir.as_deref(), |_| {})
                .map_err(|e| format!("headless smart-render failed: {e}"))?;
            rendered_bytes = Some(srep.output_bytes);
            smart_report = Some(srep);
        } else {
            let report = export_project(&project, &cfg, |_| {})
                .map_err(|e| format!("headless render failed: {e}"))?;
            rendered_bytes = Some(report.output_bytes);
        }
    }

    Ok(HeadlessPipelineSummary {
        clip_count: project.clips.len(),
        duration_secs: project.duration_us() as f64 / 1_000_000.0,
        critique_score,
        rendered_bytes,
        smart_report,
        fcpxml_written,
        edl_written,
    })
}

fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::{Clip, ClipKind, Rgba, time::MICROS_PER_SEC};

    #[test]
    fn headless_pipeline_runs_studio_critique_reframe_fcpxml_edl_and_save() {
        let mut proj = Project::new("HeadlessUnit");
        let v1 = proj.video_tracks[0].id.clone();
        let mut c1 = Clip::new(v1, ClipKind::Solid, None, 0, MICROS_PER_SEC);
        c1.color = Rgba::new(0.4, 0.6, 0.8, 1.0);
        proj.clips.push(c1);

        let dir = std::env::temp_dir().join(format!("colliecut_headless_t_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let proj_in = dir.join("in.ccut.json");
        let proj_out = dir.join("out.ccut.json");
        let xml_out = dir.join("out.fcpxml");
        let edl_out = dir.join("out.edl");
        save_project(&proj, &proj_in).unwrap();

        let opts = HeadlessRenderOptions {
            project_path: Some(proj_in),
            auto_cut_dir: None,
            prompt: "电影感 竖屏".to_string(),
            studio: true,
            reframe: Some(AspectPreset::Vertical9x16),
            critique_fix: true,
            render_output: None,
            smart_render: false,
            cache_dir: None,
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            fcpxml_output: Some(xml_out.clone()),
            edl_output: Some(edl_out.clone()),
            save_project_output: Some(proj_out.clone()),
            backend: DecodeBackend::Software,
        };
        let summary = run_headless_pipeline(&opts).expect("headless pipeline ok");
        assert_eq!(summary.clip_count, 1);
        assert!(summary.fcpxml_written && xml_out.exists());
        assert!(summary.edl_written && edl_out.exists());
        assert!(proj_out.exists());
        let saved = load_project(&proj_out).unwrap().project;
        assert_eq!(saved.width, 1080);
        assert_eq!(saved.height, 1920);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
