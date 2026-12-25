#[allow(unused_imports)]
use super::*;

pub(super) fn tool_get_project(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let p = &ctx.project;

    let mut tracks =
        Vec::with_capacity(p.text_tracks.len() + p.video_tracks.len() + p.audio_tracks.len());
    for (i, t) in p.text_tracks.iter().enumerate() {
        tracks.push(json!({
            "label": format!("T{}", i + 1),
            "id": t.id.as_str(),
            "name": t.name,
            "kind": "text",
            "hidden": t.hidden,
            "muted": t.muted,
            "solo": t.solo,
            "locked": t.locked,
            "gain_db": t.gain_db,
        }));
    }
    for (i, t) in p.video_tracks.iter().enumerate() {
        tracks.push(json!({
            "label": format!("V{}", i + 1),
            "id": t.id.as_str(),
            "name": t.name,
            "kind": "video",
            "hidden": t.hidden,
            "muted": t.muted,
            "solo": t.solo,
            "locked": t.locked,
            "gain_db": t.gain_db,
        }));
    }
    for (i, t) in p.audio_tracks.iter().enumerate() {
        tracks.push(json!({
            "label": format!("A{}", i + 1),
            "id": t.id.as_str(),
            "name": t.name,
            "kind": "audio",
            "hidden": t.hidden,
            "muted": t.muted,
            "solo": t.solo,
            "locked": t.locked,
            "gain_db": t.gain_db,
        }));
    }

    let mut sorted_clips: Vec<&Clip> = p.clips.iter().collect();
    sorted_clips.sort_by_key(|c| (track_sort_key(p, &c.track_id), c.start_us));

    let clips: Vec<Value> = sorted_clips
        .into_iter()
        .map(|c| {
            let grade = c.grade.as_ref().map(|g| {
                json!({
                    "look": g.look,
                    "exposure": g.exposure,
                    "contrast": g.contrast,
                    "saturation": g.saturation,
                })
            });
            let transform = c.transform.as_ref().map(|t| {
                json!({
                    "scale": t.scale,
                    "x": t.x,
                    "y": t.y,
                    "zoom": t.zoom.map(|z| json!({
                        "mode": z.mode.as_str(),
                        "p1": z.p1,
                        "p2": z.p2,
                        "p3": z.p3,
                        "p4": z.p4,
                        "smooth": z.smooth,
                    })),
                })
            });
            let transition_in = c.transition_in.as_ref().map(|tr| {
                json!({
                    "kind": tr.kind.slug(),
                    "duration": us_to_secs(tr.duration_us),
                })
            });
            let text = (c.kind == ClipKind::Text).then(|| {
                json!({
                    "text": c.text.text,
                    "size": c.text.size,
                    "bold": c.text.bold,
                    "orientation": c.text.orientation.as_str(),
                    "x": c.text.x,
                    "y": c.text.y,
                })
            });
            let color = (c.kind == ClipKind::Solid).then(|| {
                json!({
                    "r": c.color.r,
                    "g": c.color.g,
                    "b": c.color.b,
                    "a": c.color.a,
                })
            });

            let effects = c.effects.as_ref().map(|fx| {
                json!({
                    "blend_mode": fx.blend_mode.as_str(),
                    "fit_mode": fx.fit_mode.as_str(),
                    "rotation_deg": fx.rotation_deg,
                    "vignette": fx.vignette,
                    "film_grain": fx.film_grain,
                    "blur_radius": fx.blur_radius,
                    "corner_radius": fx.corner_radius,
                    "bloom": fx.bloom,
                    "chromatic_aberration": fx.chromatic_aberration,
                    "glitch": fx.glitch,
                    "light_leak": fx.light_leak,
                    "camera_shake": fx.camera_shake,
                    "vhs": fx.vhs,
                    "chroma_key_enabled": fx.chroma_key_enabled,
                    "delogo_count": fx.all_delogos().len(),
                })
            });
            let audio_enhance = (!c.audio_enhance.is_identity()).then_some(c.audio_enhance);

            json!({
                "clip_id": c.id.as_str(),
                "name": p.clip_name(c),
                "kind": clip_kind_str(c.kind),
                "track": track_label(p, &c.track_id),
                "track_id": c.track_id.as_str(),
                "asset_id": c.asset_id.as_ref().map(AssetId::as_str),
                "link_id": c.link_id.as_ref().map(LinkId::as_str),
                "start": us_to_secs(c.start_us),
                "end": us_to_secs(c.end_us()),
                "duration": us_to_secs(c.duration_us),
                "source_start": us_to_secs(c.source_start_us),
                "speed": c.clamped_speed(),
                "preserve_pitch": c.preserve_pitch,
                "gain_db": c.gain_db,
                "audio_enhance": audio_enhance,
                "fade_in": us_to_secs(c.fade_in_us),
                "fade_out": us_to_secs(c.fade_out_us),
                "grade": grade,
                "transform": transform,
                "effects": effects,
                "transition_in": transition_in,
                "text": text,
                "color": color,
                "captioned": c.captioned,
                "reversed": c.reversed,
                "has_speed_ramp": c.speed_ramp.is_some(),
                "freeze_frame_s": c.freeze_frame_us.map(us_to_secs),
                "svg_template": c.svg_template,
            })
        })
        .collect();

    let markers: Vec<Value> = p
        .markers
        .iter()
        .map(|m| {
            json!({
                "marker_id": m.id.as_str(),
                "time": us_to_secs(m.time_us),
                "name": m.name,
                "tint": marker_tint_str(m.tint),
            })
        })
        .collect();

    let captions_info = p.captions.as_ref().map(|tr| {
        let blocks = derive_caption_blocks(p);
        json!({
            "enabled": true,
            "hidden": tr.hidden,
            "block_count": blocks.len(),
            "style": {
                "size": tr.style.size,
                "y": tr.style.y,
                "highlight": tr.style.highlight,
                "outline": tr.style.outline,
            }
        })
    });

    Ok(ToolResult::json(&json!({
        "name": p.name,
        "sequence": {
            "width": p.width,
            "height": p.height,
            "fps": fps_as_f64(p.fps),
            "fps_num": p.fps.num,
            "fps_den": p.fps.den,
            "duration_s": us_to_secs(p.duration_us()),
            "playhead_s": us_to_secs(ctx.playhead_us),
            "in_s": p.in_point_us.map(us_to_secs),
            "out_s": p.out_point_us.map(us_to_secs),
        },
        "tracks": tracks,
        "clips": clips,
        "markers": markers,
        "captions": captions_info,
    })))
}

