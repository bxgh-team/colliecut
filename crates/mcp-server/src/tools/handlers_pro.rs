#[allow(unused_imports)]
use super::*;

pub(super) fn parse_optional_hex_color(
    args: &Value,
    name: &'static str,
) -> Result<Option<Rgba>, McpToolError> {
    let Some(raw) = opt_str(args, name)? else {
        return Ok(None);
    };
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 && s.len() != 8 {
        return Err(McpToolError::InvalidArg {
            name,
            message: format!("expected #RRGGBB or #RRGGBBAA hex color, got '{raw}'"),
        });
    }
    let parse_byte = |i: usize| -> Result<f32, McpToolError> {
        u8::from_str_radix(&s[i..i + 2], 16)
            .map(|b| b as f32 / 255.0)
            .map_err(|_| McpToolError::InvalidArg {
                name,
                message: format!("invalid hex color '{raw}'"),
            })
    };
    let r = parse_byte(0)?;
    let g = parse_byte(2)?;
    let b = parse_byte(4)?;
    let a = if s.len() == 8 { parse_byte(6)? } else { 1.0 };
    Ok(Some(Rgba::new(r, g, b, a)))
}

pub(super) fn tool_get_transcript(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id_str = req_str(args, "asset_id")?.trim();
    let asset_id = AssetId::from(asset_id_str.to_string());
    let language = opt_str(args, "language")?.map(str::to_string);
    let srt_text = opt_str(args, "srt_text")?.map(str::to_string);
    let include_vad = opt_bool(args, "include_vad")?.unwrap_or(true);

    let ctx = snapshot_active(host, draft_token)?;
    let asset = ctx
        .project
        .asset(&asset_id)
        .ok_or_else(|| McpToolError::OperationFailed(format!("asset '{asset_id_str}' not found")))?
        .clone();

    let cache = match ctx.cache_dir.as_ref() {
        Some(dir) => TranscriptCache::at_dir(dir.join("transcripts")),
        None => TranscriptCache::default_location(),
    };

    let (transcript_opt, asr_note) = if let Some(raw_srt) = srt_text {
        let tr = parse_srt(&raw_srt, language.as_deref().unwrap_or("auto"));
        if Path::new(&asset.path).is_file() {
            let _ = cache.put_for_file(Path::new(&asset.path), &tr);
        }
        (Some(tr), None)
    } else if let Some(existing) = ctx.project.asset_transcripts.get(&asset_id)
        && !existing.is_empty()
    {
        (Some(existing.clone()), None)
    } else {
        match transcribe_file(Path::new(&asset.path), language.as_deref(), &cache, None) {
            Ok(tr) => (Some(tr), None),
            Err(err) => (None, Some(err.to_string())),
        }
    };

    if let Some(ref tr) = transcript_opt {
        mutate_active(host, draft_token, "Attach transcript", |project, _| {
            project.set_asset_transcript(asset_id.clone(), tr.clone());
            Ok((true, ()))
        })?;
    }

    let vad = if include_vad && Path::new(&asset.path).is_file() {
        analyze_file_vad(Path::new(&asset.path), &VadConfig::default()).ok()
    } else {
        None
    };

    let (lang, full_text, words_json, sentences_json, speech_spans_json) =
        if let Some(ref tr) = transcript_opt {
            let words: Vec<Value> = tr
                .words
                .iter()
                .map(|w| {
                    json!({
                        "start": us_to_secs(w.start_us),
                        "end": us_to_secs(w.end_us),
                        "text": w.text,
                    })
                })
                .collect();
            let sentences: Vec<Value> = tr
                .sentences(750_000)
                .into_iter()
                .map(|s| {
                    json!({
                        "start": us_to_secs(s.start_us),
                        "end": us_to_secs(s.end_us),
                        "text": s.text,
                    })
                })
                .collect();
            let spans: Vec<Value> = tr
                .speech_spans(450_000)
                .into_iter()
                .map(|sp| {
                    json!({
                        "start": us_to_secs(sp.start_us),
                        "end": us_to_secs(sp.end_us),
                    })
                })
                .collect();
            (tr.language.clone(), tr.full_text(), words, sentences, spans)
        } else {
            (String::new(), String::new(), Vec::new(), Vec::new(), Vec::new())
        };

    let vad_silences: Vec<Value> = vad
        .as_ref()
        .map(|v| {
            v.silence_spans
                .iter()
                .map(|s| json!({ "start": us_to_secs(s.start_us), "end": us_to_secs(s.end_us) }))
                .collect()
        })
        .unwrap_or_default();

    Ok(ToolResult::json(&json!({
        "asset_id": asset.id.as_str(),
        "name": asset.name,
        "has_transcript": transcript_opt.is_some(),
        "language": lang,
        "full_text": full_text,
        "word_count": words_json.len(),
        "words": words_json,
        "sentences": sentences_json,
        "speech_spans": speech_spans_json,
        "vad_silences": vad_silences,
        "asr_note": asr_note,
    })))
}

pub(super) fn tool_set_captions(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let enabled = opt_bool(args, "enabled")?;
    let hidden = opt_bool(args, "hidden")?;
    let preset = match opt_str(args, "preset")? {
        Some(raw) => Some(CaptionPreset::from_name(raw).ok_or_else(|| McpToolError::InvalidArg {
            name: "preset",
            message: format!(
                "unknown caption preset '{raw}' (supported: default, cinema_minimal, viral_pop, clean_box, editorial_gold)"
            ),
        })?),
        None => None,
    };
    let orientation = match opt_str(args, "orientation")? {
        Some(raw) => Some(project_model::TextOrientation::from_name(raw).ok_or_else(|| {
            McpToolError::InvalidArg {
                name: "orientation",
                message: format!(
                    "unknown caption orientation '{raw}' (supported: horizontal, vertical)"
                ),
            }
        })?),
        None => None,
    };
    let size = opt_f64(args, "size")?;
    let y = opt_f64(args, "y")?;
    let x = opt_f64(args, "x")?;
    let highlight = opt_bool(args, "highlight")?;
    let outline = opt_bool(args, "outline")?;
    let text_color = parse_optional_hex_color(args, "text_color")?;
    let highlight_color = parse_optional_hex_color(args, "highlight_color")?;
    let outline_color = parse_optional_hex_color(args, "outline_color")?;
    let export_srt_path = opt_str(args, "export_srt_path")?.map(PathBuf::from);
    let export_ass_path = opt_str(args, "export_ass_path")?.map(PathBuf::from);
    let clip_ids_arg: Option<Vec<ClipId>> = args
        .get("clip_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| ClipId::from(s.to_string()))
                .collect()
        });

    let fix_arg = if let Some(fix_obj) = args.get("fix") {
        let aid = req_str(fix_obj, "asset_id")?.trim().to_string();
        let start_s = req_f64(fix_obj, "source_start_s")?;
        let text = opt_str(fix_obj, "text")?.unwrap_or("").to_string();
        let merged = opt_bool(fix_obj, "merged")?.unwrap_or(false);
        Some((
            AssetId::from(aid),
            CaptionFix {
                source_start_us: non_neg_secs_to_us("fix.source_start_s", start_s)?,
                text,
                merged,
            },
        ))
    } else {
        None
    };

    let (enabled_out, hidden_out, blocks, style_out, width, height) =
        mutate_active(host, draft_token, "Set captions", |project, _| {
            if let Some((aid, fix)) = fix_arg.clone() {
                project.set_caption_fix(aid, fix);
            }
            if enabled == Some(false) {
                project.disable_captions();
            } else {
                let any_style = preset.is_some()
                    || orientation.is_some()
                    || size.is_some()
                    || y.is_some()
                    || x.is_some()
                    || highlight.is_some()
                    || outline.is_some()
                    || text_color.is_some()
                    || highlight_color.is_some()
                    || outline_color.is_some();
                if enabled == Some(true) || (project.captions.is_none() && (any_style || hidden.is_some() || clip_ids_arg.is_some())) {
                    project.enable_captions(None);
                }
                if let Some(ref mut track) = project.captions {
                    if let Some(p) = preset {
                        let prev_orientation = track.style.orientation;
                        let prev_x = track.style.x;
                        track.style = CaptionStyle::from_preset(p);
                        track.style.orientation = prev_orientation;
                        track.style.x = prev_x;
                    }
                    if let Some(o) = orientation {
                        track.style.orientation = o;
                    }
                    if let Some(h) = hidden {
                        track.hidden = h;
                    }
                    if let Some(sz) = size {
                        track.style.size = sz as f32;
                    }
                    if let Some(yv) = y {
                        track.style.y = yv as f32;
                    }
                    if let Some(xv) = x {
                        track.style.x = xv as f32;
                    }
                    if let Some(hl) = highlight {
                        track.style.highlight = hl;
                    }
                    if let Some(ol) = outline {
                        track.style.outline = ol;
                    }
                    if let Some(tc) = text_color {
                        track.style.text_color = tc;
                    }
                    if let Some(hc) = highlight_color {
                        track.style.highlight_color = hc;
                    }
                    if let Some(oc) = outline_color {
                        track.style.outline_color = oc;
                    }
                    track.style = track.style.clamped();
                }
                if let Some(ref cids) = clip_ids_arg {
                    let set: HashSet<&ClipId> = cids.iter().collect();
                    for c in &mut project.clips {
                        c.captioned = set.contains(&c.id);
                    }
                }
            }
            let blocks = derive_caption_blocks(project);
            let tr = project.captions.clone();
            Ok((
                true,
                (
                    tr.is_some(),
                    tr.as_ref().is_some_and(|t| t.hidden),
                    blocks,
                    tr.map(|t| t.style).unwrap_or_default(),
                    project.width,
                    project.height,
                ),
            ))
        })?;

    let mut srt_exported = None;
    if let Some(path) = export_srt_path {
        let srt = export_srt(&blocks);
        std::fs::write(&path, srt).map_err(|e| {
            McpToolError::OperationFailed(format!("failed to write SRT {}: {e}", path.display()))
        })?;
        srt_exported = Some(path.display().to_string());
    }
    let mut ass_exported = None;
    if let Some(path) = export_ass_path {
        let ass = export_ass(&blocks, &style_out, width, height);
        std::fs::write(&path, ass).map_err(|e| {
            McpToolError::OperationFailed(format!("failed to write ASS {}: {e}", path.display()))
        })?;
        ass_exported = Some(path.display().to_string());
    }

    let preview: Vec<Value> = blocks
        .iter()
        .take(20)
        .map(|b| {
            json!({
                "id": b.id,
                "start": us_to_secs(b.start_us),
                "end": us_to_secs(b.end_us),
                "text": b.text(),
            })
        })
        .collect();

    Ok(ToolResult::json(&json!({
        "enabled": enabled_out,
        "hidden": hidden_out,
        "block_count": blocks.len(),
        "blocks_preview": preview,
        "srt_exported": srt_exported,
        "ass_exported": ass_exported,
    })))
}

pub(super) fn tool_cut_silences(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let remove_silences = opt_bool(args, "remove_silences")?.unwrap_or(true);
    let remove_fillers = opt_bool(args, "remove_fillers")?.unwrap_or(true);
    let min_silence_s = opt_f64(args, "min_silence_s")?.unwrap_or(0.45);
    let pad_s = opt_f64(args, "pad_s")?.unwrap_or(0.08);
    let enable_captions = opt_bool(args, "enable_captions")?.unwrap_or(false);
    let keep_phrase = opt_str(args, "keep_phrase")?.map(str::to_string);

    let opts = TalkingHeadCutOptions {
        remove_silences,
        remove_fillers,
        min_silence_us: non_neg_secs_to_us("min_silence_s", min_silence_s)?,
        pad_us: non_neg_secs_to_us("pad_s", pad_s)?,
        enable_captions,
        keep_phrase,
    };

    let (report, dur_us) = mutate_active(host, draft_token, "Cut silences", |project, _| {
        let vad_cfg = VadConfig {
            min_silence_us: opts.min_silence_us,
            pad_us: opts.pad_us,
            ..VadConfig::default()
        };
        let rep = plan_talking_head_cut(
            project,
            &opts,
            Some(|p: &Path| analyze_file_vad(p, &vad_cfg).ok()),
        );
        Ok((true, (rep, project.duration_us())))
    })?;

    Ok(ToolResult::json(&json!({
        "removed_silence_s": us_to_secs(report.removed_silence_us),
        "removed_filler_count": report.removed_filler_count,
        "kept_segments": report.kept_segments,
        "captions_enabled": report.captions_enabled,
        "timeline_duration_s": us_to_secs(dur_us),
    })))
}

