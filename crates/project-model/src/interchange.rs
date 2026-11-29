//! Professional NLE timeline interchange: FCPXML v1.10 and CMX 3600 EDL export/import.
//!
//! Enables creators to use CollieCut as an ultra-fast AI rough-cut editor and hand off timelines
//! seamlessly into DaVinci Resolve, Final Cut Pro, or Adobe Premiere Pro.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::id::AssetId;
use crate::model::{Clip, ClipKind, MediaAsset, MediaKind, Project};
use crate::time::{FrameRate, MICROS_PER_SEC, Micros};

/// Exports `project` to Final Cut Pro XML (FCPXML v1.10) compatible with Final Cut Pro,
/// DaVinci Resolve, and Premiere Pro.
pub fn export_fcpxml(project: &Project) -> String {
    let mut xml = String::with_capacity(4096);
    let fps_num = project.fps.num.max(1);
    let fps_den = project.fps.den.max(1);
    let frame_dur = format!("{fps_den}/{fps_num}s");
    let seq_dur = rational_time_str(project.duration_us().max(0), project.fps);

    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<!DOCTYPE fcpxml>\n");
    xml.push_str("<fcpxml version=\"1.10\">\n");
    xml.push_str("  <resources>\n");
    let _ = writeln!(
        xml,
        "    <format id=\"r1\" name=\"FFVideoFormat{}p{}\" frameDuration=\"{frame_dur}\" width=\"{}\" height=\"{}\" colorSpace=\"1-1-1 (Rec. 709)\"/>",
        project.height,
        fps_num / fps_den.max(1),
        project.width,
        project.height
    );

    let mut asset_ref_ids: HashMap<&AssetId, String> = HashMap::new();
    for (idx, asset) in project.assets.iter().enumerate() {
        let rid = format!("r{}", idx + 2);
        let dur = rational_time_str(asset.duration_us.max(0), asset.fps);
        let src_url = file_path_to_uri(&asset.path);
        let has_video = if asset.kind != MediaKind::Audio { "1" } else { "0" };
        let has_audio = if asset.has_audio || asset.kind == MediaKind::Audio {
            "1"
        } else {
            "0"
        };
        let _ = writeln!(
            xml,
            "    <asset id=\"{rid}\" name=\"{}\" start=\"0s\" duration=\"{dur}\" hasVideo=\"{has_video}\" hasAudio=\"{has_audio}\">",
            escape_xml(&asset.name)
        );
        let _ = writeln!(
            xml,
            "      <media-rep kind=\"original-media\" src=\"{}\"/>",
            escape_xml(&src_url)
        );
        xml.push_str("    </asset>\n");
        asset_ref_ids.insert(&asset.id, rid);
    }
    xml.push_str("  </resources>\n");

    xml.push_str("  <library>\n");
    let _ = writeln!(
        xml,
        "    <event name=\"{}\">\n      <project name=\"{}\">",
        escape_xml(&project.name),
        escape_xml(&project.name)
    );
    let _ = writeln!(
        xml,
        "        <sequence format=\"r1\" duration=\"{seq_dur}\" tcStart=\"0s\" tcFormat=\"NDF\" audioLayout=\"stereo\" audioRate=\"48k\">"
    );
    xml.push_str("          <spine>\n");

    // Emit primary V1 storyline clips in chronological order with explicit gaps.
    let v1_id = project.video_tracks.first().map(|t| &t.id);
    let mut v1_clips: Vec<&Clip> = project
        .clips
        .iter()
        .filter(|c| v1_id == Some(&c.track_id) && c.kind != ClipKind::Audio)
        .collect();
    v1_clips.sort_by_key(|c| c.start_us);

    let mut cursor_us: Micros = 0;
    for clip in &v1_clips {
        if clip.start_us > cursor_us {
            let gap_dur = rational_time_str(clip.start_us - cursor_us, project.fps);
            let gap_off = rational_time_str(cursor_us, project.fps);
            let _ = writeln!(
                xml,
                "            <gap name=\"Gap\" offset=\"{gap_off}\" duration=\"{gap_dur}\" start=\"0s\"/>"
            );
        }
        emit_fcpxml_clip(&mut xml, clip, project, &asset_ref_ids, None, "            ");
        cursor_us = clip.end_us().max(cursor_us);
    }

    // Emit connected upper video tracks (V2+) and standalone audio tracks as lane clips.
    for (v_idx, track) in project.video_tracks.iter().enumerate().skip(1) {
        let mut clips: Vec<&Clip> = project
            .clips
            .iter()
            .filter(|c| c.track_id == track.id && c.kind != ClipKind::Audio)
            .collect();
        clips.sort_by_key(|c| c.start_us);
        for clip in clips {
            emit_fcpxml_clip(
                &mut xml,
                clip,
                project,
                &asset_ref_ids,
                Some(v_idx as i32),
                "            ",
            );
        }
    }
    for (a_idx, track) in project.audio_tracks.iter().enumerate() {
        let mut clips: Vec<&Clip> = project
            .clips
            .iter()
            .filter(|c| c.track_id == track.id && c.kind == ClipKind::Audio && c.link_id.is_none())
            .collect();
        clips.sort_by_key(|c| c.start_us);
        let lane = -((a_idx as i32) + 1);
        for clip in clips {
            emit_fcpxml_clip(
                &mut xml,
                clip,
                project,
                &asset_ref_ids,
                Some(lane),
                "            ",
            );
        }
    }

    // Emit timeline markers on a top-level reference block.
    for marker in &project.markers {
        let m_start = rational_time_str(marker.time_us, project.fps);
        let _ = writeln!(
            xml,
            "            <marker start=\"{m_start}\" duration=\"{frame_dur}\" value=\"{}\"/>",
            escape_xml(&marker.name)
        );
    }

    xml.push_str("          </spine>\n");
    xml.push_str("        </sequence>\n");
    xml.push_str("      </project>\n");
    xml.push_str("    </event>\n");
    xml.push_str("  </library>\n");
    xml.push_str("</fcpxml>\n");
    xml
}