pub(super) fn tool_list_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let keys: Vec<String> = ctx
        .project
        .assets
        .iter()
        .map(|a| file_fingerprint_hash(Path::new(&a.path)))
        .collect();

    let notes_by_idx: Vec<Option<String>> = {
        let guard = host.state();
        let mut out = Vec::with_capacity(keys.len());
        for key in &keys {
            out.push(guard.notes.get_note_by_key(key)?);
        }
        out
    };

    let assets: Vec<Value> = ctx
        .project
        .assets
        .iter()
        .zip(notes_by_idx)
        .map(|(a, note)| {
            json!({
                "asset_id": a.id.as_str(),
                "name": a.name,
                "kind": media_kind_str(a.kind),
                "path": a.path,
                "duration_s": us_to_secs(a.duration_us),
                "width": a.width,
                "height": a.height,
                "fps": fps_as_f64(a.fps),
                "has_audio": a.has_audio,
                "notes": note,
            })
        })
        .collect();

    Ok(ToolResult::json(&json!({
        "count": assets.len(),
        "assets": assets,
    })))
}

pub(super) fn tool_search_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let query = req_str(args, "query")?.trim();
    if query.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "query",
            message: "query cannot be empty".to_string(),
        });
    }
    let limit = opt_u64(args, "limit")?.unwrap_or(20).clamp(1, 200) as usize;

    let ctx = snapshot_active(host, draft_token)?;
    let query_terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();

    // Compute filesystem fingerprints and filename matches outside the host mutex.
    let asset_keys: Vec<String> = ctx
        .project
        .assets
        .iter()
        .map(|a| file_fingerprint_hash(Path::new(&a.path)))
        .collect();
    let name_matches: Vec<bool> = ctx
        .project
        .assets
        .iter()
        .map(|asset| {
            let haystack = format!("{} {}", asset.name.to_lowercase(), asset.path.to_lowercase());
            !query_terms.is_empty() && query_terms.iter().all(|term| haystack.contains(term))
        })
        .collect();

    // Briefly acquire the host mutex ONLY for SQLite queries.
    let (hit_by_key, extra_notes) = {
        let guard = host.state();
        let note_hits = guard.notes.search_notes(query, limit.saturating_mul(4))?;
        let mut hit_by_key: HashMap<String, (String, String)> = HashMap::new();
        for h in note_hits {
            hit_by_key.insert(h.file_key, (h.notes, h.snippet));
        }

        let mut extra_notes: HashMap<usize, Option<String>> = HashMap::new();
        for (idx, &is_name_match) in name_matches.iter().enumerate() {
            if is_name_match && !hit_by_key.contains_key(&asset_keys[idx]) {
                extra_notes.insert(idx, guard.notes.get_note_by_key(&asset_keys[idx])?);
            }
        }
        (hit_by_key, extra_notes)
    };

    let mut matches = Vec::new();
    for (idx, asset) in ctx.project.assets.iter().enumerate() {
        let key = &asset_keys[idx];
        let note_match = hit_by_key.get(key);
        let name_match = name_matches[idx];
        let transcript_snippet = ctx
            .project
            .asset_transcripts
            .get(&asset.id)
            .and_then(|tr| tr.snippet(query, true))
            .map(|s| format!("{} [{}] {}", s.before, s.matched, s.after).trim().to_string());

        if note_match.is_none() && !name_match && transcript_snippet.is_none() {
            continue;
        }

        let (matched_in, notes, snippet): (&'static str, Option<String>, String) =
            match (name_match, note_match, transcript_snippet) {
                (true, Some((n, s)), _) => {
                    let lower_note = n.to_lowercase();
                    let in_notes = query_terms.iter().any(|term| lower_note.contains(term));
                    let label = if in_notes { "both" } else { "name" };
                    (label, Some(n.clone()), s.clone())
                }
                (false, Some((n, s)), _) => ("notes", Some(n.clone()), s.clone()),
                (true, None, _) => {
                    let existing_note = extra_notes.get(&idx).cloned().flatten();
                    let snip = existing_note.clone().unwrap_or_else(|| asset.name.clone());
                    ("name", existing_note, snip)
                }
                (false, None, Some(tr_snip)) => ("transcript", None, tr_snip),
                (false, None, None) => continue,
            };

        matches.push(json!({
            "asset_id": asset.id.as_str(),
            "name": asset.name,
            "kind": media_kind_str(asset.kind),
            "path": asset.path,
            "duration_s": us_to_secs(asset.duration_us),
            "matched_in": matched_in,
            "notes": notes,
            "snippet": snippet,
        }));

        if matches.len() >= limit {
            break;
        }
    }

    Ok(ToolResult::json(&json!({
        "query": query,
        "count": matches.len(),
        "matches": matches,
    })))
}

