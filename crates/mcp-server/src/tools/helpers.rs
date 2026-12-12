#[allow(unused_imports)]
use super::*;

pub(super) fn us_to_secs(us: Micros) -> f64 {
    ((us as f64) / (MICROS_PER_SEC as f64) * 1_000_000.0).round() / 1_000_000.0
}

pub(super) fn secs_to_us(name: &'static str, secs: f64) -> Result<Micros, McpToolError> {
    if !secs.is_finite() {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be a finite number".to_string(),
        });
    }
    if secs.abs() > MAX_TIMELINE_SECS {
        return Err(McpToolError::InvalidArg {
            name,
            message: format!("exceeds maximum allowed duration ({MAX_TIMELINE_SECS}s)"),
        });
    }
    Ok((secs * (MICROS_PER_SEC as f64)).round() as Micros)
}

pub(super) fn non_neg_secs_to_us(name: &'static str, secs: f64) -> Result<Micros, McpToolError> {
    if !secs.is_finite() {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be a finite number".to_string(),
        });
    }
    if secs < 0.0 {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be non-negative".to_string(),
        });
    }
    secs_to_us(name, secs)
}

pub(super) fn req_str<'a>(args: &'a Value, name: &'static str) -> Result<&'a str, McpToolError> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or(McpToolError::MissingArg(name))
}

pub(super) fn opt_str<'a>(args: &'a Value, name: &'static str) -> Result<Option<&'a str>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected string".to_string(),
            }),
    }
}

pub(super) fn req_f64(args: &Value, name: &'static str) -> Result<f64, McpToolError> {
    let val = args
        .get(name)
        .and_then(Value::as_f64)
        .ok_or(McpToolError::MissingArg(name))?;
    if !val.is_finite() {
        return Err(McpToolError::InvalidArg {
            name,
            message: "must be a finite number".to_string(),
        });
    }
    Ok(val)
}

pub(super) fn opt_f64(args: &Value, name: &'static str) -> Result<Option<f64>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let val = v.as_f64().ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected number".to_string(),
            })?;
            if !val.is_finite() {
                return Err(McpToolError::InvalidArg {
                    name,
                    message: "must be a finite number".to_string(),
                });
            }
            Ok(Some(val))
        }
    }
}

pub(super) fn opt_bool(args: &Value, name: &'static str) -> Result<Option<bool>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected boolean".to_string(),
            }),
    }
}

pub(super) fn opt_u64(args: &Value, name: &'static str) -> Result<Option<u64>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected non-negative integer".to_string(),
            }),
    }
}

pub(super) fn req_string_array(args: &Value, name: &'static str) -> Result<Vec<String>, McpToolError> {
    let arr = args
        .get(name)
        .and_then(Value::as_array)
        .ok_or(McpToolError::MissingArg(name))?;
    parse_string_array(arr, name)
}

pub(super) fn opt_string_array(
    args: &Value,
    name: &'static str,
) -> Result<Option<Vec<String>>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| McpToolError::InvalidArg {
                name,
                message: "expected array of strings".to_string(),
            })?;
            parse_string_array(arr, name).map(Some)
        }
    }
}

fn parse_string_array(arr: &[Value], name: &'static str) -> Result<Vec<String>, McpToolError> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| McpToolError::InvalidArg {
            name,
            message: "all items must be strings".to_string(),
        })?;
        out.push(s.to_string());
    }
    Ok(out)
}

pub(super) fn track_label(project: &Project, track_id: &TrackId) -> String {
    if let Some(i) = project.text_tracks.iter().position(|t| &t.id == track_id) {
        return format!("T{}", i + 1);
    }
    if let Some(i) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return format!("V{}", i + 1);
    }
    if let Some(i) = project.audio_tracks.iter().position(|t| &t.id == track_id) {
        return format!("A{}", i + 1);
    }
    track_id.as_str().to_string()
}

pub(super) fn track_sort_key(project: &Project, track_id: &TrackId) -> (u8, usize) {
    if let Some(i) = project.text_tracks.iter().position(|t| &t.id == track_id) {
        return (0, i);
    }
    if let Some(i) = project.video_tracks.iter().position(|t| &t.id == track_id) {
        return (1, i);
    }
    if let Some(i) = project.audio_tracks.iter().position(|t| &t.id == track_id) {
        return (2, i);
    }
    (3, usize::MAX)
}