pub(super) fn tool_export_video(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_output = req_str(args, "output_path")?.trim();
    if raw_output.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "output_path",
            message: "output_path cannot be empty".to_string(),
        });
    }
    let output_path = PathBuf::from(raw_output);
    let codec_str = opt_str(args, "codec")?.unwrap_or("h264").to_ascii_lowercase();
    let quality_str = opt_str(args, "quality")?.unwrap_or("high").to_ascii_lowercase();
    let use_in_out = opt_bool(args, "use_in_out")?.unwrap_or(false);

    let codec = match codec_str.as_str() {
        "h264" => ExportCodec::H264,
        "hevc" => ExportCodec::Hevc,
        "wav" => ExportCodec::Wav,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "codec",
                message: format!("unsupported codec '{other}' (use h264, hevc, or wav)"),
            });
        }
    };

    let quality = match quality_str.as_str() {
        "high" => ExportQuality::High,
        "web" => ExportQuality::Web,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "quality",
                message: format!("unsupported quality '{other}' (use high or web)"),
            });
        }
    };

    let ctx = snapshot_active(host, draft_token)?;
    let cfg = ProjectExportConfig {
        output_path: output_path.clone(),
        codec,
        quality,
        use_in_out,
        backend: ctx.decode_backend,
    };

    host.set_export_status(ExportJobStatus {
        state: "running".to_string(),
        progress: 0.0,
        output_path: Some(output_path.to_string_lossy().into_owned()),
        error: None,
        frames_written: 0,
        output_bytes: 0,
    });

    let report = match export_project(&ctx.project, &cfg, |p| {
        let mut guard = host.state();
        guard.export_status.progress = p.clamp(0.0, 1.0);
    }) {
        Ok(report) => {
            host.set_export_status(ExportJobStatus {
                state: "done".to_string(),
                progress: 1.0,
                output_path: Some(output_path.to_string_lossy().into_owned()),
                error: None,
                frames_written: report.frames_written,
                output_bytes: report.output_bytes,
            });
            report
        }
        Err(e) => {
            host.set_export_status(ExportJobStatus {
                state: "error".to_string(),
                progress: 0.0,
                output_path: Some(output_path.to_string_lossy().into_owned()),
                error: Some(e.to_string()),
                frames_written: 0,
                output_bytes: 0,
            });
            return Err(McpToolError::OperationFailed(format!("export failed: {e}")));
        }
    };

    Ok(ToolResult::json(&json!({
        "output_path": output_path.to_string_lossy(),
        "encoder_name": report.encoder_name,
        "frames_written": report.frames_written,
        "output_bytes": report.output_bytes,
        "codec": codec_str,
        "quality": quality_str,
    })))
}

// =============================================================================
// Phase 6 Parity Tools (48/48 Total — 100% Editroom Parity + CollieCut Extras)
// =============================================================================

pub(super) fn tool_export_status(host: &SharedProjectHost) -> Result<ToolResult, McpToolError> {
    let status = host.export_status();
    Ok(ToolResult::json(&json!({
        "state": status.state,
        "progress": status.progress,
        "output_path": status.output_path,
        "error": status.error,
        "frames_written": status.frames_written,
        "output_bytes": status.output_bytes,
    })))
}

fn resolve_default_download_dir() -> PathBuf {
    effective_library_dir_readonly().join("downloads")
}

fn download_targets_plugin_dir(dest: &Path) -> bool {
    let parent = dest.parent().unwrap_or(dest);
    let parent_canon = parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf());
    let mut roots = plugin_search_dirs();
    roots.push(default_plugins_dir());
    roots.into_iter().any(|root| {
        let root_canon = root.canonicalize().unwrap_or(root);
        parent_canon.starts_with(&root_canon) || dest.starts_with(&root_canon)
    })
}

pub(super) fn tool_download_media(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    const MAX_DOWNLOAD_BYTES: u64 = 250 * 1024 * 1024;
    let url = req_str(args, "url")?.trim();
    if url.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "url",
            message: "url cannot be empty".to_string(),
        });
    }
    let folder_opt = opt_str(args, "folder")?.map(str::to_string);
    let output_dir_opt = opt_str(args, "output_dir")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let local_path: PathBuf = if let Some(file_path) = url.strip_prefix("file://") {
        let decoded = file_path.replace("%20", " ");
        let p = PathBuf::from(decoded);
        if !p.exists() {
            return Err(McpToolError::OperationFailed(format!(
                "local file '{}' does not exist",
                p.display()
            )));
        }
        p
    } else if url.starts_with("http://") || url.starts_with("https://") {
        let (base_dir, downloaded_to_default_library) = if let Some(explicit_dir) = output_dir_opt {
            (explicit_dir, false)
        } else if let Some(cache_dir) = host.state().cache_dir.clone() {
            (cache_dir.join("downloads"), false)
        } else {
            (resolve_default_download_dir(), true)
        };
        std::fs::create_dir_all(&base_dir).map_err(|e| {
            McpToolError::OperationFailed(format!("failed to create download dir: {e}"))
        })?;
        let raw_name = opt_str(args, "filename")?
            .map(str::to_string)
            .or_else(|| {
                url.split('?')
                    .next()
                    .and_then(|u| u.rsplit('/').next())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "downloaded_media.mp4".to_string());
        let safe_name: String = raw_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dest = base_dir.join(if safe_name.is_empty() {
            "downloaded_media.mp4".to_string()
        } else {
            safe_name
        });

        let resp = ureq::get(url)
            .call()
            .map_err(|e| McpToolError::OperationFailed(format!("download failed: {e}")))?;
        let mut reader = resp.into_reader().take(MAX_DOWNLOAD_BYTES + 1);
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|e| McpToolError::OperationFailed(format!("read download failed: {e}")))?;
        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(McpToolError::OperationFailed(
                "downloaded file exceeds 250 MiB limit".to_string(),
            ));
        }
        if download_targets_plugin_dir(&dest) {
            return Err(McpToolError::InvalidArg {
                name: "output_dir",
                message: "downloads cannot be written into a plugin directory".to_string(),
            });
        }
        std::fs::write(&dest, &bytes)
            .map_err(|e| McpToolError::OperationFailed(format!("failed to save download: {e}")))?;
        if downloaded_to_default_library
            && let Ok(store) = AssetLibraryStore::open_default()
        {
            let _ = store.index_single_file(&dest, true);
        }
        dest
    } else {
        return Err(McpToolError::InvalidArg {
            name: "url",
            message: "url must start with http://, https://, or file://".to_string(),
        });
    };

    let mut import_args = json!({
        "paths": [local_path.to_string_lossy()],
    });
    if let Some(folder) = folder_opt {
        import_args["folder"] = json!(folder);
    }
    tool_import_media(host, draft_token, &import_args)
}

pub(super) fn tool_set_title_style(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let text = opt_str(args, "text")?.map(str::to_string);
    let font_name = opt_str(args, "font_name")?.map(str::to_string);
    let bold = opt_bool(args, "bold")?;
    let size = opt_f64(args, "size")?.map(|v| v as f32);
    let color = match opt_str(args, "color")? {
        Some(hex) => Some(parse_hex_rgba(hex).ok_or_else(|| McpToolError::InvalidArg {
            name: "color",
            message: format!("invalid hex color '{hex}'"),
        })?),
        None => None,
    };
    let x = opt_f64(args, "x")?.map(|v| v as f32);
    let y = opt_f64(args, "y")?.map(|v| v as f32);
    let animation = match opt_str(args, "animation")? {
        Some(raw) => Some(
            project_model::TextAnimation::from_slug(raw).ok_or_else(|| {
                McpToolError::InvalidArg {
                    name: "animation",
                    message: format!(
                        "invalid text animation '{raw}' (use none, fade_up, pop_bounce, slide_left, blur_reveal, or zoom_in)"
                    ),
                }
            })?,
        ),
        None => None,
    };

    let updated = mutate_active(host, draft_token, "Style title", |project, _| {
        let ok = project.set_title_style(
            &clip_id,
            text.clone(),
            font_name.clone(),
            bold,
            size,
            color,
            x,
            y,
        );
        if !ok {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        }
        if let Some(anim) = animation
            && let Some(c) = project.clip_mut(&clip_id)
        {
            c.text.animation = anim;
        }
        Ok((true, ok))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "updated": updated,
    })))
}

pub(super) fn tool_duplicate_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let mut ids = HashSet::new();
    if let Some(single) = opt_str(args, "clip_id")? {
        ids.insert(ClipId::from_string(single));
    }
    if let Some(arr) = args.get("clip_ids").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                ids.insert(ClipId::from_string(s));
            }
        }
    }
    if ids.is_empty() {
        return Err(McpToolError::MissingArg("clip_id"));
    }

    let created = mutate_active(host, draft_token, "Duplicate clip", |project, _| {
        let linked = project.linked_clip_ids(&ids);
        let new_ids = project.duplicate_clips(&linked);
        if new_ids.is_empty() {
            return Err(McpToolError::OperationFailed(
                "no unlocked matching clips to duplicate".to_string(),
            ));
        }
        Ok((true, new_ids))
    })?;

    let id_strings: Vec<&str> = created.iter().map(ClipId::as_str).collect();
    Ok(ToolResult::json(&json!({
        "created_clip_ids": id_strings,
        "count": id_strings.len(),
    })))
}

pub(super) fn tool_set_track(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let hidden = opt_bool(args, "hidden")?;
    let muted = opt_bool(args, "muted")?;
    let solo = opt_bool(args, "solo")?;
    let locked = opt_bool(args, "locked")?;
    let gain_db = opt_f64(args, "gain_db")?.map(|v| v as f32);

    let raw_id = opt_str(args, "track_id")?;
    let raw_label = opt_str(args, "track")?;
    if raw_id.is_none() && raw_label.is_none() {
        return Err(McpToolError::MissingArg("track_id"));
    }

    let resolved_id = mutate_active(host, draft_token, "Configure track", |project, _| {
        let tid = if let Some(id_str) = raw_id {
            let candidate = TrackId::from_string(id_str);
            if project.track(&candidate).is_some() {
                candidate
            } else {
                resolve_track_label_id(project, id_str)?
            }
        } else {
            resolve_track_label_id(project, raw_label.unwrap_or_default())?
        };
        if !project.set_track_flags(&tid, hidden, muted, solo, locked, gain_db) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' not found",
                tid.as_str()
            )));
        }
        Ok((true, tid))
    })?;

    Ok(ToolResult::json(&json!({
        "track_id": resolved_id.as_str(),
        "updated": true,
    })))
}

pub(super) fn resolve_track_label_id(project: &Project, label: &str) -> Result<TrackId, McpToolError> {
    let trimmed = label.trim().to_ascii_uppercase();
    if let Some(rest) = trimmed.strip_prefix('V')
        && let Ok(n) = rest.parse::<usize>()
        && n >= 1
        && n <= project.video_tracks.len()
    {
        return Ok(project.video_tracks[n - 1].id.clone());
    }
    if let Some(rest) = trimmed.strip_prefix('A')
        && let Ok(n) = rest.parse::<usize>()
        && n >= 1
        && n <= project.audio_tracks.len()
    {
        return Ok(project.audio_tracks[n - 1].id.clone());
    }
    Err(McpToolError::InvalidArg {
        name: "track",
        message: format!("unknown track '{label}' (expected V1..Vn, A1..An, or track UUID)"),
    })
}

pub(super) fn tool_set_solid_color(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let hex = req_str(args, "color")?;
    let color = parse_hex_rgba(hex).ok_or_else(|| McpToolError::InvalidArg {
        name: "color",
        message: format!("invalid hex color '{hex}' (use #RRGGBB or #RRGGBBAA)"),
    })?;

    mutate_active(host, draft_token, "Set solid color", |project, _| {
        if !project.set_solid_color(&clip_id, color) {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        }
        Ok((true, ()))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "color": hex,
    })))
}

pub(super) fn tool_playback(host: &SharedProjectHost, args: &Value) -> Result<ToolResult, McpToolError> {
    let action = req_str(args, "action")?.trim().to_ascii_lowercase();
    match action.as_str() {
        "play" => {
            host.push_playback_command(PlaybackCommand::Play);
            Ok(ToolResult::json(&json!({
                "action": "play",
                "playhead_s": us_to_secs(host.playhead_us()),
            })))
        }
        "pause" => {
            host.push_playback_command(PlaybackCommand::Pause);
            Ok(ToolResult::json(&json!({
                "action": "pause",
                "playhead_s": us_to_secs(host.playhead_us()),
            })))
        }
        "seek" => {
            let secs = opt_f64(args, "time")?
                .ok_or(McpToolError::MissingArg("time"))?
                .max(0.0);
            let t_us = secs_to_us("time", secs)?;
            host.push_playback_command(PlaybackCommand::Seek(t_us));
            Ok(ToolResult::json(&json!({
                "action": "seek",
                "playhead_s": us_to_secs(t_us),
            })))
        }
        other => Err(McpToolError::InvalidArg {
            name: "action",
            message: format!("unsupported playback action '{other}' (use play, pause, or seek)"),
        }),
    }
}

