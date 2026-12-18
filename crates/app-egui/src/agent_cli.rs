//! Zero-friction Agent & Developer CLI commands for CollieCut:
//!
//! - `--doctor` — structured JSON environment, GPU, ASR, MLX runtime, plugin, and skills diagnostics.
//! - `--build <STORYBOARD.JSON>` — compiles a declarative storyboard into `.ccut.json` / `.mp4` / `.srt` / `.ass` / `.fcpxml` / `.edl`.
//! - `--contact-sheet <MEDIA> [--count N] [--grid] --out <FILE.JPG>` — extracts a contact sheet with an optional `0.1` UV coordinate grid.
//! - `--install-skills [--skills-dir DIR]` — installs bundled CollieCut agent skills into `~/.agents/skills/` (and `~/.claude/skills/`).
//! - `--install-mcp <claude|cursor|codex|antigravity|all>` — registers CollieCut's `--mcp` stdio server non-destructively.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use gpu_compositor::GpuCompositor;
use mcp_server::publish_kit::{
    CoverCropAnchor, ExecutePublishOptions, PreparePublishKitOptions, execute_publish,
    extract_horizontal_cover_brand, prepare_publish_kit, render_horizontal_cover_from_project,
};
use mcp_server::{
    AssetLibraryStore, AssetMemoryUpdate, LibraryClipRange, LibrarySearchQuery, StoryboardSpec,
    compile_storyboard_into_project, default_library_db_path, effective_library_dir_readonly,
    normalize_library_path,
};
use media_analyzer::{auto_reframe_project, make_contact_sheet_with_grid};
use media_engine::{DecodeBackend, ExportCodec, ExportQuality, probe_media};
use project_model::{
    AspectPreset, DelogoMode, DelogoRegion, MediaKind, Project, derive_caption_blocks, export_ass,
    export_edl, export_fcpxml, export_srt, load_project, save_project,
};
use serde_json::{Value, json};
use speech_engine::{
    AsrBackendKind, PublishManifest, PublishPlatform, all_plugins, default_plugins_dir,
    detect_asr_backend, models_dir, sync_publish_plugin_bundle,
};
use timeline_engine::{
    ProjectExportConfig, SmartExportReport, apply_self_critique_fixes,
    audit_project_visual_and_audio, export_project, export_project_range,
    render_resolved_offscreen_rgba, smart_export_project,
};

pub const DEFAULT_PUBLISH_PLUGIN_ID: &str = "chrome_draft_publisher";