pub(super) fn tool_analyze_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let moment_length_s = opt_f64(args, "moment_length")?.unwrap_or(2.0).clamp(0.25, 30.0);

    let ctx = snapshot_active(host, draft_token)?;
    let asset = ctx
        .project
        .asset(&asset_id)
        .cloned()
        .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;

    match asset.kind {
        MediaKind::Audio => {
            let music = analyze_music(Path::new(&asset.path), ctx.cache_dir.as_deref())
                .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;
            match music {
                Some(m) => {
                    let beats: Vec<f64> = m.beats_us.iter().copied().map(us_to_secs).collect();
                    let bar_starts: Vec<f64> = m
                        .beats_us
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| m.is_bar_start(*i))
                        .map(|(_, &t)| us_to_secs(t))
                        .collect();
                    Ok(ToolResult::json(&json!({
                        "asset_id": asset.id.as_str(),
                        "name": asset.name,
                        "kind": "audio",
                        "duration_s": us_to_secs(m.duration_us),
                        "bpm": (m.bpm * 100.0).round() / 100.0,
                        "bar_phase": m.bar_phase,
                        "beats": beats,
                        "bar_starts": bar_starts,
                        "energy": m.energy,
                    })))
                }
                None => Ok(ToolResult::json(&json!({
                    "asset_id": asset.id.as_str(),
                    "name": asset.name,
                    "kind": "audio",
                    "duration_s": us_to_secs(asset.duration_us),
                    "bpm": null,
                    "beats": [],
                    "bar_starts": [],
                    "energy": [],
                    "message": "audio clip is too short (< 6s) or has no clear beat",
                }))),
            }
        }
        MediaKind::Video | MediaKind::Image => {
            let analysis = analyze_clip(
                Path::new(&asset.path),
                asset.kind,
                ctx.decode_backend,
                ctx.cache_dir.as_deref(),
            )
            .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

            let moments = extract_top_moments(&analysis, asset.kind, moment_length_s, 5);
            Ok(ToolResult::json(&json!({
                "asset_id": asset.id.as_str(),
                "name": asset.name,
                "kind": media_kind_str(asset.kind),
                "duration_s": us_to_secs(analysis.duration_us),
                "sample_count": analysis.samples.len(),
                "moment_length": moment_length_s,
                "moments": moments,
            })))
        }
    }
}