pub(super) fn tool_save_project(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let target_path = match opt_str(args, "path")? {
        Some(p) if !p.trim().is_empty() => PathBuf::from(p.trim()),
        _ => host.project_path().ok_or_else(|| {
            McpToolError::OperationFailed(
                "no active project path; pass 'path' argument to save_project".to_string(),
            )
        })?,
    };
    save_project_file(&ctx.project, &target_path)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to save project: {e}")))?;
    if draft_token.is_none() {
        host.set_project_path(Some(target_path.clone()));
    }
    Ok(ToolResult::json(&json!({
        "saved": true,
        "path": target_path.to_string_lossy(),
    })))
}

pub(super) fn tool_delete_markers(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let delete_all = opt_bool(args, "all")?.unwrap_or(false);
    let mut id_set = HashSet::new();
    if let Some(arr) = args.get("marker_ids").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str() {
                id_set.insert(MarkerId::from_string(s));
            }
        }
    }
    let start_opt = opt_f64(args, "start_s")?;
    let end_opt = opt_f64(args, "end_s")?;
    let range_us = match (start_opt, end_opt) {
        (Some(s), Some(e)) => Some((secs_to_us("start_s", s)?, secs_to_us("end_s", e)?)),
        (Some(s), None) => Some((secs_to_us("start_s", s)?, Micros::MAX / 4)),
        (None, Some(e)) => Some((0, secs_to_us("end_s", e)?)),
        (None, None) => None,
    };

    if !delete_all && id_set.is_empty() && range_us.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "marker_ids",
            message: "specify marker_ids, start_s/end_s range, or all=true".to_string(),
        });
    }

    let removed = mutate_active(host, draft_token, "Delete markers", |project, _| {
        let count = if delete_all {
            project.delete_markers(None, None)
        } else {
            let ids_arg = (!id_set.is_empty()).then_some(&id_set);
            project.delete_markers(ids_arg, range_us)
        };
        Ok((count > 0, count))
    })?;

    Ok(ToolResult::json(&json!({
        "deleted_count": removed,
    })))
}

pub(super) fn parse_hex_rgba(raw: &str) -> Option<Rgba> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Rgba::new(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ))
    } else if hex.len() == 8 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
        Some(Rgba::new(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            f32::from(a) / 255.0,
        ))
    } else {
        None
    }
}

// =============================================================================
// Phase 7 Pro NLE Tools (Keyframes, WGSL Effects, Log/.cube LUT, FCPXML/EDL, Proxy)
// =============================================================================

pub(super) fn tool_set_keyframes(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let channel_opt = match opt_str(args, "channel")? {
        Some(ch) => Some(match ch.trim().to_ascii_lowercase().as_str() {
            "scale" => KeyframeChannel::Scale,
            "x" => KeyframeChannel::X,
            "y" => KeyframeChannel::Y,
            "rotation" | "rotation_deg" => KeyframeChannel::RotationDeg,
            "opacity" => KeyframeChannel::Opacity,
            "volume" | "volume_db" => KeyframeChannel::VolumeDb,
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "channel",
                    message: format!("unknown keyframe channel '{other}'"),
                });
            }
        }),
        None => None,
    };

    let mut parsed_points: Vec<(Micros, f32, EasingKind)> = Vec::new();
    if let Some(arr) = args.get("points").and_then(Value::as_array) {
        for item in arr {
            let t_s = item
                .get("time_s")
                .and_then(Value::as_f64)
                .ok_or(McpToolError::MissingArg("points[].time_s"))?;
            let val = item
                .get("value")
                .and_then(Value::as_f64)
                .ok_or(McpToolError::MissingArg("points[].value"))? as f32;
            let easing = match item
                .get("easing")
                .and_then(Value::as_str)
                .unwrap_or("ease_in_out")
            {
                "linear" => EasingKind::Linear,
                "hold" => EasingKind::Hold,
                "ease_in" => EasingKind::EaseIn,
                "ease_out" => EasingKind::EaseOut,
                _ => EasingKind::EaseInOut,
            };
            parsed_points.push((secs_to_us("time_s", t_s)?, val, easing));
        }
    }

    let count = mutate_active(host, draft_token, "Set keyframes", |project, _| {
        let Some(clip) = project.clip_mut(&clip_id) else {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        };
        if clear {
            if let Some(ch) = channel_opt {
                if let Some(kf) = clip.keyframes.as_mut() {
                    kf.track_mut(ch).points.clear();
                    if kf.is_empty() {
                        clip.keyframes = None;
                    }
                }
            } else {
                clip.keyframes = None;
            }
            return Ok((true, 0usize));
        }
        let ch = channel_opt.ok_or(McpToolError::MissingArg("channel"))?;
        let kf = clip.keyframes.get_or_insert_with(ClipKeyframes::default);
        let track = kf.track_mut(ch);
        for &(t_us, val, easing) in &parsed_points {
            track.set_point(t_us, val, easing);
        }
        Ok((true, track.points.len()))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "point_count": count,
    })))
}

pub(super) fn tool_set_effects(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let blend_mode = match opt_str(args, "blend_mode")? {
        Some(raw) => Some(BlendMode::from_str_loose(raw).ok_or_else(|| {
            McpToolError::InvalidArg {
                name: "blend_mode",
                message: format!(
                    "unknown blend_mode '{raw}' (use normal, multiply, screen, or add)"
                ),
            }
        })?),
        None => None,
    };
    let rotation_deg = opt_f64(args, "rotation_deg")?.map(|v| v as f32);
    let vignette = opt_f64(args, "vignette")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let film_grain = opt_f64(args, "film_grain")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let bloom = opt_f64(args, "bloom")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let chromatic_aberration =
        opt_f64(args, "chromatic_aberration")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let glitch = opt_f64(args, "glitch")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let light_leak = opt_f64(args, "light_leak")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let camera_shake = opt_f64(args, "camera_shake")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let vhs = opt_f64(args, "vhs")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let blur_radius = opt_f64(args, "blur_radius")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let corner_radius = opt_f64(args, "corner_radius")?.map(|v| (v as f32).clamp(0.0, 0.5));
    let chroma_enabled = opt_bool(args, "chroma_key_enabled")?;
    let chroma_color = match opt_str(args, "chroma_key_color")? {
        Some(hex) => Some(parse_hex_rgba(hex).ok_or_else(|| McpToolError::InvalidArg {
            name: "chroma_key_color",
            message: format!("invalid hex color '{hex}'"),
        })?),
        None => None,
    };
    let chroma_tol = opt_f64(args, "chroma_key_tolerance")?.map(|v| (v as f32).clamp(0.02, 0.8));
    let chroma_soft = opt_f64(args, "chroma_key_softness")?.map(|v| (v as f32).clamp(0.01, 0.4));

    // Support multi-region `delogos: [{ x, y, w, h, feather?, mode? }, ...]` (up to 4 simultaneous
    // GPU watermark removal boxes per clip).
    let delogos_list = parse_delogos_arg(args, "delogos")?;

    // Support both nested `delogo: { enabled, x, y, w, h, feather, mode }` and flat `delogo_*` args.
    let delogo_obj = args.get("delogo").and_then(Value::as_object);
    let delogo_enabled = delogo_obj
        .and_then(|o| o.get("enabled").and_then(Value::as_bool))
        .or(opt_bool(args, "delogo_enabled")?);
    let delogo_x = delogo_obj
        .and_then(|o| o.get("x").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_x")?)
        .map(|v| (v as f32).clamp(0.0, 0.995));
    let delogo_y = delogo_obj
        .and_then(|o| o.get("y").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_y")?)
        .map(|v| (v as f32).clamp(0.0, 0.995));
    let delogo_w = delogo_obj
        .and_then(|o| o.get("w").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_w")?)
        .map(|v| (v as f32).clamp(0.004, 1.0));
    let delogo_h = delogo_obj
        .and_then(|o| o.get("h").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_h")?)
        .map(|v| (v as f32).clamp(0.004, 1.0));
    let delogo_feather = delogo_obj
        .and_then(|o| o.get("feather").and_then(Value::as_f64))
        .or(opt_f64(args, "delogo_feather")?)
        .map(|v| (v as f32).clamp(0.001, 0.08));
    let delogo_mode = delogo_obj
        .and_then(|o| o.get("mode").and_then(Value::as_str))
        .or(opt_str(args, "delogo_mode")?)
        .map(DelogoMode::from_name);
    let has_delogo_geom = delogo_x.is_some()
        || delogo_y.is_some()
        || delogo_w.is_some()
        || delogo_h.is_some()
        || delogo_feather.is_some()
        || delogo_mode.is_some();

    let (delogo_count, final_blend_mode) =
        mutate_active(host, draft_token, "Set GPU effects", |project, _| {
            let Some(clip) = project.clip_mut(&clip_id) else {
                return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
            };
            if clear {
                clip.effects = None;
                return Ok((true, (0usize, BlendMode::Normal)));
            }
            let fx = clip.effects.get_or_insert_with(ClipEffects::default);
            if let Some(bm) = blend_mode {
                fx.blend_mode = bm;
            }
            if let Some(v) = rotation_deg {
                fx.rotation_deg = v;
            }
        if let Some(v) = vignette {
            fx.vignette = v;
        }
        if let Some(v) = film_grain {
            fx.film_grain = v;
        }
        if let Some(v) = bloom {
            fx.bloom = v;
        }
        if let Some(v) = chromatic_aberration {
            fx.chromatic_aberration = v;
        }
        if let Some(v) = glitch {
            fx.glitch = v;
        }
        if let Some(v) = light_leak {
            fx.light_leak = v;
        }
        if let Some(v) = camera_shake {
            fx.camera_shake = v;
        }
        if let Some(v) = vhs {
            fx.vhs = v;
        }
        if let Some(v) = blur_radius {
            fx.blur_radius = v;
        }
        if let Some(v) = corner_radius {
            fx.corner_radius = v;
        }
        if let Some(v) = chroma_enabled {
            fx.chroma_key_enabled = v;
        }
        if let Some(c) = chroma_color {
            fx.chroma_key_color = c;
        }
        if let Some(v) = chroma_tol {
            fx.chroma_key_tolerance = v;
        }
        if let Some(v) = chroma_soft {
            fx.chroma_key_softness = v;
        }
        if let Some(ref regions) = delogos_list {
            fx.set_delogos(regions);
        } else if delogo_enabled == Some(false) {
            fx.set_delogos(&[]);
        } else if delogo_enabled == Some(true) || has_delogo_geom {
            let region = fx.delogo.get_or_insert_with(DelogoRegion::default);
            if let Some(v) = delogo_x {
                region.x = v;
            }
            if let Some(v) = delogo_y {
                region.y = v;
            }
            if let Some(v) = delogo_w {
                region.w = v;
            }
            if let Some(v) = delogo_h {
                region.h = v;
            }
            if let Some(v) = delogo_feather {
                region.feather = v;
            }
            if let Some(m) = delogo_mode {
                region.mode = m;
            }
        }
        let count = fx.all_delogos().len();
        let active_blend = fx.blend_mode;
        if fx.is_identity() {
            clip.effects = None;
        }
        Ok((true, (count, active_blend)))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "updated": true,
        "delogo_count": delogo_count,
        "blend_mode": final_blend_mode.as_str(),
    })))
}

pub(super) fn tool_set_lut(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let log_profile = opt_str(args, "log_profile")?.map(LogProfile::from_name);
    let custom_lut_path = opt_str(args, "custom_lut_path")?.map(|s| s.trim().to_string());
    let lut_intensity = opt_f64(args, "lut_intensity")?.map(|v| (v as f32).clamp(0.0, 1.0));

    if let Some(ref p) = custom_lut_path
        && !p.is_empty()
    {
        gpu_compositor::load_cube_lut_file(Path::new(p)).map_err(|e| {
            McpToolError::InvalidArg {
                name: "custom_lut_path",
                message: e,
            }
        })?;
    }

    mutate_active(host, draft_token, "Set LUT / Log profile", |project, _| {
        let Some(clip) = project.clip_mut(&clip_id) else {
            return Err(McpToolError::ClipNotFound(clip_id.as_str().to_string()));
        };
        if clear {
            clip.color_pipeline = None;
            return Ok((true, ()));
        }
        let cp = clip.color_pipeline.get_or_insert_with(ColorPipeline::default);
        if let Some(lp) = log_profile {
            cp.log_profile = lp;
        }
        if let Some(ref p) = custom_lut_path {
            cp.custom_lut_path = (!p.is_empty()).then(|| p.clone());
        }
        if let Some(intensity) = lut_intensity {
            cp.lut_intensity = intensity;
        }
        if cp.is_identity() {
            clip.color_pipeline = None;
        }
        Ok((true, ()))
    })?;

    Ok(ToolResult::json(&json!({
        "clip_id": clip_id.as_str(),
        "updated": true,
    })))
}

pub(super) fn tool_export_interchange(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let fmt = req_str(args, "format")?.trim().to_ascii_lowercase();
    let out_raw = req_str(args, "output_path")?.trim();
    if out_raw.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "output_path",
            message: "output_path cannot be empty".to_string(),
        });
    }
    let ctx = snapshot_active(host, draft_token)?;
    let content = match fmt.as_str() {
        "fcpxml" => export_fcpxml(&ctx.project),
        "edl" => export_edl(&ctx.project),
        other => {
            return Err(McpToolError::InvalidArg {
                name: "format",
                message: format!("unsupported interchange format '{other}' (use fcpxml or edl)"),
            });
        }
    };
    let out_path = PathBuf::from(out_raw);
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&out_path, content.as_bytes())
        .map_err(|e| McpToolError::OperationFailed(format!("failed to write {fmt}: {e}")))?;

    Ok(ToolResult::json(&json!({
        "format": fmt,
        "output_path": out_path.to_string_lossy(),
        "bytes": content.len(),
    })))
}