#[derive(Debug, Subcommand)]
pub enum CliCommand {
    /// Compile a declarative `storyboard.json` into a timeline, project, and/or rendered MP4.
    Build {
        storyboard: PathBuf,
        #[arg(long, value_name = "FILE")]
        render: Option<PathBuf>,
        #[arg(long, value_name = "FILE")]
        save_out: Option<PathBuf>,
        #[arg(long, value_name = "FILE")]
        cover: Option<PathBuf>,
        #[arg(long)]
        critique_fix: bool,
        #[arg(long)]
        smart_render: bool,
        #[arg(long, value_name = "MODE", default_value = "headless")]
        gui_mode: String,
    },
    /// Surgically patch a clip in a `.ccut.json` project and optionally notify a `--watch` GUI.
    Patch {
        project: PathBuf,
        patch: String,
        #[arg(long, value_name = "MODE", default_value = "headless")]
        gui_mode: String,
    },
    /// Inspect active clips/captions/markers at a timestamp (and optionally render a GPU frame).
    Inspect {
        project: PathBuf,
        time_s: f64,
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Force-align plain-text lyrics to audio/song using local ASR and optional vocal isolation.
    AlignLyrics {
        audio: PathBuf,
        #[arg(long, value_name = "LYRICS_TXT")]
        lyrics: PathBuf,
        #[arg(long, value_name = "LANG")]
        lang: Option<String>,
        #[arg(long, default_value_t = false)]
        isolate_vocals: bool,
        #[arg(long, value_name = "PLUGIN_ID")]
        separator: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset_ms: i64,
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Render a programmatic motion-graphic clip via an installed `motion_render` plugin (e.g. Remotion).
    Motion {
        composition: String,
        #[arg(long, value_name = "PROPS_JSON")]
        props: PathBuf,
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        #[arg(long, value_name = "PLUGIN_ID")]
        plugin: Option<String>,
    },
    /// Search and download stock or external video footage with contact sheet preview.
    SearchMedia {
        query: String,
        #[arg(long, default_value = "mixkit")]
        provider: String,
        #[arg(long, default_value = "landscape")]
        orientation: String,
        #[arg(long, default_value_t = 6)]
        limit: usize,
        #[arg(long, value_name = "DIR")]
        download_dir: Option<PathBuf>,
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// One-stop AI QC audit: probes metadata, measures audio RMS/peak dBFS, and generates a visual contact sheet.
    Audit {
        media: PathBuf,
        #[arg(long, default_value_t = 9)]
        count: usize,
        #[arg(long)]
        grid: bool,
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Rasterize a cross-platform SVG file (or `-` for stdin) to a crisp transparent PNG using CollieCut's built-in Rust SVG engine.
    RenderSvg {
        /// Input `.svg`/`.svgz` file path, or `-` to read SVG XML from stdin.
        input: PathBuf,
        /// Output `.png` path (defaults to `<input>.png`, or `render.png` for stdin).
        #[arg(short, long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Optional target output width in pixels (preserves aspect ratio if `--height` is omitted).
        #[arg(long)]
        width: Option<u32>,
        /// Optional target output height in pixels (preserves aspect ratio if `--width` is omitted).
        #[arg(long)]
        height: Option<u32>,
    },
    /// List available built-in and external parametric SVG templates as structured JSON.
    Templates {
        /// Optional project directory to also scan `<project_dir>/templates/`.
        #[arg(long, value_name = "DIR")]
        project_dir: Option<PathBuf>,
    },
    /// Render a parametric SVG template (`cinema_frame`, `story_card`, or custom) to `.svg` or `.png`.
    RenderTemplate {
        /// Template ID (e.g. `cinema_frame`, `story_card`, or custom external template ID).
        template: String,
        /// Optional preset name (e.g. `cream`, `dark`, `minimal`, `paper_prologue`, `cinema_scrim`).
        #[arg(long)]
        preset: Option<String>,
        /// Optional inline JSON object string or path to a `.json` file containing template parameters.
        #[arg(long, value_name = "JSON_OR_FILE")]
        params: Option<String>,
        /// Optional target output width in pixels.
        #[arg(long)]
        width: Option<u32>,
        /// Optional target output height in pixels.
        #[arg(long)]
        height: Option<u32>,
        /// Output `.svg` or `.png` file path.
        #[arg(short, long, value_name = "FILE")]
        out: PathBuf,
        /// Optional project directory to resolve `<project_dir>/templates/`.
        #[arg(long, value_name = "DIR")]
        project_dir: Option<PathBuf>,
    },
    /// Prepare a multi-platform publish kit (`publish.json`, `publish_summary.md`, and 9:16/3:4/16:9 covers).
    PublishKit {
        /// Project directory, `.ccut.json`, `storyboard.json`, or rendered `.mp4`.
        input: PathBuf,
        /// Optional explicit path to the rendered `.mp4` video.
        #[arg(long, value_name = "MP4")]
        video: Option<PathBuf>,
        /// Optional output directory (defaults to `<project_dir>/publish`).
        #[arg(long, value_name = "DIR")]
        out_dir: Option<PathBuf>,
        /// Optional comma-separated target platforms (`douyin,xiaohongshu,weixin_channels,bilibili`).
        #[arg(long, value_name = "CSV")]
        platforms: Option<String>,
        /// Overwrite existing copy in `publish.json` instead of preserving user-edited fields.
        #[arg(long, default_value_t = false)]
        overwrite: bool,
        /// Optional hero frame timestamp in seconds when extracting fallback cover from the video.
        #[arg(long, value_name = "SEC")]
        cover_at: Option<f64>,
        /// Vertical crop anchor for 3:4 cover derivation (`smart`, `top`, `center`).
        #[arg(long, value_name = "ANCHOR", default_value = "smart")]
        cover_anchor: String,
    },
    /// Lint `publish.json` and dispatch to a publish plugin (e.g., Chrome Draft Publisher).
    Publish {
        /// Path to `publish.json`.
        publish_json: PathBuf,
        /// Optional publish plugin ID (e.g. `chrome_draft_publisher`).
        #[arg(long, value_name = "ID")]
        plugin: Option<String>,
        /// Optional comma-separated subset of platforms to publish.
        #[arg(long, value_name = "CSV")]
        platforms: Option<String>,
        /// Optional Chrome profile directory name (e.g. `"Default"` or `"Profile 1"`).
        #[arg(long, value_name = "PROFILE")]
        chrome_profile: Option<String>,
        /// Bypass compliance blocking on errors (not recommended).
        #[arg(long, default_value_t = false)]
        skip_check: bool,
    },
    /// Batch-ingest AI video/image clips: probe metadata, strip hallucinated audio losslessly,
    /// generate a labeled N×3 QC contact sheet, and write `assets_manifest.json`.
    Ingest {
        /// Input directory containing raw clips or images.
        input_dir: PathBuf,
        /// Optional output directory for muted/normalized clips.
        #[arg(long, value_name = "DIR")]
        out_dir: Option<PathBuf>,
        /// Strip audio tracks losslessly via `ffmpeg -c:v copy -an`.
        #[arg(long, default_value_t = false)]
        strip_audio: bool,
        /// Optional output path for the labeled N×3 visual QC contact sheet (`.jpg`).
        #[arg(long, value_name = "JPG")]
        qc_grid: Option<PathBuf>,
        /// Optional output path for `assets_manifest.json`.
        #[arg(long, value_name = "JSON")]
        out_manifest: Option<PathBuf>,
        /// Optional maximum number of clips to include.
        #[arg(long, value_name = "N")]
        max_clips: Option<usize>,
    },
    /// Manage the zero-copy global emotional asset library & path-independent asset memory.
    Library {
        #[command(subcommand)]
        action: LibraryCommand,
    },
    /// Print structured JSON diagnostics (GPU, ASR, plugins, skills).
    Doctor,
}

#[derive(Debug, Subcommand)]
pub enum LibraryCommand {
    /// Show, set, or reset the effective default library directory.
    Config {
        /// Persist a custom default library directory and register it as a root.
        #[arg(long, value_name = "DIR", conflicts_with = "reset_default")]
        default_dir: Option<PathBuf>,
        /// Reset the custom default library directory back to the OS default.
        #[arg(long, default_value_t = false)]
        reset_default: bool,
    },
    /// Register a zero-copy library root directory (defaults to effective default library dir).
    Add {
        /// Directory path to register (falls back to effective default library dir when omitted).
        dir: Option<PathBuf>,
        /// Optional display label for this library root.
        #[arg(long, value_name = "NAME")]
        label: Option<String>,
    },
    /// Remove a registered library root from the index (preserves path-independent asset memory).
    Remove {
        /// Registered root directory path to remove.
        dir: PathBuf,
    },
    /// List all registered library roots and the effective default directory.
    Roots,
    /// Incrementally scan registered roots (or a specific directory) into the asset library index.
    Scan {
        /// Optional directory to scan (scans all registered roots when omitted).
        dir: Option<PathBuf>,
        /// Skip offline visual scene tagging for ultra-fast metadata/path-tag indexing.
        #[arg(long, default_value_t = false)]
        fast: bool,
    },
    /// Search indexed assets by Chinese/English keywords, tags, orientation, duration, or Delogo memory.
    Search {
        /// Optional search text (matches filenames, root labels, auto tags, mood tags, notes, and range labels).
        query: Option<String>,
        /// Orientation filter (`landscape`, `portrait`, or `square`).
        #[arg(long, value_name = "ORIENT")]
        orientation: Option<String>,
        /// Media kind filter (`video`, `image`, or `audio`).
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Exact case-insensitive tag filter.
        #[arg(long, value_name = "TAG")]
        tag: Option<String>,
        /// Minimum duration in seconds.
        #[arg(long, value_name = "SEC")]
        min_dur: Option<f64>,
        /// Maximum duration in seconds.
        #[arg(long, value_name = "SEC")]
        max_dur: Option<f64>,
        /// Return only assets that have remembered Delogo regions.
        #[arg(long, default_value_t = false)]
        has_delogo: bool,
        /// Maximum number of results to return (default 50).
        #[arg(long, default_value_t = 50, value_name = "N")]
        limit: usize,
    },
    /// Persist path-independent tags, notes, Delogo regions, and favorite clip ranges for a media file.
    Remember {
        /// Path to the media file whose `fast_content_hash` memory will be updated.
        file: PathBuf,
        /// Comma-separated mood/scene tags to merge (or replace with `--replace-tags`).
        #[arg(long, value_name = "CSV")]
        tags: Option<String>,
        /// Replace existing mood tags instead of merging.
        #[arg(long, default_value_t = false)]
        replace_tags: bool,
        /// Clear all remembered mood tags.
        #[arg(long, default_value_t = false)]
        clear_tags: bool,
        /// Detailed visual/camera/mood notes (replaces existing notes).
        #[arg(long, value_name = "TEXT")]
        notes: Option<String>,
        /// JSON array of Delogo region objects (`[{"x":0.8,"y":0.05,"w":0.15,"h":0.08,"mode":"edge_inpaint"}]`).
        #[arg(long, value_name = "JSON")]
        delogos: Option<String>,
        /// Clear all remembered Delogo regions.
        #[arg(long, default_value_t = false)]
        clear_delogos: bool,
        /// Favorite clip range in `START:END[:LABEL]` seconds format (repeatable).
        #[arg(long = "range", value_name = "START:END[:LABEL]")]
        ranges: Vec<String>,
        /// Replace existing clip ranges instead of upserting.
        #[arg(long, default_value_t = false)]
        replace_ranges: bool,
        /// Clear all remembered clip ranges.
        #[arg(long, default_value_t = false)]
        clear_ranges: bool,
    },
}

#[derive(Debug, Parser)]
#[command(name = "colliecut", version, about = "CollieCut Minimalist Video Editor")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<CliCommand>,

    /// Optional path to a `.ccut.json` project file to open on startup.
    #[arg(long, value_name = "PATH")]
    pub project: Option<PathBuf>,

    /// Watch the open `.ccut.json` file on disk and hot-reload the live 60fps Companion Review GUI whenever an AI agent or `--build` updates it.
    #[arg(long)]
    pub watch: bool,

    /// Configurable GUI handoff mode for `--build` / `--patch`: `headless` (no window), `review` (compile/patch and pop open the live `--watch` review GUI without waiting for full export), or `live` (same with auto-seek).
    #[arg(long, value_name = "MODE", default_value = "headless")]
    pub gui_mode: String,

    /// Optional initial playhead seek position in seconds when opening the GUI window.
    #[arg(long, value_name = "SEC")]
    pub seek: Option<f64>,

    /// Inspect all active clips, captions, and markers at timestamp SEC in `--project` (combine with `--out <IMG>` to also render the exact GPU frame).
    #[arg(long, value_name = "SEC")]
    pub inspect_at: Option<f64>,

    /// Surgically patch a single clip in `--project` using an inline JSON string or path to a JSON file, save, and signal any `--watch` GUI window to seek straight to the edited second.
    #[arg(long, value_name = "JSON_OR_FILE")]
    pub patch: Option<String>,

    /// Fast localized preview export of a `[START:END]` second range (e.g. `135:145`) from `--project` to `--render` or `--out`.
    #[arg(long, value_name = "START:END")]
    pub preview_range: Option<String>,

    /// Enable GOP/Beat-aligned Smart Segment Render caching for `--render` (unmodified segments reuse cached MP4s in 0ms; modified segments re-render and concat losslessly).
    #[arg(long)]
    pub smart_render: bool,

    /// Optional custom directory for Smart Segment Render cache (`--smart-render`).
    #[arg(long, value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,

    /// Run CollieCut as a stdio MCP server (bridges to running app or opens `--project` standalone).
    #[arg(long)]
    pub mcp: bool,

    /// Optional Streamable HTTP MCP endpoint URL override for `--mcp` bridge mode.
    #[arg(long, value_name = "URL")]
    pub mcp_endpoint: Option<String>,

    /// Headless batch render output file (`.mp4` / `.wav`) without opening any GUI window.
    #[arg(long, value_name = "FILE")]
    pub render: Option<PathBuf>,

    /// Headless auto-cut directory: import all media in DIR and auto-assemble before rendering.
    #[arg(long, value_name = "DIR")]
    pub auto_cut: Option<PathBuf>,

    /// Creative prompt / brief for headless `--auto-cut` or `--studio`.
    #[arg(long, default_value = "")]
    pub prompt: String,

    /// Run 5-specialist Multi-Agent Studio pipeline in headless mode.
    #[arg(long)]
    pub studio: bool,

    /// Apply Smart Subject-Tracking Auto-Reframe in headless mode (`9:16`, `16:9`, `1:1`, `4:5`).
    #[arg(long, value_name = "ASPECT")]
    pub reframe: Option<String>,

    /// Run Visual & Audio Self-Critique Loop and auto-repair before rendering.
    #[arg(long)]
    pub critique_fix: bool,

    /// Headless render codec (`h264`, `hevc`, `wav`).
    #[arg(long, default_value = "h264")]
    pub codec: String,

    /// Headless render quality (`high`, `web`).
    #[arg(long, default_value = "high")]
    pub quality: String,

    /// Optional headless FCPXML v1.10 export output path.
    #[arg(long, value_name = "FILE")]
    pub fcpxml: Option<PathBuf>,

    /// Optional headless CMX 3600 EDL export output path.
    #[arg(long, value_name = "FILE")]
    pub edl: Option<PathBuf>,

    /// Optional output path to save the modified `.ccut.json` project in headless mode.
    #[arg(long, value_name = "FILE")]
    pub save_out: Option<PathBuf>,

    /// Print structured JSON diagnostics (GPU, ASR, MLX runtime, TTS/Delogo plugins, skills) and exit.
    #[arg(long)]
    pub doctor: bool,

    /// Compile a declarative `storyboard.json` into a multi-track timeline (optionally combine with `--render`, `--save-out`, `--srt`, `--ass`, `--fcpxml`, `--edl`, `--critique-fix`).
    #[arg(long, value_name = "STORYBOARD_JSON")]
    pub build: Option<PathBuf>,

    /// Extract a timestamped JPEG contact sheet from a video or image (combine with `--count`, `--grid`, `--out`).
    #[arg(long, value_name = "MEDIA")]
    pub contact_sheet: Option<PathBuf>,

    /// Number of sampled frames for `--contact-sheet` (1..12, default 6).
    #[arg(long, default_value_t = 6)]
    pub count: usize,

    /// Overlay a `0.1`-step normalized UV coordinate grid on `--contact-sheet` for exact Delogo/title placement.
    #[arg(long)]
    pub grid: bool,

    /// Output file path for `--contact-sheet` (defaults to `<media>.sheet.jpg`).
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,

    /// Optional `.srt` subtitle export path for `--build`.
    #[arg(long, value_name = "FILE")]
    pub srt: Option<PathBuf>,

    /// Optional video cover / homepage thumbnail output path (`.jpg` or `.png`) for `--build` (also auto-generated alongside `--render` as `<output>.cover.jpg` unless `cover.enabled` is `false`).
    #[arg(long, value_name = "FILE")]
    pub cover: Option<PathBuf>,

    /// Optional `.ass` styled subtitle export path for `--build`.
    #[arg(long, value_name = "FILE")]
    pub ass: Option<PathBuf>,

    /// Install bundled CollieCut agent skills into `~/.agents/skills/` (and `~/.claude/skills/` if present).
    #[arg(long)]
    pub install_skills: bool,

    /// Optional custom target directory for `--install-skills`.
    #[arg(long, value_name = "DIR")]
    pub skills_dir: Option<PathBuf>,

    /// Register CollieCut's MCP server into coding agent config (`claude`, `cursor`, `codex`, `antigravity`, or `all`).
    #[arg(long, value_name = "CLIENT")]
    pub install_mcp: Option<String>,

    /// One-click setup for local SOTA open-source TTS runtimes & plugin manifests (`qwen3`, `kokoro`, `chatterbox`, `edge`, or `all`).
    #[arg(long, value_name = "ENGINE")]
    pub setup_tts: Option<String>,

    /// Sync bundled `chrome_draft_publisher` plugin & Chrome extension into CollieCut's plugins directory.
    #[arg(long)]
    pub setup_publish: bool,

    /// Force-align a plain-text lyrics file to a song/audio file using local ASR (WhisperKit / whisper.cpp) and write `.srt` or `.lrc` (combine with `--lyrics`, `--lang`, `--out`).
    #[arg(long, value_name = "AUDIO")]
    pub align_lyrics: Option<PathBuf>,

    /// Plain-text lyrics file path for `--align-lyrics`.
    #[arg(long, value_name = "LYRICS_TXT")]
    pub lyrics: Option<PathBuf>,

    /// Optional language code for `--align-lyrics` (e.g. `zh`, `en`).
    #[arg(long, value_name = "LANG")]
    pub lang: Option<String>,

    /// Isolate vocals/speech via an installed `audio_separate` plugin before `--align-lyrics` (greatly improves timing on songs or noisy BGM videos).
    #[arg(long, default_value_t = false)]
    pub isolate_vocals: bool,

    /// Optional explicit `audio_separate` plugin ID for `--isolate-vocals` (e.g. `demucs_vocals`).
    #[arg(long, value_name = "PLUGIN_ID")]
    pub separator: Option<String>,

    /// Global timing offset in milliseconds for `--align-lyrics` (e.g. `-80` for crisp reading lead-in).
    #[arg(long, default_value_t = 0, allow_hyphen_values = true, value_name = "MS")]
    pub offset_ms: i64,

    /// Render a programmatic motion-graphic clip via an installed `motion_render` plugin (e.g. `remotion_motion`). Combine with `--props` and `--out`.
    #[arg(long, value_name = "COMPOSITION")]
    pub render_motion: Option<String>,

    /// JSON props file path for `--render-motion`.
    #[arg(long, value_name = "PROPS_JSON")]
    pub props: Option<PathBuf>,

    /// Optional explicit `motion_render` plugin ID for `--render-motion` (e.g. `remotion_motion`).
    #[arg(long, value_name = "PLUGIN_ID")]
    pub motion_plugin: Option<String>,

    /// Search and download free stock video footage matching a query (combine with `--provider`, `--orientation`, `--limit`, `--download-dir`, `--out` for candidate contact sheet).
    #[arg(long, value_name = "QUERY")]
    pub search_media: Option<String>,

    /// Stock media provider for `--search-media`: built-in `mixkit` (default) / `pexels`, or any installed `media_search` plugin ID (e.g. `ytdlp_youtube`, `ytdlp_bilibili`).
    #[arg(long, default_value = "mixkit")]
    pub provider: String,

    /// Orientation filter for `--search-media`: `landscape`, `portrait`, or `any`.
    #[arg(long, default_value = "landscape")]
    pub orientation: String,

    /// Maximum number of clips to download for `--search-media` (1..24, default 6).
    #[arg(long, default_value_t = 6)]
    pub limit: usize,

    /// Target directory for clips downloaded by `--search-media`.
    #[arg(long, value_name = "DIR")]
    pub download_dir: Option<PathBuf>,
}

/// Options for [`run_build_storyboard`].
#[derive(Debug, Clone)]
pub struct BuildStoryboardOptions {
    pub storyboard_path: PathBuf,
    pub base_project_path: Option<PathBuf>,
    pub reframe: Option<AspectPreset>,
    pub critique_fix: bool,
    pub render_output: Option<PathBuf>,
    pub smart_render: bool,
    pub cache_dir: Option<PathBuf>,
    pub codec: ExportCodec,
    pub quality: ExportQuality,
    pub save_project_output: Option<PathBuf>,
    pub cover_output: Option<PathBuf>,
    pub srt_output: Option<PathBuf>,
    pub ass_output: Option<PathBuf>,
    pub fcpxml_output: Option<PathBuf>,
    pub edl_output: Option<PathBuf>,
    pub backend: DecodeBackend,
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

fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

fn mlx_venv_python_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        home_dir().map(|h| {
            h.join("Library")
                .join("Application Support")
                .join("CollieCut")
                .join("runtimes")
                .join("mlx-audio-venv")
                .join("bin")
                .join("python")
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|a| {
            PathBuf::from(a)
                .join("CollieCut")
                .join("runtimes")
                .join("mlx-audio-venv")
                .join("Scripts")
                .join("python.exe")
        })
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|h| h.join(".local").join("share")))?;
        Some(
            base.join("colliecut")
                .join("runtimes")
                .join("mlx-audio-venv")
                .join("bin")
                .join("python"),
        )
    }
}

fn discover_bundled_skills_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        // macOS .app/Contents/MacOS/colliecut -> ../Resources/skills
        candidates.push(exe_dir.join("../Resources/skills"));
        // Windows portable / Linux dist -> ./skills
        candidates.push(exe_dir.join("skills"));
        // Cargo target/release or target/debug -> ../../skills
        candidates.push(exe_dir.join("../../skills"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("skills"));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills"));

    for c in candidates {
        if c.is_dir()
            && let Ok(rd) = std::fs::read_dir(&c)
        {
            let has_skill = rd
                .flatten()
                .any(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file());
            if has_skill {
                return Some(std::fs::canonicalize(&c).unwrap_or(c));
            }
        }
    }
    None
}

fn list_installed_skills_in(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file())
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("colliecut") {
                Some(n)
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

/// Runs `colliecut --doctor`: probes GPU, ASR, MLX runtime, plugins, and installed skills.
pub fn run_doctor() -> Value {
    let exe_str = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let gpu_status = match GpuCompositor::new_headless() {
        Ok(_) => json!({ "ready": true }),
        Err(e) => json!({ "ready": false, "error": e.to_string() }),
    };

    let asr_backend = detect_asr_backend(None);
    let (asr_str, asr_ready) = match &asr_backend {
        AsrBackendKind::WhisperCppCli { binary, model } => (
            format!("whisper.cpp ({}, {})", binary.display(), model.display()),
            true,
        ),
        AsrBackendKind::WhisperKitCli { binary } => {
            (format!("whisperkit ({})", binary.display()), true)
        }
        AsrBackendKind::SidecarOnly => ("sidecar_only".to_string(), false),
    };

    let mlx_python = mlx_venv_python_path();
    let mlx_ready = mlx_python.as_deref().is_some_and(Path::is_file);

    let plugins = all_plugins();
    let plugin_rows: Vec<Value> = plugins
        .iter()
        .map(|p| {
            let is_mlx_plugin = p.id.ends_with("_mlx");
            let effective_ready = p.available || (is_mlx_plugin && mlx_ready);
            json!({
                "id": p.id,
                "name": p.name,
                "category": format!("{:?}", p.category).to_ascii_lowercase(),
                "runtime": format!("{:?}", p.runtime).to_ascii_lowercase(),
                "ready": effective_ready,
                "builtin": p.source_path.is_none(),
                "supports_instruct": p.supports_instruct,
                "supports_voice_clone": p.supports_voice_clone,
                "voices": p.voices.len(),
            })
        })
        .collect();

    let recommended_tts = [
        "qwen3_tts_mlx",
        "kokoro_tts_mlx",
        "edge_neural",
        "aliyun_dashscope",
        "local_system",
    ]
    .iter()
    .find(|&&id| {
        plugin_rows
            .iter()
            .any(|row| row["id"] == id && row["ready"] == true)
    })
    .copied()
    .unwrap_or("local_system");

    let agents_skills_dir = home_dir().map(|h| h.join(".agents").join("skills"));
    let claude_skills_dir = home_dir().map(|h| h.join(".claude").join("skills"));
    let installed_agents_skills = agents_skills_dir
        .as_deref()
        .map(list_installed_skills_in)
        .unwrap_or_default();
    let installed_claude_skills = claude_skills_dir
        .as_deref()
        .map(list_installed_skills_in)
        .unwrap_or_default();

    json!({
        "name": "CollieCut",
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "executable": exe_str,
        "gpu": gpu_status,
        "asr": {
            "backend": asr_str,
            "ready": asr_ready,
            "models_dir": models_dir().to_string_lossy(),
        },
        "mlx_runtime": {
            "ready": mlx_ready,
            "python_path": mlx_python.map(|p| p.to_string_lossy().into_owned()),
        },
        "plugins_dir": default_plugins_dir().to_string_lossy(),
        "plugin_count": plugin_rows.len(),
        "recommended_tts_plugin": recommended_tts,
        "plugins": plugin_rows,
        "skills": {
            "bundled_dir": discover_bundled_skills_dir().map(|p| p.to_string_lossy().into_owned()),
            "agents_installed": installed_agents_skills,
            "claude_installed": installed_claude_skills,
        }
    })
}

/// Runs `colliecut --contact-sheet <MEDIA> [--count N] [--grid] --out <FILE.JPG>`.
pub fn run_contact_sheet(
    media_path: &Path,
    count: usize,
    draw_grid: bool,
    out_path: &Path,
) -> Result<Value, String> {
    if !media_path.is_file() {
        return Err(format!("media file not found: '{}'", media_path.display()));
    }
    let probed = probe_media(media_path)
        .map_err(|e| format!("failed to probe '{}': {e}", media_path.display()))?;
    if probed.kind == MediaKind::Audio {
        return Err(format!(
            "'{}' is an audio file; contact sheets require video or image media",
            media_path.display()
        ));
    }
    let sheet = make_contact_sheet_with_grid(
        media_path,
        probed.kind,
        count.clamp(1, 12),
        None,
        DecodeBackend::Auto,
        draw_grid,
    )
    .map_err(|e| format!("failed to render contact sheet: {e}"))?;

    ensure_parent_dir(out_path)?;
    std::fs::write(out_path, &sheet.jpeg)
        .map_err(|e| format!("failed to write '{}': {e}", out_path.display()))?;

    let times_s: Vec<f64> = sheet
        .times_us
        .iter()
        .map(|&us| ((us as f64) / 1_000_000.0 * 1000.0).round() / 1000.0)
        .collect();

    Ok(json!({
        "media_path": media_path.to_string_lossy(),
        "kind": format!("{:?}", probed.kind).to_ascii_lowercase(),
        "source_width": probed.width,
        "source_height": probed.height,
        "duration_s": ((probed.duration_us as f64) / 1_000_000.0 * 1000.0).round() / 1000.0,
        "output_path": out_path.to_string_lossy(),
        "sheet_width": sheet.width,
        "sheet_height": sheet.height,
        "grid": draw_grid,
        "frames": times_s.len(),
        "times_s": times_s,
        "bytes": sheet.jpeg.len(),
    }))
}

/// Runs `colliecut --build <STORYBOARD.JSON>` end-to-end without opening a GUI window.
pub fn run_build_storyboard(opts: &BuildStoryboardOptions) -> Result<Value, String> {
    let raw = std::fs::read_to_string(&opts.storyboard_path).map_err(|e| {
        format!(
            "failed to read storyboard '{}': {e}",
            opts.storyboard_path.display()
        )
    })?;
    let spec: StoryboardSpec = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "invalid storyboard JSON in '{}': {e}",
            opts.storyboard_path.display()
        )
    })?;
    let base_dir = opts.storyboard_path.parent();

    let mut project = if let Some(ref base_proj) = opts.base_project_path {
        load_project(base_proj)
            .map_err(|e| format!("failed to load base project '{}': {e}", base_proj.display()))?
            .project
    } else {
        Project::new("CollieCut Storyboard")
    };

    let tts_cache = std::env::temp_dir().join("colliecut_storyboard_tts");
    let compile_report =
        compile_storyboard_into_project(&mut project, &spec, base_dir, Some(&tts_cache))?;

    if let Some(aspect) = opts.reframe {
        let _ = auto_reframe_project(&mut project, aspect, true, opts.backend);
    }

    let mut critique_score: Option<u32> = None;
    if opts.critique_fix
        && let Ok(before) = audit_project_visual_and_audio(&project, None, opts.backend, 6)
    {
        let _ = apply_self_critique_fixes(&mut project, &before, None);
        critique_score = audit_project_visual_and_audio(&project, None, opts.backend, 6)
            .ok()
            .map(|r| r.score)
            .or(Some(before.score));
    }

    let mut saved_project = None;
    if let Some(ref save_path) = opts.save_project_output {
        ensure_parent_dir(save_path)?;
        save_project(&project, save_path)
            .map_err(|e| format!("failed to save project '{}': {e}", save_path.display()))?;
        saved_project = Some(save_path.to_string_lossy().into_owned());
    }

    let blocks = derive_caption_blocks(&project);
    let mut srt_path_out = None;
    if let Some(ref srt_path) = opts.srt_output {
        ensure_parent_dir(srt_path)?;
        std::fs::write(srt_path, export_srt(&blocks).as_bytes())
            .map_err(|e| format!("failed to write SRT '{}': {e}", srt_path.display()))?;
        srt_path_out = Some(srt_path.to_string_lossy().into_owned());
    }

    let mut ass_path_out = None;
    if let Some(ref ass_path) = opts.ass_output {
        ensure_parent_dir(ass_path)?;
        let style = project
            .captions
            .as_ref()
            .map(|c| c.style.clone())
            .unwrap_or_default();
        let ass = export_ass(&blocks, &style, project.width, project.height);
        std::fs::write(ass_path, ass.as_bytes())
            .map_err(|e| format!("failed to write ASS '{}': {e}", ass_path.display()))?;
        ass_path_out = Some(ass_path.to_string_lossy().into_owned());
    }

    let mut fcpxml_path_out = None;
    if let Some(ref xml_path) = opts.fcpxml_output {
        ensure_parent_dir(xml_path)?;
        std::fs::write(xml_path, export_fcpxml(&project).as_bytes())
            .map_err(|e| format!("failed to write FCPXML '{}': {e}", xml_path.display()))?;
        fcpxml_path_out = Some(xml_path.to_string_lossy().into_owned());
    }

    let mut edl_path_out = None;
    if let Some(ref edl_path) = opts.edl_output {
        ensure_parent_dir(edl_path)?;
        std::fs::write(edl_path, export_edl(&project).as_bytes())
            .map_err(|e| format!("failed to write EDL '{}': {e}", edl_path.display()))?;
        edl_path_out = Some(edl_path.to_string_lossy().into_owned());
    }

    let mut rendered_output = None;
    let mut rendered_bytes = None;
    let mut rendered_frames = None;
    let mut smart_report: Option<SmartExportReport> = None;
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
                .map_err(|e| format!("storyboard smart-render failed: {e}"))?;
            rendered_output = Some(out_path.to_string_lossy().into_owned());
            rendered_bytes = Some(srep.output_bytes);
            smart_report = Some(srep);
        } else {
            let rep = export_project(&project, &cfg, |_| {})
                .map_err(|e| format!("storyboard render failed: {e}"))?;
            rendered_output = Some(out_path.to_string_lossy().into_owned());
            rendered_bytes = Some(rep.output_bytes);
            rendered_frames = Some(rep.frames_written);
        }
    }

    let mut cover_path_out = None;
    let mut cover_horizontal_path_out = None;
    let cover_enabled = spec.cover.as_ref().map(|c| c.enabled).unwrap_or(true);
    let resolved_cover_out: Option<PathBuf> = if let Some(ref cli_cover) = opts.cover_output {
        Some(cli_cover.clone())
    } else if cover_enabled {
        if let Some(ref cfg_out) = spec.cover.as_ref().and_then(|c| c.out.as_ref()) {
            let p = PathBuf::from(cfg_out);
            Some(if p.is_absolute() {
                p
            } else if let Some(dir) = base_dir {
                dir.join(p)
            } else {
                p
            })
        } else if let Some(ref render_out) = opts.render_output {
            let stem = render_out
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("output");
            Some(render_out.with_file_name(format!("{stem}.cover.jpg")))
        } else {
            None
        }
    } else {
        None
    };

    if let Some(ref cover_out) = resolved_cover_out {
        match render_storyboard_cover(&project, &spec, cover_out, opts.backend) {
            Ok(()) => {
                cover_path_out = Some(cover_out.to_string_lossy().into_owned());
            }
            Err(err) => {
                if opts.cover_output.is_some() {
                    return Err(format!("cover render failed: {err}"));
                }
            }
        }

        // Also auto-emit a matched 16:9 horizontal cover when configured or when a portrait
        // project uses a `cinema_frame` brand template (so platforms requiring both vertical
        // and horizontal covers get a styled pair out of the box).
        let explicit_h_out = spec
            .cover
            .as_ref()
            .and_then(|c| c.horizontal_out.as_ref())
            .map(|cfg_h| {
                let p = PathBuf::from(cfg_h);
                if p.is_absolute() {
                    p
                } else if let Some(dir) = base_dir {
                    dir.join(p)
                } else {
                    p
                }
            });
        let auto_h_out = if explicit_h_out.is_none()
            && project.height > project.width
            && extract_horizontal_cover_brand(Some(&project), Some(&spec)).is_some()
        {
            let stem = cover_out
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("cover");
            let ext = cover_out
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("jpg");
            Some(cover_out.with_file_name(format!("{stem}_horizontal.{ext}")))
        } else {
            None
        };
        if let Some(h_out) = explicit_h_out.or(auto_h_out) {
            let total_s = (project.duration_us() as f64) / 1_000_000.0;
            let default_at = (spec.fade_in.unwrap_or(0.0) + 1.8)
                .max((total_s * 0.15).min(8.0))
                .min((total_s - 0.5).max(0.0));
            let at_s = spec
                .cover
                .as_ref()
                .and_then(|c| c.at)
                .unwrap_or(default_at)
                .clamp(0.0, (total_s - 0.05).max(0.0));
            let proj_dir = base_dir.unwrap_or_else(|| Path::new("."));
            if render_horizontal_cover_from_project(&project, Some(&spec), proj_dir, at_s, &h_out)
                .is_ok()
            {
                cover_horizontal_path_out = Some(h_out.to_string_lossy().into_owned());
            }
        }
    }

    Ok(json!({
        "storyboard": opts.storyboard_path.to_string_lossy(),
        "compile": compile_report,
        "caption_blocks": blocks.len(),
        "critique_score": critique_score,
        "saved_project": saved_project,
        "rendered_output": rendered_output,
        "rendered_bytes": rendered_bytes,
        "rendered_frames": rendered_frames,
        "cover_path": cover_path_out,
        "cover_horizontal_path": cover_horizontal_path_out,
        "smart_render": smart_report,
        "srt_path": srt_path_out,
        "ass_path": ass_path_out,
        "fcpxml_path": fcpxml_path_out,
        "edl_path": edl_path_out,
    }))
}