fn emit_fcpxml_clip(
    xml: &mut String,
    clip: &Clip,
    project: &Project,
    asset_refs: &HashMap<&AssetId, String>,
    lane: Option<i32>,
    indent: &str,
) {
    let off = rational_time_str(clip.start_us, project.fps);
    let dur = rational_time_str(clip.duration_us, project.fps);
    let src_start = rational_time_str(clip.source_start_us, project.fps);
    let lane_attr = lane.map(|l| format!(" lane=\"{l}\"")).unwrap_or_default();

    match clip.kind {
        ClipKind::Text => {
            let _ = writeln!(
                xml,
                "{indent}<title name=\"{}\"{lane_attr} offset=\"{off}\" duration=\"{dur}\" start=\"0s\">",
                escape_xml(&clip.text.text)
            );
            let _ = writeln!(
                xml,
                "{indent}  <text><text-style ref=\"ts1\">{}</text-style></text>",
                escape_xml(&clip.text.text)
            );
            let _ = writeln!(xml, "{indent}</title>");
        }
        ClipKind::Solid => {
            let _ = writeln!(
                xml,
                "{indent}<video name=\"Solid\"{lane_attr} offset=\"{off}\" duration=\"{dur}\" start=\"0s\"/>"
            );
        }
        ClipKind::Video | ClipKind::Audio | ClipKind::Image => {
            if let Some(aid) = clip.asset_id.as_ref()
                && let Some(rid) = asset_refs.get(aid)
            {
                let name = project
                    .asset(aid)
                    .map(|a| a.name.as_str())
                    .unwrap_or("Clip");
                let _ = writeln!(
                    xml,
                    "{indent}<asset-clip ref=\"{rid}\" name=\"{}\"{lane_attr} offset=\"{off}\" duration=\"{dur}\" start=\"{src_start}\"/>",
                    escape_xml(name)
                );
            }
        }
    }
}

/// Exports `project`'s primary video/audio cuts as a standard **CMX 3600 EDL** edit decision list.
pub fn export_edl(project: &Project) -> String {
    let mut edl = String::with_capacity(2048);
    let _ = writeln!(edl, "TITLE: {}", project.name.to_uppercase());
    let _ = writeln!(edl, "FCM: NON-DROP FRAME\n");

    let v1_id = project.video_tracks.first().map(|t| &t.id);
    let mut clips: Vec<&Clip> = project
        .clips
        .iter()
        .filter(|c| v1_id == Some(&c.track_id) && matches!(c.kind, ClipKind::Video | ClipKind::Image))
        .collect();
    clips.sort_by_key(|c| c.start_us);

    for (idx, clip) in clips.iter().enumerate() {
        let edit_num = idx + 1;
        let asset_name = clip
            .asset_id
            .as_ref()
            .and_then(|id| project.asset(id))
            .map(|a| a.name.as_str())
            .unwrap_or("AX");
        let reel: String = asset_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect::<String>()
            .to_uppercase();
        let reel = if reel.is_empty() {
            "AX".to_string()
        } else {
            reel
        };

        let src_in = format_smpte_tc(clip.source_start_us, project.fps);
        let src_out = format_smpte_tc(
            clip.source_start_us.saturating_add(clip.source_span_us()),
            project.fps,
        );
        let rec_in = format_smpte_tc(clip.start_us, project.fps);
        let rec_out = format_smpte_tc(clip.end_us(), project.fps);
        let tr = if clip.transition_in.is_some() {
            let fps_val = (project.fps.num.max(1) as f64) / (project.fps.den.max(1) as f64);
            let frames = clip
                .transition_in
                .map(|t| {
                    ((t.duration_us as f64 / MICROS_PER_SEC as f64) * fps_val)
                        .round()
                        .clamp(1.0, 999.0) as u32
                })
                .unwrap_or(15);
            format!("D    {frames:03}")
        } else {
            "C       ".to_string()
        };

        let _ = writeln!(
            edl,
            "{edit_num:03}  {reel:<8} V     {tr} {src_in} {src_out} {rec_in} {rec_out}"
        );
        let _ = writeln!(edl, "* FROM CLIP NAME: {asset_name}");
    }
    edl
}