pub(super) fn tool_generate_proxies(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let ctx = snapshot_active(host, draft_token)?;
    let filter_ids: Option<HashSet<String>> = args
        .get("asset_ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        });

    let proxy_dir = host.state().cache_dir.as_ref().map(|d| d.join("proxies"));
    let mut generated = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();

    for asset in &ctx.project.assets {
        if asset.kind != MediaKind::Video {
            continue;
        }
        if let Some(ref set) = filter_ids
            && !set.contains(asset.id.as_str())
        {
            continue;
        }
        if !needs_proxy(asset.width, asset.height) {
            skipped.push(json!({
                "asset_id": asset.id.as_str(),
                "reason": "already <= 720p",
            }));
            continue;
        }
        match generate_720p_proxy(Path::new(&asset.path), proxy_dir.as_deref()) {
            Ok(proxy_path) => generated.push(json!({
                "asset_id": asset.id.as_str(),
                "proxy_path": proxy_path.to_string_lossy(),
            })),
            Err(e) => errors.push(json!({
                "asset_id": asset.id.as_str(),
                "error": e.to_string(),
            })),
        }
    }

    Ok(ToolResult::json(&json!({
        "generated": generated,
        "skipped": skipped,
        "errors": errors,
    })))
}

// =============================================================================
// Phase 8 AI-Native Platform Tools (Visual Critique, Auto-Reframe, Multi-Agent Studio)
// =============================================================================

pub(super) fn parse_aspect_arg(raw: &str) -> Result<AspectPreset, McpToolError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "9:16" | "vertical" | "portrait" => Ok(AspectPreset::Vertical9x16),
        "16:9" | "widescreen" | "landscape" | "horizontal" => Ok(AspectPreset::Widescreen16x9),
        "1:1" | "square" => Ok(AspectPreset::Square1x1),
        "4:5" => Ok(AspectPreset::Portrait4x5),
        other => Err(McpToolError::InvalidArg {
            name: "aspect",
            message: format!("unsupported aspect '{other}' (use 9:16, 16:9, 1:1, or 4:5)"),
        }),
    }
}

pub(super) fn tool_visual_critique(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let auto_fix = opt_bool(args, "auto_fix")?.unwrap_or(false);
    let samples = args
        .get("samples")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(6)
        .clamp(1, 16);

    let ctx = snapshot_active(host, draft_token)?;
    let mut pcm_map: HashMap<AssetId, Arc<Vec<f32>>> = HashMap::new();
    for ac in ctx.project.audible_audio_clips() {
        if pcm_map.contains_key(&ac.asset_id) {
            continue;
        }
        if let Some(asset) = ctx.project.asset(&ac.asset_id)
            && let Ok(pcm) = decode_audio_48k_stereo(Path::new(&asset.path))
        {
            pcm_map.insert(ac.asset_id.clone(), Arc::new(pcm));
        }
    }
    let pcm_opt = (!pcm_map.is_empty()).then_some(&pcm_map);
    let before = audit_project_visual_and_audio(&ctx.project, pcm_opt, ctx.decode_backend, samples)
        .map_err(|e| McpToolError::OperationFailed(format!("visual critique failed: {e}")))?;

    if !auto_fix || before.issues.is_empty() {
        return Ok(ToolResult::json(&json!({
            "score": before.score,
            "sampled_frames": before.sampled_frames,
            "integrated_lufs": before.integrated_lufs,
            "issues": before.issues,
            "summary": before.summary,
            "auto_fixed": false,
        })));
    }

    let repairs = mutate_active(host, draft_token, "Visual self-critique repair", |project, _| {
        let actions = apply_self_critique_fixes(project, &before, pcm_opt);
        Ok((!actions.is_empty(), actions))
    })?;

    let after_ctx = snapshot_active(host, draft_token)?;
    let after =
        audit_project_visual_and_audio(&after_ctx.project, pcm_opt, after_ctx.decode_backend, samples)
            .unwrap_or_else(|_| before.clone());

    Ok(ToolResult::json(&json!({
        "score_before": before.score,
        "score_after": after.score,
        "repairs": repairs,
        "issues_remaining": after.issues,
        "summary": after.summary,
        "auto_fixed": !repairs.is_empty(),
    })))
}

pub(super) fn tool_auto_reframe(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let aspect = parse_aspect_arg(req_str(args, "aspect")?)?;
    let track_subject = opt_bool(args, "track_subject")?.unwrap_or(true);
    let backend = host.state().decode_backend;

    let report = mutate_active(host, draft_token, "Smart Auto-Reframe", |project, _| {
        let rep = auto_reframe_project(project, aspect, track_subject, backend);
        Ok((true, rep))
    })?;

    Ok(ToolResult::json(&json!({
        "target_width": report.target_width,
        "target_height": report.target_height,
        "reframed_clip_count": report.reframed_clips.len(),
        "total_keyframes_created": report.total_keyframes_created,
        "titles_adjusted": report.titles_adjusted,
        "captions_adjusted": report.captions_adjusted,
    })))
}

pub(super) fn tool_multi_agent_studio(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let brief = opt_str(args, "brief")?.unwrap_or("").to_string();
    let target_aspect = opt_str(args, "aspect")?.map(parse_aspect_arg).transpose()?;
    let auto_fix = opt_bool(args, "auto_fix")?.unwrap_or(true);
    let ctx = snapshot_active(host, draft_token)?;
    let presence_host = draft_token.is_none().then_some(host);

    // Run outside the host mutex so each specialist emits live AgentPresence cursors without deadlock.
    let mut working = (*ctx.project).clone();
    let report = crate::studio::run_multi_agent_studio(
        &mut working,
        &brief,
        target_aspect,
        auto_fix,
        ctx.decode_backend,
        presence_host,
    );

    if report.changed {
        mutate_active(host, draft_token, "Multi-Agent Studio", |project, _| {
            *project = working.clone();
            Ok((true, ()))
        })?;
    }

    Ok(ToolResult::json(&json!({
        "changed": report.changed,
        "critique_before": report.critique_before,
        "critique_after": report.critique_after,
        "steps": report.steps,
        "summary_en": report.summary_en,
        "summary_zh": report.summary_zh,
    })))
}

// =============================================================================
// Explicit Draft Session Tools
// =============================================================================

pub(super) fn tool_begin_draft(host: &SharedProjectHost, args: &Value) -> Result<ToolResult, McpToolError> {
    let token_opt = opt_str(args, "token")?.map(str::to_string);
    let mut guard = host.state();
    let live = Arc::clone(guard.history.current());
    let base_rev = guard.history.current_revision();
    let token = guard.drafts.begin_draft(token_opt, &live, base_rev);

    Ok(ToolResult::json(&json!({
        "draft_token": token,
        "base_revision": base_rev,
    })))
}

pub(super) fn tool_commit_draft(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let token = opt_str(args, "token")?
        .or(draft_token)
        .ok_or(McpToolError::MissingArg("token"))?
        .to_string();
    let label = opt_str(args, "label")?.unwrap_or("MCP draft").to_string();

    let mut guard = host.state();
    let HostState {
        history, drafts, ..
    } = &mut *guard;
    let changed = drafts.commit_draft(&token, history, &label)?;
    let rev = history.current_revision();

    Ok(ToolResult::json(&json!({
        "draft_token": token,
        "committed": true,
        "changed": changed,
        "revision": rev,
    })))
}

pub(super) fn tool_discard_draft(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let token = opt_str(args, "token")?
        .or(draft_token)
        .ok_or(McpToolError::MissingArg("token"))?
        .to_string();
    let discarded = host.discard_draft(&token);

    Ok(ToolResult::json(&json!({
        "draft_token": token,
        "discarded": discarded,
    })))
}