fn parse_cover_hex(hex: &str) -> Option<project_model::Rgba> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 && h.len() != 8 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    let a = if h.len() == 8 {
        u8::from_str_radix(&h[6..8], 16).ok()?
    } else {
        255
    };
    Some(project_model::Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    })
}

/// Renders a clean full-resolution video cover / homepage poster directly from the compiled
/// timeline's GPU compositor (preserving 3D LUT, grain, vignette, and letterbox, without
/// timed mid-song lyrics colliding with the cover headline).
fn render_storyboard_cover(
    project: &Project,
    spec: &StoryboardSpec,
    out_path: &Path,
    backend: DecodeBackend,
) -> Result<(), String> {
    ensure_parent_dir(out_path)?;
    let cover_cfg = spec.cover.as_ref();
    let total_s = (project.duration_us() as f64) / 1_000_000.0;
    let default_at = (spec.fade_in.unwrap_or(0.0) + 1.8)
        .max((total_s * 0.15).min(8.0))
        .min((total_s - 0.5).max(0.0));
    let at_s = cover_cfg
        .and_then(|c| c.at)
        .unwrap_or(default_at)
        .clamp(0.0, (total_s - 0.05).max(0.0));
    let at_us = (at_s * 1_000_000.0).round() as i64;

    // Clone project and strip timed lyrics/captions/title_cards so only clean graded footage + letterbox remain
    let mut cover_proj = project.clone();
    cover_proj.captions = None;
    cover_proj
        .clips
        .retain(|c| c.kind != project_model::ClipKind::Text);
    // Clear fade_in / fade_out on V1 so sampled cover frame is never dimmed by timeline fade
    for c in &mut cover_proj.clips {
        c.fade_in_us = 0;
        c.fade_out_us = 0;
    }

    let first_card = spec.title_cards.first();
    let title_text = cover_cfg
        .and_then(|c| c.title.clone())
        .or_else(|| first_card.map(|tc| tc.text.clone()))
        .or_else(|| spec.name.clone())
        .unwrap_or_else(|| project.name.clone());
    let subtitle_text = cover_cfg
        .and_then(|c| c.subtitle.clone())
        .or_else(|| first_card.and_then(|tc| tc.subtitle.clone()));
    let font_name = cover_cfg
        .and_then(|c| c.font.clone())
        .or_else(|| first_card.and_then(|tc| tc.font.clone()))
        .or_else(|| spec.subtitles.as_ref().and_then(|s| s.font.clone()))
        .unwrap_or_default();

    let title_color = cover_cfg
        .and_then(|c| c.color.as_deref())
        .and_then(parse_cover_hex)
        .or_else(|| {
            first_card
                .and_then(|tc| tc.color.as_deref())
                .and_then(parse_cover_hex)
        })
        .unwrap_or(project_model::Rgba {
            r: 0.95,
            g: 0.94,
            b: 0.90,
            a: 0.98,
        });
    let sub_color = cover_cfg
        .and_then(|c| c.subtitle_color.as_deref())
        .and_then(parse_cover_hex)
        .or_else(|| {
            first_card
                .and_then(|tc| tc.subtitle_color.as_deref())
                .and_then(parse_cover_hex)
        })
        .unwrap_or(project_model::Rgba {
            r: 0.78,
            g: 0.82,
            b: 0.86,
            a: 0.92,
        });

    let title_size = cover_cfg
        .and_then(|c| c.title_size)
        .unwrap_or(104.0)
        .clamp(24.0, 240.0);
    let sub_size = cover_cfg
        .and_then(|c| c.subtitle_size)
        .unwrap_or(36.0)
        .clamp(14.0, 140.0);

    let span_start = (at_us - 500_000).max(0);
    let span_dur = 2_000_000;

    if !title_text.trim().is_empty() {
        let t_track = cover_proj.add_track(project_model::TrackKind::Video);
        if let Some(tid) = cover_proj.insert_text_clip(
            title_text.trim().to_string(),
            Some(&t_track),
            span_start,
            span_dur,
        ) && let Some(tc) = cover_proj.clip_mut(&tid)
        {
            if !font_name.trim().is_empty() {
                tc.text.font_name = font_name.trim().to_string();
            }
            tc.text.size = title_size;
            tc.text.x = 0.5;
            tc.text.y = if subtitle_text.is_some() { 0.44 } else { 0.48 };
            tc.text.bold = false;
            tc.text.color = title_color;
        }
    }
    if let Some(ref sub) = subtitle_text
        && !sub.trim().is_empty()
    {
        let s_track = cover_proj.add_track(project_model::TrackKind::Video);
        if let Some(sid) = cover_proj.insert_text_clip(
            sub.trim().to_string(),
            Some(&s_track),
            span_start,
            span_dur,
        ) && let Some(sc) = cover_proj.clip_mut(&sid)
        {
            if !font_name.trim().is_empty() {
                sc.text.font_name = font_name.trim().to_string();
            }
            sc.text.size = sub_size;
            sc.text.x = 0.5;
            sc.text.y = 0.56;
            sc.text.bold = false;
            sc.text.color = sub_color;
        }
    }

    let w = cover_proj.width.max(2);
    let h = cover_proj.height.max(2);
    let mut pool = timeline_engine::TimelineDecoderPool::new(backend);
    let mut compositor = gpu_compositor::GpuCompositor::new_headless()
        .map_err(|e| format!("GPU compositor init failed: {e}"))?;
    let resolved = pool
        .resolve_frame_at(&cover_proj, at_us, w, h, true)
        .map_err(|e| format!("cover frame resolve failed: {e}"))?;
    let rgba = render_resolved_offscreen_rgba(&mut compositor, w, h, &resolved)
        .map_err(|e| format!("cover GPU render failed: {e}"))?;
    let img = image::RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| "cover RGBA buffer size mismatch".to_string())?;
    let ext = out_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("jpg")
        .to_ascii_lowercase();
    if ext == "png" {
        img.save(out_path)
            .map_err(|e| format!("failed to save cover PNG '{}': {e}", out_path.display()))?;
    } else {
        image::DynamicImage::ImageRgba8(img)
            .to_rgb8()
            .save(out_path)
            .map_err(|e| format!("failed to save cover JPEG '{}': {e}", out_path.display()))?;
    }
    Ok(())
}

/// Inspects every active clip, caption, and marker at `time_s` inside `project_path`,
/// optionally rendering the exact composited GPU frame to `frame_out`.
pub fn run_inspect_at(
    project_path: &Path,
    time_s: f64,
    frame_out: Option<&Path>,
) -> Result<Value, String> {
    let project = load_project(project_path)
        .map_err(|e| format!("failed to load project '{}': {e}", project_path.display()))?
        .project;
    let mut info = mcp_server::inspect_project_at(&project, time_s);

    if let Some(out_path) = frame_out {
        ensure_parent_dir(out_path)?;
        let time_us = (time_s.max(0.0) * 1_000_000.0).round() as i64;
        let w = project.width.max(2);
        let h = project.height.max(2);
        let mut pool = timeline_engine::TimelineDecoderPool::new(DecodeBackend::Auto);
        let mut compositor = gpu_compositor::GpuCompositor::new_headless()
            .map_err(|e| format!("GPU compositor init failed: {e}"))?;
        let resolved = pool
            .resolve_frame_at(&project, time_us, w, h, true)
            .map_err(|e| format!("frame resolve failed: {e}"))?;
        let rgba = render_resolved_offscreen_rgba(&mut compositor, w, h, &resolved)
            .map_err(|e| format!("GPU render failed: {e}"))?;
        let img = image::RgbaImage::from_raw(w, h, rgba)
            .ok_or_else(|| "rendered RGBA buffer size mismatch".to_string())?;
        let ext = out_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        if ext == "png" {
            img.save(out_path)
                .map_err(|e| format!("failed to save PNG '{}': {e}", out_path.display()))?;
        } else {
            image::DynamicImage::ImageRgba8(img)
                .to_rgb8()
                .save(out_path)
                .map_err(|e| format!("failed to save JPEG '{}': {e}", out_path.display()))?;
        }
        if let Some(obj) = info.as_object_mut() {
            obj.insert("frame_output".into(), json!(out_path.to_string_lossy()));
        }
    }

    Ok(info)
}

fn resolve_parent_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Applies a strongly-typed surgical clip patch (inline JSON or path to a JSON file) to
/// `project_path`, saves to `save_out` (or in-place), writes `<saved>.focus.json` for live
/// `--watch` GUI auto-seek, and returns `(report_json, saved_path, seek_us)`.
pub fn run_patch_clip(
    project_path: &Path,
    patch_raw: &str,
    save_out: Option<&Path>,
) -> Result<(Value, PathBuf, i64), String> {
    let json_text = if Path::new(patch_raw).is_file() {
        std::fs::read_to_string(patch_raw)
            .map_err(|e| format!("failed to read patch file '{patch_raw}': {e}"))?
    } else {
        patch_raw.to_string()
    };
    let patch: mcp_server::ClipPatchSpec = serde_json::from_str(&json_text)
        .map_err(|e| format!("invalid --patch JSON: {e}"))?;

    let mut project = load_project(project_path)
        .map_err(|e| format!("failed to load project '{}': {e}", project_path.display()))?
        .project;
    let target_path = save_out.unwrap_or(project_path).to_path_buf();
    let project_dir = resolve_parent_dir(project_path);
    let cards_dir = resolve_parent_dir(&target_path).join("cards");
    let res = mcp_server::apply_clip_patch_with_context(
        &mut project,
        &patch,
        Some(cards_dir.as_path()),
        Some(project_dir.as_path()),
    )?;

    ensure_parent_dir(&target_path)?;
    save_project(&project, &target_path)
        .map_err(|e| format!("failed to save patched project '{}': {e}", target_path.display()))?;

    let note = patch
        .note
        .clone()
        .unwrap_or_else(|| format!("patched {} ({})", res.track, res.updated_fields.join(", ")));
    let _ = mcp_server::write_focus_sidecar(&target_path, res.seek_us, &note);

    let report = json!({
        "saved_project": target_path.to_string_lossy(),
        "patch": res,
    });
    Ok((report, target_path, res.seek_us))
}

/// Parses `"START:END"` or `"START-END"` (in seconds) and renders only that range via
/// [`export_project_range`].
pub fn run_preview_range(
    project_path: &Path,
    range_raw: &str,
    output_path: &Path,
    quality: ExportQuality,
) -> Result<Value, String> {
    let sep = if range_raw.contains(':') { ':' } else { '-' };
    let parts: Vec<&str> = range_raw.split(sep).collect();
    if parts.len() != 2 {
        return Err(format!(
            "invalid --preview-range '{range_raw}' (expected START:END in seconds, e.g. 135:145)"
        ));
    }
    let start_s: f64 = parts[0]
        .trim()
        .parse()
        .map_err(|_| format!("invalid start time in --preview-range '{range_raw}'"))?;
    let end_s: f64 = parts[1]
        .trim()
        .parse()
        .map_err(|_| format!("invalid end time in --preview-range '{range_raw}'"))?;

    let project = load_project(project_path)
        .map_err(|e| format!("failed to load project '{}': {e}", project_path.display()))?
        .project;
    ensure_parent_dir(output_path)?;
    let start_us = (start_s.max(0.0) * 1_000_000.0).round() as i64;
    let end_us = (end_s.max(0.0) * 1_000_000.0).round() as i64;
    let cfg = ProjectExportConfig {
        output_path: output_path.to_path_buf(),
        codec: ExportCodec::H264,
        quality,
        use_in_out: false,
        backend: DecodeBackend::Auto,
    };
    let t0 = std::time::Instant::now();
    let rep = export_project_range(&project, start_us, end_us, &cfg, |_| {})
        .map_err(|e| format!("preview-range render failed: {e}"))?;
    Ok(json!({
        "output_path": output_path.to_string_lossy(),
        "start_s": start_s,
        "end_s": end_s,
        "duration_s": (end_us.saturating_sub(start_us) as f64) / 1_000_000.0,
        "frames": rep.frames_written,
        "bytes": rep.output_bytes,
        "elapsed_ms": t0.elapsed().as_millis() as u64,
    }))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("failed to create '{}': {e}", dst.display()))?;
    let entries = std::fs::read_dir(src)
        .map_err(|e| format!("failed to read '{}': {e}", src.display()))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| {
                format!("failed to copy '{}' -> '{}': {e}", from.display(), to.display())
            })?;
        }
    }
    Ok(())
}

/// Runs `colliecut --install-skills [--skills-dir DIR]`.
pub fn run_install_skills(custom_target_dir: Option<&Path>) -> Result<Value, String> {
    let source_dir = discover_bundled_skills_dir().ok_or_else(|| {
        "could not locate bundled skills/ directory next to CollieCut binary or working directory"
            .to_string()
    })?;

    let mut skill_dirs: Vec<(String, PathBuf)> = std::fs::read_dir(&source_dir)
        .map_err(|e| format!("failed to list '{}': {e}", source_dir.display()))?
        .flatten()
        .filter(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    skill_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    if skill_dirs.is_empty() {
        return Err(format!(
            "no skill folders containing SKILL.md found in '{}'",
            source_dir.display()
        ));
    }

    let mut targets: Vec<PathBuf> = Vec::new();
    if let Some(custom) = custom_target_dir {
        targets.push(custom.to_path_buf());
    } else {
        let home = home_dir().ok_or_else(|| "could not determine home directory".to_string())?;
        targets.push(home.join(".agents").join("skills"));
        let claude_root = home.join(".claude");
        if claude_root.is_dir() {
            targets.push(claude_root.join("skills"));
        }
    }

    for target_root in &targets {
        for (name, src_path) in &skill_dirs {
            let dst_path = target_root.join(name);
            copy_dir_recursive(src_path, &dst_path)?;
        }
    }

    let installed_names: Vec<String> = skill_dirs.into_iter().map(|(n, _)| n).collect();
    let target_strs: Vec<String> = targets
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();

    Ok(json!({
        "source_dir": source_dir.to_string_lossy(),
        "installed_skills": installed_names,
        "targets": target_strs,
    }))
}

fn upsert_json_mcp_server(config_path: &Path, exe_path: &str) -> Result<String, String> {
    let mut root: Value = if config_path.is_file() {
        let raw = std::fs::read_to_string(config_path)
            .map_err(|e| format!("failed to read '{}': {e}", config_path.display()))?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse JSON '{}': {e}", config_path.display()))?
        }
    } else {
        json!({})
    };

    let obj = root
        .as_object_mut()
        .ok_or_else(|| format!("'{}' top-level JSON must be an object", config_path.display()))?;
    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| format!("'mcpServers' in '{}' must be an object", config_path.display()))?;

    servers.insert(
        "colliecut".to_string(),
        json!({
            "command": exe_path,
            "args": ["--mcp"],
        }),
    );

    ensure_parent_dir(config_path)?;
    let pretty = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("failed to serialize JSON: {e}"))?;
    std::fs::write(config_path, format!("{pretty}\n"))
        .map_err(|e| format!("failed to write '{}': {e}", config_path.display()))?;
    Ok(config_path.to_string_lossy().into_owned())
}