/// Imports a lightweight FCPXML v1.10 document (assets + spine `<asset-clip>` / `<title>` entries)
/// into a fresh CollieCut [`Project`].
pub fn import_fcpxml(xml: &str, fallback_name: &str) -> Project {
    let mut project = Project::new(fallback_name);
    let mut ref_to_asset: HashMap<String, AssetId> = HashMap::new();

    // Parse `<asset id="r2" name="..." duration="...">` and its `<media-rep src="file://..."/>`.
    let mut cursor = xml;
    while let Some(pos) = cursor.find("<asset ") {
        let rest = &cursor[pos..];
        let Some(end_tag) = rest.find("</asset>") else {
            break;
        };
        let block = &rest[..end_tag];
        if let Some(rid) = extract_xml_attr(block, "id") {
            let name = extract_xml_attr(block, "name").unwrap_or_else(|| "Imported".to_string());
            let dur_us = extract_xml_attr(block, "duration")
                .and_then(|s| parse_rational_time_us(&s))
                .unwrap_or(5 * MICROS_PER_SEC);
            let has_audio = extract_xml_attr(block, "hasAudio").as_deref() == Some("1");
            let has_video = extract_xml_attr(block, "hasVideo").as_deref() != Some("0");
            let path = extract_xml_attr(block, "src")
                .map(|u| uri_to_file_path(&u))
                .unwrap_or_else(|| name.clone());
            let aid = project.add_asset(MediaAsset {
                id: AssetId::new(),
                path,
                relative_path: None,
                name,
                kind: if has_video {
                    MediaKind::Video
                } else {
                    MediaKind::Audio
                },
                duration_us: dur_us,
                width: project.width,
                height: project.height,
                fps: project.fps,
                has_audio,
            });
            ref_to_asset.insert(rid, aid);
        }
        cursor = &rest[end_tag + 8..];
    }

    // Parse `<asset-clip ref="..." offset="..." duration="..." start="..."/>`.
    let v1 = project.video_tracks[0].id.clone();
    let mut c2 = xml;
    while let Some(pos) = c2.find("<asset-clip ") {
        let rest = &c2[pos..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..end];
        if let Some(rid) = extract_xml_attr(tag, "ref")
            && let Some(aid) = ref_to_asset.get(&rid)
        {
            let offset_us = extract_xml_attr(tag, "offset")
                .and_then(|s| parse_rational_time_us(&s))
                .unwrap_or(0);
            let dur_us = extract_xml_attr(tag, "duration")
                .and_then(|s| parse_rational_time_us(&s))
                .unwrap_or(2 * MICROS_PER_SEC);
            let src_start_us = extract_xml_attr(tag, "start")
                .and_then(|s| parse_rational_time_us(&s))
                .unwrap_or(0);
            let mut clip = Clip::new(v1.clone(), ClipKind::Video, Some(aid.clone()), offset_us, dur_us);
            clip.source_start_us = src_start_us;
            project.clips.push(clip);
        }
        c2 = &rest[end + 1..];
    }

    project
}

fn rational_time_str(us: Micros, fps: FrameRate) -> String {
    if us <= 0 {
        return "0s".to_string();
    }
    let num = fps.num.max(1) as i128;
    let den = fps.den.max(1) as i128;
    let frames = ((us as i128) * num + (MICROS_PER_SEC as i128 * den) / 2)
        / (MICROS_PER_SEC as i128 * den);
    let ticks = frames * den;
    format!("{ticks}/{num}s")
}

fn parse_rational_time_us(raw: &str) -> Option<Micros> {
    let trimmed = raw.trim().trim_end_matches('s');
    if let Some((n, d)) = trimmed.split_once('/') {
        let num: f64 = n.parse().ok()?;
        let den: f64 = d.parse().ok()?;
        if den.abs() < 1e-9 {
            return None;
        }
        Some(((num / den) * MICROS_PER_SEC as f64).round() as Micros)
    } else {
        let secs: f64 = trimmed.parse().ok()?;
        Some((secs * MICROS_PER_SEC as f64).round() as Micros)
    }
}

fn format_smpte_tc(us: Micros, fps: FrameRate) -> String {
    let fps_val = (fps.num.max(1) as f64) / (fps.den.max(1) as f64);
    let fps_i = fps_val.round().max(1.0) as u64;
    let total_frames = ((us.max(0) as f64 / MICROS_PER_SEC as f64) * fps_i as f64).round() as u64;
    let ff = total_frames % fps_i;
    let total_secs = total_frames / fps_i;
    let ss = total_secs % 60;
    let mm = (total_secs / 60) % 60;
    let hh = total_secs / 3600;
    format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}")
}

fn file_path_to_uri(path: &str) -> String {
    if path.starts_with("file://") {
        path.to_string()
    } else {
        format!("file://{}", path.replace(' ', "%20"))
    }
}

fn uri_to_file_path(uri: &str) -> String {
    uri.strip_prefix("file://")
        .unwrap_or(uri)
        .replace("%20", " ")
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn extract_xml_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(
        rest[..end]
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}