pub(super) fn tool_generate_tts(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let text = req_str(args, "text")?.trim().to_string();
    if text.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "text",
            message: "voiceover text cannot be empty".to_string(),
        });
    }
    let voice = opt_str(args, "voice")?.unwrap_or("auto").trim().to_string();
    let speed = opt_f64(args, "speed")?.unwrap_or(1.0).clamp(0.5, 2.0) as f32;
    let provider_str = opt_str(args, "provider")?
        .unwrap_or("local_system")
        .trim()
        .to_ascii_lowercase();
    let provider = match provider_str.as_str() {
        "local" | "local_system" | "system" => TtsProvider::LocalSystem,
        "edge" | "edge_neural" | "edge_tts" => TtsProvider::EdgeNeural,
        "aliyun" | "aliyun_dashscope" | "dashscope" | "cosyvoice" => TtsProvider::AliyunDashScope,
        "local_neural" | "kokoro" | "sherpa" | "piper" => TtsProvider::LocalNeural,
        "openai_compat" | "openai" | "cloud" => TtsProvider::OpenAiCompat,
        "custom" | "custom_plugin" | "plugin" => TtsProvider::CustomPlugin,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "provider",
                message: format!(
                    "unsupported provider '{other}' (use 'edge_neural', 'aliyun_dashscope', 'local_neural', 'openai_compat', 'local_system', or 'custom_plugin')"
                ),
            });
        }
    };
    let plugin_id = opt_str(args, "plugin_id")?.map(str::to_string);
    let instruct = opt_str(args, "instruct")?.map(str::to_string);
    let reference_audio = opt_str(args, "reference_audio")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let start_override_us = match opt_f64(args, "start")? {
        Some(s) => Some(non_neg_secs_to_us("start", s)?),
        None => None,
    };
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let enable_captions = opt_bool(args, "enable_captions")?.unwrap_or(true);
    let duck_bgm = opt_bool(args, "duck_bgm")?.unwrap_or(true);
    let cloud_base_url = opt_str(args, "base_url")?.map(str::to_string);
    let cloud_api_key = opt_str(args, "api_key")?.map(str::to_string);
    let cloud_model = opt_str(args, "model")?.map(str::to_string);

    let ctx = snapshot_active(host, draft_token)?;
    let output_path = match ctx.cache_dir.as_ref() {
        Some(dir) => {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            dir.join("tts").join(format!("tts_{ts}.wav"))
        }
        None => default_tts_output_path(&text),
    };

    let req = TtsRequest {
        text,
        provider,
        voice,
        speed,
        output_path,
        cloud_base_url,
        cloud_api_key,
        cloud_model,
        plugin_id,
        instruct,
        reference_audio,
    };
    let tts_out =
        synthesize_tts(&req).map_err(|e| McpToolError::OperationFailed(e.to_string()))?;
    let probed = probe_media(&tts_out.path)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to probe TTS wav: {e}")))?;

    let out = mutate_active(host, draft_token, "Generate TTS voiceover", |project, playhead_us| {
        let start_us = start_override_us.unwrap_or(playhead_us.max(0));
        let target_track = if let Some(ref spec) = track_spec {
            resolve_track(project, spec, TrackKind::Audio, true)?
        } else {
            // Find an unlocked audio track with no overlap at [start_us, start_us + dur],
            // or append a new audio track so we never overwrite existing dialogue/BGM.
            let end_us = start_us.saturating_add(tts_out.duration_us.max(1));
            let free = project
                .audio_tracks
                .iter()
                .find(|t| {
                    !t.locked
                        && !project.clips.iter().any(|c| {
                            c.track_id == t.id
                                && c.start_us < end_us
                                && c.end_us() > start_us
                        })
                })
                .map(|t| t.id.clone());
            match free {
                Some(tid) => tid,
                None => project.add_track(TrackKind::Audio),
            }
        };

        let name = tts_out
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "voiceover.wav".to_string());
        let asset = MediaAsset {
            id: AssetId::new(),
            path: tts_out.path.to_string_lossy().into_owned(),
            relative_path: None,
            name,
            kind: probed.kind,
            duration_us: tts_out.duration_us.max(probed.duration_us),
            width: probed.width,
            height: probed.height,
            fps: probed.fps,
            has_audio: true,
        };
        let asset_id = asset.id.clone();
        project.assets.push(asset);
        project.set_asset_transcript(asset_id.clone(), tts_out.transcript.clone());

        let inserted = project.insert_asset_at(&asset_id, Some(&target_track), start_us);
        let clip_id = inserted.first().cloned().ok_or_else(|| {
            McpToolError::OperationFailed("failed to place generated TTS clip on timeline".into())
        })?;

        if enable_captions {
            if project.captions.is_none() {
                project.enable_captions(None);
            }
            if let Some(cap) = project.captions.as_mut() {
                cap.style.y = if project.width < project.height {
                    0.76
                } else {
                    0.84
                };
            }
        }
        let ducked = if duck_bgm {
            apply_dialogue_ducking(project, -9.0)
        } else {
            0
        };

        Ok((
            true,
            json!({
                "asset_id": asset_id.as_str(),
                "clip_id": clip_id.as_str(),
                "path": tts_out.path.to_string_lossy(),
                "duration": us_to_secs(tts_out.duration_us),
                "track": track_label(project, &target_track),
                "start": us_to_secs(start_us),
                "voice": tts_out.voice_used,
                "word_count": tts_out.transcript.words.len(),
                "captions_enabled": project.captions.is_some(),
                "ducked_bgm_clips": ducked,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_list_plugins(args: &Value) -> Result<ToolResult, McpToolError> {
    let category = match opt_str(args, "category")? {
        None => None,
        Some(s) => match s.trim().to_ascii_lowercase().as_str() {
            "tts" => Some(PluginCategory::Tts),
            "delogo" | "watermark" => Some(PluginCategory::Delogo),
            "media_search" | "media" | "stock" => Some(PluginCategory::MediaSearch),
            "audio_separate" | "vocals" | "denoise" => Some(PluginCategory::AudioSeparate),
            "motion_render" | "motion" | "remotion" => Some(PluginCategory::MotionRender),
            "publish" => Some(PluginCategory::Publish),
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "category",
                    message: format!(
                        "expected 'tts', 'delogo', 'media_search', 'audio_separate', 'motion_render', or 'publish', got '{other}'"
                    ),
                });
            }
        },
    };
    let plugins = match category {
        Some(cat) => plugins_by_category(cat),
        None => all_plugins(),
    };
    let dir = default_plugins_dir();
    Ok(ToolResult::json(&json!({
        "plugins_dir": dir.to_string_lossy(),
        "count": plugins.len(),
        "plugins": plugins,
    })))
}

pub(super) fn tool_apply_storyboard(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let (spec, base_dir): (StoryboardSpec, Option<PathBuf>) =
        if let Some(path_str) = opt_str(args, "storyboard_path")? {
            let p = PathBuf::from(path_str);
            let raw = std::fs::read_to_string(&p).map_err(|e| {
                McpToolError::OperationFailed(format!(
                    "failed to read storyboard '{}': {e}",
                    p.display()
                ))
            })?;
            let parsed: StoryboardSpec = serde_json::from_str(&raw).map_err(|e| {
                McpToolError::InvalidArg {
                    name: "storyboard_path",
                    message: format!("invalid storyboard JSON in '{}': {e}", p.display()),
                }
            })?;
            let dir = p.parent().map(Path::to_path_buf);
            (parsed, dir)
        } else if let Some(obj) = args.get("storyboard").filter(|v| !v.is_null()) {
            let parsed: StoryboardSpec = serde_json::from_value(obj.clone()).map_err(|e| {
                McpToolError::InvalidArg {
                    name: "storyboard",
                    message: format!("invalid storyboard JSON: {e}"),
                }
            })?;
            (parsed, None)
        } else {
            return Err(McpToolError::MissingArg("storyboard or storyboard_path"));
        };

    let ctx = snapshot_active(host, draft_token)?;
    let tts_cache_dir = ctx.cache_dir.map(|d| d.join("tts"));

    let report = mutate_active(host, draft_token, "Apply storyboard", |project, _| {
        let rep = compile_storyboard_into_project(
            project,
            &spec,
            base_dir.as_deref(),
            tts_cache_dir.as_deref(),
        )
        .map_err(McpToolError::OperationFailed)?;
        Ok((true, rep))
    })?;

    let report_val = serde_json::to_value(&report)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to serialize report: {e}")))?;
    Ok(ToolResult::json(&report_val))
}

pub(super) fn tool_inspect_at(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let time_s = req_f64(args, "time_s")?;
    let render_frame = opt_bool(args, "render_frame")?.unwrap_or(false);
    let ctx = snapshot_active(host, draft_token)?;
    let mut info = crate::surgical::inspect_project_at(&ctx.project, time_s);

    if render_frame {
        let time_us = (time_s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros;
        let out_w = ctx.project.width.clamp(160, 1280);
        let out_h = ((u64::from(out_w) * u64::from(ctx.project.height.max(1)))
            / u64::from(ctx.project.width.max(1)))
        .clamp(90, 1280) as u32;
        let mut pool = TimelineDecoderPool::new(DecodeBackend::Auto);
        let mut compositor = GpuCompositor::new_headless()
            .map_err(|e| McpToolError::OperationFailed(format!("GPU init failed: {e}")))?;
        let resolved = pool
            .resolve_frame_at(&ctx.project, time_us, out_w, out_h, true)
            .map_err(|e| McpToolError::OperationFailed(format!("frame resolve failed: {e}")))?;
        let rgba = render_resolved_offscreen_rgba(&mut compositor, out_w, out_h, &resolved)
            .map_err(|e| McpToolError::OperationFailed(format!("GPU render failed: {e}")))?;
        let mut rgb = Vec::with_capacity((out_w as usize) * (out_h as usize) * 3);
        for px in rgba.chunks_exact(4) {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        }
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, FRAME_JPEG_QUALITY);
        encoder
            .encode(&rgb, out_w, out_h, ColorType::Rgb8.into())
            .map_err(|e| McpToolError::OperationFailed(format!("JPEG encode failed: {e}")))?;
        if let Some(obj) = info.as_object_mut() {
            obj.insert("rendered_frame_width".into(), json!(out_w));
            obj.insert("rendered_frame_height".into(), json!(out_h));
        }
        return Ok(ToolResult {
            content: vec![
                ToolContent::Text(serde_json::to_string_pretty(&info).unwrap_or_default()),
                ToolContent::Image {
                    mime_type: "image/jpeg".to_string(),
                    base64: crate::encode_base64(&jpeg),
                },
            ],
            is_error: false,
        });
    }

    Ok(ToolResult::json(&info))
}

pub(super) fn tool_patch_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let patch: crate::surgical::ClipPatchSpec = serde_json::from_value(args.clone())
        .map_err(|e| McpToolError::InvalidArg {
            name: "patch_clip",
            message: format!("invalid clip patch payload: {e}"),
        })?;

    let project_dir = host
        .project_path()
        .as_deref()
        .and_then(resolve_project_dir_from_path);
    let fallback_cards_dir = resolve_template_cards_dir(host, project_dir.as_deref());

    let res = mutate_active(host, draft_token, "Patch clip", |project, _| {
        let (effective_cards_dir, effective_project_dir) = if project_dir.is_some() {
            (fallback_cards_dir.clone(), project_dir.clone())
        } else if let Ok(cid) = crate::surgical::resolve_target_clip_id(project, &patch) {
            resolve_clip_template_dirs(project, &cid, None, &fallback_cards_dir)
        } else {
            (fallback_cards_dir.clone(), None)
        };
        let out = crate::surgical::apply_clip_patch_with_context(
            project,
            &patch,
            Some(&effective_cards_dir),
            effective_project_dir.as_deref(),
        )
        .map_err(McpToolError::OperationFailed)?;
        Ok((true, out))
    })?;

    // Seek any open live CollieCut GUI playhead straight to the modified timestamp.
    if draft_token.is_none() {
        host.push_playback_command(PlaybackCommand::Seek(res.seek_us));
    }

    let val = serde_json::to_value(&res)
        .map_err(|e| McpToolError::OperationFailed(format!("failed to serialize patch result: {e}")))?;
    Ok(ToolResult::json(&val))
}

pub(super) fn tool_preview_range(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let start_s = req_f64(args, "start_s")?;
    let end_s = req_f64(args, "end_s")?;
    let output_path = PathBuf::from(req_str(args, "output_path")?);
    let quality = match opt_str(args, "quality")?.unwrap_or("web") {
        "high" => ExportQuality::High,
        _ => ExportQuality::Web,
    };

    let ctx = snapshot_active(host, draft_token)?;
    let start_us = (start_s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros;
    let end_us = (end_s.max(0.0) * (MICROS_PER_SEC as f64)).round() as Micros;
    let cfg = ProjectExportConfig {
        output_path: output_path.clone(),
        codec: ExportCodec::H264,
        quality,
        use_in_out: false,
        backend: DecodeBackend::Auto,
    };
    let report = timeline_engine::export_project_range(&ctx.project, start_us, end_us, &cfg, |_| {})
        .map_err(|e| McpToolError::OperationFailed(format!("preview_range export failed: {e}")))?;

    Ok(ToolResult::json(&json!({
        "output_path": output_path.to_string_lossy(),
        "start_s": start_s,
        "end_s": end_s,
        "duration_s": (end_us.saturating_sub(start_us) as f64) / (MICROS_PER_SEC as f64),
        "frames": report.frames_written,
        "bytes": report.output_bytes,
    })))
}

pub(super) fn tool_prepare_publish_kit(
    host: &SharedProjectHost,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    use std::collections::BTreeSet;

    use crate::publish_kit::{CoverCropAnchor, PreparePublishKitOptions, prepare_publish_kit};
    use speech_engine::PublishPlatform;

    let video_path = opt_str(args, "video_path")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let input_path = match opt_str(args, "project_path")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PathBuf::from(p),
        None => {
            if let Some(active_path) = host.project_path() {
                active_path
            } else if let Some(ref vid) = video_path {
                vid.clone()
            } else {
                return Err(McpToolError::InvalidArg {
                    name: "project_path",
                    message: "no active project_path on host; pass 'project_path' (project directory, .ccut.json, storyboard.json, or rendered .mp4)".to_string(),
                });
            }
        }
    };

    let out_dir = opt_str(args, "out_dir")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let platforms = match opt_string_array(args, "platforms")? {
        None => Vec::new(),
        Some(items) => {
            let mut seen = BTreeSet::new();
            let mut parsed = Vec::with_capacity(items.len());
            for raw in items {
                let platform =
                    PublishPlatform::parse_key(&raw).ok_or_else(|| McpToolError::InvalidArg {
                        name: "platforms",
                        message: format!(
                            "unknown platform '{raw}'; expected one of 'douyin', 'xiaohongshu', 'weixin_channels', 'bilibili'"
                        ),
                    })?;
                if seen.insert(platform) {
                    parsed.push(platform);
                }
            }
            parsed
        }
    };

    let overwrite = opt_bool(args, "overwrite")?.unwrap_or(false);
    let cover_at_sec = opt_f64(args, "cover_at_sec")?;
    if let Some(sec) = cover_at_sec
        && (!sec.is_finite() || sec < 0.0)
    {
        return Err(McpToolError::InvalidArg {
            name: "cover_at_sec",
            message: "must be a finite non-negative number".to_string(),
        });
    }

    let cover_crop_anchor = match opt_str(args, "cover_crop_anchor")? {
        None => CoverCropAnchor::Smart,
        Some(raw) => {
            CoverCropAnchor::parse_key(raw).ok_or_else(|| McpToolError::InvalidArg {
                name: "cover_crop_anchor",
                message: format!("expected 'smart', 'top', or 'center', got '{raw}'"),
            })?
        }
    };

    let report = prepare_publish_kit(&PreparePublishKitOptions {
        input_path,
        video_path,
        out_dir,
        platforms,
        overwrite,
        cover_at_sec,
        cover_crop_anchor,
    })
    .map_err(McpToolError::OperationFailed)?;

    Ok(ToolResult::json(&json!({
        "manifest_path": report.manifest_path.to_string_lossy(),
        "summary_path": report.summary_path.to_string_lossy(),
        "title": report.manifest.title,
        "video": report.manifest.video,
        "covers": report.manifest.covers,
        "compliance": report.manifest.compliance,
        "lyrics_excerpt": report.lyrics_excerpt,
        "platforms": report.manifest.platforms,
        "reused_existing_copy": report.reused_existing_copy,
    })))
}

pub(super) fn tool_publish_video(args: &Value) -> Result<ToolResult, McpToolError> {
    use std::collections::BTreeMap;

    use crate::publish_kit::{ExecutePublishOptions, execute_publish};
    use speech_engine::PublishPlatform;

    let manifest_raw = req_str(args, "manifest_path")?.trim();
    if manifest_raw.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "manifest_path",
            message: "must not be empty".to_string(),
        });
    }
    let manifest_path = PathBuf::from(manifest_raw);

    let platforms = match opt_string_array(args, "platforms")? {
        None => Vec::new(),
        Some(items) => {
            let mut normalized = Vec::with_capacity(items.len());
            for raw in items {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let platform =
                    PublishPlatform::parse_key(trimmed).ok_or_else(|| McpToolError::InvalidArg {
                        name: "platforms",
                        message: format!(
                            "unknown platform '{trimmed}'; expected one of 'douyin', 'xiaohongshu', 'weixin_channels', 'bilibili'"
                        ),
                    })?;
                let key = platform.as_str().to_string();
                if !normalized.contains(&key) {
                    normalized.push(key);
                }
            }
            normalized
        }
    };

    let platform_overrides = match args.get("platform_overrides") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
            }
            Some(out)
        }
        Some(_) => {
            return Err(McpToolError::InvalidArg {
                name: "platform_overrides",
                message: "expected JSON object keyed by platform name".to_string(),
            });
        }
    };

    let plugin_id = opt_str(args, "plugin_id")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let chrome_profile = opt_str(args, "chrome_profile")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if opt_bool(args, "skip_check")?.unwrap_or(false) {
        return Err(McpToolError::InvalidArg {
            name: "skip_check",
            message: "skip_check is not available over MCP; compliance failures must be resolved or confirmed in the GUI".to_string(),
        });
    }
    let skip_check = false;

    let result = execute_publish(&ExecutePublishOptions {
        manifest_path,
        plugin_id,
        platforms,
        platform_overrides,
        chrome_profile,
        skip_check,
    })
    .map_err(McpToolError::OperationFailed)?;

    Ok(ToolResult::json(&result))
}