fn upsert_codex_toml_mcp_server(config_path: &Path, exe_path: &str) -> Result<String, String> {
    let escaped = exe_path.replace('\\', "\\\\").replace('"', "\\\"");
    let block = format!(
        "\n[mcp_servers.colliecut]\ncommand = \"{escaped}\"\nargs = [\"--mcp\"]\n"
    );
    let existing = if config_path.is_file() {
        std::fs::read_to_string(config_path)
            .map_err(|e| format!("failed to read '{}': {e}", config_path.display()))?
    } else {
        String::new()
    };

    let updated = if existing.contains("[mcp_servers.colliecut]") {
        // Replace existing [mcp_servers.colliecut] section up to the next [section] header.
        let mut out = String::with_capacity(existing.len() + block.len());
        let mut skipping = false;
        for line in existing.lines() {
            let trimmed = line.trim();
            if trimmed == "[mcp_servers.colliecut]" {
                skipping = true;
                out.push_str(block.trim_start());
                continue;
            }
            if skipping && trimmed.starts_with('[') && trimmed.ends_with(']') {
                skipping = false;
            }
            if !skipping {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    } else {
        format!("{}{}", existing.trim_end(), block)
    };

    ensure_parent_dir(config_path)?;
    std::fs::write(config_path, updated)
        .map_err(|e| format!("failed to write '{}': {e}", config_path.display()))?;
    Ok(config_path.to_string_lossy().into_owned())
}

/// Runs `colliecut --install-mcp <claude|cursor|codex|antigravity|all>`.
pub fn run_install_mcp(client: &str) -> Result<Value, String> {
    let home = home_dir().ok_or_else(|| "could not determine home directory".to_string())?;
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("failed to locate colliecut binary: {e}"))?
        .to_string_lossy()
        .into_owned();

    let requested: Vec<&str> = match client.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => vec!["claude"],
        "cursor" => vec!["cursor"],
        "codex" => vec!["codex"],
        "antigravity" | "agy" | "gemini" => vec!["antigravity"],
        "all" => vec!["claude", "cursor", "codex", "antigravity"],
        other => {
            return Err(format!(
                "unsupported --install-mcp target '{other}' (use claude, cursor, codex, antigravity, or all)"
            ));
        }
    };

    let mut configured = Vec::new();
    for target in requested {
        let written_path = match target {
            "claude" => upsert_json_mcp_server(&home.join(".claude.json"), &exe_path)?,
            "cursor" => upsert_json_mcp_server(&home.join(".cursor").join("mcp.json"), &exe_path)?,
            "antigravity" => upsert_json_mcp_server(
                &home.join(".gemini").join("config").join("mcp_config.json"),
                &exe_path,
            )?,
            "codex" => {
                upsert_codex_toml_mcp_server(&home.join(".codex").join("config.toml"), &exe_path)?
            }
            _ => unreachable!(),
        };
        configured.push(json!({
            "client": target,
            "config_path": written_path,
        }));
    }

    Ok(json!({
        "server_name": "colliecut",
        "command": exe_path,
        "args": ["--mcp"],
        "configured": configured,
        "claude_cli_hint": format!("claude mcp add colliecut -- \"{exe_path}\" --mcp"),
    }))
}

fn bundled_plugins_dir_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        // macOS .app/Contents/MacOS/colliecut -> ../Resources/plugins
        candidates.push(exe_dir.join("../Resources/plugins"));
        // Linux tarball bin/colliecut -> ../plugins
        candidates.push(exe_dir.join("../plugins"));
        // Windows portable / flat dist -> ./plugins
        candidates.push(exe_dir.join("plugins"));
        // Cargo target/release or target/debug -> ../../plugins
        candidates.push(exe_dir.join("../../plugins"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("plugins"));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins"));
    candidates
}

fn discover_bundled_plugins_dir() -> Option<PathBuf> {
    for c in bundled_plugins_dir_candidates() {
        if c.is_dir() && c.join("qwen3_tts_mlx.json").is_file() {
            return Some(std::fs::canonicalize(&c).unwrap_or(c));
        }
    }
    None
}

fn discover_bundled_publish_plugins_dir() -> Option<PathBuf> {
    let manifest_name = format!("{DEFAULT_PUBLISH_PLUGIN_ID}.json");
    for c in bundled_plugins_dir_candidates() {
        if c.is_dir() && c.join(&manifest_name).is_file() {
            return Some(std::fs::canonicalize(&c).unwrap_or(c));
        }
    }
    discover_bundled_plugins_dir()
}

fn find_uv_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = home_dir() {
        #[cfg(target_os = "windows")]
        {
            candidates.push(home.join(".local").join("bin").join("uv.exe"));
            candidates.push(home.join(".cargo").join("bin").join("uv.exe"));
        }
        #[cfg(not(target_os = "windows"))]
        {
            candidates.push(home.join(".local").join("bin").join("uv"));
            candidates.push(home.join(".cargo").join("bin").join("uv"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/opt/homebrew/bin/uv"));
        candidates.push(PathBuf::from("/usr/local/bin/uv"));
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    speech_engine::resolve_tool_binary(&["uv"])
}

fn copy_plugin_files(
    source_plugins_dir: &Path,
    dest_plugins_dir: &Path,
    manifest_files: &[&str],
    include_mlx_runner: bool,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dest_plugins_dir).map_err(|e| {
        format!(
            "failed to create plugins dir '{}': {e}",
            dest_plugins_dir.display()
        )
    })?;
    let mut installed = Vec::new();
    for &fname in manifest_files {
        let src = source_plugins_dir.join(fname);
        if src.is_file() {
            let dst = dest_plugins_dir.join(fname);
            std::fs::copy(&src, &dst).map_err(|e| {
                format!(
                    "failed to copy plugin manifest '{}' -> '{}': {e}",
                    src.display(),
                    dst.display()
                )
            })?;
            installed.push(fname.to_string());
        }
    }
    if include_mlx_runner {
        let runner_src = source_plugins_dir.join("scripts").join("mlx_tts_runner.py");
        if runner_src.is_file() {
            let runner_dst = dest_plugins_dir.join("scripts").join("mlx_tts_runner.py");
            ensure_parent_dir(&runner_dst)?;
            std::fs::copy(&runner_src, &runner_dst).map_err(|e| {
                format!(
                    "failed to copy '{}' -> '{}': {e}",
                    runner_src.display(),
                    runner_dst.display()
                )
            })?;
        }
    }
    Ok(installed)
}

/// Runs `colliecut --setup-tts <qwen3|kokoro|chatterbox|edge|all>`.
///
/// Installs bundled SOTA open-source TTS plugin manifests into `default_plugins_dir()` and
/// provisions the isolated Python MLX audio runtime (`mlx-audio`) or `edge-tts` CLI via `uv`.
pub fn run_setup_tts(engine: &str, custom_plugins_dir: Option<&Path>) -> Result<Value, String> {
    let norm = engine.trim().to_ascii_lowercase();
    let (manifests, needs_mlx, needs_edge): (Vec<&str>, bool, bool) = match norm.as_str() {
        "qwen3" | "qwen3_tts" | "qwen3_tts_mlx" => (vec!["qwen3_tts_mlx.json"], true, false),
        "kokoro" | "kokoro_tts" | "kokoro_tts_mlx" => (vec!["kokoro_tts_mlx.json"], true, false),
        "chatterbox" | "chatterbox_mlx" => (vec!["chatterbox_mlx.json"], true, false),
        "edge" | "edge_tts" | "edge_neural" => (Vec::new(), false, true),
        "all" => (
            vec![
                "qwen3_tts_mlx.json",
                "kokoro_tts_mlx.json",
                "chatterbox_mlx.json",
                "cosyvoice_local.json",
                "indextts2_local.json",
                "fish_speech_local.json",
            ],
            true,
            true,
        ),
        other => {
            return Err(format!(
                "unsupported --setup-tts target '{other}' (use qwen3, kokoro, chatterbox, edge, or all)"
            ));
        }
    };

    let dest_plugins_dir = custom_plugins_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_plugins_dir);

    let mut installed_manifests = Vec::new();
    if !manifests.is_empty() {
        let src_dir = discover_bundled_plugins_dir().ok_or_else(|| {
            "could not locate bundled plugins/ directory next to CollieCut binary or working directory"
                .to_string()
        })?;
        installed_manifests = copy_plugin_files(&src_dir, &dest_plugins_dir, &manifests, needs_mlx)?;
    }

    let mut runtime_python: Option<String> = None;
    let mut runtime_ready = false;
    let mut notes: Vec<String> = Vec::new();

    if needs_mlx
        && let Some(py) = mlx_venv_python_path()
    {
        runtime_python = Some(py.to_string_lossy().into_owned());
        let already_ok = py.is_file()
            && std::process::Command::new(&py)
                .args(["-c", "import mlx_audio, soundfile"])
                .status()
                .is_ok_and(|s| s.success());
        if already_ok {
            runtime_ready = true;
            notes.push("mlx-audio isolated runtime already installed and verified".to_string());
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            let uv = find_uv_binary().ok_or_else(|| {
                "uv is required for one-click MLX TTS setup. Install via: curl -LsSf https://astral.sh/uv/install.sh | sh"
                    .to_string()
            })?;
            let venv_dir = py
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| "invalid mlx-audio-venv path".to_string())?;
            ensure_parent_dir(venv_dir)?;
            let st_venv = std::process::Command::new(&uv)
                .args(["venv", "--python", "3.12"])
                .arg(venv_dir)
                .status()
                .map_err(|e| format!("failed to run uv venv: {e}"))?;
            if !st_venv.success() {
                return Err("uv venv creation failed for mlx-audio-venv".to_string());
            }
            let st_pip = std::process::Command::new(&uv)
                .args(["pip", "install", "--python"])
                .arg(&py)
                .args(["mlx-audio", "soundfile"])
                .status()
                .map_err(|e| format!("failed to run uv pip install: {e}"))?;
            if !st_pip.success() {
                return Err("uv pip install mlx-audio soundfile failed".to_string());
            }
            runtime_ready = py.is_file();
            notes.push("provisioned isolated mlx-audio-venv via uv".to_string());
        } else {
            notes.push(
                "MLX local runtime requires Apple Silicon macOS; on Windows/Linux use edge_neural, cosyvoice_local, indextts2_local, or aliyun_dashscope"
                    .to_string(),
            );
        }
    }

    if needs_edge {
        if speech_engine::is_edge_neural_available() {
            if !needs_mlx {
                runtime_ready = true;
            }
            notes.push("edge-tts CLI is already available".to_string());
        } else if let Some(uv) = find_uv_binary() {
            let st = std::process::Command::new(&uv)
                .args(["tool", "install", "edge-tts"])
                .status()
                .map_err(|e| format!("failed to run uv tool install edge-tts: {e}"))?;
            if st.success() {
                if !needs_mlx {
                    runtime_ready = true;
                }
                notes.push("installed edge-tts via uv tool".to_string());
            } else {
                notes.push("failed to install edge-tts automatically; install manually with `pip install edge-tts`".to_string());
            }
        } else {
            notes.push("install edge-tts with `pip install edge-tts` or `uv tool install edge-tts`".to_string());
        }
    }

    Ok(json!({
        "engine": norm,
        "plugins_dir": dest_plugins_dir.to_string_lossy(),
        "installed_manifests": installed_manifests,
        "runtime_python": runtime_python,
        "runtime_ready": runtime_ready,
        "notes": notes,
        "next_step": "Run `colliecut --doctor` to confirm plugin status.",
    }))
}

/// Syncs a bundled publish plugin (`chrome_draft_publisher`) from `source_plugins_dir`
/// into `custom_target_dir` (or [`default_plugins_dir`]).
pub fn run_setup_publish_from(
    source_plugins_dir: &Path,
    custom_target_dir: Option<&Path>,
) -> Result<Value, String> {
    let target_dir = custom_target_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_plugins_dir);
    let synced = sync_publish_plugin_bundle(
        source_plugins_dir,
        &target_dir,
        DEFAULT_PUBLISH_PLUGIN_ID,
    )
    .map_err(|e| format!("failed to sync publish plugin bundle: {e}"))?;

    Ok(json!({
        "plugin_id": synced.plugin_id,
        "source_dir": source_plugins_dir.to_string_lossy(),
        "target_dir": synced.target_dir.to_string_lossy(),
        "manifest_path": synced.manifest_path.to_string_lossy(),
        "extension_dir": synced.extension_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "files_copied": synced.files_copied,
        "next_step": "Open chrome://extensions, enable Developer Mode, and Load Unpacked from extension_dir.",
    }))
}

/// Runs `colliecut --setup-publish`: syncs the bundled `chrome_draft_publisher` plugin
/// and Chrome unpacked extension into `custom_target_dir` (or [`default_plugins_dir`]).
pub fn run_setup_publish(custom_target_dir: Option<&Path>) -> Result<Value, String> {
    let source_dir = discover_bundled_publish_plugins_dir().ok_or_else(|| {
        "could not locate bundled plugins/ directory next to CollieCut binary or working directory"
            .to_string()
    })?;
    run_setup_publish_from(&source_dir, custom_target_dir)
}

fn parse_publish_platforms_csv(raw: Option<&str>) -> Result<Vec<PublishPlatform>, String> {
    let Some(csv) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for token in csv.split(',') {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let platform = PublishPlatform::parse_key(trimmed).ok_or_else(|| {
            format!(
                "unknown platform '{trimmed}' (expected one of: douyin, xiaohongshu, weixin_channels, bilibili)"
            )
        })?;
        if seen.insert(platform) {
            out.push(platform);
        }
    }
    Ok(out)
}

/// Runs `colliecut publish-kit <INPUT> ...`: derives multi-aspect covers, generates/merges
/// `publish.json` + `publish_summary.md`, and runs compliance linting.
pub fn run_publish_kit(
    input: &Path,
    video: Option<&Path>,
    out_dir: Option<&Path>,
    platforms_csv: Option<&str>,
    overwrite: bool,
    cover_at: Option<f64>,
    cover_anchor: &str,
) -> Result<Value, String> {
    if let Some(sec) = cover_at
        && (!sec.is_finite() || sec < 0.0)
    {
        return Err("--cover-at must be a finite non-negative number".to_string());
    }
    let anchor = CoverCropAnchor::parse_key(cover_anchor).ok_or_else(|| {
        format!("invalid --cover-anchor '{cover_anchor}' (expected smart, top, or center)")
    })?;
    let platforms = parse_publish_platforms_csv(platforms_csv)?;
    let report = prepare_publish_kit(&PreparePublishKitOptions {
        input_path: input.to_path_buf(),
        video_path: video.map(Path::to_path_buf),
        out_dir: out_dir.map(Path::to_path_buf),
        platforms,
        overwrite,
        cover_at_sec: cover_at,
        cover_crop_anchor: anchor,
    })?;

    Ok(json!({
        "manifest_path": report.manifest_path.to_string_lossy(),
        "summary_path": report.summary_path.to_string_lossy(),
        "title": report.manifest.title,
        "video": report.manifest.video,
        "covers": report.manifest.covers,
        "compliance": report.manifest.compliance,
        "lyrics_excerpt": report.lyrics_excerpt,
        "platforms": report.manifest.platforms,
        "reused_existing_copy": report.reused_existing_copy,
    }))
}

/// Runs `colliecut publish <PUBLISH_JSON> ...`: lints compliance and invokes the publish plugin.
pub fn run_publish(
    publish_json: &Path,
    plugin: Option<&str>,
    platforms_csv: Option<&str>,
    chrome_profile: Option<&str>,
    skip_check: bool,
) -> Result<Value, String> {
    let platforms: Vec<String> = parse_publish_platforms_csv(platforms_csv)?
        .into_iter()
        .map(|p| p.as_str().to_string())
        .collect();
    execute_publish(&ExecutePublishOptions {
        manifest_path: publish_json.to_path_buf(),
        plugin_id: plugin
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        platforms,
        platform_overrides: None,
        chrome_profile: chrome_profile
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        skip_check,
    })
}

fn manifest_needs_refresh(
    existing_manifest_path: &Path,
    existing: &PublishManifest,
    video_path: &Path,
) -> bool {
    let current_canon =
        std::fs::canonicalize(video_path).unwrap_or_else(|_| video_path.to_path_buf());
    let manifest_video = Path::new(&existing.video.path);
    let manifest_canon =
        std::fs::canonicalize(manifest_video).unwrap_or_else(|_| manifest_video.to_path_buf());
    if current_canon != manifest_canon {
        return true;
    }
    let Ok(video_meta) = std::fs::metadata(video_path) else {
        return true;
    };
    if video_meta.len() != existing.video.size_bytes {
        return true;
    }
    if let (Ok(video_mtime), Ok(manifest_mtime)) = (
        video_meta.modified(),
        std::fs::metadata(existing_manifest_path).and_then(|m| m.modified()),
    ) && video_mtime > manifest_mtime
    {
        return true;
    }
    false
}