pub(super) fn resolve_track(
    project: &mut Project,
    spec: &str,
    expected_kind: TrackKind,
    auto_create: bool,
) -> Result<TrackId, McpToolError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "track",
            message: "track name cannot be empty".to_string(),
        });
    }

    // Allow passing an existing raw TrackId directly.
    let direct_id = TrackId::from_string(trimmed);
    if let Some(track) = project.track(&direct_id) {
        if track.kind != expected_kind {
            return Err(McpToolError::InvalidArg {
                name: "track",
                message: format!("track '{trimmed}' has wrong kind (expected {expected_kind:?})"),
            });
        }
        if track.locked {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &direct_id)
            )));
        }
        return Ok(direct_id);
    }

    let mut chars = trimmed.chars();
    let prefix = chars.next().unwrap();
    let kind = match prefix {
        'V' | 'v' => TrackKind::Video,
        'A' | 'a' => TrackKind::Audio,
        'T' | 't' => TrackKind::Text,
        _ => {
            return Err(McpToolError::InvalidArg {
                name: "track",
                message: format!("invalid track label '{trimmed}' (use V1..Vn, T1..Tn, or A1..An)"),
            });
        }
    };
    if kind != expected_kind {
        return Err(McpToolError::InvalidArg {
            name: "track",
            message: format!("track '{trimmed}' is not a {expected_kind:?} track"),
        });
    }

    let num_str: String = chars.collect();
    let index_1based: usize = num_str.parse().map_err(|_| McpToolError::InvalidArg {
        name: "track",
        message: format!("invalid track index in '{trimmed}'"),
    })?;
    if index_1based == 0 || index_1based > MAX_TRACK_INDEX {
        return Err(McpToolError::InvalidArg {
            name: "track",
            message: format!("track index must be between 1 and {MAX_TRACK_INDEX}"),
        });
    }

    let idx = index_1based - 1;
    let current_len = project.tracks(kind).len();
    if idx >= current_len {
        if !auto_create {
            return Err(McpToolError::InvalidArg {
                name: "track",
                message: format!("track '{trimmed}' does not exist"),
            });
        }
        while project.tracks(kind).len() <= idx {
            project.add_track(kind);
        }
    }

    let track = &project.tracks(kind)[idx];
    if track.locked {
        return Err(McpToolError::OperationFailed(format!(
            "track '{trimmed}' is locked"
        )));
    }
    Ok(track.id.clone())
}

pub(super) fn fps_as_f64(fps: FrameRate) -> f64 {
    if fps.den == 0 {
        0.0
    } else {
        ((f64::from(fps.num) / f64::from(fps.den)) * 1000.0).round() / 1000.0
    }
}

pub(super) fn media_kind_str(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
        MediaKind::Image => "image",
    }
}

pub(super) fn clip_kind_str(kind: ClipKind) -> &'static str {
    match kind {
        ClipKind::Video => "video",
        ClipKind::Audio => "audio",
        ClipKind::Image => "image",
        ClipKind::Solid => "solid",
        ClipKind::Text => "text",
    }
}

pub(super) fn marker_tint_str(tint: MarkerTint) -> &'static str {
    match tint {
        MarkerTint::White => "white",
        MarkerTint::Yellow => "yellow",
        MarkerTint::Green => "green",
        MarkerTint::Blue => "blue",
        MarkerTint::Purple => "purple",
        MarkerTint::Red => "red",
    }
}

pub(super) fn parse_marker_tint(s: &str) -> Result<MarkerTint, McpToolError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "white" => Ok(MarkerTint::White),
        "yellow" => Ok(MarkerTint::Yellow),
        "green" => Ok(MarkerTint::Green),
        "blue" => Ok(MarkerTint::Blue),
        "purple" => Ok(MarkerTint::Purple),
        "red" => Ok(MarkerTint::Red),
        other => Err(McpToolError::InvalidArg {
            name: "tint",
            message: format!("unknown tint '{other}'"),
        }),
    }
}

// =============================================================================
// Read / Inspect Tools
// =============================================================================