fn resolve_project_dir_from_path(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    if path.is_dir() || path.extension().is_none() {
        Some(path.to_path_buf())
    } else {
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => Some(p.to_path_buf()),
            Some(_) => Some(PathBuf::from(".")),
            None => None,
        }
    }
}

fn resolve_template_project_dir(
    host: &SharedProjectHost,
    args: &Value,
) -> Result<Option<PathBuf>, McpToolError> {
    if let Some(raw) = opt_str(args, "project_path")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(resolve_project_dir_from_path(Path::new(raw)));
    }
    Ok(host
        .project_path()
        .as_deref()
        .and_then(resolve_project_dir_from_path))
}

fn resolve_template_cards_dir(host: &SharedProjectHost, project_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = project_dir {
        return dir.join("cards");
    }
    if let Some(cache_dir) = host.state().cache_dir.clone() {
        return cache_dir.join("svg_templates");
    }
    std::env::temp_dir().join("colliecut_svg_templates")
}

fn resolve_clip_template_dirs(
    project: &Project,
    clip_id: &ClipId,
    project_dir: Option<&Path>,
    fallback_cards_dir: &Path,
) -> (PathBuf, Option<PathBuf>) {
    if let Some(dir) = project_dir {
        return (fallback_cards_dir.to_path_buf(), Some(dir.to_path_buf()));
    }
    let existing_asset_parent = project
        .clip(clip_id)
        .and_then(|c| c.asset_id.as_ref())
        .and_then(|aid| project.asset(aid))
        .and_then(|a| Path::new(&a.path).parent().map(Path::to_path_buf))
        .filter(|p| !p.as_os_str().is_empty());
    let eff_project_dir = existing_asset_parent.as_deref().and_then(|p| {
        (p.file_name().and_then(|n| n.to_str()) == Some("cards"))
            .then(|| p.parent().map(Path::to_path_buf))
            .flatten()
    });
    let eff_cards_dir = existing_asset_parent.unwrap_or_else(|| fallback_cards_dir.to_path_buf());
    (eff_cards_dir, eff_project_dir)
}

fn parse_optional_params_map(
    args: &Value,
    name: &'static str,
) -> Result<Option<std::collections::BTreeMap<String, Value>>, McpToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            let mut out = std::collections::BTreeMap::new();
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
            }
            Ok(Some(out))
        }
        Some(_) => Err(McpToolError::InvalidArg {
            name,
            message: "expected JSON object".to_string(),
        }),
    }
}

fn parse_optional_dim(args: &Value, name: &'static str) -> Result<Option<u32>, McpToolError> {
    match opt_u64(args, name)? {
        None => Ok(None),
        Some(0) => Err(McpToolError::InvalidArg {
            name,
            message: "must be > 0".to_string(),
        }),
        Some(v) => u32::try_from(v)
            .map(Some)
            .map_err(|_| McpToolError::InvalidArg {
                name,
                message: format!("value {v} exceeds u32 range"),
            }),
    }
}

pub(super) fn tool_list_templates(
    host: &SharedProjectHost,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let project_dir = resolve_template_project_dir(host, args)?;
    let templates = media_engine::svg_templates::list_templates(project_dir.as_deref());
    let default_dir = media_engine::svg_templates::default_templates_dir();

    Ok(ToolResult::json(&json!({
        "count": templates.len(),
        "default_templates_dir": default_dir.to_string_lossy(),
        "templates": templates,
    })))
}

pub(super) fn tool_render_template(
    host: &SharedProjectHost,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let template = req_str(args, "template")?.trim();
    if template.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "template",
            message: "template cannot be empty".to_string(),
        });
    }
    let out_raw = req_str(args, "out_path")?.trim();
    if out_raw.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "out_path",
            message: "out_path cannot be empty".to_string(),
        });
    }
    let out_path = PathBuf::from(out_raw);
    let preset = opt_str(args, "preset")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let params = parse_optional_params_map(args, "params")?.unwrap_or_default();
    let width = parse_optional_dim(args, "width")?;
    let height = parse_optional_dim(args, "height")?;
    let project_dir = resolve_template_project_dir(host, args)?;

    let (rendered_w, rendered_h, warnings) = media_engine::svg_templates::render_template_to_file(
        template,
        preset.as_deref(),
        &params,
        width,
        height,
        &out_path,
        project_dir.as_deref(),
    )
    .map_err(|e| McpToolError::OperationFailed(format!("render_template failed: {e}")))?;

    Ok(ToolResult::json(&json!({
        "path": out_path.to_string_lossy(),
        "template": template,
        "preset": preset,
        "width": rendered_w,
        "height": rendered_h,
        "warnings": warnings,
    })))
}

pub(super) fn tool_add_template_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let template = req_str(args, "template")?.trim().to_string();
    if template.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "template",
            message: "template cannot be empty".to_string(),
        });
    }
    let preset = opt_str(args, "preset")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let params = parse_optional_params_map(args, "params")?.unwrap_or_default();
    let start_us = non_neg_secs_to_us("start", req_f64(args, "start")?)?;
    let dur_us = secs_to_us("duration", req_f64(args, "duration")?)?;
    if dur_us <= 0 {
        return Err(McpToolError::InvalidArg {
            name: "duration",
            message: "duration must be positive".to_string(),
        });
    }
    let track_spec = opt_str(args, "track")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("V2")
        .to_string();
    let fade_in_us = opt_f64(args, "fade_in")?
        .map(|s| non_neg_secs_to_us("fade_in", s))
        .transpose()?;
    let fade_out_us = opt_f64(args, "fade_out")?
        .map(|s| non_neg_secs_to_us("fade_out", s))
        .transpose()?;
    let req_width = parse_optional_dim(args, "width")?;
    let req_height = parse_optional_dim(args, "height")?;

    let project_dir = host
        .project_path()
        .as_deref()
        .and_then(resolve_project_dir_from_path);
    let cards_dir = resolve_template_cards_dir(host, project_dir.as_deref());

    let (seek_us, payload) = mutate_active(host, draft_token, "Add template clip", |project, _| {
        let w = req_width.unwrap_or(project.width);
        let h = req_height.unwrap_or(project.height);
        let binding = project_model::SvgTemplateBinding {
            template: template.clone(),
            preset: preset.clone(),
            width: w,
            height: h,
            params: params.clone(),
        };

        let (svg_path, warnings) = media_engine::svg_templates::materialize_template_svg(
            &binding,
            &cards_dir,
            project_dir.as_deref(),
        )
        .map_err(|e| McpToolError::OperationFailed(format!("failed to render template '{template}': {e}")))?;

        let asset_id =
            crate::surgical::register_or_reuse_svg_template_asset(project, &svg_path, w, h);
        let target_track = resolve_track(project, &track_spec, TrackKind::Video, true)?;
        let final_dur_us = dur_us.max(project.min_clip_duration_us());

        let mut clip = Clip::new(
            target_track.clone(),
            ClipKind::Image,
            Some(asset_id.clone()),
            start_us,
            final_dur_us,
        );
        clip.svg_template = Some(binding.clone());
        if let Some(fi) = fade_in_us {
            clip.fade_in_us = fi;
        }
        if let Some(fo) = fade_out_us {
            clip.fade_out_us = fo;
        }
        clip.clamp_fades();
        let cid = clip.id.clone();

        project.clips.push(clip);
        project.resolve_overlaps(&HashSet::from([cid.clone()]));

        let tr_label = track_label(project, &target_track);
        let out = json!({
            "clip_id": cid.as_str(),
            "asset_id": asset_id.as_str(),
            "path": svg_path.to_string_lossy(),
            "track": tr_label,
            "start": us_to_secs(start_us),
            "end": us_to_secs(start_us.saturating_add(final_dur_us)),
            "duration": us_to_secs(final_dur_us),
            "svg_template": binding,
            "warnings": warnings,
        });
        Ok((true, (start_us, out)))
    })?;

    if draft_token.is_none() {
        host.push_playback_command(PlaybackCommand::Seek(seek_us));
    }

    Ok(ToolResult::json(&payload))
}

pub(super) fn tool_update_clip_template(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_clip_id = req_str(args, "clip_id")?.trim();
    if raw_clip_id.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "clip_id",
            message: "clip_id cannot be empty".to_string(),
        });
    }
    let clip_id = ClipId::from_string(raw_clip_id);
    let preset = opt_str(args, "preset")?.map(str::to_string);
    let params_patch = parse_optional_params_map(args, "params")?;

    let project_dir = host
        .project_path()
        .as_deref()
        .and_then(resolve_project_dir_from_path);
    let fallback_cards_dir = resolve_template_cards_dir(host, project_dir.as_deref());

    let (seek_us, payload) =
        mutate_active(host, draft_token, "Update clip template", |project, _| {
            let (prev_binding, prev_asset_id) = {
                let c = project
                    .clip(&clip_id)
                    .ok_or_else(|| McpToolError::ClipNotFound(clip_id.as_str().to_string()))?;
                (c.svg_template.clone(), c.asset_id.clone())
            };
            let (effective_cards_dir, effective_project_dir) = resolve_clip_template_dirs(
                project,
                &clip_id,
                project_dir.as_deref(),
                &fallback_cards_dir,
            );

            let (svg_path, warnings) = crate::surgical::apply_template_update_to_project(
                project,
                &clip_id,
                preset.clone(),
                params_patch.as_ref(),
                &effective_cards_dir,
                effective_project_dir.as_deref(),
            )
            .map_err(McpToolError::OperationFailed)?;

            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.as_str().to_string()))?;
            let changed =
                prev_binding != clip.svg_template || prev_asset_id != clip.asset_id;
            let tr_label = track_label(project, &clip.track_id);
            let out = json!({
                "clip_id": clip.id.as_str(),
                "asset_id": clip.asset_id.as_ref().map(AssetId::as_str),
                "path": svg_path.to_string_lossy(),
                "track": tr_label,
                "start": us_to_secs(clip.start_us),
                "end": us_to_secs(clip.end_us()),
                "svg_template": clip.svg_template,
                "warnings": warnings,
            });
            Ok((changed, (clip.start_us, out)))
        })?;

    if draft_token.is_none() {
        host.push_playback_command(PlaybackCommand::Seek(seek_us));
    }

    Ok(ToolResult::json(&payload))
}

// =============================================================================
// Global Asset Library & Asset Memory Tools (library_config, library_add_root,
// library_scan, library_search, library_remember)
// =============================================================================