/// Ensures `<export_dir>/publish/publish.json` is up to date for `video_path`.
/// If `publish.json` is missing or stale (different exported video path, changed size, or newer
/// MP4 mtime), refreshes `video`, `covers`, and `compliance` via `prepare_publish_kit` with
/// `overwrite: false` while preserving existing `platforms` selection and authored copy.
fn ensure_exported_video_manifest(
    video_path: &Path,
    project_path: Option<&Path>,
) -> Result<PathBuf, String> {
    let export_dir = video_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let publish_dir = export_dir.join("publish");
    let existing_manifest = publish_dir.join("publish.json");

    let mut preserved_platforms = Vec::new();
    if existing_manifest.is_file()
        && let Ok(raw) = std::fs::read_to_string(&existing_manifest)
        && let Ok(parsed) = serde_json::from_str::<PublishManifest>(&raw)
    {
        if !manifest_needs_refresh(&existing_manifest, &parsed, video_path) {
            return Ok(existing_manifest);
        }
        preserved_platforms = parsed
            .platforms
            .keys()
            .filter_map(|k| PublishPlatform::parse_key(k))
            .collect();
    }

    let input_path = project_path
        .filter(|p| p.exists())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| video_path.to_path_buf());
    let kit = prepare_publish_kit(&PreparePublishKitOptions {
        input_path,
        video_path: Some(video_path.to_path_buf()),
        out_dir: Some(publish_dir),
        platforms: preserved_platforms,
        overwrite: false,
        cover_at_sec: None,
        cover_crop_anchor: CoverCropAnchor::Smart,
    })?;
    Ok(kit.manifest_path)
}

/// GUI export hook helper: ensures `<export_dir>/publish/publish.json` is fresh for
/// `video_path` (refreshing video/covers/compliance losslessly after re-export while keeping
/// authored copy and platform selection), then calls `execute_publish`.
pub fn publish_exported_video(
    video_path: &Path,
    project_path: Option<&Path>,
) -> Result<Value, String> {
    let manifest_path = ensure_exported_video_manifest(video_path, project_path)?;

    execute_publish(&ExecutePublishOptions {
        manifest_path,
        plugin_id: None,
        platforms: Vec::new(),
        platform_overrides: None,
        chrome_profile: None,
        skip_check: false,
    })
}

/// Runs `colliecut --align-lyrics <AUDIO> --lyrics <LYRICS.TXT> --out <OUT.SRT|LRC>`.
///
/// General-purpose script/lyric alignment pipeline using CollieCut's unified Whisper backbone:
/// 1. Optional speech/vocal isolation via any installed `AudioSeparate` plugin (`--isolate-vocals`).
/// 2. Local Whisper (`whisper-cli -dtw` / `whisperkit-cli`) conditioned with `--prompt`.
/// 3. Exact-anchor monotonic DP alignment (resistant to mismatched ASR garbage).
/// 4. Pure-Rust VAD acoustic onset snapping (`vad.rs`) + optional `--offset-ms` shift.
pub fn run_align_lyrics(
    audio_path: &Path,
    lyrics_path: &Path,
    lang: Option<&str>,
    out_path: Option<&Path>,
    isolate_vocals: bool,
    separator_plugin: Option<&str>,
    offset_ms: i64,
) -> Result<Value, String> {
    if !audio_path.is_file() {
        return Err(format!("audio file not found: {}", audio_path.display()));
    }
    if !lyrics_path.is_file() {
        return Err(format!("lyrics file not found: {}", lyrics_path.display()));
    }
    let lyrics_text = std::fs::read_to_string(lyrics_path)
        .map_err(|e| format!("failed to read lyrics '{}': {e}", lyrics_path.display()))?;
    let probed = probe_media(audio_path)
        .map_err(|e| format!("failed to probe audio '{}': {e}", audio_path.display()))?;

    let mut used_separator: Option<String> = None;
    let mut separator_cache_hit = false;
    let active_audio: PathBuf = if isolate_vocals || separator_plugin.is_some() {
        let sep_tag = separator_plugin
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        let meta = std::fs::metadata(audio_path)
            .map_err(|e| format!("failed to stat audio '{}': {e}", audio_path.display()))?;
        let mtime_s = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        audio_path.to_string_lossy().hash(&mut hasher);
        meta.len().hash(&mut hasher);
        mtime_s.hash(&mut hasher);
        sep_tag.hash(&mut hasher);
        let stem_cache_dir = speech_engine::default_plugins_dir()
            .parent()
            .map(|p| p.join("cache").join("vocals"))
            .unwrap_or_else(|| std::env::temp_dir().join("colliecut_vocals_cache"));
        let cached_stem = stem_cache_dir.join(format!("{:016x}_{sep_tag}.wav", hasher.finish()));
        if cached_stem.is_file() {
            separator_cache_hit = true;
            used_separator = Some(sep_tag.to_string());
            cached_stem
        } else {
            let (plugin_id, out_wav) = speech_engine::run_audio_separate_plugin(
                separator_plugin,
                audio_path,
                &cached_stem,
            )
            .map_err(|e| format!("audio separation failed: {e}"))?;
            used_separator = Some(plugin_id);
            out_wav
        }
    } else {
        audio_path.to_path_buf()
    };

    let cache = speech_engine::TranscriptCache::default_location();
    let opts = speech_engine::TranscribeOptions {
        language: lang,
        preferred_model: None,
        prompt: Some(&lyrics_text),
        enable_dtw: true,
        bypass_cache: false,
    };
    let transcript = speech_engine::transcribe_file_with_options(&active_audio, &opts, &cache)
        .map_err(|e| format!("ASR transcription failed: {e}"))?;

    let mut aligned = speech_engine::align_lyrics_to_transcript(
        &transcript,
        &lyrics_text,
        probed.duration_us,
    );

    // Refine line start boundaries onto real acoustic speech/vocal onsets AND extend truncated
    // ends / un-squeeze sub-second flash lines via pure-Rust VAD
    let vad_spans = speech_engine::analyze_file_vad(
        &active_audio,
        &speech_engine::VadConfig::default(),
    )
    .map(|r| r.speech_spans)
    .unwrap_or_default();
    let vad_snapped_lines = speech_engine::snap_lines_to_vad_onsets(&mut aligned, &vad_spans);
    speech_engine::refine_line_durations_with_vad(&mut aligned, &vad_spans, probed.duration_us);

    if offset_ms != 0 {
        speech_engine::apply_offset_ms(&mut aligned, offset_ms, probed.duration_us);
    }

    let resolved_out = out_path
        .map(PathBuf::from)
        .unwrap_or_else(|| lyrics_path.with_extension("srt"));
    ensure_parent_dir(&resolved_out)?;
    let is_lrc = resolved_out
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lrc"));
    let body = if is_lrc {
        speech_engine::format_aligned_lrc(&aligned)
    } else {
        speech_engine::format_aligned_srt(&aligned)
    };
    std::fs::write(&resolved_out, body)
        .map_err(|e| format!("failed to write '{}': {e}", resolved_out.display()))?;

    let total_chars: usize = aligned.iter().map(|l| l.total_chars).sum();
    let matched_chars: usize = aligned.iter().map(|l| l.matched_chars).sum();
    let match_ratio = if total_chars > 0 {
        (matched_chars as f64) / (total_chars as f64)
    } else {
        0.0
    };
    let low_confidence_lines: Vec<usize> = aligned
        .iter()
        .filter(|l| l.is_low_confidence())
        .map(|l| l.index)
        .collect();

    Ok(json!({
        "audio": audio_path.display().to_string(),
        "lyrics": lyrics_path.display().to_string(),
        "output": resolved_out.display().to_string(),
        "format": if is_lrc { "lrc" } else { "srt" },
        "isolated_vocals": used_separator.is_some(),
        "separator_plugin": used_separator,
        "separator_cache_hit": separator_cache_hit,
        "vad_snapped_lines": vad_snapped_lines,
        "offset_ms": offset_ms,
        "asr_words": transcript.words.len(),
        "line_count": aligned.len(),
        "match_ratio": (match_ratio * 1000.0).round() / 1000.0,
        "low_confidence_lines": low_confidence_lines,
        "lines": aligned.iter().map(|l| json!({
            "index": l.index,
            "start_s": (l.start_us as f64) / 1_000_000.0,
            "end_s": (l.end_us as f64) / 1_000_000.0,
            "confidence": (l.confidence() * 100.0).round() / 100.0,
            "low_confidence": l.is_low_confidence(),
            "text": l.text,
        })).collect::<Vec<_>>(),
    }))
}

/// Runs `colliecut --render-motion <COMPOSITION> --props <PROPS_JSON> --out <OUT.MP4>`.
///
/// Dispatches to any installed `motion_render` plugin (e.g. `remotion_motion`) so CollieCut can
/// render programmatic title cards, kinetic typography, data charts, or green-screen overlays
/// natively from CLI / agent workflows.
pub fn run_render_motion(
    composition: &str,
    props_path: &Path,
    plugin_id: Option<&str>,
    out_path: &Path,
) -> Result<Value, String> {
    let (used_plugin, rendered) =
        speech_engine::run_motion_render_plugin(plugin_id, composition, props_path, out_path)
            .map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&rendered)
        .map_err(|e| format!("failed to stat rendered motion '{}': {e}", rendered.display()))?;
    let probed = probe_media(&rendered).ok();
    Ok(json!({
        "plugin": used_plugin,
        "composition": composition,
        "props": props_path.display().to_string(),
        "output": rendered.display().to_string(),
        "bytes": meta.len(),
        "duration_s": probed.as_ref().map(|p| (p.duration_us as f64) / 1_000_000.0),
        "width": probed.as_ref().map(|p| p.width),
        "height": probed.as_ref().map(|p| p.height),
    }))
}

fn extract_mixkit_video_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let needle = "https://assets.mixkit.co/videos/";
    let mut rest = html;
    while let Some(pos) = rest.find(needle) {
        rest = &rest[pos + needle.len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && !ids.contains(&digits) {
            ids.push(digits);
        }
    }
    ids
}

fn download_url_bytes(url: &str, bearer: Option<&str>) -> Result<Vec<u8>, String> {
    let mut req = ureq::get(url).set(
        "User-Agent",
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
    );
    if let Some(auth) = bearer {
        req = req.set("Authorization", auth);
    }
    let resp = req.call().map_err(|e| format!("HTTP GET '{url}' failed: {e}"))?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)
        .map_err(|e| format!("failed reading response from '{url}': {e}"))?;
    Ok(buf)
}

/// Resolves the default `downloads` directory inside `<effective_default_library_dir>/downloads`
/// without creating an empty `asset_library.sqlite` database if none exists yet.
pub fn resolve_default_search_download_dir() -> PathBuf {
    effective_library_dir_readonly().join("downloads")
}

/// Best-effort fast indexing of files downloaded into the default library downloads directory.
pub fn auto_index_downloaded_files(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    if let Ok(store) = AssetLibraryStore::open_default() {
        for path in paths {
            let _ = store.index_single_file(path, true);
        }
    }
}

/// Parses a `START:END[:LABEL]` clip range argument for `colliecut library remember --range`.
pub fn parse_cli_library_range(raw: &str) -> Result<LibraryClipRange, String> {
    let mut parts = raw.trim().splitn(3, ':');
    let start_str = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("invalid --range '{raw}': expected START:END[:LABEL]"))?;
    let end_str = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("invalid --range '{raw}': expected START:END[:LABEL]"))?;
    let label = parts.next().map(str::trim).unwrap_or("").to_string();

    let start: f64 = start_str
        .parse()
        .map_err(|_| format!("invalid --range start timestamp '{start_str}' in '{raw}'"))?;
    let end: f64 = end_str
        .parse()
        .map_err(|_| format!("invalid --range end timestamp '{end_str}' in '{raw}'"))?;

    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return Err(format!(
            "invalid --range '{raw}': expected finite 0 <= start < end"
        ));
    }

    Ok(LibraryClipRange {
        start,
        end,
        label,
        mood: None,
    })
}

/// Parses a `--delogos <JSON>` array of normalized Delogo region objects.
pub fn parse_cli_library_delogos(raw: &str) -> Result<Vec<DelogoRegion>, String> {
    let val: Value = serde_json::from_str(raw.trim())
        .map_err(|e| format!("invalid --delogos JSON: {e}"))?;
    let arr = val
        .as_array()
        .ok_or_else(|| "--delogos must be a JSON array of delogo region objects".to_string())?;

    let mut regions = Vec::with_capacity(arr.len().min(4));
    for (idx, item) in arr.iter().take(4).enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            format!("--delogos[{idx}] must be a JSON object")
        })?;
        let mut reg = DelogoRegion::default();
        if let Some(v) = obj.get("x") {
            let x = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("--delogos[{idx}].x must be a finite number"))?;
            if !(0.0..1.0).contains(&x) {
                return Err(format!(
                    "--delogos[{idx}].x must be in [0.0, 1.0), got {x}"
                ));
            }
            reg.x = (x as f32).clamp(0.0, 0.995);
        }
        if let Some(v) = obj.get("y") {
            let y = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("--delogos[{idx}].y must be a finite number"))?;
            if !(0.0..1.0).contains(&y) {
                return Err(format!(
                    "--delogos[{idx}].y must be in [0.0, 1.0), got {y}"
                ));
            }
            reg.y = (y as f32).clamp(0.0, 0.995);
        }
        if let Some(v) = obj.get("w") {
            let w = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("--delogos[{idx}].w must be a finite number"))?;
            if !(w > 0.0 && w <= 1.0) {
                return Err(format!(
                    "--delogos[{idx}].w must be in (0.0, 1.0], got {w}"
                ));
            }
            reg.w = (w as f32).clamp(0.004, 1.0);
        }
        if let Some(v) = obj.get("h") {
            let h = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("--delogos[{idx}].h must be a finite number"))?;
            if !(h > 0.0 && h <= 1.0) {
                return Err(format!(
                    "--delogos[{idx}].h must be in (0.0, 1.0], got {h}"
                ));
            }
            reg.h = (h as f32).clamp(0.004, 1.0);
        }
        if let Some(v) = obj.get("feather") {
            let feather = v
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("--delogos[{idx}].feather must be a finite number"))?;
            if feather < 0.0 {
                return Err(format!(
                    "--delogos[{idx}].feather must be non-negative, got {feather}"
                ));
            }
            reg.feather = (feather as f32).clamp(0.001, 0.08);
        }
        if let Some(v) = obj.get("mode") {
            let m = v
                .as_str()
                .ok_or_else(|| format!("--delogos[{idx}].mode must be a string"))?;
            reg.mode = DelogoMode::from_name(m);
        }
        let target = match obj.get("target") {
            None => None,
            Some(v) => Some(
                v.as_str()
                    .ok_or_else(|| format!("--delogos[{idx}].target must be a string"))?,
            ),
        };
        let start_s = match obj.get("start_s") {
            None => None,
            Some(v) => Some(v.as_f64().filter(|n| n.is_finite()).ok_or_else(|| {
                format!("--delogos[{idx}].start_s must be a finite number")
            })?),
        };
        let end_s = match obj.get("end_s") {
            None => None,
            Some(v) => Some(v.as_f64().filter(|n| n.is_finite()).ok_or_else(|| {
                format!("--delogos[{idx}].end_s must be a finite number")
            })?),
        };
        reg = reg.with_optional_custom(target, start_s, end_s);
        regions.push(reg);
    }
    Ok(regions)
}

fn parse_csv_tags(raw: &str) -> Vec<String> {
    raw.split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Executes a `colliecut library ...` CLI subcommand and returns a structured JSON report.
pub fn run_library_command(action: &LibraryCommand) -> Result<Value, String> {
    match action {
        LibraryCommand::Config {
            default_dir,
            reset_default,
        } => {
            if *reset_default && default_dir.is_some() {
                return Err("cannot pass both --default-dir and --reset-default".to_string());
            }
            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let report = if *reset_default {
                store.reset_default_dir()
            } else if let Some(dir) = default_dir {
                store.set_default_dir(dir)
            } else {
                store.config_report()
            }
            .map_err(|e| e.to_string())?;
            Ok(json!(report))
        }
        LibraryCommand::Add { dir, label } => {
            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let root = store
                .add_root(dir.as_deref(), label.as_deref())
                .map_err(|e| e.to_string())?;
            Ok(json!(root))
        }
        LibraryCommand::Remove { dir } => {
            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let removed = store.remove_root(dir).map_err(|e| e.to_string())?;
            Ok(json!({
                "removed": removed,
                "path": normalize_library_path(dir).to_string_lossy(),
            }))
        }
        LibraryCommand::Roots => {
            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let report = store.config_report().map_err(|e| e.to_string())?;
            Ok(json!(report))
        }
        LibraryCommand::Scan { dir, fast } => {
            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let report = store
                .scan(dir.as_deref(), *fast)
                .map_err(|e| e.to_string())?;
            Ok(json!(report))
        }
        LibraryCommand::Search {
            query,
            orientation,
            kind,
            tag,
            min_dur,
            max_dur,
            has_delogo,
            limit,
        } => {
            let norm_orientation = match orientation.as_deref() {
                Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                    "landscape" | "horizontal" | "16:9" => Some("landscape".to_string()),
                    "portrait" | "vertical" | "9:16" => Some("portrait".to_string()),
                    "square" | "1:1" => Some("square".to_string()),
                    other => {
                        return Err(format!(
                            "unknown --orientation '{other}' (expected landscape, portrait, or square)"
                        ));
                    }
                },
                None => None,
            };
            let norm_kind = match kind.as_deref() {
                Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                    "video" => Some("video".to_string()),
                    "image" => Some("image".to_string()),
                    "audio" => Some("audio".to_string()),
                    other => {
                        return Err(format!(
                            "unknown --kind '{other}' (expected video, image, or audio)"
                        ));
                    }
                },
                None => None,
            };
            if let Some(d) = min_dur
                && (!d.is_finite() || *d < 0.0)
            {
                return Err("--min-dur must be a finite non-negative number".to_string());
            }
            if let Some(d) = max_dur
                && (!d.is_finite() || *d < 0.0)
            {
                return Err("--max-dur must be a finite non-negative number".to_string());
            }
            if let (Some(min_d), Some(max_d)) = (min_dur, max_dur)
                && min_d > max_d
            {
                return Err("--max-dur must be >= --min-dur".to_string());
            }

            if !default_library_db_path().is_file() {
                return Ok(json!({
                    "count": 0,
                    "items": [],
                }));
            }

            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let items = store
                .search(&LibrarySearchQuery {
                    query: query.clone(),
                    orientation: norm_orientation,
                    kind: norm_kind,
                    tag: tag.clone(),
                    min_duration: *min_dur,
                    max_duration: *max_dur,
                    has_delogo: *has_delogo,
                    include_missing: false,
                    limit: *limit,
                })
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "count": items.len(),
                "items": items,
            }))
        }
        LibraryCommand::Remember {
            file,
            tags,
            replace_tags,
            clear_tags,
            notes,
            delogos,
            clear_delogos,
            ranges,
            replace_ranges,
            clear_ranges,
        } => {
            let parsed_tags = tags.as_deref().map(parse_csv_tags);
            let parsed_delogos = delogos
                .as_deref()
                .map(parse_cli_library_delogos)
                .transpose()?;
            let parsed_ranges = if ranges.is_empty() {
                None
            } else {
                Some(
                    ranges
                        .iter()
                        .map(|r| parse_cli_library_range(r))
                        .collect::<Result<Vec<_>, _>>()?,
                )
            };

            let update = AssetMemoryUpdate {
                tags: parsed_tags,
                replace_tags: *replace_tags,
                clear_tags: *clear_tags,
                notes: notes.clone(),
                delogos: parsed_delogos,
                clear_delogos: *clear_delogos,
                ranges: parsed_ranges,
                replace_ranges: *replace_ranges,
                clear_ranges: *clear_ranges,
            };

            let store = AssetLibraryStore::open_default()
                .map_err(|e| format!("failed to open asset library: {e}"))?;
            let mem = store
                .remember_asset(file, &update)
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "path": normalize_library_path(file).to_string_lossy(),
                "content_hash": mem.content_hash,
                "mood_tags": mem.mood_tags,
                "notes": mem.notes,
                "delogos": mem.delogos,
                "ranges": mem.ranges,
                "updated_at": mem.updated_at,
            }))
        }
    }
}