pub(super) fn extract_top_moments(
    analysis: &ClipAnalysis,
    kind: MediaKind,
    moment_length_s: f64,
    max_moments: usize,
) -> Vec<Value> {
    if analysis.samples.is_empty() {
        return Vec::new();
    }
    let scorer = build_scorer(&analysis.samples);
    let scores: Vec<f64> = analysis.samples.iter().map(&scorer).collect();

    if kind == MediaKind::Image || analysis.samples.len() == 1 {
        let s = &analysis.samples[0];
        return vec![json!({
            "start": 0.0,
            "end": us_to_secs(analysis.duration_us),
            "duration": us_to_secs(analysis.duration_us),
            "score": round3(scores[0]),
            "luma": round3(s.luma),
            "sharpness": round3(s.sharpness),
            "motion": round3(s.motion),
            "color": round3(s.color),
        })];
    }

    let dur_s = us_to_secs(analysis.duration_us);
    let win_s = moment_length_s.min(dur_s).max(0.25);

    let mut candidates: Vec<(f64, f64, f64, f64, f64, f64, f64)> = Vec::new();
    let step = 0.25_f64;
    let mut start = 0.0_f64;
    while start + win_s <= dur_s + 0.01 {
        let end = (start + win_s).min(dur_s);
        let mut sc_sum = 0.0;
        let mut sc_min = f64::INFINITY;
        let mut luma_sum = 0.0;
        let mut sharp_sum = 0.0;
        let mut motion_sum = 0.0;
        let mut color_sum = 0.0;
        let mut count = 0usize;

        for (i, sample) in analysis.samples.iter().enumerate() {
            let t = us_to_secs(sample.time_us);
            if t >= start && t <= end {
                let sc = scores[i];
                sc_sum += sc;
                sc_min = sc_min.min(sc);
                luma_sum += sample.luma;
                sharp_sum += sample.sharpness;
                motion_sum += sample.motion;
                color_sum += sample.color;
                count += 1;
            }
        }
        if count > 0 {
            let c = count as f64;
            let combined = (sc_sum / c) * 0.75 + sc_min * 0.25;
            candidates.push((
                start,
                end,
                combined,
                luma_sum / c,
                sharp_sum / c,
                motion_sum / c,
                color_sum / c,
            ));
        }
        start += step;
    }

    // Fallback if clip is shorter than window or samples sparse.
    if candidates.is_empty() {
        let best_idx = scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let s = &analysis.samples[best_idx];
        return vec![json!({
            "start": 0.0,
            "end": dur_s,
            "duration": dur_s,
            "score": round3(scores[best_idx]),
            "luma": round3(s.luma),
            "sharpness": round3(s.sharpness),
            "motion": round3(s.motion),
            "color": round3(s.color),
        })];
    }

    candidates.sort_by(|a, b| b.2.total_cmp(&a.2));

    let mut picked: Vec<(f64, f64)> = Vec::new();
    let mut out = Vec::new();
    for (s, e, score, luma, sharp, motion, color) in candidates {
        let overlaps = picked.iter().any(|&(ps, pe)| s < pe && e > ps);
        if overlaps {
            continue;
        }
        picked.push((s, e));
        out.push(json!({
            "start": round3(s),
            "end": round3(e),
            "duration": round3(e - s),
            "score": round3(score),
            "luma": round3(luma),
            "sharpness": round3(sharp),
            "motion": round3(motion),
            "color": round3(color),
        }));
        if out.len() >= max_moments {
            break;
        }
    }
    out
}

