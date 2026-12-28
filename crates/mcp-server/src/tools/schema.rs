#[allow(unused_imports)]
use super::*;

/// Canonical schema definition for a single V1 editing tool.
#[derive(Debug, Clone)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub read_only: bool,
}

fn merge_json_objs(mut a: Value, b: Value) -> Value {
    if let (Some(ma), Some(mb)) = (a.as_object_mut(), b.as_object()) {
        for (k, v) in mb {
            ma.insert(k.clone(), v.clone());
        }
    }
    a
}

fn schema_obj(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

/// Returns the single source of truth catalog of all V1 CollieCut tools.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        // ---- Read / Inspect ----
        ToolDefinition {
            name: "get_project",
            title: "Get project",
            description: "Returns the sequence settings (width, height, fps, duration, playhead, in/out), tracks (V1..Vn, A1..An), all clips with timing/grade/transform/transition/audio/text details, and markers.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        ToolDefinition {
            name: "list_media",
            title: "List media",
            description: "Lists all imported media assets in the library with asset_id, name, kind, path, duration_s, width, height, fps, has_audio, and any saved AI visual notes.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        ToolDefinition {
            name: "search_media",
            title: "Search media",
            description: "Searches project media assets by filename and saved visual notes (supports English full-text and Chinese/CJK queries).",
            input_schema: schema_obj(
                json!({
                    "query": { "type": "string", "description": "Search keywords (English or Chinese)." },
                    "limit": { "type": "integer", "description": "Maximum results to return (default 20)." }
                }),
                &["query"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "analyze_media",
            title: "Analyze media",
            description: "Analyzes a video/photo for its top scored moments (sharpness, exposure, color, steadiness) or an audio file for BPM, beats, bar starts, and per-beat energy. Results are disk-cached.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID from list_media." },
                    "moment_length": { "type": "number", "description": "Target moment length in seconds for video clips (default 2.0)." }
                }),
                &["asset_id"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "look_at_media",
            title: "Look at media",
            description: "Returns a JPEG preview of a photo or a timestamped 1-12 frame contact sheet of a video so you can inspect its visual content before editing. Pass grid=true to overlay a 0.1 normalized UV coordinate grid for exact Delogo/title placement.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Video or image asset ID." },
                    "frames": { "type": "integer", "description": "Number of evenly spaced frames for a video (default 6, max 12)." },
                    "times": {
                        "type": "array",
                        "items": { "type": "number" },
                        "description": "Optional explicit timestamps in seconds inside the video (max 12)."
                    },
                    "grid": {
                        "type": "boolean",
                        "description": "Overlay a 0.1-step normalized [0..1] UV coordinate grid with .2/.4/.6/.8 ticks for exact Delogo and title placement (default false)."
                    }
                }),
                &["asset_id"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "note_media",
            title: "Note media",
            description: "Saves concise AI visual notes for an asset in the local SQLite notes store (never modifying project JSON) so future list_media/search_media calls return what is in the clip.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID." },
                    "notes": { "type": "string", "description": "Visual summary with timestamps, subject, setting, light, and best moments." }
                }),
                &["asset_id", "notes"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "get_frame",
            title: "Get frame",
            description: "Renders the composited timeline at a timestamp (default: playhead) at up to 640px on its longer side and returns it as a JPEG image.",
            input_schema: schema_obj(
                json!({
                    "time": { "type": "number", "description": "Timeline time in seconds (defaults to playhead)." }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "list_looks",
            title: "List looks",
            description: "Lists all 8 built-in film looks supported by set_grade.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        // ---- Timeline Mutations ----
        ToolDefinition {
            name: "import_media",
            title: "Import media",
            description: "Imports video, audio, or image files (or directories of media files) into the project library.",
            input_schema: schema_obj(
                json!({
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Absolute paths to media files or folders."
                    },
                    "folder": {
                        "type": "string",
                        "description": "Optional Media Library folder name to assign imported assets into."
                    }
                }),
                &["paths"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_clip",
            title: "Add clip",
            description: "Places a library asset onto the timeline. Video with sound also places a linked audio clip on a free audio track.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID." },
                    "track": { "type": "string", "description": "Track label such as V1, V2, A1, A2 (defaults to first unlocked compatible track)." },
                    "start": { "type": "number", "description": "Timeline start in seconds (defaults to end of target track)." },
                    "source_start": { "type": "number", "description": "Source start offset in seconds (default 0)." },
                    "duration": { "type": "number", "description": "Clip duration in seconds (defaults to remaining asset duration, or 5s for images)." },
                    "inherit_delogo": { "type": "boolean", "description": "Automatically inherit remembered GPU delogo regions from the global asset library for video/image clips (default true)." }
                }),
                &["asset_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_title",
            title: "Add title",
            description: "Adds a text title clip on a video track.",
            input_schema: schema_obj(
                json!({
                    "text": { "type": "string", "description": "Title text content." },
                    "start": { "type": "number", "description": "Start time in seconds (default 0)." },
                    "duration": { "type": "number", "description": "Duration in seconds (default 3)." },
                    "track": { "type": "string", "description": "Video track label like V2 (defaults to a free video track)." },
                    "size": { "type": "number", "description": "Font size relative to 1080p frame (default 110)." },
                    "bold": { "type": "boolean", "description": "Bold weight (default true)." },
                    "orientation": {
                        "type": "string",
                        "enum": ["horizontal", "vertical"],
                        "description": "Text reading direction: horizontal lines (default) or vertical top-to-bottom columns."
                    },
                    "x": { "type": "number", "description": "Normalized horizontal center 0..1 (default 0.5)." },
                    "y": { "type": "number", "description": "Normalized vertical center 0..1 (default 0.5)." }
                }),
                &["text"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_solid",
            title: "Add solid",
            description: "Adds a solid color matte clip onto a video track.",
            input_schema: schema_obj(
                json!({
                    "start": { "type": "number", "description": "Start time in seconds (default 0)." },
                    "duration": { "type": "number", "description": "Duration in seconds (default 3)." },
                    "track": { "type": "string", "description": "Video track label (defaults to a free video track)." },
                    "r": { "type": "number", "description": "Red channel 0..1." },
                    "g": { "type": "number", "description": "Green channel 0..1." },
                    "b": { "type": "number", "description": "Blue channel 0..1." },
                    "a": { "type": "number", "description": "Alpha channel 0..1 (default 1)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "move_clip",
            title: "Move clip",
            description: "Moves a clip (and any linked audio/video partner) to a new start time and optionally another track of the same kind.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "start": { "type": "number", "description": "New timeline start in seconds." },
                    "track": { "type": "string", "description": "Optional destination track label (V1..Vn or A1..An)." }
                }),
                &["clip_id", "start"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "trim_clip",
            title: "Trim clip",
            description: "Trims a clip's start and/or end edge on the timeline (along with any linked clip). Trimming the start edge shifts source_start accordingly.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "start": { "type": "number", "description": "Optional new start edge in seconds." },
                    "end": { "type": "number", "description": "Optional new end edge in seconds." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "split_clip",
            title: "Split clip",
            description: "Splits a clip (and any linked clip) into two pieces at a timeline timestamp.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "at": { "type": "number", "description": "Timeline timestamp in seconds inside the clip." }
                }),
                &["clip_id", "at"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "delete_clips",
            title: "Delete clips",
            description: "Deletes one or more clips (and linked partners). Set ripple=true to close gaps left behind.",
            input_schema: schema_obj(
                json!({
                    "clip_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Clip IDs to delete."
                    },
                    "ripple": { "type": "boolean", "description": "Close gaps on affected tracks (default false)." }
                }),
                &["clip_ids"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "detach_audio",
            title: "Detach audio",
            description: "Unlinks a video clip's linked audio clip (or extracts a standalone audio clip onto a free audio track).",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video (or linked audio) clip ID." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_speed",
            title: "Set clip or group speed",
            description: "Changes playback speed of a clip (video, audio, or image) in [0.25, 4.0] with optional WSOLA pitch preservation (preserve_pitch, default true), or scales an entire multi-clip segment via clip_ids + group_factor while preserving internal sync.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Single clip ID (for single-clip speed)." },
                    "clip_ids": { "type": "array", "items": { "type": "string" }, "description": "Multiple clip IDs for segment group speed." },
                    "speed": { "type": "number", "description": "Absolute playback speed multiplier 0.25..4.0 (1.0 is normal)." },
                    "group_factor": { "type": "number", "description": "Relative group speed multiplier for clip_ids (e.g. 2.0 = twice as fast, 0.5 = half speed)." },
                    "preserve_pitch": { "type": "boolean", "description": "When true (default), constant-speed time-stretching preserves original pitch via pure-Rust WSOLA." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_transform",
            title: "Set transform and zoom motion",
            description: "Adjusts scale, normalized pan (x, y), and optional animated zoom motion (in, in_out, out, or none) on a visual clip, or resets transform to identity.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Visual clip ID." },
                    "scale": { "type": "number", "description": "Uniform scale multiplier 0.1..10.0 (default 1.0)." },
                    "x": { "type": "number", "description": "Normalized horizontal offset -2..2 (default 0.0)." },
                    "y": { "type": "number", "description": "Normalized vertical offset -2..2 (default 0.0)." },
                    "zoom_mode": { "type": "string", "enum": ["in", "in_out", "out", "none"], "description": "Optional animated Ken Burns / push-in zoom mode." },
                    "zoom_smooth": { "type": "boolean", "description": "Use smoothstep easing for zoom motion (default true)." },
                    "reset": { "type": "boolean", "description": "Reset transform & zoom to identity." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_speed_ramp",
            title: "Set clip speed ramp",
            description: "Applies or clears a log-eased source-time speed ramp curve (hero_slowmo, ramp_in, or none) on a video/audio clip and its linked partner.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video or audio clip ID." },
                    "preset": { "type": "string", "enum": ["hero_slowmo", "ramp_in", "none"], "description": "Preset curve or \"none\" to clear." },
                    "start_speed": { "type": "number", "description": "Starting speed multiplier (0.25..8.0)." },
                    "mid_speed": { "type": "number", "description": "Middle hold speed multiplier (0.25..4.0)." },
                    "end_speed": { "type": "number", "description": "Ending speed multiplier (0.25..8.0)." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "reverse_clip",
            title: "Reverse clip playback",
            description: "Toggles reverse playback on a video/audio clip (and any linked A/V partner).",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video or audio clip ID." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "freeze_frame",
            title: "Insert freeze frame",
            description: "Splits a video clip at a timestamp and inserts a frozen-frame hold clip, shifting trailing clips cleanly.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Video clip ID." },
                    "at": { "type": "number", "description": "Timeline timestamp in seconds where the frame should freeze." },
                    "duration": { "type": "number", "description": "Freeze hold duration in seconds (default 2.0)." }
                }),
                &["clip_id", "at"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "normalize_loudness",
            title: "Normalize audio loudness (LUFS)",
            description: "Measures ITU-R BS.1770 integrated loudness (LUFS) on audio clips and normalizes them to target_lufs (default -14.0 LUFS), with optional BGM auto-ducking.",
            input_schema: schema_obj(
                json!({
                    "target_lufs": { "type": "number", "description": "Target integrated loudness in LUFS (default -14.0)." },
                    "duck_bgm_db": { "type": "number", "description": "Optional attenuation in dB (e.g. -14.0) to duck secondary BGM tracks under A1 dialogue." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_grade",
            title: "Set grade",
            description: "Applies a built-in film look and/or exposure (EV), contrast (1.0 = neutral), saturation (1.0 = neutral, 0.0 = B&W) to visual clips.",
            input_schema: schema_obj(
                json!({
                    "clip_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Visual clip IDs to grade."
                    },
                    "look": { "type": "string", "description": "Look name or ID from list_looks, or \"none\"." },
                    "exposure": { "type": "number", "description": "Exposure offset in EV stops (-4..4, 0 = neutral)." },
                    "contrast": { "type": "number", "description": "Contrast multiplier (0..3, 1.0 = neutral)." },
                    "saturation": { "type": "number", "description": "Saturation multiplier (0..3, 1.0 = neutral, 0.0 = mono)." },
                    "reset": { "type": "boolean", "description": "Clear grade back to neutral." }
                }),
                &["clip_ids"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_audio",
            title: "Set audio, cleanup EQ, pitch preservation, and fades",
            description: "Sets a clip's gain in dB (-60..12), fade-in / fade-out durations in seconds, pure-Rust Voice Cleanup & 3-band EQ (audio_enhance), and WSOLA pitch preservation (preserve_pitch). For a video clip with linked audio, audio properties also update the linked audio clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Clip ID." },
                    "gain_db": { "type": "number", "description": "Audio gain in dB (-60..12)." },
                    "fade_in": { "type": "number", "description": "Fade-in duration in seconds." },
                    "fade_out": { "type": "number", "description": "Fade-out duration in seconds." },
                    "audio_enhance": {
                        "description": "Pure-Rust Voice Cleanup (high-pass rumble filter + RMS noise gate) & 3-band EQ. Accepts either a preset name ('off', 'clear_voice', 'warm_podcast', 'background_music') or an object { enabled?, preset?, highpass_hz?, noise_gate_db?, low_db?, mid_db?, high_db? }.",
                        "oneOf": [
                            { "type": "string", "enum": ["off", "clear_voice", "warm_podcast", "background_music"] },
                            {
                                "type": "object",
                                "properties": {
                                    "enabled": { "type": "boolean", "description": "Set false to disable/reset all audio cleanup and EQ stages." },
                                    "preset": { "type": "string", "enum": ["off", "clear_voice", "warm_podcast", "background_music"], "description": "Optional base EQ & voice cleanup preset." },
                                    "highpass_hz": { "type": "number", "description": "High-pass cutoff in Hz (0 = off; active 20..400)." },
                                    "noise_gate_db": { "type": "number", "description": "RMS noise gate threshold in dBFS (-80 = off; active -60..-20)." },
                                    "low_db": { "type": "number", "description": "Low-shelf (120 Hz) EQ gain in dB (-12..12)." },
                                    "mid_db": { "type": "number", "description": "Mid peaking (2500 Hz) EQ gain in dB (-12..12)." },
                                    "high_db": { "type": "number", "description": "High-shelf (8000 Hz) EQ gain in dB (-12..12)." }
                                }
                            }
                        ]
                    },
                    "preserve_pitch": { "type": "boolean", "description": "When true (default), constant-speed time-stretching preserves original pitch via pure-Rust WSOLA." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_transition",
            title: "Set transition",
            description: "Sets or removes an incoming transition at the start of a visual clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Incoming visual clip ID." },
                    "kind": { "type": "string", "enum": ["dissolve", "whip_pan", "zoom_blur", "flash_white", "dip_to_black", "slide_left", "slide_up", "glitch_cut", "light_leak", "circle_reveal", "none"], "description": "Transition type." },
                    "duration": { "type": "number", "description": "Transition duration in seconds (default 0.5)." }
                }),
                &["clip_id", "kind"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_track",
            title: "Add track",
            description: "Appends a new empty video, audio, or text/subtitle track.",
            input_schema: schema_obj(
                json!({
                    "kind": { "type": "string", "enum": ["video", "audio", "text"], "description": "Track kind." }
                }),
                &["kind"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_sequence",
            title: "Set sequence",
            description: "Updates sequence resolution, aspect preset (16:9, 9:16, 1:1, 4:5), and/or frame rate.",
            input_schema: schema_obj(
                json!({
                    "width": { "type": "integer", "description": "Even pixel width (e.g. 1920, 1080, 3840)." },
                    "height": { "type": "integer", "description": "Even pixel height (e.g. 1080, 1920, 2160)." },
                    "fps": { "type": "number", "description": "Frame rate (e.g. 23.976, 24, 25, 29.97, 30, 50, 59.94, 60)." },
                    "aspect": { "type": "string", "enum": ["16:9", "9:16", "1:1", "4:5"], "description": "Standard aspect/resolution preset." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_marker",
            title: "Set marker",
            description: "Adds or removes a named timeline marker.",
            input_schema: schema_obj(
                json!({
                    "action": { "type": "string", "enum": ["add", "remove"], "description": "Add or remove a marker." },
                    "time": { "type": "number", "description": "Marker timestamp in seconds (defaults to playhead for add; removes nearest marker within 0.1s if marker_id omitted)." },
                    "name": { "type": "string", "description": "Marker label for add." },
                    "tint": { "type": "string", "enum": ["white", "yellow", "green", "blue", "purple", "red"], "description": "Marker color tint (default yellow)." },
                    "marker_id": { "type": "string", "description": "Marker ID for remove." }
                }),
                &["action"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_in_out",
            title: "Set In/Out range",
            description: "Sets or clears the timeline In and Out work-area range.",
            input_schema: schema_obj(
                json!({
                    "in": { "type": "number", "description": "In point in seconds." },
                    "out": { "type": "number", "description": "Out point in seconds." },
                    "clear": { "type": "boolean", "description": "Clear both In and Out points." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "history",
            title: "Undo or redo",
            description: "Undoes or redoes the previous edit step on the active timeline (or active draft).",
            input_schema: schema_obj(
                json!({
                    "action": { "type": "string", "enum": ["undo", "redo"], "description": "History action." }
                }),
                &["action"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "auto_edit",
            title: "Auto edit",
            description: "Analyzes the media library and deterministically builds a complete beat-synced rough cut (honoring optional English or Chinese request preferences such as duration, pace, look, aspect ratio, music, title, removing silences/fillers, and enabling captions).",
            input_schema: schema_obj(
                json!({
                    "request": { "type": "string", "description": "Optional natural-language editing instructions in English or Chinese." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "get_transcript",
            title: "Get or transcribe media speech",
            description: "Returns word-level speech transcript, sentences, and speech/silence spans for a media asset. Uses project transcripts, disk cache, sidecar .srt, local whisper-cli/whisperkit-cli, or optional supplied srt_text.",
            input_schema: schema_obj(
                json!({
                    "asset_id": { "type": "string", "description": "Media asset ID." },
                    "language": { "type": "string", "description": "Optional BCP-47/ISO language hint (e.g. \"zh\", \"en\", \"auto\")." },
                    "srt_text": { "type": "string", "description": "Optional raw SRT subtitle text to attach directly as this asset's word-level transcript." },
                    "include_vad": { "type": "boolean", "description": "Also compute pure-Rust PCM voice-activity speech/silence spans when available (default true)." }
                }),
                &["asset_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_captions",
            title: "Configure sequence captions",
            description: "Enables, hides, styles, or disables the transcript-derived sequence caption track, applies per-word typo fixes, or exports .srt / .ass subtitles.",
            input_schema: schema_obj(
                json!({
                    "enabled": { "type": "boolean", "description": "Enable or disable sequence captions." },
                    "hidden": { "type": "boolean", "description": "Hide or show the caption track without clearing settings." },
                    "preset": {
                        "type": "string",
                        "enum": ["default", "cinema_minimal", "viral_pop", "clean_box", "editorial_gold"],
                        "description": "Curated studio caption preset applied before any explicit field overrides."
                    },
                    "orientation": {
                        "type": "string",
                        "enum": ["horizontal", "vertical"],
                        "description": "Caption layout direction: horizontal lines (default) or vertical columns (top-to-bottom, right-to-left)."
                    },
                    "size": { "type": "number", "description": "Caption font size relative to 1080px short edge (28..140, default 64)." },
                    "y": { "type": "number", "description": "Normalized vertical center down the frame (0.08..0.94, default 0.78; used in horizontal mode)." },
                    "x": { "type": "number", "description": "Normalized horizontal center across the frame (0.05..0.95, default 0.88; used in vertical mode)." },
                    "highlight": { "type": "boolean", "description": "Highlight the currently spoken word (default true)." },
                    "text_color": { "type": "string", "description": "Hex color for normal caption text (e.g. \"#FFFFFF\")." },
                    "highlight_color": { "type": "string", "description": "Hex color for the currently spoken word (e.g. \"#FFD640\")." },
                    "outline": { "type": "boolean", "description": "Render dark outline around letters (default true)." },
                    "outline_color": { "type": "string", "description": "Hex color for glyph outline (e.g. \"#000000\")." },
                    "clip_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional list of specific clip IDs to enable captions on." },
                    "fix": {
                        "type": "object",
                        "description": "Optional per-word typo correction or deletion (empty text deletes the word).",
                        "properties": {
                            "asset_id": { "type": "string" },
                            "source_start_s": { "type": "number" },
                            "text": { "type": "string" },
                            "merged": { "type": "boolean" }
                        }
                    },
                    "export_srt_path": { "type": "string", "description": "Optional absolute destination path to write derived .srt subtitles." },
                    "export_ass_path": { "type": "string", "description": "Optional absolute destination path to write styled .ass subtitles." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "cut_silences",
            title: "Cut talking-head silences and fillers",
            description: "Automatically trims dead-air pauses and Chinese/English verbal fillers (um, uh, 嗯, 啊, 呃) from talking clips using transcripts or local PCM VAD, keeping linked video/audio synced and optionally enabling captions.",
            input_schema: schema_obj(
                json!({
                    "remove_silences": { "type": "boolean", "description": "Remove dead-air pauses longer than min_silence_s (default true)." },
                    "remove_fillers": { "type": "boolean", "description": "Remove verbal fillers when transcripts are present (default true)." },
                    "min_silence_s": { "type": "number", "description": "Minimum pause duration in seconds to remove (default 0.45)." },
                    "pad_s": { "type": "number", "description": "Natural breath padding kept around speech in seconds (default 0.08)." },
                    "enable_captions": { "type": "boolean", "description": "Also enable sequence captions after cutting (default false)." },
                    "keep_phrase": { "type": "string", "description": "Optional spoken phrase filter: keep only segments where this phrase is said." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "export_video",
            title: "Export video",
            description: "Renders and exports the timeline to an MP4 (H.264/HEVC) or WAV file.",
            input_schema: schema_obj(
                json!({
                    "output_path": { "type": "string", "description": "Absolute destination file path (.mp4 or .wav)." },
                    "codec": { "type": "string", "enum": ["h264", "hevc", "wav"], "description": "Output codec (default h264)." },
                    "quality": { "type": "string", "enum": ["high", "web"], "description": "Quality tier (default high)." },
                    "use_in_out": { "type": "boolean", "description": "Export only the active In/Out range when set (default false)." }
                }),
                &["output_path"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "export_status",
            title: "Get export status",
            description: "Returns the state, progress (0..1), output path, and error of the active or most recent export job.",
            input_schema: schema_obj(json!({}), &[]),
            read_only: true,
        },
        ToolDefinition {
            name: "download_media",
            title: "Download media from URL",
            description: "Downloads a remote media file (HTTP/HTTPS or file://) into output_dir (or <effective_default_library_dir>/downloads by default), best-effort indexes it into the global asset library, and imports it into the active project.",
            input_schema: schema_obj(
                json!({
                    "url": { "type": "string", "description": "HTTP/HTTPS URL or file:// URI to download." },
                    "filename": { "type": "string", "description": "Optional filename override (e.g. \"bgm.mp3\")." },
                    "folder": { "type": "string", "description": "Optional Media Library folder name to assign the asset into." },
                    "output_dir": { "type": "string", "description": "Optional destination directory for HTTP/HTTPS downloads (defaults to <effective_default_library_dir>/downloads)." }
                }),
                &["url"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_title_style",
            title: "Style a text title clip",
            description: "Updates text content, font, bold weight, size, RGBA/hex color, and normalized x/y position on an existing text clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target text clip ID." },
                    "text": { "type": "string", "description": "Updated title text." },
                    "font_name": { "type": "string", "description": "Font family name." },
                    "bold": { "type": "boolean", "description": "Bold weight toggle." },
                    "size": { "type": "number", "description": "Point size relative to 1080p frame (12..400)." },
                    "color": { "type": "string", "description": "Hex color (#RRGGBB or #RRGGBBAA)." },
                    "x": { "type": "number", "description": "Normalized horizontal center (0..1)." },
                    "y": { "type": "number", "description": "Normalized vertical center (0..1)." },
                    "animation": { "type": "string", "enum": ["none", "fade_up", "pop_bounce", "slide_left", "blur_reveal", "zoom_in"], "description": "Real-time GPU text animation." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "duplicate_clip",
            title: "Duplicate clip(s)",
            description: "Duplicates one or more clips immediately after their bounding span, preserving linked audio pairs.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Single clip ID to duplicate." },
                    "clip_ids": { "type": "array", "items": { "type": "string" }, "description": "Multiple clip IDs to duplicate together." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_track",
            title: "Configure track flags",
            description: "Updates visibility (hidden), mute, solo, lock, or track gain_db on a video or audio track.",
            input_schema: schema_obj(
                json!({
                    "track_id": { "type": "string", "description": "Track UUID (or pass track label like \"V1\" / \"A2\")." },
                    "track": { "type": "string", "description": "Track label such as \"V1\", \"V2\", \"A1\", \"A2\"." },
                    "hidden": { "type": "boolean", "description": "Hide video track." },
                    "muted": { "type": "boolean", "description": "Mute audio track." },
                    "solo": { "type": "boolean", "description": "Solo audio track." },
                    "locked": { "type": "boolean", "description": "Lock track against edits." },
                    "gain_db": { "type": "number", "description": "Track gain in dB (-60..18)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_solid_color",
            title: "Set solid clip color",
            description: "Changes the fill color of an existing solid-color clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target solid clip ID." },
                    "color": { "type": "string", "description": "Hex color (#RRGGBB or #RRGGBBAA)." }
                }),
                &["clip_id", "color"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "playback",
            title: "Control playback transport",
            description: "Controls CollieCut's live player: play, pause, or seek to a timestamp in seconds.",
            input_schema: schema_obj(
                json!({
                    "action": { "type": "string", "enum": ["play", "pause", "seek"], "description": "Transport command." },
                    "time": { "type": "number", "description": "Target timestamp in seconds (required when action is \"seek\")." }
                }),
                &["action"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "save_project",
            title: "Save project file",
            description: "Saves the project to disk as a .colliecut JSON file at the given path (or the currently active project path).",
            input_schema: schema_obj(
                json!({
                    "path": { "type": "string", "description": "Optional target .colliecut file path." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "delete_markers",
            title: "Delete timeline markers",
            description: "Deletes timeline markers by explicit IDs, time range (start_s..end_s), or all markers when all=true.",
            input_schema: schema_obj(
                json!({
                    "marker_ids": { "type": "array", "items": { "type": "string" }, "description": "Specific marker IDs to delete." },
                    "start_s": { "type": "number", "description": "Inclusive range start in seconds." },
                    "end_s": { "type": "number", "description": "Inclusive range end in seconds." },
                    "all": { "type": "boolean", "description": "Delete all markers when true." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_keyframes",
            title: "Set Bezier keyframes",
            description: "Sets or clears multi-point Bezier keyframe curves on a clip for scale, x, y, rotation_deg, opacity, or volume_db.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target clip ID." },
                    "channel": { "type": "string", "enum": ["scale", "x", "y", "rotation_deg", "opacity", "volume_db"], "description": "Animated parameter channel." },
                    "points": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "time_s": { "type": "number" },
                                "value": { "type": "number" },
                                "easing": { "type": "string", "enum": ["linear", "hold", "ease_in", "ease_out", "ease_in_out"] }
                            },
                            "required": ["time_s", "value"]
                        },
                        "description": "Keyframe points in clip-local seconds."
                    },
                    "clear": { "type": "boolean", "description": "Clear the channel (or all channels when channel is omitted)." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_effects",
            title: "Configure WGSL GPU effects, Blend Mode & Delogo",
            description: "Configures creative WGSL GPU effects on a visual clip: blend_mode (normal/multiply/screen/add), rotation_deg, vignette, film_grain, atmosphere FX, corner_radius (rounded PiP), Chroma Key green/blue screen matting, and real-time GPU watermark/logo removal (delogo).",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target visual clip ID." },
                    "blend_mode": { "type": "string", "enum": ["normal", "multiply", "screen", "add"], "description": "Hardware GPU compositing blend mode (normal, multiply, screen, or add)." },
                    "rotation_deg": { "type": "number", "description": "Rotation angle in degrees." },
                    "vignette": { "type": "number", "description": "Vignette strength (0..1)." },
                    "film_grain": { "type": "number", "description": "Film grain strength (0..1)." },
                    "bloom": { "type": "number", "description": "Dreamy highlight bloom / halation glow (0..1)." },
                    "chromatic_aberration": { "type": "number", "description": "Radial lens RGB dispersion (0..1)." },
                    "glitch": { "type": "number", "description": "Digital RGB split + scanline tear glitch (0..1)." },
                    "light_leak": { "type": "number", "description": "Warm animated analog lens light-leak wash (0..1)." },
                    "camera_shake": { "type": "number", "description": "Organic handheld camera micro-shake (0..1)." },
                    "vhs": { "type": "number", "description": "Retro CRT / VHS scanlines (0..1)." },
                    "blur_radius": { "type": "number", "description": "17-tap Gaussian blur strength (0..1)." },
                    "corner_radius": { "type": "number", "description": "Rounded PiP corner radius (0..0.5)." },
                    "chroma_key_enabled": { "type": "boolean", "description": "Enable green/blue screen chroma key." },
                    "chroma_key_color": { "type": "string", "description": "Key color hex (#RRGGBB, default #00B140)." },
                    "chroma_key_tolerance": { "type": "number", "description": "Key tolerance (0.02..0.8)." },
                    "chroma_key_softness": { "type": "number", "description": "Edge softness (0.01..0.4)." },
                    "delogo": {
                        "type": "object",
                        "description": "Real-time GPU watermark/logo removal region in normalized source UV coordinates [0..1].",
                        "properties": {
                            "enabled": { "type": "boolean", "description": "Set false to remove delogo." },
                            "x": { "type": "number", "description": "Left edge in [0..1]." },
                            "y": { "type": "number", "description": "Top edge in [0..1]." },
                            "w": { "type": "number", "description": "Width in (0..1]." },
                            "h": { "type": "number", "description": "Height in (0..1]." },
                            "feather": { "type": "number", "description": "Edge feather in [0.001..0.08] (default 0.012)." },
                            "mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Removal mode (default edge_inpaint)." }
                        }
                    },
                    "delogos": {
                        "type": "array",
                        "maxItems": 4,
                        "description": "Up to 4 simultaneous real-time GPU watermark/logo removal regions in normalized source UV coordinates [0..1]. Pass [] to clear all delogo regions.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x": { "type": "number", "description": "Left edge in [0..1]." },
                                "y": { "type": "number", "description": "Top edge in [0..1]." },
                                "w": { "type": "number", "description": "Width in (0..1]." },
                                "h": { "type": "number", "description": "Height in (0..1]." },
                                "feather": { "type": "number", "description": "Edge feather in [0.001..0.08] (default 0.012)." },
                                "mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Removal mode (default edge_inpaint)." }
                            },
                            "required": ["x", "y", "w", "h"]
                        }
                    },
                    "delogo_enabled": { "type": "boolean", "description": "Shorthand toggle for GPU delogo." },
                    "delogo_x": { "type": "number", "description": "Shorthand delogo left edge [0..1]." },
                    "delogo_y": { "type": "number", "description": "Shorthand delogo top edge [0..1]." },
                    "delogo_w": { "type": "number", "description": "Shorthand delogo width (0..1]." },
                    "delogo_h": { "type": "number", "description": "Shorthand delogo height (0..1]." },
                    "delogo_feather": { "type": "number", "description": "Shorthand delogo feather [0.001..0.08]." },
                    "delogo_mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Shorthand delogo mode." },
                    "clear": { "type": "boolean", "description": "Reset all creative effects on this clip." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "set_lut",
            title: "Configure Log IDT & .cube 3D LUT",
            description: "Sets a camera Log-to-Rec.709 profile (apple_log, sony_slog3, dji_dlog_m) and/or external .cube 3D LUT file with blend intensity on a visual clip.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target visual clip ID." },
                    "log_profile": { "type": "string", "enum": ["none", "apple_log", "sony_slog3", "dji_dlog_m"], "description": "Camera Log input profile." },
                    "custom_lut_path": { "type": "string", "description": "Path to external .cube 3D LUT file (empty to clear)." },
                    "lut_intensity": { "type": "number", "description": "3D LUT blend intensity (0..1)." },
                    "clear": { "type": "boolean", "description": "Clear custom LUT and Log profile." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "export_interchange",
            title: "Export FCPXML or CMX 3600 EDL",
            description: "Exports the active timeline as FCPXML v1.10 or CMX 3600 EDL for seamless handoff into DaVinci Resolve, Final Cut Pro, or Premiere Pro.",
            input_schema: schema_obj(
                json!({
                    "format": { "type": "string", "enum": ["fcpxml", "edl"], "description": "Interchange format (fcpxml or edl)." },
                    "output_path": { "type": "string", "description": "Destination file path (.fcpxml or .edl)." }
                }),
                &["format", "output_path"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "generate_proxies",
            title: "Generate 720p editing proxies",
            description: "Generates cached 720p H.264 editing proxies for high-resolution (>720p) video assets so live multi-track playback stays 60fps while export always uses original masters.",
            input_schema: schema_obj(
                json!({
                    "asset_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional specific asset IDs (default: all >720p video assets)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "visual_critique",
            title: "Visual & Audio Self-Critique Loop",
            description: "Renders sampled GPU frames across the timeline to audit black frames, exposure extremes, timeline gaps, vertical title/caption overflow, and LUFS loudness; optionally auto-fixes detected issues.",
            input_schema: schema_obj(
                json!({
                    "auto_fix": { "type": "boolean", "description": "Automatically repair fixable visual/audio issues (default false)." },
                    "samples": { "type": "integer", "description": "Number of timeline frames to audit (1..16, default 6)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "auto_reframe",
            title: "Smart Subject-Tracking Auto-Reframe",
            description: "Reframes the timeline to 9:16, 16:9, 1:1, or 4:5 by tracking visual subject saliency and generating smooth Bezier X/Y pan keyframes plus safe-zone title & caption sizing.",
            input_schema: schema_obj(
                json!({
                    "aspect": { "type": "string", "enum": ["9:16", "16:9", "1:1", "4:5"], "description": "Target aspect ratio preset." },
                    "track_subject": { "type": "boolean", "description": "Track visual subject saliency into smooth Bezier keyframes (default true)." }
                }),
                &["aspect"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "multi_agent_studio",
            title: "Multi-Agent Studio 5-Role Pipeline",
            description: "Runs CollieCut's 5-specialist Multi-Agent Studio (Director, Colorist, Captionist, Mixer, VisualCritic) with live AgentPresence cursors and before/after Visual Self-Critique scoring.",
            input_schema: schema_obj(
                json!({
                    "brief": { "type": "string", "description": "Creative direction / editing brief (bilingual ZH/EN)." },
                    "aspect": { "type": "string", "enum": ["9:16", "16:9", "1:1", "4:5"], "description": "Optional target aspect ratio for Smart Auto-Reframe." },
                    "auto_fix": { "type": "boolean", "description": "Let VisualCritic automatically repair detected issues (default true)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "generate_tts",
            title: "Generate Text-to-Speech voiceover",
            description: "Synthesizes a 48kHz stereo WAV voiceover from text (using free offline local OS voices or an OpenAI-compatible /v1/audio/speech API), imports it into the timeline, attaches word-timed karaoke captions, and optionally auto-ducks overlapping BGM.",
            input_schema: schema_obj(
                json!({
                    "text": { "type": "string", "description": "Voiceover script text (Chinese, English, or mixed)." },
                    "voice": { "type": "string", "description": "Voice name (e.g. 'auto', 'Tingting', 'Samantha', 'nova'). Defaults to 'auto'." },
                    "speed": { "type": "number", "description": "Speaking rate multiplier in [0.5, 2.0] (default 1.0)." },
                    "provider": { "type": "string", "enum": ["edge_neural", "aliyun_dashscope", "local_neural", "openai_compat", "local_system", "local", "custom_plugin"], "description": "TTS engine plugin ('custom_plugin' for installed SOTA open-source plugins like qwen3_tts_mlx / kokoro_tts_mlx / cosyvoice_local / indextts2_local / fish_speech_local, or built-in 'edge_neural' / 'aliyun_dashscope' / 'local_neural' / 'openai_compat' / 'local_system')." },
                    "plugin_id": { "type": "string", "description": "Plugin ID from list_plugins when provider='custom_plugin' (e.g. 'qwen3_tts_mlx', 'kokoro_tts_mlx', 'cosyvoice_local', 'indextts2_local', 'fish_speech_local')." },
                    "instruct": { "type": "string", "description": "Optional natural-language emotion/style prompt (e.g. '充满活力的商业广告男声，节奏明快') for expressive models like Qwen3-TTS / CosyVoice / IndexTTS2." },
                    "reference_audio": { "type": "string", "description": "Optional path to a 3-10s reference audio clip for zero-shot voice cloning plugins." },
                    "start": { "type": "number", "description": "Timeline insertion time in seconds (defaults to current playhead)." },
                    "track": { "type": "string", "description": "Optional audio track label (e.g. A1, A2)." },
                    "enable_captions": { "type": "boolean", "description": "Enable dynamic karaoke captions from generated voiceover (default true)." },
                    "duck_bgm": { "type": "boolean", "description": "Auto-duck overlapping BGM clips by -9 dB (default true)." },
                    "base_url": { "type": "string", "description": "Optional API base URL for cloud providers." },
                    "api_key": { "type": "string", "description": "Optional Bearer API key (falls back to DASHSCOPE_API_KEY / OPENAI_API_KEY)." },
                    "model": { "type": "string", "description": "Optional TTS model name (e.g. 'cosyvoice-v2', 'tts-1')." }
                }),
                &["text"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "list_plugins",
            title: "List CollieCut plugins",
            description: "Lists all built-in and user-installed plugins (TTS, Delogo, MediaSearch, AudioSeparate, MotionRender, and Publish) along with availability, voices, and the user plugins directory.",
            input_schema: schema_obj(
                json!({
                    "category": { "type": "string", "enum": ["tts", "delogo", "media_search", "audio_separate", "motion_render", "publish"], "description": "Optional plugin category filter." }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "apply_storyboard",
            title: "Compile declarative storyboard.json into timeline",
            description: "Compiles a declarative storyboard JSON (either inline via 'storyboard' or on disk via 'storyboard_path') into a complete multi-track timeline with voiceover-first zero-overlap timing, GPU Delogo, color grading, transitions, titles, BGM ducking, karaoke captions, and -14 LUFS loudness normalization in 1 atomic Undo step.",
            input_schema: schema_obj(
                json!({
                    "storyboard": {
                        "type": "object",
                        "description": "Inline StoryboardSpec JSON object with name, aspect, fps, look, tts, bgm, captions, normalize_lufs, duck_bgm_db, and beats[]."
                    },
                    "storyboard_path": {
                        "type": "string",
                        "description": "Absolute path to a storyboard.json file on disk (relative media paths inside the JSON resolve against this file's directory)."
                    }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "inspect_at",
            title: "Inspect all active layers, captions & markers at an exact timestamp",
            description: "Returns every active video/audio clip, transform, fit_mode, effects, source timestamp, active chapter marker, and active caption covering 'time_s'. Use this before 'patch_clip' when the user asks to modify a specific timestamp.",
            input_schema: schema_obj(
                json!({
                    "time_s": { "type": "number", "description": "Timeline timestamp in seconds to inspect." },
                    "render_frame": { "type": "boolean", "description": "When true, also renders the exact WYSIWYG composited JPEG frame at time_s." }
                }),
                &["time_s"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "patch_clip",
            title: "Surgically patch a single clip by clip_id or (time_s, track)",
            description: "Atomically updates only the specified properties (scale, x, y, zoom, fit_mode, blend_mode, blur_radius, corner_radius, source_start_s, start_s, duration_s, speed, preserve_pitch, gain_db, audio_enhance, captioned, transition_in, delogos) on one clip without rebuilding unaffected beats, and seeks any open CollieCut GUI window to that timestamp.",
            input_schema: schema_obj(
                merge_json_objs(
                    json!({
                        "clip_id": { "type": "string", "description": "Target clip ID (optional if time_s is given)." },
                        "time_s": { "type": "number", "description": "Timeline timestamp in seconds used to select the clip on 'track' (defaults to V1)." },
                        "track": { "type": "string", "description": "Track selector such as V1, V2, T1, A2, A4 (used with time_s)." },
                        "scale": { "type": "number" },
                        "x": { "type": "number" },
                        "y": { "type": "number" },
                        "zoom": { "type": "string", "enum": ["in", "out", "in_out", "none"] },
                        "fit_mode": { "type": "string", "enum": ["fit", "fill", "contain_blurred_bg"] },
                        "blend_mode": { "type": "string", "enum": ["normal", "multiply", "screen", "add"] },
                        "blur_radius": { "type": "number" },
                        "corner_radius": { "type": "number" },
                        "vignette": { "type": "number" },
                        "film_grain": { "type": "number" },
                        "rotation_deg": { "type": "number" },
                        "source_start_s": { "type": "number" },
                        "start_s": { "type": "number" },
                        "duration_s": { "type": "number" },
                        "speed": { "type": "number" },
                        "preserve_pitch": { "type": "boolean" },
                        "gain_db": { "type": "number" },
                        "audio_enhance": {
                            "description": "Pure-Rust Voice Cleanup & 3-band EQ: preset name ('off', 'clear_voice', 'warm_podcast', 'background_music') or object { enabled?, preset?, highpass_hz?, noise_gate_db?, low_db?, mid_db?, high_db? }.",
                            "oneOf": [
                                { "type": "string", "enum": ["off", "clear_voice", "warm_podcast", "background_music"] },
                                {
                                    "type": "object",
                                    "properties": {
                                        "enabled": { "type": "boolean" },
                                        "preset": { "type": "string", "enum": ["off", "clear_voice", "warm_podcast", "background_music"] },
                                        "highpass_hz": { "type": "number" },
                                        "noise_gate_db": { "type": "number" },
                                        "low_db": { "type": "number" },
                                        "mid_db": { "type": "number" },
                                        "high_db": { "type": "number" }
                                    }
                                }
                            ]
                        },
                        "fade_in_s": { "type": "number" },
                        "fade_out_s": { "type": "number" },
                        "captioned": { "type": "boolean" },
                        "opacity": { "type": "number" },
                        "transition_in": { "type": "string", "enum": ["dissolve", "whip_pan", "zoom_blur", "none"] },
                        "transition_duration_s": { "type": "number" },
                        "template_preset": { "type": "string", "description": "Optional SVG template preset override for parametric template clips (pass empty string to clear)." },
                        "template_params": { "type": "object", "description": "Optional partial parameter map merged into clip.svg_template.params before regenerating the content-hashed .svg." }
                    }),
                    json!({
                        "text": { "type": "string", "description": "Updated primary text for ClipKind::Text clips." },
                        "sub_text": { "type": "string", "description": "Updated secondary line text (pinyin / translation) for ClipKind::Text clips; sets manual_override=true unless overridden." },
                        "manual_override": { "type": "boolean", "description": "Lock or unlock secondary line against automatic pinyin regeneration." },
                        "font": { "type": "string", "description": "Primary font family or font file path for text clips." },
                        "sub_font": { "type": "string", "description": "Secondary line font family or font file path." },
                        "size": { "type": "number", "description": "Primary font size relative to 1080px short edge." },
                        "sub_size": { "type": "number", "description": "Secondary line font size relative to 1080px short edge." },
                        "color": { "type": "string", "description": "Primary text hex color (e.g. '#C92B1D')." },
                        "sub_color": { "type": "string", "description": "Secondary line hex color (e.g. '#5D7F67')." },
                        "bold": { "type": "boolean", "description": "Primary bold toggle for text clips." },
                        "shadow_opacity": { "type": "number", "description": "Text drop shadow opacity [0.0..1.0] (0.0 = flat print, 0.55 = default)." },
                        "letter_spacing": { "type": "number", "description": "Primary inter-character spacing in px (at 1080px short edge)." },
                        "stroke_color": { "type": "string", "description": "Optional outline stroke hex color (or 'none' to clear)." },
                        "stroke_width": { "type": "number", "description": "Optional outline stroke thickness in px." },
                        "layout": { "type": "string", "enum": ["centered", "split_columns"], "description": "Horizontal text layout mode." },
                        "column_gap": { "type": "number", "description": "Horizontal column gap in px for split_columns layout." },
                        "sub_gap": { "type": "number", "description": "Vertical gap between primary and secondary lines in px." },
                        "style_preset": { "type": "string", "enum": ["default", "retro_poster_1964", "bilingual_cinema", "editorial_minimal"], "description": "Built-in styled subtitle preset applied before explicit field overrides." },
                        "bg_band": {
                            "type": "object",
                            "description": "Optional solid background band/pill behind text.",
                            "properties": {
                                "color": { "type": "string" },
                                "mode": { "type": "string", "enum": ["full_width", "pill"] },
                                "pad_y": { "type": "number" },
                                "fixed_y_range": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }
                            }
                        },
                        "clear_bg_band": { "type": "boolean", "description": "Set true to remove any existing background band from a text clip." },
                        "note": { "type": "string", "description": "Short note displayed in the live review GUI banner." }
                    }),
                ),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "preview_range",
            title: "Fast localized MP4 export for a short [start_s, end_s] range",
            description: "Renders only the requested [start_s, end_s] slice of the timeline to a fast preview MP4 so edits at a specific second can be verified in 2-3 seconds without full-timeline export.",
            input_schema: schema_obj(
                json!({
                    "start_s": { "type": "number", "description": "Range start in seconds." },
                    "end_s": { "type": "number", "description": "Range end in seconds." },
                    "output_path": { "type": "string", "description": "Output MP4 file path." },
                    "quality": { "type": "string", "enum": ["high", "web"], "description": "Encoding quality preset (default web for fastest preview)." }
                }),
                &["start_s", "end_s", "output_path"],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "prepare_publish_kit",
            title: "Prepare multi-platform publish kit (covers, manifest, compliance lint)",
            description: "Derives 9:16, 3:4, and 16:9 covers from an already-rendered video/project, extracts subtitle/lyrics excerpts, generates publish/publish.json and publish/publish_summary.md (preserving existing authored copy unless overwrite=true), and runs compliance linting.",
            input_schema: schema_obj(
                json!({
                    "project_path": { "type": "string", "description": "Path to project directory, .ccut.json, storyboard.json, or rendered .mp4 (defaults to the active host project path if open)." },
                    "video_path": { "type": "string", "description": "Optional explicit path to a rendered .mp4 (overrides auto-discovery)." },
                    "out_dir": { "type": "string", "description": "Optional output directory for publish artifacts (defaults to <project_dir>/publish)." },
                    "platforms": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["douyin", "xiaohongshu", "weixin_channels", "bilibili"] },
                        "description": "Optional target platforms (defaults to all 4: douyin, xiaohongshu, weixin_channels, bilibili)."
                    },
                    "overwrite": { "type": "boolean", "description": "Regenerate default platform copy instead of preserving existing authored copy in publish.json (default false)." },
                    "cover_at_sec": { "type": "number", "description": "Optional hero frame timestamp in seconds when extracting fallback cover from the video." },
                    "cover_crop_anchor": { "type": "string", "enum": ["smart", "top", "center"], "description": "Crop anchor when deriving 3:4 cover from tall source covers (default 'smart')." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "publish_video",
            title: "Merge platform copy overrides, lint compliance, and launch publish plugin",
            description: "Merges optional per-platform copy/tags overrides into publish.json, runs compliance linting (character limits, forbidden short-drama tokens, AI declaration checklist), persists publish.json and publish_summary.md, and invokes the registered publish plugin unless compliance fails.",
            input_schema: schema_obj(
                json!({
                    "manifest_path": { "type": "string", "description": "Path to publish/publish.json generated by prepare_publish_kit." },
                    "platforms": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["douyin", "xiaohongshu", "weixin_channels", "bilibili"] },
                        "description": "Optional subset of enabled platforms to publish."
                    },
                    "platform_overrides": {
                        "type": "object",
                        "description": "Optional map keyed by platform ('douyin', 'xiaohongshu', 'weixin_channels', 'bilibili') with fields (title, description, tags, cover_ratio, category, declared_ai, original, enabled, checklist) merged into publish.json before compliance linting."
                    },
                    "plugin_id": { "type": "string", "description": "Optional publish plugin ID from list_plugins(category='publish')." },
                    "chrome_profile": { "type": "string", "description": "Optional Chrome profile name/directory passed to the publish plugin." },
                    "skip_check": { "type": "boolean", "description": "Rejected over MCP. Compliance failures cannot be bypassed by an agent; confirm publishing in the GUI." }
                }),
                &["manifest_path"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "list_templates",
            title: "List parametric SVG brand/card templates",
            description: "Lists all built-in parametric SVG templates (cinema_frame, story_card) and external user templates (<project_dir>/templates and global templates dir) along with presets and typed parameter specs.",
            input_schema: schema_obj(
                json!({
                    "project_path": { "type": "string", "description": "Optional project directory or .ccut.json path to also discover project-local templates in <project_dir>/templates/." }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "render_template",
            title: "Render a parametric SVG template to .svg or .png",
            description: "Renders a built-in or external parametric SVG template to a standalone .svg or rasterized .png file on disk and returns its path, dimensions, and any warnings.",
            input_schema: schema_obj(
                json!({
                    "template": { "type": "string", "description": "Template ID (e.g. 'cinema_frame', 'story_card', or an external template ID)." },
                    "preset": { "type": "string", "description": "Optional template preset (e.g. 'cream', 'dark', 'minimal', 'paper_prologue', 'cinema_scrim')." },
                    "params": { "type": "object", "description": "Optional key-value template parameters (title, eyebrow, subtitle, motto, seal_text, lines, body, theme, font, etc.)." },
                    "width": { "type": "integer", "description": "Optional output width in pixels (defaults to template default, e.g. 1080)." },
                    "height": { "type": "integer", "description": "Optional output height in pixels (defaults to template default, e.g. 1920)." },
                    "out_path": { "type": "string", "description": "Destination file path ending in .svg or .png." },
                    "project_path": { "type": "string", "description": "Optional project directory or .ccut.json path for discovering project-local external templates." }
                }),
                &["template", "out_path"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "add_template_clip",
            title: "Insert an editable parametric SVG template clip",
            description: "Materializes a content-hashed .svg from a parametric template, registers it as a MediaAsset, inserts a ClipKind::Image with SvgTemplateBinding attached in 1 atomic Undo step, and seeks the live GUI playhead to start.",
            input_schema: schema_obj(
                json!({
                    "template": { "type": "string", "description": "Template ID (e.g. 'cinema_frame', 'story_card', or external template ID)." },
                    "preset": { "type": "string", "description": "Optional template preset (e.g. 'cream', 'dark', 'paper_prologue', 'cinema_scrim')." },
                    "params": { "type": "object", "description": "Optional key-value template parameters." },
                    "start": { "type": "number", "description": "Timeline start time in seconds." },
                    "duration": { "type": "number", "description": "Clip duration in seconds (must be positive)." },
                    "track": { "type": "string", "description": "Target video track label (defaults to 'V2', auto-creating tracks if needed)." },
                    "fade_in": { "type": "number", "description": "Optional fade-in duration in seconds." },
                    "fade_out": { "type": "number", "description": "Optional fade-out duration in seconds." },
                    "width": { "type": "integer", "description": "Optional render width in pixels (defaults to active sequence width)." },
                    "height": { "type": "integer", "description": "Optional render height in pixels (defaults to active sequence height)." }
                }),
                &["template", "start", "duration"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "update_clip_template",
            title: "Update parameters/preset on an existing template clip in place",
            description: "Merges updated preset and/or partial params into an existing template clip's svg_template binding, materializes a fresh content-hashed .svg to bust GPU/Smart-Render caches, updates clip.asset_id and clip.svg_template in 1 atomic Undo step (in memory without implicitly overwriting .ccut.json on disk), and seeks the live GUI playhead to the clip start.",
            input_schema: schema_obj(
                json!({
                    "clip_id": { "type": "string", "description": "Target template clip ID (must have an attached svg_template binding)." },
                    "preset": { "type": "string", "description": "Optional updated preset name (pass empty string \"\" to clear preset)." },
                    "params": { "type": "object", "description": "Optional partial parameter map merged into existing clip.svg_template.params (pass null for a key to clear it)." }
                }),
                &["clip_id"],
            ),
            read_only: false,
        },
        // ---- Global Asset Library & Asset Memory Tools ----
        ToolDefinition {
            name: "library_config",
            title: "Configure global asset library default directory",
            description: "Inspects or updates the cross-platform default global asset library directory (persisted custom path, COLLIECUT_LIBRARY_DIR env override, or OS default) and returns registered library roots.",
            input_schema: schema_obj(
                json!({
                    "default_dir": { "type": "string", "description": "Optional custom default library directory path to persist and auto-register as a root." },
                    "reset_default": { "type": "boolean", "description": "Clear any persisted custom default directory so resolution falls back to OS default (or COLLIECUT_LIBRARY_DIR env)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "library_add_root",
            title: "Register global asset library root directory",
            description: "Registers a local directory as a zero-copy global asset library root (defaults to the current effective default library directory when path is omitted).",
            input_schema: schema_obj(
                json!({
                    "path": { "type": "string", "description": "Optional local directory path to register (defaults to effective default library dir)." },
                    "label": { "type": "string", "description": "Optional human-readable library label (defaults to directory name)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "library_scan",
            title: "Scan global asset library directories",
            description: "Incrementally scans registered global asset library roots (or a specific directory, auto-registering it if needed) to index media metadata, path/scene tags, and fast content hashes without copying files.",
            input_schema: schema_obj(
                json!({
                    "path": { "type": "string", "description": "Optional directory path to scan (scans all registered roots when omitted; auto-registers effective default dir if none exist)." },
                    "fast": { "type": "boolean", "description": "Skip offline visual scene tagging for ultra-fast metadata-only indexing (default false)." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "library_search",
            title: "Search global mood & asset library",
            description: "Searches the global SQLite asset library by CJK/English text query, mood/auto tag, orientation, media kind, duration bounds, or remembered delogo presence, returning local paths, metadata, tags, notes, delogos, and favorite subclip ranges.",
            input_schema: schema_obj(
                json!({
                    "query": { "type": "string", "description": "Free-text or CJK query matching filename, library label, tags, notes, and range labels." },
                    "orientation": { "type": "string", "enum": ["landscape", "portrait", "square"], "description": "Filter by frame orientation." },
                    "kind": { "type": "string", "enum": ["video", "image", "audio"], "description": "Filter by media kind." },
                    "tag": { "type": "string", "description": "Filter by exact auto or mood tag (case-insensitive)." },
                    "min_duration": { "type": "number", "description": "Minimum duration in seconds." },
                    "max_duration": { "type": "number", "description": "Maximum duration in seconds." },
                    "has_delogo": { "type": "boolean", "description": "Only return assets with at least one remembered GPU delogo region (default false)." },
                    "limit": { "type": "integer", "description": "Maximum number of results to return (default 50, max 500)." }
                }),
                &[],
            ),
            read_only: true,
        },
        ToolDefinition {
            name: "library_remember",
            title: "Remember asset mood tags, delogos, notes & ranges",
            description: "Persists path-independent memory (mood tags, notes, up to 4 GPU delogo regions, and favorite subclip ranges) keyed by fast content hash so it travels with the media file across projects and renames.",
            input_schema: schema_obj(
                json!({
                    "path": { "type": "string", "description": "Local path to the media file." },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Mood/imagery tags to merge (case-insensitive dedup) or replace when replace_tags=true."
                    },
                    "replace_tags": { "type": "boolean", "description": "Replace existing mood tags instead of merging (default false)." },
                    "clear_tags": { "type": "boolean", "description": "Clear all remembered mood tags (default false)." },
                    "notes": { "type": "string", "description": "Visual/camera/mood notes for this asset (pass empty string to clear)." },
                    "delogos": {
                        "type": "array",
                        "maxItems": 4,
                        "description": "Up to 4 normalized UV [0..1] GPU delogo regions replacing stored delogos.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x": { "type": "number", "description": "Left edge in [0..1]." },
                                "y": { "type": "number", "description": "Top edge in [0..1]." },
                                "w": { "type": "number", "description": "Width in (0..1]." },
                                "h": { "type": "number", "description": "Height in (0..1]." },
                                "feather": { "type": "number", "description": "Edge feather in [0.001..0.08] (default 0.012)." },
                                "mode": { "type": "string", "enum": ["edge_inpaint", "soft_blur", "mosaic"], "description": "Removal mode (default edge_inpaint)." }
                            },
                            "required": ["x", "y", "w", "h"]
                        }
                    },
                    "clear_delogos": { "type": "boolean", "description": "Clear all remembered delogo regions (default false)." },
                    "ranges": {
                        "type": "array",
                        "description": "Favorite subclip ranges to upsert (or replace when replace_ranges=true).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "start": { "type": "number", "description": "Range start in seconds (>= 0)." },
                                "end": { "type": "number", "description": "Range end in seconds (> start)." },
                                "label": { "type": "string", "description": "Short description of this subclip moment." },
                                "mood": { "type": "string", "description": "Optional mood label for this range." }
                            },
                            "required": ["start", "end", "label"]
                        }
                    },
                    "replace_ranges": { "type": "boolean", "description": "Replace existing favorite ranges instead of upserting (default false)." },
                    "clear_ranges": { "type": "boolean", "description": "Clear all remembered favorite ranges (default false)." }
                }),
                &["path"],
            ),
            read_only: false,
        },
        // ---- Frame-by-Frame Review Pins ----
        ToolDefinition {
            name: "get_review_pins",
            title: "Get frame-by-frame review pins",
            description: "Returns all timeline review pins (markers) sorted chronologically with exact SMPTE timecode, frame_index, resolved status (tint == green), overlapping active_clips, and optional JPEG frame snapshots for AI Agent rework.",
            input_schema: schema_obj(
                json!({
                    "include_resolved": { "type": "boolean", "description": "Include resolved (green) review pins in the returned pins list (default true)." },
                    "render_snapshots": { "type": "boolean", "description": "When true, renders a JPEG snapshot for each returned pin into <project_dir>/review_pins/ (or temp cache if unsaved) and includes snapshot_path when available (default false)." }
                }),
                &[],
            ),
            read_only: true,
        },
        // ---- Explicit Draft Session Tools (External MCP Clients) ----
        ToolDefinition {
            name: "begin_draft",
            title: "Begin draft session",
            description: "Starts an isolated draft timeline cloned from the live project. Pass the returned draft_token via ?draft=<token> so edits stay isolated until commit_draft.",
            input_schema: schema_obj(
                json!({
                    "token": { "type": "string", "description": "Optional custom draft token." }
                }),
                &[],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "commit_draft",
            title: "Commit draft session",
            description: "Commits an isolated draft session into the live timeline as 1 atomic Undo step.",
            input_schema: schema_obj(
                json!({
                    "token": { "type": "string", "description": "Draft token from begin_draft." },
                    "label": { "type": "string", "description": "Undo step label (default \"MCP draft\")." }
                }),
                &["token"],
            ),
            read_only: false,
        },
        ToolDefinition {
            name: "discard_draft",
            title: "Discard draft session",
            description: "Discards an isolated draft session without modifying the live timeline.",
            input_schema: schema_obj(
                json!({
                    "token": { "type": "string", "description": "Draft token from begin_draft." }
                }),
                &["token"],
            ),
            read_only: false,
        },
    ]
}

/// Exports the tool catalog in MCP `tools/list` JSON format.
pub fn tool_definitions_mcp() -> Vec<Value> {
    tool_definitions()
        .into_iter()
        .map(|def| {
            json!({
                "name": def.name,
                "title": def.title,
                "description": def.description,
                "inputSchema": def.input_schema,
                "annotations": {
                    "readOnlyHint": def.read_only,
                    "destructiveHint": false,
                    "openWorldHint": false,
                },
            })
        })
        .collect()
}

/// Exports the tool catalog in OpenAI / DeepSeek function-calling JSON format.
///
/// Omits explicit external draft-session tools (`begin_draft`/`commit_draft`/`discard_draft`)
/// because `magic-agent` runs inside its own managed draft automatically, and omits vision tools
/// (`look_at_media`, `get_frame`) when `include_vision_tools == false` for text-only fallback.
pub fn tool_definitions_openai(include_vision_tools: bool) -> Vec<Value> {
    tool_definitions()
        .into_iter()
        .filter(|def| {
            !matches!(def.name, "begin_draft" | "commit_draft" | "discard_draft")
                && !matches!(def.name, "publish_video" | "save_project" | "download_media")
                && (include_vision_tools || !matches!(def.name, "look_at_media" | "get_frame"))
        })
        .map(|def| {
            json!({
                "type": "function",
                "function": {
                    "name": def.name,
                    "description": def.description,
                    "parameters": def.input_schema,
                }
            })
        })
        .collect()
}