/// Runs `colliecut --search-media <QUERY>` to retrieve free stock video clips, filter by
/// orientation, and optionally emit a visual candidate contact sheet.
///
/// When `download_dir` is `None`, downloads fall back to `<effective_default_library_dir>/downloads`
/// and newly downloaded clips are best-effort indexed into the global asset library.
pub fn run_search_media(
    query: &str,
    provider: &str,
    orientation: &str,
    limit: usize,
    download_dir: Option<&Path>,
    contact_sheet_out: Option<&Path>,
) -> Result<Value, String> {
    let limit = limit.clamp(1, 24);
    let (effective_download_dir, using_default_library_dir) = match download_dir {
        Some(dir) => (dir.to_path_buf(), false),
        None => (resolve_default_search_download_dir(), true),
    };
    let ensure_dl_dir = || -> Result<(), String> {
        std::fs::create_dir_all(&effective_download_dir)
            .map_err(|e| format!("failed to create '{}': {e}", effective_download_dir.display()))
    };

    let orient = orientation.trim().to_ascii_lowercase();
    let matches_orient = |w: u32, h: u32| -> bool {
        match orient.as_str() {
            "landscape" | "horizontal" | "16:9" => w > h,
            "portrait" | "vertical" | "9:16" => h > w,
            _ => w > 0 && h > 0,
        }
    };

    let safe_slug: String = query
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string();
    let prefix = if safe_slug.is_empty() {
        "clip".to_string()
    } else {
        safe_slug.chars().take(24).collect()
    };

    let mut picked: Vec<(String, PathBuf, u32, u32, f64, String)> = Vec::new();
    let prov = provider.trim().to_ascii_lowercase();

    if prov == "pexels" {
        let api_key = std::env::var("PEXELS_API_KEY")
            .map_err(|_| "PEXELS_API_KEY environment variable is required for --provider pexels".to_string())?;
        let enc_q = query.trim().replace(' ', "%20");
        let url = format!(
            "https://api.pexels.com/videos/search?query={enc_q}&per_page={}",
            (limit * 2).min(40)
        );
        let body = download_url_bytes(&url, Some(&api_key))?;
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|e| format!("invalid Pexels JSON response: {e}"))?;
        if let Some(videos) = parsed["videos"].as_array() {
            for v in videos {
                if picked.len() >= limit {
                    break;
                }
                let vid = v["id"].as_u64().map(|n| n.to_string()).unwrap_or_default();
                let Some(files) = v["video_files"].as_array() else {
                    continue;
                };
                // Pick best HD mp4 matching orientation
                let best = files
                    .iter()
                    .filter_map(|f| {
                        let w = f["width"].as_u64()? as u32;
                        let h = f["height"].as_u64()? as u32;
                        let link = f["link"].as_str()?;
                        if matches_orient(w, h) && w <= 1920 {
                            Some((w, h, link))
                        } else {
                            None
                        }
                    })
                    .max_by_key(|(w, _, _)| *w);
                if let Some((_, _, dl_url)) = best {
                    ensure_dl_dir()?;
                    let dest = effective_download_dir.join(format!("{prefix}_{vid}.mp4"));
                    if let Ok(bytes) = download_url_bytes(dl_url, None)
                        && bytes.len() > 60_000
                        && std::fs::write(&dest, &bytes).is_ok()
                        && let Ok(probed) = probe_media(&dest)
                        && matches_orient(probed.width, probed.height)
                    {
                        picked.push((
                            vid,
                            dest,
                            probed.width,
                            probed.height,
                            (probed.duration_us as f64) / 1_000_000.0,
                            dl_url.to_string(),
                        ));
                    } else {
                        let _ = std::fs::remove_file(&dest);
                    }
                }
            }
        }
    } else if prov == "mixkit" {
        // Built-in: Mixkit free stock videos (no API key required)
        let slug_q = query
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-");
        let page_url = format!("https://mixkit.co/free-stock-video/{slug_q}/");
        let html_bytes = download_url_bytes(&page_url, None)?;
        let html = String::from_utf8_lossy(&html_bytes);
        let ids = extract_mixkit_video_ids(&html);
        for vid in ids {
            if picked.len() >= limit {
                break;
            }
            let dest = effective_download_dir.join(format!("{prefix}_{vid}.mp4"));
            let mut saved_url = None;
            for suffix in ["-720.mp4", "-1080.mp4", "-360.mp4"] {
                let dl_url = format!("https://assets.mixkit.co/videos/{vid}/{vid}{suffix}");
                if let Ok(bytes) = download_url_bytes(&dl_url, None)
                    && bytes.len() > 60_000
                    && ensure_dl_dir().is_ok()
                    && std::fs::write(&dest, &bytes).is_ok()
                {
                    saved_url = Some(dl_url);
                    break;
                }
            }
            if let Some(dl_url) = saved_url {
                if let Ok(probed) = probe_media(&dest)
                    && matches_orient(probed.width, probed.height)
                    && probed.duration_us >= 3_000_000
                {
                    picked.push((
                        vid,
                        dest,
                        probed.width,
                        probed.height,
                        (probed.duration_us as f64) / 1_000_000.0,
                        dl_url,
                    ));
                } else {
                    let _ = std::fs::remove_file(&dest);
                }
            }
        }
    } else {
        // Pluggable external MediaSearch plugin loaded from CollieCut plugins directory
        let plugin = all_plugins()
            .into_iter()
            .find(|p| {
                p.category == speech_engine::PluginCategory::MediaSearch
                    && p.id.eq_ignore_ascii_case(&prov)
            })
            .ok_or_else(|| {
                format!(
                    "unknown media_search provider '{prov}' (built-in: mixkit, pexels; or install a media_search plugin JSON in {})",
                    default_plugins_dir().display()
                )
            })?;
        let Some(speech_engine::PluginTransport::Cli {
            command,
            args,
            env,
        }) = plugin.transport
        else {
            return Err(format!(
                "media_search plugin '{}' must define a `cli` transport",
                plugin.id
            ));
        };
        let plugin_dir = plugin
            .source_path
            .as_deref()
            .and_then(Path::parent)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| default_plugins_dir().display().to_string());
        let api_key = plugin
            .api_key_env
            .as_deref()
            .and_then(|k| std::env::var(k).ok())
            .unwrap_or_default();
        ensure_dl_dir()?;
        let subst = |s: &str| -> String {
            s.replace("{{query}}", query)
                .replace("{{orientation}}", &orient)
                .replace("{{limit}}", &limit.to_string())
                .replace(
                    "{{download_dir}}",
                    &effective_download_dir.display().to_string(),
                )
                .replace("{{plugin_dir}}", &plugin_dir)
                .replace("{{api_key}}", &api_key)
        };
        let cmd_resolved = subst(&command);
        let mut proc = std::process::Command::new(&cmd_resolved);
        for a in &args {
            proc.arg(subst(a));
        }
        for (k, v) in &env {
            proc.env(k, subst(v));
        }
        let output = proc
            .output()
            .map_err(|e| format!("failed to launch media_search plugin '{}': {e}", plugin.id))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "media_search plugin '{}' exited with {}: {}",
                plugin.id,
                output.status,
                stderr.trim()
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let parsed: Value = serde_json::from_str(stdout.trim()).map_err(|e| {
            format!(
                "media_search plugin '{}' returned invalid JSON: {e} (stdout: {})",
                plugin.id,
                stdout.chars().take(240).collect::<String>()
            )
        })?;
        let items = parsed["clips"]
            .as_array()
            .or_else(|| parsed.as_array())
            .ok_or_else(|| {
                format!(
                    "media_search plugin '{}' JSON must contain a `clips` array",
                    plugin.id
                )
            })?;
        for item in items {
            if picked.len() >= limit {
                break;
            }
            let Some(path_str) = item["path"].as_str() else {
                continue;
            };
            let path = PathBuf::from(path_str);
            if !path.is_file() {
                continue;
            }
            let id = item["id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("{}", picked.len() + 1));
            let url = item["url"].as_str().unwrap_or_default().to_string();
            if let Ok(probed) = probe_media(&path)
                && matches_orient(probed.width, probed.height)
                && probed.duration_us >= 1_000_000
            {
                picked.push((
                    id,
                    path,
                    probed.width,
                    probed.height,
                    (probed.duration_us as f64) / 1_000_000.0,
                    url,
                ));
            }
        }
    }

    if using_default_library_dir && !picked.is_empty() {
        let downloaded_paths: Vec<PathBuf> =
            picked.iter().map(|(_, path, ..)| path.clone()).collect();
        auto_index_downloaded_files(&downloaded_paths);
    }

    // Optional candidate contact sheet combining mid-frame of every downloaded clip
    let mut sheet_path_str: Option<String> = None;
    if let Some(sheet_out) = contact_sheet_out
        && !picked.is_empty()
    {
        ensure_parent_dir(sheet_out)?;
        let tile_w: u32 = 480;
        let tile_h: u32 = 270;
        let cols: u32 = (picked.len() as u32).clamp(1, 3);
        let rows: u32 = (picked.len() as u32).div_ceil(cols);
        let pad: u32 = 6;
        let canvas_w = cols * tile_w + (cols + 1) * pad;
        let canvas_h = rows * tile_h + (rows + 1) * pad;
        let mut canvas = image::RgbaImage::from_pixel(canvas_w, canvas_h, image::Rgba([16, 16, 16, 255]));

        for (idx, (_, path, _, _, dur_s, _)) in picked.iter().enumerate() {
            let sample_us = ((dur_s * 0.35).max(0.4) * 1_000_000.0) as i64;
            if let Ok(sheet) = make_contact_sheet_with_grid(
                path,
                MediaKind::Video,
                1,
                Some(&[sample_us]),
                DecodeBackend::Auto,
                false,
            ) && let Ok(dyn_img) = image::load_from_memory(&sheet.jpeg)
            {
                let resized = image::imageops::resize(
                    &dyn_img.to_rgba8(),
                    tile_w,
                    tile_h,
                    image::imageops::FilterType::Triangle,
                );
                let col = (idx as u32) % cols;
                let row = (idx as u32) / cols;
                let ox = pad + col * (tile_w + pad);
                let oy = pad + row * (tile_h + pad);
                image::imageops::overlay(&mut canvas, &resized, i64::from(ox), i64::from(oy));
            }
        }
        image::DynamicImage::ImageRgba8(canvas)
            .to_rgb8()
            .save(sheet_out)
            .map_err(|e| format!("failed to write contact sheet '{}': {e}", sheet_out.display()))?;
        sheet_path_str = Some(sheet_out.display().to_string());
    }

    Ok(json!({
        "query": query,
        "provider": prov,
        "orientation": orient,
        "download_dir": effective_download_dir.display().to_string(),
        "count": picked.len(),
        "contact_sheet": sheet_path_str,
        "clips": picked.iter().enumerate().map(|(i, (id, path, w, h, dur, url))| json!({
            "index": i + 1,
            "id": id,
            "path": path.display().to_string(),
            "width": w,
            "height": h,
            "duration_s": (dur * 10.0).round() / 10.0,
            "url": url,
        })).collect::<Vec<_>>(),
    }))
}