#[inline]
pub(super) fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub(super) fn tool_look_at_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let frames = opt_u64(args, "frames")?.unwrap_or(6).clamp(1, 12) as usize;
    let grid = opt_bool(args, "grid")?.unwrap_or(false);
    let explicit_times_us: Option<Vec<Micros>> = match args.get("times") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| McpToolError::InvalidArg {
                name: "times",
                message: "expected array of numbers".to_string(),
            })?;
            let mut ts = Vec::with_capacity(arr.len().min(12));
            for item in arr.iter().take(12) {
                let s = item.as_f64().ok_or_else(|| McpToolError::InvalidArg {
                    name: "times",
                    message: "all times must be numbers".to_string(),
                })?;
                ts.push(non_neg_secs_to_us("times", s)?);
            }
            Some(ts)
        }
    };

    let ctx = snapshot_active(host, draft_token)?;
    let asset = ctx
        .project
        .asset(&asset_id)
        .cloned()
        .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;

    if asset.kind == MediaKind::Audio {
        return Err(McpToolError::InvalidArg {
            name: "asset_id",
            message: "look_at_media supports video and image assets, not audio".to_string(),
        });
    }

    let sheet = make_contact_sheet_with_grid(
        Path::new(&asset.path),
        asset.kind,
        frames,
        explicit_times_us.as_deref(),
        ctx.decode_backend,
        grid,
    )
    .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    let times_s: Vec<f64> = sheet.times_us.iter().copied().map(us_to_secs).collect();
    let meta = json!({
        "asset_id": asset.id.as_str(),
        "name": asset.name,
        "kind": media_kind_str(asset.kind),
        "width": sheet.width,
        "height": sheet.height,
        "grid": grid,
        "times": times_s,
    });
    let base64 = encode_base64(&sheet.jpeg);

    Ok(ToolResult {
        content: vec![
            ToolContent::Text(serde_json::to_string_pretty(&meta).unwrap_or_default()),
            ToolContent::Image {
                base64,
                mime_type: "image/jpeg".to_string(),
            },
        ],
        is_error: false,
    })
}

pub(super) fn tool_note_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let notes = req_str(args, "notes")?;

    let mut guard = host.state();
    let project = match draft_token {
        Some(tok) => {
            let entry = guard
                .drafts
                .get_mut(tok)
                .ok_or_else(|| McpToolError::DraftNotFound(tok.to_string()))?;
            entry.calls += 1;
            Arc::clone(entry.history.current())
        }
        None => Arc::clone(guard.history.current()),
    };

    let asset = project
        .asset(&asset_id)
        .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;
    let file_key = guard.notes.upsert_note(&asset.path, &asset.name, notes)?;

    Ok(ToolResult::json(&json!({
        "asset_id": asset.id.as_str(),
        "name": asset.name,
        "file_key": file_key,
        "notes": notes.trim(),
        "saved": true,
    })))
}