fn parse_delogos_arg(
    args: &Value,
    name: &'static str,
) -> Result<Option<Vec<DelogoRegion>>, McpToolError> {
    match args.get(name) {
        Some(Value::Array(arr)) => {
            let mut regions = Vec::with_capacity(arr.len().min(4));
            for item in arr.iter().take(4) {
                let Some(obj) = item.as_object() else {
                    return Err(McpToolError::InvalidArg {
                        name,
                        message: format!("each element of '{name}' must be an object"),
                    });
                };
                let mut reg = DelogoRegion::default();
                if let Some(v) = obj.get("x").and_then(Value::as_f64)
                    && v.is_finite()
                {
                    reg.x = (v as f32).clamp(0.0, 0.995);
                }
                if let Some(v) = obj.get("y").and_then(Value::as_f64)
                    && v.is_finite()
                {
                    reg.y = (v as f32).clamp(0.0, 0.995);
                }
                if let Some(v) = obj.get("w").and_then(Value::as_f64)
                    && v.is_finite()
                {
                    reg.w = (v as f32).clamp(0.004, 1.0);
                }
                if let Some(v) = obj.get("h").and_then(Value::as_f64)
                    && v.is_finite()
                {
                    reg.h = (v as f32).clamp(0.004, 1.0);
                }
                if let Some(v) = obj.get("feather").and_then(Value::as_f64)
                    && v.is_finite()
                {
                    reg.feather = (v as f32).clamp(0.001, 0.08);
                }
                if let Some(m) = obj.get("mode").and_then(Value::as_str) {
                    reg.mode = DelogoMode::from_name(m);
                }
                regions.push(reg);
            }
            Ok(Some(regions))
        }
        Some(Value::Null) | None => Ok(None),
        Some(_) => Err(McpToolError::InvalidArg {
            name,
            message: format!("'{name}' must be an array of delogo region objects"),
        }),
    }
}

fn parse_library_ranges_arg(
    args: &Value,
    name: &'static str,
) -> Result<Option<Vec<LibraryClipRange>>, McpToolError> {
    match args.get(name) {
        Some(Value::Array(arr)) => {
            let mut ranges = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(obj) = item.as_object() else {
                    return Err(McpToolError::InvalidArg {
                        name,
                        message: format!("each element of '{name}' must be an object"),
                    });
                };
                let start = obj
                    .get("start")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| McpToolError::InvalidArg {
                        name,
                        message: "each range requires a finite numeric 'start'".to_string(),
                    })?;
                let end = obj
                    .get("end")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| McpToolError::InvalidArg {
                        name,
                        message: "each range requires a finite numeric 'end'".to_string(),
                    })?;
                if start < 0.0 || end <= start {
                    return Err(McpToolError::InvalidArg {
                        name,
                        message: format!(
                            "invalid range [{start:.3}, {end:.3}]: expected 0 <= start < end"
                        ),
                    });
                }
                let label = match obj.get("label") {
                    None | Some(Value::Null) => String::new(),
                    Some(v) => v
                        .as_str()
                        .ok_or_else(|| McpToolError::InvalidArg {
                            name,
                            message: "range 'label' must be a string".to_string(),
                        })?
                        .trim()
                        .to_string(),
                };
                let mood = match obj.get("mood") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(
                        v.as_str()
                            .ok_or_else(|| McpToolError::InvalidArg {
                                name,
                                message: "range 'mood' must be a string".to_string(),
                            })?
                            .trim()
                            .to_string(),
                    )
                    .filter(|s| !s.is_empty()),
                };
                ranges.push(LibraryClipRange {
                    start,
                    end,
                    label,
                    mood,
                });
            }
            Ok(Some(ranges))
        }
        Some(Value::Null) | None => Ok(None),
        Some(_) => Err(McpToolError::InvalidArg {
            name,
            message: format!("'{name}' must be an array of range objects"),
        }),
    }
}

pub(super) fn tool_library_config(args: &Value) -> Result<ToolResult, McpToolError> {
    let default_dir = opt_str(args, "default_dir")?;
    let reset_default = opt_bool(args, "reset_default")?.unwrap_or(false);

    if reset_default && default_dir.is_some() {
        return Err(McpToolError::InvalidArg {
            name: "reset_default",
            message: "cannot pass both 'default_dir' and 'reset_default=true'".to_string(),
        });
    }

    let store = AssetLibraryStore::open_default()
        .map_err(|e| McpToolError::OperationFailed(format!("failed to open asset library: {e}")))?;

    let report = if reset_default {
        store.reset_default_dir()
    } else if let Some(raw_dir) = default_dir {
        let trimmed = raw_dir.trim();
        if trimmed.is_empty() {
            return Err(McpToolError::InvalidArg {
                name: "default_dir",
                message: "default_dir cannot be empty".to_string(),
            });
        }
        store.set_default_dir(Path::new(trimmed))
    } else {
        store.config_report()
    }
    .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    Ok(ToolResult::json(&json!(report)))
}

pub(super) fn tool_library_add_root(args: &Value) -> Result<ToolResult, McpToolError> {
    let raw_path = opt_str(args, "path")?;
    if let Some(p) = raw_path
        && p.trim().is_empty()
    {
        return Err(McpToolError::InvalidArg {
            name: "path",
            message: "path cannot be empty".to_string(),
        });
    }
    let label = opt_str(args, "label")?;

    let store = AssetLibraryStore::open_default()
        .map_err(|e| McpToolError::OperationFailed(format!("failed to open asset library: {e}")))?;
    let root = store
        .add_root(raw_path.map(|p| Path::new(p.trim())), label)
        .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    Ok(ToolResult::json(&json!(root)))
}

pub(super) fn tool_library_scan(args: &Value) -> Result<ToolResult, McpToolError> {
    let raw_path = opt_str(args, "path")?;
    if let Some(p) = raw_path
        && p.trim().is_empty()
    {
        return Err(McpToolError::InvalidArg {
            name: "path",
            message: "path cannot be empty".to_string(),
        });
    }
    let fast = opt_bool(args, "fast")?.unwrap_or(false);

    let store = AssetLibraryStore::open_default()
        .map_err(|e| McpToolError::OperationFailed(format!("failed to open asset library: {e}")))?;
    let report = store
        .scan(raw_path.map(|p| Path::new(p.trim())), fast)
        .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    Ok(ToolResult::json(&json!(report)))
}

pub(super) fn tool_library_search(args: &Value) -> Result<ToolResult, McpToolError> {
    let query = opt_str(args, "query")?.map(str::to_string);
    let orientation = match opt_str(args, "orientation")? {
        Some(raw) => {
            let norm = raw.trim().to_ascii_lowercase();
            match norm.as_str() {
                "landscape" | "portrait" | "square" => Some(norm),
                other => {
                    return Err(McpToolError::InvalidArg {
                        name: "orientation",
                        message: format!(
                            "unknown orientation '{other}' (expected landscape, portrait, or square)"
                        ),
                    });
                }
            }
        }
        None => None,
    };
    let kind = match opt_str(args, "kind")? {
        Some(raw) => {
            let norm = raw.trim().to_ascii_lowercase();
            match norm.as_str() {
                "video" | "image" | "audio" => Some(norm),
                other => {
                    return Err(McpToolError::InvalidArg {
                        name: "kind",
                        message: format!("unknown kind '{other}' (expected video, image, or audio)"),
                    });
                }
            }
        }
        None => None,
    };
    let tag = opt_str(args, "tag")?.map(str::to_string);
    let min_duration = opt_f64(args, "min_duration")?;
    if let Some(d) = min_duration
        && d < 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "min_duration",
            message: "min_duration must be non-negative".to_string(),
        });
    }
    let max_duration = opt_f64(args, "max_duration")?;
    if let Some(d) = max_duration
        && d < 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "max_duration",
            message: "max_duration must be non-negative".to_string(),
        });
    }
    if let (Some(min_d), Some(max_d)) = (min_duration, max_duration)
        && min_d > max_d
    {
        return Err(McpToolError::InvalidArg {
            name: "max_duration",
            message: "max_duration must be >= min_duration".to_string(),
        });
    }
    let has_delogo = opt_bool(args, "has_delogo")?.unwrap_or(false);
    let limit = opt_u64(args, "limit")?.map(|v| v as usize).unwrap_or(50);

    if !default_library_db_path().is_file() {
        return Ok(ToolResult::json(&json!({
            "count": 0,
            "items": [],
        })));
    }

    let store = AssetLibraryStore::open_default()
        .map_err(|e| McpToolError::OperationFailed(format!("failed to open asset library: {e}")))?;
    let items = store
        .search(&LibrarySearchQuery {
            query,
            orientation,
            kind,
            tag,
            min_duration,
            max_duration,
            has_delogo,
            include_missing: false,
            limit,
        })
        .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    Ok(ToolResult::json(&json!({
        "count": items.len(),
        "items": items,
    })))
}

pub(super) fn tool_library_remember(args: &Value) -> Result<ToolResult, McpToolError> {
    let raw_path = req_str(args, "path")?.trim();
    if raw_path.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "path",
            message: "path cannot be empty".to_string(),
        });
    }

    let update = AssetMemoryUpdate {
        tags: opt_string_array(args, "tags")?,
        replace_tags: opt_bool(args, "replace_tags")?.unwrap_or(false),
        clear_tags: opt_bool(args, "clear_tags")?.unwrap_or(false),
        notes: opt_str(args, "notes")?.map(str::to_string),
        delogos: parse_delogos_arg(args, "delogos")?,
        clear_delogos: opt_bool(args, "clear_delogos")?.unwrap_or(false),
        ranges: parse_library_ranges_arg(args, "ranges")?,
        replace_ranges: opt_bool(args, "replace_ranges")?.unwrap_or(false),
        clear_ranges: opt_bool(args, "clear_ranges")?.unwrap_or(false),
    };

    let store = AssetLibraryStore::open_default()
        .map_err(|e| McpToolError::OperationFailed(format!("failed to open asset library: {e}")))?;
    let mem = store
        .remember_asset(Path::new(raw_path), &update)
        .map_err(|e| McpToolError::OperationFailed(e.to_string()))?;

    Ok(ToolResult::json(&json!({
        "path": normalize_library_path(Path::new(raw_path)).to_string_lossy(),
        "content_hash": mem.content_hash,
        "mood_tags": mem.mood_tags,
        "notes": mem.notes,
        "delogos": mem.delogos,
        "ranges": mem.ranges,
        "updated_at": mem.updated_at,
    })))
}

fn format_review_timecode_and_frame(time_us: Micros, fps: FrameRate) -> (String, u64) {
    let clamped_us = time_us.max(0) as i128;
    let fps_num = fps.num.max(1) as i128;
    let fps_den = fps.den.max(1) as i128;
    let nominal_fps = ((fps_num as f64) / (fps_den as f64)).round().max(1.0) as u64;
    let denom = (MICROS_PER_SEC as i128) * fps_den;
    let frame_index = ((clamped_us * fps_num + denom / 2) / denom).max(0) as u64;

    let ff = frame_index % nominal_fps;
    let total_secs = frame_index / nominal_fps;
    let ss = total_secs % 60;
    let mm = (total_secs / 60) % 60;
    let hh = total_secs / 3600;
    (format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}"), frame_index)
}

fn effective_review_snapshot_time_us(project: &Project, time_us: Micros, dur_us: Micros) -> Micros {
    let clamped = time_us.max(0);
    if clamped == dur_us
        && dur_us > 0
        && project
            .clips
            .iter()
            .any(|c| c.start_us <= clamped && c.end_us() == dur_us && c.duration_us > 0)
    {
        (clamped - 1).max(0)
    } else {
        clamped
    }
}

fn resolve_review_asset_path(asset: &MediaAsset, project_dir: Option<&Path>) -> Option<PathBuf> {
    let p = PathBuf::from(&asset.path);
    if p.is_absolute() {
        if p.is_file() {
            return Some(p);
        }
    } else {
        if let Some(dir) = project_dir {
            let joined = dir.join(&p);
            if joined.is_file() {
                return Some(joined);
            }
        }
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(ref rel) = asset.relative_path
        && let Some(dir) = project_dir
    {
        let joined = dir.join(rel);
        if joined.is_file() {
            return Some(joined);
        }
    }
    None
}

fn sample_exact_review_frame_software(
    project: &Project,
    sample_time_us: Micros,
    project_dir: Option<&Path>,
) -> Option<image::RgbaImage> {
    for layer in project
        .active_video_layers_at(sample_time_us)
        .into_iter()
        .rev()
    {
        if !matches!(layer.kind, ClipKind::Video | ClipKind::Image) {
            continue;
        }
        let Some(clip) = project.clip(&layer.clip_id) else {
            continue;
        };
        let Some(asset) = clip.asset_id.as_ref().and_then(|aid| project.asset(aid)) else {
            continue;
        };
        let Some(asset_path) = resolve_review_asset_path(asset, project_dir) else {
            continue;
        };
        let sampled = if clip.kind == ClipKind::Image || asset.kind == MediaKind::Image {
            image::open(&asset_path).ok().map(|img| img.to_rgba8())
        } else {
            let src_sec = (layer.source_time_us.max(0) as f64) / (MICROS_PER_SEC as f64);
            crate::publish_kit::decode_video_frame_rgba(&asset_path, src_sec).ok()
        };
        if let Some(img) = sampled {
            return Some(img);
        }
    }
    None
}

fn write_rgba_jpeg_snapshot(rgba: &[u8], width: u32, height: u32, snap_path: &Path) -> bool {
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, FRAME_JPEG_QUALITY);
    encoder
        .encode(&rgb, width, height, ColorType::Rgb8.into())
        .is_ok()
        && std::fs::write(snap_path, &jpeg).is_ok()
}