/// One-stop AI QC audit command (`colliecut audit <MEDIA> [--count 9] [--grid] [--out audit.jpg]`):
/// probes container/codec metadata, generates a timestamped visual contact sheet, measures audio
/// RMS/peak dBFS (flagging silent or clipped renders), and returns structured JSON.
pub fn run_audit_media(
    media_path: &Path,
    count: usize,
    grid: bool,
    out_path: &Path,
) -> Result<Value, String> {
    if !media_path.is_file() {
        return Err(format!("media file not found: '{}'", media_path.display()));
    }
    let info = media_engine::probe_media(media_path)
        .map_err(|e| format!("failed to probe '{}': {e}", media_path.display()))?;
    let duration_s = (info.duration_us as f64) / 1_000_000.0;
    let fps = if info.fps.den > 0 {
        f64::from(info.fps.num) / f64::from(info.fps.den)
    } else {
        0.0
    };

    let mut warnings: Vec<String> = Vec::new();
    let _ = run_contact_sheet(media_path, count.clamp(1, 12), grid, out_path)?;
    let sheet_path = out_path.is_file().then(|| out_path.display().to_string());

    let (audio_peak_dbfs, audio_rms_dbfs) = if info.has_audio {
        match audio_engine::decode_audio_48k_stereo(media_path) {
            Ok(pcm) if !pcm.is_empty() => {
                let mut peak: f64 = 0.0;
                let mut sum_sq: f64 = 0.0;
                for &s in &pcm {
                    let a = f64::from(s).abs();
                    if a > peak {
                        peak = a;
                    }
                    sum_sq += a * a;
                }
                let rms = (sum_sq / (pcm.len() as f64)).sqrt();
                let peak_db = if peak > 1e-6 {
                    (20.0 * peak.log10() * 10.0).round() / 10.0
                } else {
                    -96.0
                };
                let rms_db = if rms > 1e-6 {
                    (20.0 * rms.log10() * 10.0).round() / 10.0
                } else {
                    -96.0
                };
                if rms_db <= -55.0 {
                    warnings.push("audio track appears silent or near-silent (<= -55 dBFS RMS)".to_string());
                }
                if peak_db >= -0.2 {
                    warnings.push("audio peak approaches 0 dBFS clipping (>= -0.2 dBFS)".to_string());
                }
                (Some(peak_db), Some(rms_db))
            }
            Ok(_) => {
                warnings.push("audio stream decoded zero samples".to_string());
                (None, None)
            }
            Err(e) => {
                warnings.push(format!("audio audit skipped: {e}"));
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    let file_bytes = std::fs::metadata(media_path).map(|m| m.len()).unwrap_or(0);
    if duration_s <= 0.05 {
        warnings.push("video duration is near zero".to_string());
    }

    Ok(json!({
        "path": media_path.display().to_string(),
        "bytes": file_bytes,
        "width": info.width,
        "height": info.height,
        "fps": (fps * 100.0).round() / 100.0,
        "duration_s": (duration_s * 100.0).round() / 100.0,
        "has_audio": info.has_audio,
        "audio_peak_dbfs": audio_peak_dbfs,
        "audio_rms_dbfs": audio_rms_dbfs,
        "contact_sheet": sheet_path,
        "warnings": warnings,
        "ok": warnings.is_empty(),
    }))
}

/// Runs `colliecut templates [--project-dir <DIR>]` and returns a structured JSON list of all
/// built-in and discovered external SVG templates.
pub fn run_list_templates(project_dir: Option<&Path>) -> Value {
    let templates = media_engine::svg_templates::list_templates(project_dir);
    let default_dir = media_engine::svg_templates::default_templates_dir();
    json!({
        "count": templates.len(),
        "default_templates_dir": default_dir.to_string_lossy(),
        "templates": templates,
    })
}

fn parse_template_params_arg(raw: Option<&str>) -> Result<BTreeMap<String, Value>, String> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(BTreeMap::new());
    };
    let json_text = if Path::new(text).is_file() {
        std::fs::read_to_string(text)
            .map_err(|e| format!("failed to read --params file '{text}': {e}"))?
    } else {
        text.to_string()
    };
    let parsed: Value =
        serde_json::from_str(&json_text).map_err(|e| format!("invalid --params JSON: {e}"))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| "--params must be a JSON object (e.g. '{\"title\":\"Hello\"}')".to_string())?;
    Ok(obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Runs `colliecut render-template <TEMPLATE_ID> [--preset P] [--params JSON_OR_FILE] [--width W] [--height H] --out <FILE> [--project-dir DIR]`.
pub fn run_render_template(
    template: &str,
    preset: Option<&str>,
    params_raw: Option<&str>,
    width: Option<u32>,
    height: Option<u32>,
    out_path: &Path,
    project_dir: Option<&Path>,
) -> Result<Value, String> {
    let template_id = template.trim();
    if template_id.is_empty() {
        return Err("template ID cannot be empty".to_string());
    }
    let preset_norm = preset.map(str::trim).filter(|s| !s.is_empty());
    let params = parse_template_params_arg(params_raw)?;
    let (rendered_w, rendered_h, warnings) = media_engine::svg_templates::render_template_to_file(
        template_id,
        preset_norm,
        &params,
        width,
        height,
        out_path,
        project_dir,
    )
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "template": template_id,
        "preset": preset_norm,
        "out": out_path.to_string_lossy(),
        "width": rendered_w,
        "height": rendered_h,
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_returns_structured_json_with_plugins() {
        let doc = run_doctor();
        assert_eq!(doc["name"], "CollieCut");
        assert!(doc["plugin_count"].as_u64().unwrap() >= 8);
        assert!(doc["recommended_tts_plugin"].as_str().is_some());
    }

    #[test]
    fn install_skills_copies_bundled_skills_into_custom_dir() {
        let tmp = std::env::temp_dir().join(format!(
            "colliecut_install_skills_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let res = run_install_skills(Some(&tmp)).expect("install skills into temp dir");
        let installed = res["installed_skills"].as_array().unwrap();
        assert!(
            installed
                .iter()
                .any(|v| v.as_str() == Some("colliecut-video-editor")),
            "expected colliecut-video-editor in {installed:?}"
        );
        assert!(tmp.join("colliecut-video-editor").join("SKILL.md").is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn upsert_json_and_codex_mcp_configs_are_non_destructive() {
        let tmp = std::env::temp_dir().join(format!(
            "colliecut_install_mcp_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let json_cfg = tmp.join("mcp.json");
        std::fs::write(
            &json_cfg,
            r#"{"theme":"dark","mcpServers":{"other":{"command":"echo"}}}"#,
        )
        .unwrap();
        upsert_json_mcp_server(&json_cfg, "/usr/local/bin/colliecut").unwrap();
        let parsed: Value =
            serde_json::from_str(&std::fs::read_to_string(&json_cfg).unwrap()).unwrap();
        assert_eq!(parsed["theme"], "dark");
        assert_eq!(parsed["mcpServers"]["other"]["command"], "echo");
        assert_eq!(
            parsed["mcpServers"]["colliecut"]["command"],
            "/usr/local/bin/colliecut"
        );

        let toml_cfg = tmp.join("config.toml");
        std::fs::write(&toml_cfg, "model = \"gpt-5\"\n").unwrap();
        upsert_codex_toml_mcp_server(&toml_cfg, "/usr/local/bin/colliecut").unwrap();
        upsert_codex_toml_mcp_server(&toml_cfg, "/opt/colliecut").unwrap();
        let toml_txt = std::fs::read_to_string(&toml_cfg).unwrap();
        assert!(toml_txt.contains("model = \"gpt-5\""));
        assert!(toml_txt.contains("command = \"/opt/colliecut\""));
        assert_eq!(toml_txt.matches("[mcp_servers.colliecut]").count(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn setup_publish_syncs_bundled_plugin_into_target_dir() {
        let base = std::env::temp_dir().join(format!(
            "colliecut_setup_publish_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let fixture_src = base.join("bundled_plugins");
        let tmp_target = base.join("target_plugins");
        std::fs::create_dir_all(fixture_src.join("scripts")).unwrap();
        std::fs::create_dir_all(fixture_src.join("chrome_draft_publisher_ext")).unwrap();

        std::fs::write(
            fixture_src.join("chrome_draft_publisher.json"),
            r#"{"id":"chrome_draft_publisher","name":"Chrome Draft Publisher","category":"publish"}"#,
        )
        .unwrap();
        std::fs::write(
            fixture_src.join("scripts").join("chrome_publish_bridge.py"),
            "print('bridge')\n",
        )
        .unwrap();
        std::fs::write(
            fixture_src
                .join("chrome_draft_publisher_ext")
                .join("manifest.json"),
            r#"{"manifest_version":3,"name":"CollieCut Draft Publisher","version":"1.0.0"}"#,
        )
        .unwrap();

        let report = run_setup_publish_from(&fixture_src, Some(&tmp_target))
            .expect("setup publish should sync fixture bundle");

        assert!(tmp_target.join("chrome_draft_publisher.json").is_file());
        assert!(
            tmp_target
                .join("scripts")
                .join("chrome_publish_bridge.py")
                .is_file()
        );
        assert!(
            tmp_target
                .join("chrome_draft_publisher_ext")
                .join("manifest.json")
                .is_file()
        );
        assert_eq!(report["plugin_id"], "chrome_draft_publisher");
        assert_eq!(
            report["extension_dir"].as_str(),
            Some(
                tmp_target
                    .join("chrome_draft_publisher_ext")
                    .to_string_lossy()
                    .as_ref()
            )
        );
        assert_eq!(report["files_copied"], 3);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cli_parses_publish_kit_publish_and_setup_publish() {
        let parsed_kit = Cli::try_parse_from([
            "colliecut",
            "publish-kit",
            "./proj",
            "--video",
            "out.mp4",
            "--overwrite",
            "--cover-at",
            "2.5",
            "--cover-anchor",
            "top",
            "--platforms",
            "douyin,bilibili",
            "--out-dir",
            "./custom_publish",
        ])
        .expect("parse publish-kit");
        match parsed_kit.command {
            Some(CliCommand::PublishKit {
                input,
                video,
                out_dir,
                platforms,
                overwrite,
                cover_at,
                cover_anchor,
            }) => {
                assert_eq!(input, PathBuf::from("./proj"));
                assert_eq!(video, Some(PathBuf::from("out.mp4")));
                assert_eq!(out_dir, Some(PathBuf::from("./custom_publish")));
                assert_eq!(platforms.as_deref(), Some("douyin,bilibili"));
                assert!(overwrite);
                assert_eq!(cover_at, Some(2.5));
                assert_eq!(cover_anchor, "top");
            }
            other => panic!("expected PublishKit, got {other:?}"),
        }

        let parsed_pub = Cli::try_parse_from([
            "colliecut",
            "publish",
            "./publish/publish.json",
            "--plugin",
            "chrome_draft_publisher",
            "--platforms",
            "douyin,xiaohongshu",
            "--chrome-profile",
            "Profile 1",
            "--skip-check",
        ])
        .expect("parse publish");
        match parsed_pub.command {
            Some(CliCommand::Publish {
                publish_json,
                plugin,
                platforms,
                chrome_profile,
                skip_check,
            }) => {
                assert_eq!(publish_json, PathBuf::from("./publish/publish.json"));
                assert_eq!(plugin.as_deref(), Some("chrome_draft_publisher"));
                assert_eq!(platforms.as_deref(), Some("douyin,xiaohongshu"));
                assert_eq!(chrome_profile.as_deref(), Some("Profile 1"));
                assert!(skip_check);
            }
            other => panic!("expected Publish, got {other:?}"),
        }

        let parsed_setup =
            Cli::try_parse_from(["colliecut", "--setup-publish"]).expect("parse --setup-publish");
        assert!(parsed_setup.setup_publish);
        assert!(parsed_setup.command.is_none());
    }

    #[test]
    fn publish_kit_cli_validates_platforms_cover_at_and_anchor() {
        let dummy = Path::new("/tmp/nonexistent_colliecut_proj");
        let err_anchor = run_publish_kit(dummy, None, None, None, false, None, "diagonal")
            .expect_err("invalid anchor should fail");
        assert!(err_anchor.contains("invalid --cover-anchor"));

        let err_neg = run_publish_kit(dummy, None, None, None, false, Some(-1.0), "smart")
            .expect_err("negative cover_at should fail");
        assert!(err_neg.contains("--cover-at"));

        let err_nan = run_publish_kit(dummy, None, None, None, false, Some(f64::NAN), "smart")
            .expect_err("NaN cover_at should fail");
        assert!(err_nan.contains("--cover-at"));

        let err_inf = run_publish_kit(dummy, None, None, None, false, Some(f64::INFINITY), "smart")
            .expect_err("infinite cover_at should fail");
        assert!(err_inf.contains("--cover-at"));

        let err_plat = run_publish_kit(dummy, None, None, Some("douyin,tiktok"), false, None, "smart")
            .expect_err("unknown platform should fail");
        assert!(err_plat.contains("unknown platform 'tiktok'"));

        let err_pub_typo = run_publish(dummy, None, Some("duoyin"), None, false)
            .expect_err("unknown platform in `colliecut publish` should fail");
        assert!(err_pub_typo.contains("unknown platform 'duoyin'"));
    }

    #[test]
    fn ensure_exported_video_manifest_refreshes_reexported_v2_while_preserving_copy() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_reexport_refresh_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let make_mp4 = |path: &Path, color: &str| {
            let status = std::process::Command::new("ffmpeg")
                .args([
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=c={color}:s=360x640:r=15:d=0.6"),
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(path)
                .status()
                .expect("spawn ffmpeg");
            assert!(status.success(), "ffmpeg failed for {}", path.display());
        };

        let v1_path = dir.join("v1.mp4");
        make_mp4(&v1_path, "#204080");

        // Initial publish kit with only douyin + xiaohongshu selected
        let initial = prepare_publish_kit(&PreparePublishKitOptions {
            input_path: v1_path.clone(),
            video_path: Some(v1_path.clone()),
            out_dir: Some(dir.join("publish")),
            platforms: vec![PublishPlatform::Douyin, PublishPlatform::Xiaohongshu],
            overwrite: true,
            cover_at_sec: Some(0.1),
            cover_crop_anchor: CoverCropAnchor::Smart,
        })
        .expect("initial prepare_publish_kit");

        // Simulate user editing authored copy & disabling xiaohongshu
        let mut authored: PublishManifest =
            serde_json::from_str(&std::fs::read_to_string(&initial.manifest_path).unwrap())
                .unwrap();
        authored.platforms.get_mut("douyin").unwrap().title = "手工精修抖音标题".to_string();
        authored.platforms.get_mut("douyin").unwrap().description = "保留的原创文案".to_string();
        authored.platforms.get_mut("xiaohongshu").unwrap().enabled = false;
        std::fs::write(
            &initial.manifest_path,
            serde_json::to_string_pretty(&authored).unwrap(),
        )
        .unwrap();

        // Re-export v2.mp4 into the same folder, with a nonexistent project_path
        let v2_path = dir.join("v2.mp4");
        make_mp4(&v2_path, "#803020");
        let missing_project = dir.join("deleted_project.ccut.json");

        let refreshed_path = ensure_exported_video_manifest(&v2_path, Some(&missing_project))
            .expect("ensure_exported_video_manifest should refresh for v2.mp4");
        assert_eq!(refreshed_path, initial.manifest_path);

        let refreshed: PublishManifest =
            serde_json::from_str(&std::fs::read_to_string(&refreshed_path).unwrap()).unwrap();
        let canon_v2 = std::fs::canonicalize(&v2_path).unwrap();
        assert_eq!(PathBuf::from(&refreshed.video.path), canon_v2);
        assert_eq!(
            refreshed.video.size_bytes,
            std::fs::metadata(&v2_path).unwrap().len()
        );
        assert_eq!(refreshed.platforms["douyin"].title, "手工精修抖音标题");
        assert_eq!(refreshed.platforms["douyin"].description, "保留的原创文案");
        assert!(!refreshed.platforms["xiaohongshu"].enabled);
        assert_eq!(
            refreshed.platforms.len(),
            2,
            "existing platform selection must be preserved without re-adding unselected platforms"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_parses_templates_and_render_template_subcommands() {
        let parsed_list = Cli::try_parse_from(["colliecut", "templates"])
            .expect("parse templates subcommand");
        match parsed_list.command {
            Some(CliCommand::Templates { project_dir }) => {
                assert!(project_dir.is_none());
            }
            other => panic!("expected Templates, got {other:?}"),
        }

        let parsed_list_dir =
            Cli::try_parse_from(["colliecut", "templates", "--project-dir", "/tmp/my_proj"])
                .expect("parse templates --project-dir");
        match parsed_list_dir.command {
            Some(CliCommand::Templates { project_dir }) => {
                assert_eq!(project_dir, Some(PathBuf::from("/tmp/my_proj")));
            }
            other => panic!("expected Templates with project_dir, got {other:?}"),
        }

        let parsed_render = Cli::try_parse_from([
            "colliecut",
            "render-template",
            "cinema_frame",
            "--preset",
            "cream",
            "--params",
            "{\"title\":\"测试\"}",
            "--out",
            "/tmp/out.png",
        ])
        .expect("parse render-template subcommand");
        match parsed_render.command {
            Some(CliCommand::RenderTemplate {
                template,
                preset,
                params,
                width,
                height,
                out,
                project_dir,
            }) => {
                assert_eq!(template, "cinema_frame");
                assert_eq!(preset.as_deref(), Some("cream"));
                assert_eq!(params.as_deref(), Some("{\"title\":\"测试\"}"));
                assert!(width.is_none());
                assert!(height.is_none());
                assert_eq!(out, PathBuf::from("/tmp/out.png"));
                assert!(project_dir.is_none());
            }
            other => panic!("expected RenderTemplate, got {other:?}"),
        }
    }

    #[test]
    fn run_render_template_writes_valid_png_and_svg() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_render_template_cli_test_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let listed = run_list_templates(Some(&dir));
        let templates = listed["templates"].as_array().expect("templates array");
        assert!(templates.iter().any(|t| t["id"] == "cinema_frame"));
        assert!(templates.iter().any(|t| t["id"] == "story_card"));

        let svg_out = dir.join("frame.svg");
        let svg_rep = run_render_template(
            "cinema_frame",
            Some("cream"),
            Some(r#"{"title":"夏夜","seal_text":"测试印章"}"#),
            Some(1080),
            Some(1920),
            &svg_out,
            Some(&dir),
        )
        .expect("render-template .svg should succeed");
        assert_eq!(svg_rep["template"], "cinema_frame");
        assert_eq!(svg_rep["preset"], "cream");
        assert_eq!(svg_rep["width"], 1080);
        assert_eq!(svg_rep["height"], 1920);
        assert_eq!(svg_rep["out"], svg_out.to_string_lossy().as_ref());
        assert!(svg_rep["warnings"].is_array());
        let svg_text = std::fs::read_to_string(&svg_out).expect("read rendered svg");
        assert!(svg_text.contains("夏夜"));

        let params_file = dir.join("story_params.json");
        std::fs::write(
            &params_file,
            r#"{"eyebrow":"序章","lines":["第一行诗","第二行诗"]}"#,
        )
        .unwrap();
        let png_out = dir.join("prologue.png");
        let png_rep = run_render_template(
            "story_card",
            Some("paper_prologue"),
            Some(&params_file.to_string_lossy()),
            Some(540),
            Some(960),
            &png_out,
            Some(&dir),
        )
        .expect("render-template .png from JSON file should succeed");
        assert_eq!(png_rep["template"], "story_card");
        assert_eq!(png_rep["preset"], "paper_prologue");
        assert_eq!(png_rep["width"], 540);
        assert_eq!(png_rep["height"], 960);
        let png_img = image::open(&png_out).expect("open rendered png");
        assert_eq!(png_img.width(), 540);
        assert_eq!(png_img.height(), 960);

        let err_non_obj = run_render_template(
            "cinema_frame",
            Some("cream"),
            Some("[1, 2, 3]"),
            None,
            None,
            &dir.join("bad.svg"),
            None,
        )
        .expect_err("non-object --params must fail");
        assert!(err_non_obj.contains("JSON object"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_patch_clip_updates_svg_template_into_project_cards_dir() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_patch_template_cli_test_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let mut project = Project::new("Template Patch CLI");
        project.width = 1080;
        project.height = 1920;
        let v1 = project.video_tracks[0].id.clone();
        let mut binding = project_model::SvgTemplateBinding {
            template: "cinema_frame".to_string(),
            preset: Some("cream".to_string()),
            width: 1080,
            height: 1920,
            params: std::collections::BTreeMap::from([(
                "title".to_string(),
                json!("旧标题"),
            )]),
        };
        let (init_svg, _) = media_engine::svg_templates::materialize_template_svg(
            &binding,
            &dir.join("cards"),
            Some(&dir),
        )
        .expect("materialize initial svg");
        let aid = mcp_server::register_or_reuse_svg_template_asset(&mut project, &init_svg, 1080, 1920);
        let mut clip = project_model::Clip::new(
            v1,
            project_model::ClipKind::Image,
            Some(aid),
            0,
            5_000_000,
        );
        clip.svg_template = Some(binding.clone());
        let cid = clip.id.clone();
        project.clips.push(clip);

        let proj_path = dir.join("demo.ccut.json");
        save_project(&project, &proj_path).expect("save project");

        let patch_json = json!({
            "clip_id": cid.as_str(),
            "template_preset": "dark",
            "template_params": { "title": "新标题" }
        })
        .to_string();
        let (_report, saved_path, _seek_us) =
            run_patch_clip(&proj_path, &patch_json, None).expect("run_patch_clip");
        assert_eq!(saved_path, proj_path);

        let reloaded = load_project(&proj_path).expect("reload project").project;
        let updated_clip = reloaded.clip(&cid).expect("updated clip");
        binding.preset = Some("dark".to_string());
        binding
            .params
            .insert("title".to_string(), json!("新标题"));
        assert_eq!(updated_clip.svg_template.as_ref(), Some(&binding));
        let asset = reloaded
            .asset(updated_clip.asset_id.as_ref().unwrap())
            .expect("updated asset");
        let asset_path = PathBuf::from(&asset.path);
        assert!(asset_path.starts_with(dir.join("cards")));
        assert!(asset_path.is_file());
        assert!(std::fs::read_to_string(&asset_path).unwrap().contains("新标题"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_patch_clip_resolves_source_templates_dir_and_target_cards_dir_and_cwd_fallback() {
        assert_eq!(resolve_parent_dir(Path::new("demo.ccut.json")), PathBuf::from("."));
        assert_eq!(resolve_parent_dir(Path::new("/a/b/demo.ccut.json")), PathBuf::from("/a/b"));

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "colliecut_patch_crossdir_test_{}_{}",
            std::process::id(),
            nanos
        ));
        let src_dir = base.join("source_proj");
        let out_dir = base.join("export_copy");
        std::fs::create_dir_all(src_dir.join("templates")).unwrap();
        std::fs::create_dir_all(&out_dir).unwrap();

        std::fs::write(
            src_dir.join("templates").join("custom_tag.json"),
            r#"{
                "id": "custom_tag",
                "name": "Custom Tag",
                "kind": "overlay",
                "default_width": 1080,
                "default_height": 1920,
                "params": [
                    { "name": "label", "type": "string", "label": "Label", "default": "INIT" }
                ]
            }"#,
        )
        .unwrap();
        std::fs::write(
            src_dir.join("templates").join("custom_tag.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="1920" viewBox="0 0 1080 1920"><text x="540" y="200">{{label}}</text></svg>"#,
        )
        .unwrap();

        let mut project = Project::new("Cross Dir Patch");
        project.width = 1080;
        project.height = 1920;
        let v1 = project.video_tracks[0].id.clone();
        let binding = project_model::SvgTemplateBinding {
            template: "custom_tag".to_string(),
            preset: None,
            width: 1080,
            height: 1920,
            params: BTreeMap::from([("label".to_string(), json!("BEFORE"))]),
        };
        let (init_svg, _) = media_engine::svg_templates::materialize_template_svg(
            &binding,
            &src_dir.join("cards"),
            Some(&src_dir),
        )
        .expect("materialize initial custom template");
        let aid = mcp_server::register_or_reuse_svg_template_asset(&mut project, &init_svg, 1080, 1920);
        let mut clip = project_model::Clip::new(
            v1,
            project_model::ClipKind::Image,
            Some(aid),
            0,
            5_000_000,
        );
        clip.svg_template = Some(binding);
        let cid = clip.id.clone();
        project.clips.push(clip);

        let src_proj = src_dir.join("proj.ccut.json");
        let out_proj = out_dir.join("proj_out.ccut.json");
        save_project(&project, &src_proj).expect("save src project");

        let patch_json = json!({
            "clip_id": cid.as_str(),
            "template_params": { "label": "AFTER_CROSS_DIR" }
        })
        .to_string();
        let (_report, saved_path, _seek_us) =
            run_patch_clip(&src_proj, &patch_json, Some(&out_proj))
                .expect("run_patch_clip across dirs should discover source template");
        assert_eq!(saved_path, out_proj);

        let reloaded = load_project(&out_proj).expect("reload out project").project;
        let asset = reloaded
            .asset(reloaded.clip(&cid).unwrap().asset_id.as_ref().unwrap())
            .expect("updated asset");
        let asset_path = PathBuf::from(&asset.path);
        assert!(
            asset_path.starts_with(out_dir.join("cards")),
            "expected updated svg in target cards_dir, got {}",
            asset_path.display()
        );
        assert!(
            std::fs::read_to_string(&asset_path)
                .unwrap()
                .contains("AFTER_CROSS_DIR")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    struct LibraryEnvGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_db: Option<std::ffi::OsString>,
        prev_dir: Option<std::ffi::OsString>,
    }

    impl LibraryEnvGuard {
        fn set(db_path: Option<&Path>, lib_dir: Option<&Path>) -> Self {
            let lock = crate::LIB_ENV_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
            let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);
            unsafe {
                match db_path {
                    Some(p) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, p),
                    None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
                }
                match lib_dir {
                    Some(p) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, p),
                    None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
                }
            }
            Self {
                _lock: lock,
                prev_db,
                prev_dir,
            }
        }
    }

    impl Drop for LibraryEnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev_db {
                    Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                    None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
                }
                match &self.prev_dir {
                    Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                    None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
                }
            }
        }
    }

    #[test]
    fn cli_parses_all_library_subcommands() {
        let cfg = Cli::try_parse_from([
            "colliecut",
            "library",
            "config",
            "--default-dir",
            "/tmp/my_zen_lib",
        ])
        .expect("parse library config --default-dir");
        match cfg.command {
            Some(CliCommand::Library {
                action:
                    LibraryCommand::Config {
                        default_dir,
                        reset_default,
                    },
            }) => {
                assert_eq!(default_dir, Some(PathBuf::from("/tmp/my_zen_lib")));
                assert!(!reset_default);
            }
            other => panic!("expected Library Config, got {other:?}"),
        }

        let cfg_reset = Cli::try_parse_from(["colliecut", "library", "config", "--reset-default"])
            .expect("parse library config --reset-default");
        match cfg_reset.command {
            Some(CliCommand::Library {
                action:
                    LibraryCommand::Config {
                        default_dir,
                        reset_default,
                    },
            }) => {
                assert!(default_dir.is_none());
                assert!(reset_default);
            }
            other => panic!("expected Library Config reset, got {other:?}"),
        }

        let add = Cli::try_parse_from([
            "colliecut",
            "library",
            "add",
            "/tmp/zen_clips",
            "--label",
            "禅意素材",
        ])
        .expect("parse library add");
        match add.command {
            Some(CliCommand::Library {
                action: LibraryCommand::Add { dir, label },
            }) => {
                assert_eq!(dir, Some(PathBuf::from("/tmp/zen_clips")));
                assert_eq!(label.as_deref(), Some("禅意素材"));
            }
            other => panic!("expected Library Add, got {other:?}"),
        }

        let remove = Cli::try_parse_from(["colliecut", "library", "remove", "/tmp/zen_clips"])
            .expect("parse library remove");
        match remove.command {
            Some(CliCommand::Library {
                action: LibraryCommand::Remove { dir },
            }) => {
                assert_eq!(dir, PathBuf::from("/tmp/zen_clips"));
            }
            other => panic!("expected Library Remove, got {other:?}"),
        }

        let roots = Cli::try_parse_from(["colliecut", "library", "roots"])
            .expect("parse library roots");
        assert!(matches!(
            roots.command,
            Some(CliCommand::Library {
                action: LibraryCommand::Roots
            })
        ));

        let scan = Cli::try_parse_from(["colliecut", "library", "scan", "--fast"])
            .expect("parse library scan --fast");
        match scan.command {
            Some(CliCommand::Library {
                action: LibraryCommand::Scan { dir, fast },
            }) => {
                assert!(dir.is_none());
                assert!(fast);
            }
            other => panic!("expected Library Scan, got {other:?}"),
        }

        let search = Cli::try_parse_from([
            "colliecut",
            "library",
            "search",
            "禅意",
            "--orientation",
            "landscape",
            "--has-delogo",
            "--limit",
            "12",
        ])
        .expect("parse library search");
        match search.command {
            Some(CliCommand::Library {
                action:
                    LibraryCommand::Search {
                        query,
                        orientation,
                        kind,
                        tag,
                        min_dur,
                        max_dur,
                        has_delogo,
                        limit,
                    },
            }) => {
                assert_eq!(query.as_deref(), Some("禅意"));
                assert_eq!(orientation.as_deref(), Some("landscape"));
                assert!(kind.is_none());
                assert!(tag.is_none());
                assert!(min_dur.is_none());
                assert!(max_dur.is_none());
                assert!(has_delogo);
                assert_eq!(limit, 12);
            }
            other => panic!("expected Library Search, got {other:?}"),
        }

        let remember = Cli::try_parse_from([
            "colliecut",
            "library",
            "remember",
            "clip.mp4",
            "--tags",
            "禅意,竹林",
            "--range",
            "16.0:24.0:高潮",
            "--delogos",
            r#"[{"x":0.8,"y":0.05,"w":0.15,"h":0.08}]"#,
        ])
        .expect("parse library remember");
        match remember.command {
            Some(CliCommand::Library {
                action:
                    LibraryCommand::Remember {
                        file,
                        tags,
                        replace_tags,
                        clear_tags,
                        notes,
                        delogos,
                        clear_delogos,
                        ranges,
                        replace_ranges,
                        clear_ranges,
                    },
            }) => {
                assert_eq!(file, PathBuf::from("clip.mp4"));
                assert_eq!(tags.as_deref(), Some("禅意,竹林"));
                assert!(!replace_tags);
                assert!(!clear_tags);
                assert!(notes.is_none());
                assert!(delogos.is_some());
                assert!(!clear_delogos);
                assert_eq!(ranges, vec!["16.0:24.0:高潮".to_string()]);
                assert!(!replace_ranges);
                assert!(!clear_ranges);
            }
            other => panic!("expected Library Remember, got {other:?}"),
        }
    }

    #[test]
    fn parse_cli_library_range_and_delogos_validates_inputs() {
        let r1 = parse_cli_library_range("16.0:24.0:高潮").expect("valid range with label");
        assert!((r1.start - 16.0).abs() < 1e-9);
        assert!((r1.end - 24.0).abs() < 1e-9);
        assert_eq!(r1.label, "高潮");

        let r2 = parse_cli_library_range("16.0:24.0").expect("valid range without label");
        assert!((r2.start - 16.0).abs() < 1e-9);
        assert!((r2.end - 24.0).abs() < 1e-9);
        assert_eq!(r2.label, "");

        assert!(parse_cli_library_range("24.0:16.0:bad").is_err());
        assert!(parse_cli_library_range("16.0:16.0").is_err());
        assert!(parse_cli_library_range("-1.0:5.0").is_err());
        assert!(parse_cli_library_range("16.0").is_err());

        let delogos = parse_cli_library_delogos(
            r#"[{"x":0.78,"y":0.04,"w":0.18,"h":0.08,"mode":"soft_blur"}]"#,
        )
        .expect("valid delogos JSON");
        assert_eq!(delogos.len(), 1);
        assert_eq!(delogos[0].mode, project_model::DelogoMode::SoftBlur);
        assert!(delogos[0].is_full_clip_window());

        let subtitled = parse_cli_library_delogos(
            r#"[{"x":0.08,"y":0.78,"w":0.84,"h":0.16,"target":"subtitle","start_s":1.0,"end_s":2.0}]"#,
        )
        .expect("subtitle window");
        assert_eq!(subtitled[0].target, project_model::DelogoTarget::Subtitle);
        assert!(subtitled[0].active_at_local_us(1_000_000));
        assert!(!subtitled[0].active_at_local_us(2_000_000));

        assert!(parse_cli_library_delogos("not json").is_err());
        assert!(parse_cli_library_delogos(r#"{"x":0.1}"#).is_err());
        assert!(parse_cli_library_delogos(r#"[{"x":0.1,"y":0.1,"w":0.0,"h":0.1}]"#).is_err());
        assert!(parse_cli_library_delogos(r#"[{"x":-0.1,"y":0.1,"w":0.1,"h":0.1}]"#).is_err());
    }

    #[test]
    fn run_library_cli_end_to_end_with_temp_db() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "colliecut_library_cli_e2e_{}_{}",
            std::process::id(),
            nanos
        ));
        let db_path = base.join("asset_library.sqlite");
        let default_dir = base.join("lib_default");
        let custom_dir = base.join("lib_custom");
        std::fs::create_dir_all(&default_dir).unwrap();
        std::fs::create_dir_all(&custom_dir).unwrap();

        let _env = LibraryEnvGuard::set(Some(&db_path), Some(&default_dir));

        let clip_path = custom_dir.join("01_zen_bamboo.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=#224433:s=320x180:r=15:d=1.0",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip_path)
            .status()
            .expect("spawn ffmpeg");
        assert!(status.success(), "ffmpeg failed");

        // 1. config --default-dir (with env unset so custom dir becomes effective)
        drop(_env);
        let _env_no_dir = LibraryEnvGuard::set(Some(&db_path), None);
        let cfg_rep = run_library_command(&LibraryCommand::Config {
            default_dir: Some(custom_dir.clone()),
            reset_default: false,
        })
        .expect("library config --default-dir");
        assert_eq!(cfg_rep["source"], "custom");
        assert_eq!(
            PathBuf::from(cfg_rep["default_dir"].as_str().unwrap()),
            mcp_server::normalize_library_path(&custom_dir)
        );

        // 2. scan --fast (scans registered custom_dir root)
        let scan_rep = run_library_command(&LibraryCommand::Scan {
            dir: None,
            fast: true,
        })
        .expect("library scan --fast");
        assert_eq!(scan_rep["roots_scanned"], 1);
        assert_eq!(scan_rep["scanned_files"], 1);
        assert_eq!(scan_rep["indexed_new_or_updated"], 1);

        // 3. remember tags + delogos + range + notes
        let rem_rep = run_library_command(&LibraryCommand::Remember {
            file: clip_path.clone(),
            tags: Some("禅意,竹林".to_string()),
            replace_tags: false,
            clear_tags: false,
            notes: Some("幽静竹林慢镜".to_string()),
            delogos: Some(r#"[{"x":0.8,"y":0.05,"w":0.15,"h":0.08}]"#.to_string()),
            clear_delogos: false,
            ranges: vec!["0.2:0.8:高潮".to_string()],
            replace_ranges: false,
            clear_ranges: false,
        })
        .expect("library remember");
        assert_eq!(rem_rep["mood_tags"], json!(["禅意", "竹林"]));
        assert_eq!(rem_rep["delogos"].as_array().unwrap().len(), 1);
        assert_eq!(rem_rep["ranges"].as_array().unwrap().len(), 1);

        // 4. search by CJK tag + orientation + has_delogo
        let search_rep = run_library_command(&LibraryCommand::Search {
            query: Some("禅意".to_string()),
            orientation: Some("landscape".to_string()),
            kind: Some("video".to_string()),
            tag: None,
            min_dur: None,
            max_dur: None,
            has_delogo: true,
            limit: 10,
        })
        .expect("library search");
        assert_eq!(search_rep["count"], 1);
        let item = &search_rep["items"][0];
        assert_eq!(item["name"], "01_zen_bamboo.mp4");
        assert_eq!(item["orientation"], "landscape");
        assert_eq!(item["delogos"].as_array().unwrap().len(), 1);

        // 5. search-media download dir resolution (without creating empty DB) & auto-index helper
        let dl_dir = resolve_default_search_download_dir();
        assert_eq!(dl_dir, mcp_server::normalize_library_path(&custom_dir).join("downloads"));

        let dl_clip = dl_dir.join("downloaded_rain.mp4");
        std::fs::create_dir_all(&dl_dir).unwrap();
        std::fs::copy(&clip_path, &dl_clip).unwrap();
        auto_index_downloaded_files(std::slice::from_ref(&dl_clip));
        let dl_search = run_library_command(&LibraryCommand::Search {
            query: Some("downloaded_rain".to_string()),
            orientation: None,
            kind: None,
            tag: None,
            min_dur: None,
            max_dur: None,
            has_delogo: false,
            limit: 10,
        })
        .expect("library search after download auto-index");
        assert_eq!(dl_search["count"], 1);

        // 6. add, roots, remove, and config --reset-default
        let extra_dir = base.join("extra_root");
        std::fs::create_dir_all(&extra_dir).unwrap();
        let added = run_library_command(&LibraryCommand::Add {
            dir: Some(extra_dir.clone()),
            label: Some("怪诞素材".to_string()),
        })
        .expect("library add");
        assert_eq!(added["label"], "怪诞素材");

        let roots_rep = run_library_command(&LibraryCommand::Roots).expect("library roots");
        assert_eq!(roots_rep["roots"].as_array().unwrap().len(), 2);

        let rem_root = run_library_command(&LibraryCommand::Remove {
            dir: extra_dir.clone(),
        })
        .expect("library remove");
        assert_eq!(rem_root["removed"], true);

        let reset_rep = run_library_command(&LibraryCommand::Config {
            default_dir: None,
            reset_default: true,
        })
        .expect("library config --reset-default");
        assert_eq!(reset_rep["source"], "os_default");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn search_media_download_dir_resolution_avoids_creating_empty_db_and_validates_search_args() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "colliecut_library_cli_nodb_{}_{}",
            std::process::id(),
            nanos
        ));
        let db_path = base.join("missing_db").join("asset_library.sqlite");
        let env_dir = base.join("env_library");

        let _env = LibraryEnvGuard::set(Some(&db_path), Some(&env_dir));

        let dl_dir = resolve_default_search_download_dir();
        assert_eq!(
            dl_dir,
            mcp_server::normalize_library_path(&env_dir).join("downloads")
        );
        assert!(
            !db_path.exists(),
            "resolving default download dir must not create an empty SQLite DB"
        );

        let empty_search = run_library_command(&LibraryCommand::Search {
            query: Some("禅意".to_string()),
            orientation: None,
            kind: None,
            tag: None,
            min_dur: None,
            max_dur: None,
            has_delogo: false,
            limit: 10,
        })
        .expect("search without DB should return 0 items");
        assert_eq!(empty_search["count"], 0);
        assert!(!db_path.exists(), "search on missing DB must not create DB");

        // Validation errors
        assert!(
            run_library_command(&LibraryCommand::Config {
                default_dir: Some(env_dir.clone()),
                reset_default: true,
            })
            .is_err()
        );
        assert!(
            run_library_command(&LibraryCommand::Search {
                query: None,
                orientation: Some("diagonal".to_string()),
                kind: None,
                tag: None,
                min_dur: None,
                max_dur: None,
                has_delogo: false,
                limit: 10,
            })
            .is_err()
        );
        assert!(
            run_library_command(&LibraryCommand::Search {
                query: None,
                orientation: None,
                kind: Some("pdf".to_string()),
                tag: None,
                min_dur: None,
                max_dur: None,
                has_delogo: false,
                limit: 10,
            })
            .is_err()
        );
        assert!(
            run_library_command(&LibraryCommand::Search {
                query: None,
                orientation: None,
                kind: None,
                tag: None,
                min_dur: Some(10.0),
                max_dur: Some(5.0),
                has_delogo: false,
                limit: 10,
            })
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