pub(super) fn tool_get_frame(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let time_us = match opt_f64(args, "time")? {
        Some(s) => non_neg_secs_to_us("time", s)?,
        None => ctx.playhead_us.max(0),
    };

    let src_w = ctx.project.width.max(2);
    let src_h = ctx.project.height.max(2);
    let longest = src_w.max(src_h);
    let (render_w, render_h) = if longest <= FRAME_PREVIEW_MAX_SIDE {
        (src_w, src_h)
    } else {
        let scale = f64::from(FRAME_PREVIEW_MAX_SIDE) / f64::from(longest);
        (
            (f64::from(src_w) * scale).round().max(2.0) as u32,
            (f64::from(src_h) * scale).round().max(2.0) as u32,
        )
    };

    let mut pool = TimelineDecoderPool::new(ctx.decode_backend);
    let resolved = pool
        .resolve_frame_at(&ctx.project, time_us, render_w, render_h, false)
        .map_err(|e| McpToolError::OperationFailed(format!("frame resolve failed: {e}")))?;

    let mut compositor = GpuCompositor::new_headless()
        .map_err(|e| McpToolError::OperationFailed(format!("GPU compositor init failed: {e}")))?;
    let rgba = render_resolved_offscreen_rgba(&mut compositor, render_w, render_h, &resolved)
        .map_err(|e| McpToolError::OperationFailed(format!("GPU render failed: {e}")))?;

    let mut rgb = Vec::with_capacity((render_w as usize) * (render_h as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }

    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, FRAME_JPEG_QUALITY);
    encoder
        .encode(&rgb, render_w, render_h, ColorType::Rgb8.into())
        .map_err(|e| McpToolError::OperationFailed(format!("JPEG encode failed: {e}")))?;

    let meta = json!({
        "time_s": us_to_secs(time_us),
        "width": render_w,
        "height": render_h,
        "layer_count": resolved.layers.len(),
    });
    let base64 = encode_base64(&jpeg);

    Ok(ToolResult {
        content: vec![
            ToolContent::Text(serde_json::to_string_pretty(&meta).unwrap_or_default()),
            ToolContent::Image {
                base64,
                mime_type: "image/jpeg".to_string(),
            },
        ],
        is_error: false,
    })
}

pub(super) fn tool_list_looks() -> ToolResult {
    let looks: Vec<Value> = LookId::ALL
        .into_iter()
        .filter(|&look| look != LookId::None)
        .map(|look| {
            json!({
                "id": look.id_str(),
                "display_name": look.display_name(),
            })
        })
        .collect();
    ToolResult::json(&json!({ "looks": looks }))
}

// =============================================================================
// Timeline Mutation Tools
// =============================================================================

pub(super) fn collect_import_paths(raw_paths: &[String]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for raw in raw_paths {
        let path = PathBuf::from(raw);
        if path.is_dir() {
            walk_dir_files(&path, 0, &mut files);
        } else {
            files.push(path);
        }
    }
    files
}

pub(super) fn walk_dir_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_IMPORT_WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    children.sort();
    for child in children {
        if child.is_dir() {
            walk_dir_files(&child, depth + 1, out);
        } else if child.is_file() {
            out.push(child);
        }
    }
}