fn render_review_pin_snapshot(
    project: &Project,
    time_us: Micros,
    dur_us: Micros,
    snap_path: &Path,
    project_dir: Option<&Path>,
    pool: &mut TimelineDecoderPool,
    compositor: &mut Option<GpuCompositor>,
) -> bool {
    let sample_time_us = effective_review_snapshot_time_us(project, time_us, dur_us);

    let src_w = project.width.max(2);
    let src_h = project.height.max(2);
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

    if let Some(gpu) = compositor.as_mut()
        && let Ok(resolved) =
            pool.resolve_frame_at(project, sample_time_us, render_w, render_h, false)
        && let Ok(rgba) = render_resolved_offscreen_rgba(gpu, render_w, render_h, &resolved)
    {
        return write_rgba_jpeg_snapshot(&rgba, render_w, render_h, snap_path);
    }

    // Strict software fallback when GPU compositor is unavailable (e.g. headless CI):
    // ONLY decode a visible Video/Image clip strictly covering `sample_time_us` (any aspect ratio).
    // Never fall back to unrelated clips on black gaps.
    if let Some(frame) = sample_exact_review_frame_software(project, sample_time_us, project_dir) {
        let (fw, fh) = frame.dimensions();
        let max_side = fw.max(fh);
        let resized = if max_side <= FRAME_PREVIEW_MAX_SIDE {
            frame
        } else {
            let scale = f64::from(FRAME_PREVIEW_MAX_SIDE) / f64::from(max_side);
            let out_w = (f64::from(fw) * scale).round().max(2.0) as u32;
            let out_h = (f64::from(fh) * scale).round().max(2.0) as u32;
            image::imageops::resize(&frame, out_w, out_h, image::imageops::FilterType::Triangle)
        };
        return write_rgba_jpeg_snapshot(
            resized.as_raw(),
            resized.width(),
            resized.height(),
            snap_path,
        );
    }

    false
}

pub(super) fn tool_get_review_pins(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let include_resolved = opt_bool(args, "include_resolved")?.unwrap_or(true);
    let render_snapshots = opt_bool(args, "render_snapshots")?.unwrap_or(false);

    let ctx = snapshot_active(host, draft_token)?;
    let project = &ctx.project;
    let project_dir = host
        .project_path()
        .as_deref()
        .and_then(resolve_project_dir_from_path);

    let mut markers = project.markers.clone();
    markers.sort_by(|a, b| a.time_us.cmp(&b.time_us).then_with(|| a.id.as_str().cmp(b.id.as_str())));

    let resolved_count = markers
        .iter()
        .filter(|m| m.tint == MarkerTint::Green)
        .count();
    let open_count = markers.len().saturating_sub(resolved_count);

    let has_matching_pins = markers
        .iter()
        .any(|m| include_resolved || m.tint != MarkerTint::Green);
    let should_render_snapshots = render_snapshots && has_matching_pins;

    let snap_dir = if should_render_snapshots {
        let dir = project_dir
            .as_deref()
            .map(|d| d.join("review_pins"))
            .or_else(|| ctx.cache_dir.as_deref().map(|d| d.join("review_pins")))
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("colliecut_review_pins_{}", std::process::id()))
            });
        let _ = std::fs::create_dir_all(&dir);
        Some(dir)
    } else {
        None
    };

    let mut pool = if should_render_snapshots {
        Some(TimelineDecoderPool::new(ctx.decode_backend))
    } else {
        None
    };
    let mut compositor = if should_render_snapshots {
        GpuCompositor::new_headless().ok()
    } else {
        None
    };

    let dur_us = project.duration_us().max(0);
    let mut pins = Vec::new();
    for (idx, m) in markers.iter().enumerate() {
        let resolved = m.tint == MarkerTint::Green;
        if !include_resolved && resolved {
            continue;
        }

        let (timecode, frame_index) = format_review_timecode_and_frame(m.time_us, project.fps);
        let t_s = us_to_secs(m.time_us);

        let active_clips: Vec<Value> = project
            .clips
            .iter()
            .filter(|c| {
                let end_us = c.end_us();
                c.start_us <= m.time_us
                    && (m.time_us < end_us
                        || (m.time_us == dur_us && end_us == dur_us && c.duration_us > 0))
            })
            .map(|c| {
                let track = project
                    .track_label(&c.track_id)
                    .unwrap_or_else(|| "?".to_string());
                let kind = match c.kind {
                    ClipKind::Video => "video",
                    ClipKind::Audio => "audio",
                    ClipKind::Image => "image",
                    ClipKind::Solid => "solid",
                    ClipKind::Text => "text",
                };
                json!({
                    "track": track,
                    "clip_id": c.id.as_str(),
                    "clip_name": project.clip_name(c),
                    "kind": kind,
                })
            })
            .collect();

        let mut pin_obj = serde_json::Map::new();
        pin_obj.insert("id".into(), json!(m.id.as_str()));
        pin_obj.insert("time_us".into(), json!(m.time_us));
        pin_obj.insert("time_s".into(), json!(t_s));
        pin_obj.insert("timecode".into(), json!(timecode));
        pin_obj.insert("frame_index".into(), json!(frame_index));
        pin_obj.insert("note".into(), json!(m.name.trim()));
        pin_obj.insert("tint".into(), json!(marker_tint_str(m.tint)));
        pin_obj.insert("resolved".into(), json!(resolved));
        pin_obj.insert("active_clips".into(), Value::Array(active_clips));

        if let (Some(sd), Some(decoder_pool)) = (snap_dir.as_ref(), pool.as_mut()) {
            let snap_path = sd.join(format!("pin_{:02}_{:.2}s.jpg", idx + 1, t_s));
            if render_review_pin_snapshot(
                project,
                m.time_us,
                dur_us,
                &snap_path,
                project_dir.as_deref(),
                decoder_pool,
                &mut compositor,
            ) {
                pin_obj.insert(
                    "snapshot_path".into(),
                    json!(snap_path.to_string_lossy().to_string()),
                );
            }
        }

        pins.push(Value::Object(pin_obj));
    }

    Ok(ToolResult::json(&json!({
        "count": pins.len(),
        "open_count": open_count,
        "resolved_count": resolved_count,
        "pins": pins,
    })))
}

#[cfg(test)]
mod svg_template_handler_tests {
    use super::{
        effective_review_snapshot_time_us, render_review_pin_snapshot,
        resolve_project_dir_from_path,
    };
    use media_engine::DecodeBackend;
    use project_model::{
        AssetId, Clip, ClipKind, MediaAsset, MediaKind, Project,
        time::{FrameRate, MICROS_PER_SEC},
    };
    use std::path::{Path, PathBuf};
    use timeline_engine::TimelineDecoderPool;

    #[test]
    fn resolve_project_dir_handles_bare_relative_filename() {
        assert_eq!(
            resolve_project_dir_from_path(Path::new("demo.ccut.json")),
            Some(PathBuf::from("."))
        );
        assert_eq!(
            resolve_project_dir_from_path(Path::new("nested/demo.ccut.json")),
            Some(PathBuf::from("nested"))
        );
        assert_eq!(resolve_project_dir_from_path(Path::new("")), None);
    }

    #[test]
    fn review_pin_snapshot_software_fallback_is_strict_on_gaps_portrait_and_end_of_timeline() {
        let unique = format!(
            "colliecut-review-snap-strict-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let red_path = dir.join("red_landscape.png");
        let red_img = image::RgbImage::from_pixel(128, 72, image::Rgb([240, 10, 10]));
        red_img.save(&red_path).expect("save red png");

        let green_path = dir.join("green_portrait.png");
        let green_img = image::RgbImage::from_pixel(72, 128, image::Rgb([10, 240, 10]));
        green_img.save(&green_path).expect("save green png");

        let mut proj = Project::new("Strict Snapshot Fallback");
        let v1_id = proj.video_tracks[0].id.clone();

        let red_aid = AssetId::from("asset-red".to_string());
        proj.assets.push(MediaAsset {
            id: red_aid.clone(),
            path: red_path.to_string_lossy().to_string(),
            relative_path: None,
            name: "red_landscape.png".to_string(),
            kind: MediaKind::Image,
            duration_us: MICROS_PER_SEC,
            width: 128,
            height: 72,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: false,
        });

        let green_aid = AssetId::from("asset-green".to_string());
        proj.assets.push(MediaAsset {
            id: green_aid.clone(),
            path: green_path.to_string_lossy().to_string(),
            relative_path: None,
            name: "green_portrait.png".to_string(),
            kind: MediaKind::Image,
            duration_us: MICROS_PER_SEC,
            width: 72,
            height: 128,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: false,
        });

        // Red landscape on [0s, 1s], black gap on [1s, 3s], green portrait on [3s, 4s]
        proj.clips.push(Clip::new(
            v1_id.clone(),
            ClipKind::Image,
            Some(red_aid),
            0,
            MICROS_PER_SEC,
        ));
        proj.clips.push(Clip::new(
            v1_id,
            ClipKind::Image,
            Some(green_aid),
            3 * MICROS_PER_SEC,
            MICROS_PER_SEC,
        ));

        let dur_us = proj.duration_us();
        assert_eq!(dur_us, 4 * MICROS_PER_SEC);
        assert_eq!(
            effective_review_snapshot_time_us(&proj, dur_us, dur_us),
            dur_us - 1
        );
        assert_eq!(
            effective_review_snapshot_time_us(&proj, 2 * MICROS_PER_SEC, dur_us),
            2 * MICROS_PER_SEC
        );

        let mut pool = TimelineDecoderPool::new(DecodeBackend::Auto);
        let mut no_gpu = None;

        // 1. Gap at 2.0s: software fallback must NOT attach red_landscape.png or green_portrait.png
        let gap_snap = dir.join("gap.jpg");
        assert!(
            !render_review_pin_snapshot(
                &proj,
                2 * MICROS_PER_SEC,
                dur_us,
                &gap_snap,
                Some(&dir),
                &mut pool,
                &mut no_gpu,
            ),
            "software fallback must return false on black gap instead of attaching unrelated clip"
        );
        assert!(!gap_snap.exists(), "gap snapshot file must not be written");

        // 2. Portrait clip at 3.5s: software fallback must decode the portrait clip (never reject portrait)
        let portrait_snap = dir.join("portrait.jpg");
        assert!(
            render_review_pin_snapshot(
                &proj,
                3_500_000,
                dur_us,
                &portrait_snap,
                Some(&dir),
                &mut pool,
                &mut no_gpu,
            ),
            "software fallback should decode covering portrait image clip"
        );
        let decoded_portrait = image::open(&portrait_snap)
            .expect("decode portrait snapshot")
            .to_rgb8();
        assert!(
            decoded_portrait.height() > decoded_portrait.width(),
            "portrait aspect should be preserved: {}x{}",
            decoded_portrait.width(),
            decoded_portrait.height()
        );
        let p = decoded_portrait.get_pixel(decoded_portrait.width() / 2, decoded_portrait.height() / 2);
        assert!(
            p[1] > 180 && p[0] < 60 && p[2] < 60,
            "expected green portrait pixel, got {:?}",
            p.0
        );

        // 3. Exact end of timeline (4.0s == dur_us): resolves to dur_us - 1 and decodes ending green clip
        let end_snap = dir.join("end.jpg");
        assert!(
            render_review_pin_snapshot(
                &proj,
                dur_us,
                dur_us,
                &end_snap,
                Some(&dir),
                &mut pool,
                &mut no_gpu,
            ),
            "end-of-timeline pin should resolve to dur_us - 1 and capture ending clip"
        );
        let decoded_end = image::open(&end_snap)
            .expect("decode end snapshot")
            .to_rgb8();
        let pe = decoded_end.get_pixel(decoded_end.width() / 2, decoded_end.height() / 2);
        assert!(
            pe[1] > 180 && pe[0] < 60 && pe[2] < 60,
            "expected ending green clip pixel, got {:?}",
            pe.0
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