pub(super) fn normalized_path_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub(super) fn tool_import_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_paths = req_string_array(args, "paths")?;
    if raw_paths.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "paths",
            message: "paths list cannot be empty".to_string(),
        });
    }

    // Validate draft exists before probing files outside lock.
    let ctx = snapshot_active(host, draft_token)?;
    let existing_keys: HashMap<String, AssetId> = ctx
        .project
        .assets
        .iter()
        .map(|a| (normalized_path_key(Path::new(&a.path)), a.id.clone()))
        .collect();

    let candidates = collect_import_paths(&raw_paths);
    let mut probed_new: Vec<MediaAsset> = Vec::new();
    let mut seen_new: HashSet<String> = HashSet::new();
    let mut already_present: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();

    for path in candidates {
        let key = normalized_path_key(&path);
        if let Some(existing_id) = existing_keys.get(&key) {
            already_present.push(json!({
                "asset_id": existing_id.as_str(),
                "path": path.to_string_lossy(),
            }));
            continue;
        }
        if !seen_new.insert(key) {
            continue;
        }
        match probe_media(&path) {
            Ok(info) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                probed_new.push(MediaAsset {
                    id: AssetId::new(),
                    path: path.to_string_lossy().into_owned(),
                    relative_path: None,
                    name,
                    kind: info.kind,
                    duration_us: info.duration_us,
                    width: info.width,
                    height: info.height,
                    fps: info.fps,
                    has_audio: info.has_audio,
                });
            }
            Err(err) => {
                errors.push(json!({
                    "path": path.to_string_lossy(),
                    "error": err.to_string(),
                }));
            }
        }
    }

    if probed_new.is_empty() && already_present.is_empty() {
        return Err(McpToolError::OperationFailed(format!(
            "failed to import any media: {}",
            errors
                .first()
                .and_then(|e| e["error"].as_str())
                .unwrap_or("no supported files found")
        )));
    }

    let folder_opt = opt_str(args, "folder")?.map(str::to_string);
    let decode_backend = host.state().decode_backend;
    let auto_tags: Vec<(MediaAsset, Option<String>)> = probed_new
        .into_iter()
        .map(|asset| {
            let note = tag_media_file(
                Path::new(&asset.path),
                asset.kind,
                asset.duration_us,
                asset.width,
                asset.height,
                decode_backend,
            )
            .ok()
            .map(|r| r.summary_note);
            (asset, note)
        })
        .collect();

    type ImportBatchResult = (Vec<Value>, Vec<Value>, Vec<(String, String, String)>);
    let (imported_json, concurrent_existing, notes_to_save): ImportBatchResult =
        mutate_active(host, draft_token, "Import media", |project, _| {
        let mut current_keys: HashMap<String, AssetId> = project
            .assets
            .iter()
            .map(|a| (normalized_path_key(Path::new(&a.path)), a.id.clone()))
            .collect();
        let target_folder = folder_opt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|name| project.create_media_folder(name));
        let mut added = Vec::new();
        let mut concurrent_dups = Vec::new();
        let mut new_notes = Vec::new();
        for (asset, tag_note) in auto_tags {
            let key = normalized_path_key(Path::new(&asset.path));
            if let Some(existing_id) = current_keys.get(&key) {
                concurrent_dups.push(json!({
                    "asset_id": existing_id.as_str(),
                    "path": asset.path,
                }));
                continue;
            }
            current_keys.insert(key, asset.id.clone());
            if let Some(note) = tag_note {
                new_notes.push((asset.path.clone(), asset.name.clone(), note));
            }
            let asset_id = asset.id.clone();
            added.push(json!({
                "asset_id": asset.id.as_str(),
                "name": asset.name,
                "kind": media_kind_str(asset.kind),
                "duration_s": us_to_secs(asset.duration_us),
            }));
            project.add_asset(asset);
            if let Some(ref fid) = target_folder {
                project.assign_asset_to_folder(&asset_id, Some(fid));
            }
        }
        Ok((!added.is_empty(), (added, concurrent_dups, new_notes)))
    })?;
    already_present.extend(concurrent_existing);

    // Persist automatic local SceneTags into SQLite FTS5 when no user note exists yet.
    if !notes_to_save.is_empty() {
        let guard = host.state();
        for (path_str, name, note) in notes_to_save {
            if guard.notes.get_note(&path_str).ok().flatten().is_none() {
                let _ = guard.notes.upsert_note(&path_str, &name, &note);
            }
        }
    }

    Ok(ToolResult::json(&json!({
        "imported": imported_json,
        "existing": already_present,
        "errors": errors,
    })))
}

