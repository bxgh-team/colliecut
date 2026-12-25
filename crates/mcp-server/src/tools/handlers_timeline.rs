#[allow(unused_imports)]
use super::*;

pub(super) fn tool_add_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let asset_id = AssetId::from_string(req_str(args, "asset_id")?);
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let req_start_us = opt_f64(args, "start")?
        .map(|s| non_neg_secs_to_us("start", s))
        .transpose()?;
    let req_source_start_us = opt_f64(args, "source_start")?
        .map(|s| non_neg_secs_to_us("source_start", s))
        .transpose()?;
    let req_duration_us = opt_f64(args, "duration")?
        .map(|s| secs_to_us("duration", s))
        .transpose()?;
    let inherit_delogo = opt_bool(args, "inherit_delogo")?.unwrap_or(true);

    if let Some(d) = req_duration_us
        && d <= 0
    {
        return Err(McpToolError::InvalidArg {
            name: "duration",
            message: "duration must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Add clip", |project, _| {
        let asset = project
            .asset(&asset_id)
            .cloned()
            .ok_or_else(|| McpToolError::AssetNotFound(asset_id.to_string()))?;

        let track_kind = match asset.kind {
            MediaKind::Audio => TrackKind::Audio,
            MediaKind::Video | MediaKind::Image => TrackKind::Video,
        };

        let target_track = match track_spec.as_deref() {
            Some(spec) => resolve_track(project, spec, track_kind, true)?,
            None => project
                .tracks(track_kind)
                .iter()
                .find(|t| !t.locked)
                .map(|t| t.id.clone())
                .ok_or_else(|| {
                    McpToolError::OperationFailed(format!(
                        "no unlocked {track_kind:?} track available"
                    ))
                })?,
        };

        let start_us = match req_start_us {
            Some(s) => s.max(0),
            None => project
                .clips
                .iter()
                .filter(|c| c.track_id == target_track)
                .map(Clip::end_us)
                .max()
                .unwrap_or(0),
        };

        let min_dur = project.min_clip_duration_us();
        let (source_start_us, duration_us) = match asset.kind {
            MediaKind::Image => {
                let default_dur = if asset.duration_us > 0 {
                    asset.duration_us
                } else {
                    DEFAULT_IMAGE_DURATION_US
                };
                (0, req_duration_us.unwrap_or(default_dur).max(min_dur))
            }
            MediaKind::Video | MediaKind::Audio => {
                let max_src = asset.duration_us.max(0);
                let src_start = req_source_start_us.unwrap_or(0).max(0);
                if max_src > 0 && src_start >= max_src {
                    return Err(McpToolError::InvalidArg {
                        name: "source_start",
                        message: format!(
                            "source_start ({:.3}s) exceeds asset duration ({:.3}s)",
                            us_to_secs(src_start),
                            us_to_secs(max_src)
                        ),
                    });
                }
                let avail = if max_src > 0 {
                    max_src.saturating_sub(src_start)
                } else {
                    req_duration_us.unwrap_or(min_dur)
                };
                let dur = match req_duration_us {
                    Some(d) if max_src > 0 => d.min(avail).max(min_dur.min(avail).max(1)),
                    Some(d) => d.max(min_dur),
                    None => avail.max(min_dur),
                };
                (src_start, dur)
            }
        };

        let inherited_delogos: Vec<DelogoRegion> = if inherit_delogo
            && matches!(asset.kind, MediaKind::Video | MediaKind::Image)
            && default_library_db_path().is_file()
        {
            AssetLibraryStore::open_default()
                .ok()
                .and_then(|store| {
                    store
                        .lookup_memory_by_path(Path::new(&asset.path))
                        .ok()
                        .flatten()
                })
                .map(|mem| mem.delogos)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut inserted: Vec<ClipId> = Vec::with_capacity(2);
        match asset.kind {
            MediaKind::Video => {
                let mut vclip = Clip::new(
                    target_track.clone(),
                    ClipKind::Video,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                vclip.source_start_us = source_start_us;
                if !inherited_delogos.is_empty() {
                    vclip
                        .effects
                        .get_or_insert_with(ClipEffects::default)
                        .set_delogos(&inherited_delogos);
                }
                let vid = vclip.id.clone();

                if asset.has_audio {
                    let link_id = LinkId::new();
                    vclip.link_id = Some(link_id.clone());
                    let audio_track = project
                        .free_track(TrackKind::Audio, start_us, duration_us)
                        .unwrap_or_else(|| project.add_track(TrackKind::Audio));
                    let mut aclip = Clip::new(
                        audio_track,
                        ClipKind::Audio,
                        Some(asset.id.clone()),
                        start_us,
                        duration_us,
                    );
                    aclip.source_start_us = source_start_us;
                    aclip.link_id = Some(link_id);
                    let aid = aclip.id.clone();
                    project.clips.push(vclip);
                    project.clips.push(aclip);
                    inserted.push(vid.clone());
                    inserted.push(aid);
                } else {
                    project.clips.push(vclip);
                    inserted.push(vid.clone());
                }

                let keeping: HashSet<ClipId> = inserted.iter().cloned().collect();
                project.resolve_overlaps(&keeping);
            }
            MediaKind::Image => {
                let mut clip = Clip::new(
                    target_track.clone(),
                    ClipKind::Image,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                if !inherited_delogos.is_empty() {
                    clip.effects
                        .get_or_insert_with(ClipEffects::default)
                        .set_delogos(&inherited_delogos);
                }
                let cid = clip.id.clone();
                project.clips.push(clip);
                project.resolve_overlaps(&HashSet::from([cid.clone()]));
                inserted.push(cid);
            }
            MediaKind::Audio => {
                let mut clip = Clip::new(
                    target_track.clone(),
                    ClipKind::Audio,
                    Some(asset.id.clone()),
                    start_us,
                    duration_us,
                );
                clip.source_start_us = source_start_us;
                let cid = clip.id.clone();
                project.clips.push(clip);
                project.resolve_overlaps(&HashSet::from([cid.clone()]));
                inserted.push(cid);
            }
        }

        let primary = inserted[0].as_str().to_string();
        let clip_ids: Vec<&str> = inserted.iter().map(ClipId::as_str).collect();
        Ok((
            true,
            json!({
                "primary_clip_id": primary,
                "clip_ids": clip_ids,
                "track": track_label(project, &target_track),
                "start": us_to_secs(start_us),
                "end": us_to_secs(start_us.saturating_add(duration_us)),
                "duration": us_to_secs(duration_us),
                "source_start": us_to_secs(source_start_us),
                "inherited_delogos": inherited_delogos.len(),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_add_title(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let text = req_str(args, "text")?.to_string();
    let start_us = match opt_f64(args, "start")? {
        Some(s) => non_neg_secs_to_us("start", s)?,
        None => 0,
    };
    let dur_us = match opt_f64(args, "duration")? {
        Some(d) => {
            let us = secs_to_us("duration", d)?;
            if us <= 0 {
                return Err(McpToolError::InvalidArg {
                    name: "duration",
                    message: "duration must be positive".to_string(),
                });
            }
            us
        }
        None => DEFAULT_TITLE_DURATION_US,
    };
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let size = opt_f64(args, "size")?;
    let bold = opt_bool(args, "bold")?;
    let orientation = match opt_str(args, "orientation")? {
        Some(raw) => Some(project_model::TextOrientation::from_name(raw).ok_or_else(|| {
            McpToolError::InvalidArg {
                name: "orientation",
                message: format!("unknown orientation '{raw}' (supported: horizontal, vertical)"),
            }
        })?),
        None => None,
    };
    let x = opt_f64(args, "x")?;
    let y = opt_f64(args, "y")?;

    let out = mutate_active(host, draft_token, "Add title", |project, _| {
        let track_id = track_spec
            .as_deref()
            .map(|spec| {
                let kind = if spec.trim_start().starts_with(['V', 'v']) {
                    TrackKind::Video
                } else {
                    TrackKind::Text
                };
                resolve_track(project, spec, kind, true)
            })
            .transpose()?;
        let cid = project
            .insert_text_clip(text.clone(), track_id.as_ref(), start_us, dur_us)
            .ok_or_else(|| {
                McpToolError::OperationFailed("no unlocked video track available".to_string())
            })?;
        if let Some(clip) = project.clip_mut(&cid) {
            if let Some(sz) = size {
                clip.text.size = (sz as f32).clamp(8.0, 400.0);
            }
            if let Some(b) = bold {
                clip.text.bold = b;
            }
            if let Some(o) = orientation {
                clip.text.orientation = o;
            }
            if let Some(nx) = x {
                clip.text.x = (nx as f32).clamp(0.0, 1.0);
            }
            if let Some(ny) = y {
                clip.text.y = (ny as f32).clamp(0.0, 1.0);
            }
        }
        let clip = project.clip(&cid).expect("inserted title clip exists");
        Ok((
            true,
            json!({
                "clip_id": cid.as_str(),
                "track": track_label(project, &clip.track_id),
                "start": us_to_secs(clip.start_us),
                "end": us_to_secs(clip.end_us()),
                "duration": us_to_secs(clip.duration_us),
                "text": clip.text.text,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_add_solid(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let start_us = match opt_f64(args, "start")? {
        Some(s) => non_neg_secs_to_us("start", s)?,
        None => 0,
    };
    let dur_us = match opt_f64(args, "duration")? {
        Some(d) => {
            let us = secs_to_us("duration", d)?;
            if us <= 0 {
                return Err(McpToolError::InvalidArg {
                    name: "duration",
                    message: "duration must be positive".to_string(),
                });
            }
            us
        }
        None => DEFAULT_SOLID_DURATION_US,
    };
    let track_spec = opt_str(args, "track")?.map(str::to_string);
    let r = opt_f64(args, "r")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let g = opt_f64(args, "g")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let b = opt_f64(args, "b")?.map(|v| (v as f32).clamp(0.0, 1.0));
    let a = opt_f64(args, "a")?.map(|v| (v as f32).clamp(0.0, 1.0));

    let color = Rgba::new(
        r.unwrap_or(Rgba::DEFAULT_SOLID.r),
        g.unwrap_or(Rgba::DEFAULT_SOLID.g),
        b.unwrap_or(Rgba::DEFAULT_SOLID.b),
        a.unwrap_or(1.0),
    );

    let out = mutate_active(host, draft_token, "Add solid", |project, _| {
        let track_id = track_spec
            .as_deref()
            .map(|spec| resolve_track(project, spec, TrackKind::Video, true))
            .transpose()?;
        let cid = project
            .insert_solid_clip(color, track_id.as_ref(), start_us, dur_us)
            .ok_or_else(|| {
                McpToolError::OperationFailed("no unlocked video track available".to_string())
            })?;
        let clip = project.clip(&cid).expect("inserted solid clip exists");
        Ok((
            true,
            json!({
                "clip_id": cid.as_str(),
                "track": track_label(project, &clip.track_id),
                "start": us_to_secs(clip.start_us),
                "end": us_to_secs(clip.end_us()),
                "duration": us_to_secs(clip.duration_us),
                "color": { "r": color.r, "g": color.g, "b": color.b, "a": color.a },
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_move_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let new_start_us = non_neg_secs_to_us("start", req_f64(args, "start")?)?;
    let track_spec = opt_str(args, "track")?.map(str::to_string);

    let out = mutate_active(host, draft_token, "Move clip", |project, _| {
        let clip = project
            .clip(&clip_id)
            .cloned()
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }

        let mut target_tracks = HashMap::new();
        if let Some(spec) = track_spec.as_deref() {
            let dest = resolve_track(project, spec, clip.kind.track_kind(), true)?;
            target_tracks.insert(clip_id.clone(), dest);
        }

        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let delta_us = new_start_us.saturating_sub(clip.start_us);
        let changed = project.move_clips(&linked, delta_us, &target_tracks);
        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        let moved_ids: Vec<&str> = linked.iter().map(ClipId::as_str).collect();
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "moved_clip_ids": moved_ids,
                "track": track_label(project, &updated.track_id),
                "start": us_to_secs(updated.start_us),
                "end": us_to_secs(updated.end_us()),
                "changed": changed,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_trim_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let req_start = opt_f64(args, "start")?
        .map(|s| non_neg_secs_to_us("start", s))
        .transpose()?;
    let req_end = opt_f64(args, "end")?
        .map(|s| non_neg_secs_to_us("end", s))
        .transpose()?;

    if req_start.is_none() && req_end.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "start",
            message: "provide at least one of 'start' or 'end'".to_string(),
        });
    }
    if let (Some(s), Some(e)) = (req_start, req_end)
        && s >= e
    {
        return Err(McpToolError::InvalidArg {
            name: "end",
            message: "end must be greater than start".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Trim clip", |project, _| {
        let clip = project
            .clip(&clip_id)
            .cloned()
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }

        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let mut any_changed = false;
        let tail_first = req_start.is_some_and(|s| s >= clip.end_us());

        for cid in &linked {
            if tail_first {
                if let Some(e) = req_end {
                    any_changed |= project.trim_clip_tail(cid, e);
                }
                if let Some(s) = req_start {
                    any_changed |= project.trim_clip_head(cid, s);
                }
            } else {
                if let Some(s) = req_start {
                    any_changed |= project.trim_clip_head(cid, s);
                }
                if let Some(e) = req_end {
                    any_changed |= project.trim_clip_tail(cid, e);
                }
            }
        }

        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        Ok((
            any_changed,
            json!({
                "clip_id": updated.id.as_str(),
                "start": us_to_secs(updated.start_us),
                "end": us_to_secs(updated.end_us()),
                "duration": us_to_secs(updated.duration_us),
                "source_start": us_to_secs(updated.source_start_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_split_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let at_us = non_neg_secs_to_us("at", req_f64(args, "at")?)?;

    let out = mutate_active(host, draft_token, "Split clip", |project, _| {
        let clip = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }
        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let created = project.split_clips_at(&linked, at_us);
        if created.is_empty() {
            return Err(McpToolError::OperationFailed(format!(
                "split point {:.3}s is outside clip bounds",
                us_to_secs(at_us)
            )));
        }
        let new_ids: Vec<&str> = created.iter().map(ClipId::as_str).collect();
        Ok((
            true,
            json!({
                "clip_id": clip_id.as_str(),
                "split_at": us_to_secs(at_us),
                "new_clip_ids": new_ids,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_delete_clips(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_ids = req_string_array(args, "clip_ids")?;
    let ripple = opt_bool(args, "ripple")?.unwrap_or(false);
    if raw_ids.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "clip_ids",
            message: "clip_ids cannot be empty".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Delete clips", |project, _| {
        let seeds: HashSet<ClipId> = raw_ids.iter().map(ClipId::from_string).collect();
        let linked = project.linked_clip_ids(&seeds);
        let deleted = if ripple {
            project.ripple_delete_clips(&linked)
        } else {
            project.delete_clips(&linked)
        };
        if deleted == 0 {
            return Err(McpToolError::OperationFailed(
                "no matching unlocked clips found to delete".to_string(),
            ));
        }
        Ok((
            true,
            json!({
                "deleted_count": deleted,
                "ripple": ripple,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_detach_audio(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);

    let out = mutate_active(host, draft_token, "Detach audio", |project, _| {
        if project.clip(&clip_id).is_none() {
            return Err(McpToolError::ClipNotFound(clip_id.to_string()));
        }
        let audio_id = project.detach_audio(&clip_id).ok_or_else(|| {
            McpToolError::OperationFailed(
                "cannot detach audio (track locked or clip has no audio)".to_string(),
            )
        })?;
        Ok((
            true,
            json!({
                "clip_id": clip_id.as_str(),
                "audio_clip_id": audio_id.as_str(),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_speed(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let preserve_pitch = opt_bool(args, "preserve_pitch")?;

    // Support multi-clip group segment speed scaling via `clip_ids` + `group_factor` (or `speed`).
    if let Some(arr) = args.get("clip_ids").and_then(Value::as_array)
        && !arr.is_empty()
    {
        let mut ids = HashSet::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                ids.insert(ClipId::from_string(s));
            }
        }
        let group_factor = opt_f64(args, "group_factor")?;
        let abs_speed = opt_f64(args, "speed")?;
        let out = mutate_active(host, draft_token, "Set group speed", |project, _| {
            let unlocked_ids = project.unlocked_clip_ids(&ids);
            let mut changed = if let Some(factor) = group_factor {
                if factor <= 0.0 {
                    return Err(McpToolError::InvalidArg {
                        name: "group_factor",
                        message: "group_factor must be positive".to_string(),
                    });
                }
                if unlocked_ids.is_empty() {
                    false
                } else {
                    project.scale_clips_group_speed(&unlocked_ids, factor)
                }
            } else if let Some(spd) = abs_speed {
                if spd <= 0.0 {
                    return Err(McpToolError::InvalidArg {
                        name: "speed",
                        message: "speed must be positive".to_string(),
                    });
                }
                project.set_clips_speed(&unlocked_ids, spd)
            } else if preserve_pitch.is_some() {
                false
            } else {
                return Err(McpToolError::MissingArg("speed or group_factor"));
            };
            if let Some(pp) = preserve_pitch
                && !unlocked_ids.is_empty()
            {
                let linked = project.linked_clip_ids(&unlocked_ids);
                let unlocked = project.unlocked_clip_ids(&linked);
                for cid in &unlocked {
                    if let Some(c) = project.clip_mut(cid)
                        && c.preserve_pitch != pp
                    {
                        c.preserve_pitch = pp;
                        changed = true;
                    }
                }
            }
            Ok((
                changed,
                json!({
                    "clip_count": ids.len(),
                    "changed": changed,
                    "preserve_pitch": preserve_pitch,
                }),
            ))
        })?;
        return Ok(ToolResult::json(&out));
    }

    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let speed = opt_f64(args, "speed")?;
    if speed.is_none() && preserve_pitch.is_none() {
        return Err(McpToolError::MissingArg("speed"));
    }
    if let Some(sp) = speed
        && sp <= 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "speed",
            message: "speed must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set speed", |project, _| {
        let clip = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        if !clip.kind.uses_source() && clip.kind != ClipKind::Image {
            return Err(McpToolError::OperationFailed(
                "speed applies only to video, audio, and image clips".to_string(),
            ));
        }
        if project.is_track_locked(&clip.track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &clip.track_id)
            )));
        }
        let linked = project.linked_clip_ids(&HashSet::from([clip_id.clone()]));
        let unlocked = project.unlocked_clip_ids(&linked);
        let mut changed = if let Some(sp) = speed {
            project.set_clips_speed(&unlocked, sp)
        } else {
            false
        };
        if let Some(pp) = preserve_pitch {
            for cid in &unlocked {
                if let Some(c) = project.clip_mut(cid)
                    && c.preserve_pitch != pp
                {
                    c.preserve_pitch = pp;
                    changed = true;
                }
            }
        }
        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "speed": updated.clamped_speed(),
                "preserve_pitch": updated.preserve_pitch,
                "start": us_to_secs(updated.start_us),
                "end": us_to_secs(updated.end_us()),
                "duration": us_to_secs(updated.duration_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_transform(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let reset = opt_bool(args, "reset")?.unwrap_or(false);
    let scale = opt_f64(args, "scale")?;
    let x = opt_f64(args, "x")?;
    let y = opt_f64(args, "y")?;
    let zoom_mode_str = opt_str(args, "zoom_mode")?.map(str::to_string);
    let zoom_smooth = opt_bool(args, "zoom_smooth")?;

    if !reset && scale.is_none() && x.is_none() && y.is_none() && zoom_mode_str.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "scale",
            message: "provide at least one of scale, x, y, zoom_mode, or reset=true".to_string(),
        });
    }
    if let Some(s) = scale
        && s <= 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "scale",
            message: "scale must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set transform", |project, _| {
        let track_id = {
            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
            if !clip.kind.is_transformable() {
                return Err(McpToolError::OperationFailed(
                    "transform applies only to video, image, and solid clips".to_string(),
                ));
            }
            clip.track_id.clone()
        };
        if project.is_track_locked(&track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &track_id)
            )));
        }

        let clip = project.clip_mut(&clip_id).expect("clip exists");
        let prev = clip.transform;
        let clip_len_s = us_to_secs(clip.duration_us);
        if reset {
            clip.transform = None;
        } else {
            let mut t = clip.transform.unwrap_or_default();
            if let Some(s) = scale {
                t.scale = (s as f32).clamp(0.1, 10.0);
            }
            if let Some(nx) = x {
                t.x = (nx as f32).clamp(-2.0, 2.0);
            }
            if let Some(ny) = y {
                t.y = (ny as f32).clamp(-2.0, 2.0);
            }
            if let Some(ref zm_str) = zoom_mode_str {
                if zm_str.eq_ignore_ascii_case("none") {
                    t.zoom = None;
                } else {
                    let mode = ZoomMode::from_name(zm_str).ok_or_else(|| McpToolError::InvalidArg {
                        name: "zoom_mode",
                        message: format!("unknown zoom_mode '{zm_str}' (use in, in_out, out, or none)"),
                    })?;
                    let mut zm = ZoomMove::starter(mode, clip_len_s);
                    if let Some(sm) = zoom_smooth {
                        zm.smooth = sm;
                    }
                    if (t.scale - 1.0).abs() < 1e-4 {
                        t.scale = 1.25;
                    }
                    t.zoom = Some(zm);
                }
            } else if let Some(sm) = zoom_smooth
                && let Some(ref mut zm) = t.zoom
            {
                zm.smooth = sm;
            }
            clip.transform = (!t.is_identity() || t.zoom.is_some()).then_some(t);
        }

        let changed = clip.transform != prev;
        let final_t = clip.transform.unwrap_or_default();
        Ok((
            changed,
            json!({
                "clip_id": clip_id.as_str(),
                "changed": changed,
                "transform": {
                    "scale": final_t.scale,
                    "x": final_t.x,
                    "y": final_t.y,
                    "zoom": final_t.zoom.map(|z| z.mode.as_str()),
                }
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_speed_ramp(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let preset = opt_str(args, "preset")?.unwrap_or("hero_slowmo").to_ascii_lowercase();
    let start_speed = opt_f64(args, "start_speed")?;
    let mid_speed = opt_f64(args, "mid_speed")?;
    let end_speed = opt_f64(args, "end_speed")?;

    let out = mutate_active(host, draft_token, "Set speed ramp", |project, _| {
        let clip = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?
            .clone();
        if !clip.kind.uses_source() {
            return Err(McpToolError::OperationFailed(
                "speed_ramp applies only to video and audio clips".to_string(),
            ));
        }
        let s0 = us_to_secs(clip.source_start_us);
        let s1 = us_to_secs(clip.source_start_us.saturating_add(clip.source_span_us()));
        let (ramp, mid) = match preset.as_str() {
            "none" | "off" | "clear" => (None, mid_speed.or(Some(1.0))),
            "ramp_in" => {
                let mut r = SpeedRamp::ramp_in(s0, s1, start_speed.unwrap_or(2.5));
                if let Some(es) = end_speed {
                    r.end_speed = es.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED);
                }
                (Some(r), mid_speed.or(Some(1.0)))
            }
            _ => {
                let mut r = SpeedRamp::hero_slowmo(s0, s1);
                if let Some(ss) = start_speed {
                    r.start_speed = ss.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED);
                }
                if let Some(es) = end_speed {
                    r.end_speed = es.clamp(SpeedRamp::MIN_SPEED, SpeedRamp::MAX_SPEED);
                }
                (Some(r), mid_speed.or(Some(0.5)))
            }
        };
        let changed = project.set_clip_speed_ramp(&clip_id, ramp, mid);
        let updated = project
            .clip(&clip_id)
            .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "has_speed_ramp": updated.speed_ramp.is_some(),
                "mid_speed": updated.clamped_speed(),
                "duration": us_to_secs(updated.duration_us),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_reverse_clip(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let out = mutate_active(host, draft_token, "Reverse clip", |project, _| {
        let exists = project.clip(&clip_id).is_some();
        if !exists {
            return Err(McpToolError::ClipNotFound(clip_id.to_string()));
        }
        let changed = project.reverse_clip(&clip_id);
        let updated = project.clip(&clip_id).expect("clip exists");
        Ok((
            changed,
            json!({
                "clip_id": updated.id.as_str(),
                "reversed": updated.reversed,
            }),
        ))
    })?;
    Ok(ToolResult::json(&out))
}

pub(super) fn tool_freeze_frame(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let at_s = req_f64(args, "at")?;
    let dur_s = opt_f64(args, "duration")?.unwrap_or(2.0);
    let at_us = non_neg_secs_to_us("at", at_s)?;
    let dur_us = non_neg_secs_to_us("duration", dur_s)?;

    let out = mutate_active(host, draft_token, "Insert freeze frame", |project, _| {
        let freeze_id = project
            .insert_freeze_frame(&clip_id, at_us, dur_us)
            .ok_or_else(|| {
                McpToolError::OperationFailed(
                    "freeze_frame failed (clip not found, locked, or not a video clip)".into(),
                )
            })?;
        let fc = project.clip(&freeze_id).expect("freeze clip exists");
        Ok((
            true,
            json!({
                "freeze_clip_id": fc.id.as_str(),
                "start": us_to_secs(fc.start_us),
                "duration": us_to_secs(fc.duration_us),
                "frozen_source_s": fc.freeze_frame_us.map(us_to_secs),
                "timeline_duration_s": us_to_secs(project.duration_us()),
            }),
        ))
    })?;
    Ok(ToolResult::json(&out))
}

pub(super) fn tool_normalize_loudness(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let target_lufs = opt_f64(args, "target_lufs")?.unwrap_or(-14.0) as f32;
    let duck_bgm_db = opt_f64(args, "duck_bgm_db")?.map(|v| v as f32);

    let ctx = snapshot_active(host, draft_token)?;
    let mut pcm_map: HashMap<AssetId, Arc<Vec<f32>>> = HashMap::new();
    for asset in &ctx.project.assets {
        if (asset.has_audio || asset.kind == MediaKind::Audio)
            && Path::new(&asset.path).is_file()
            && let Ok(pcm) = decode_audio_48k_stereo(Path::new(&asset.path))
        {
            pcm_map.insert(asset.id.clone(), Arc::new(pcm));
        }
    }

    let out = mutate_active(host, draft_token, "Normalize loudness", |project, _| {
        let report = normalize_project_loudness(project, &pcm_map, target_lufs);
        let ducked = duck_bgm_db
            .map(|db| apply_dialogue_ducking(project, db))
            .unwrap_or(0);
        let changed = !report.adjusted_clips.is_empty() || ducked > 0;
        Ok((
            changed,
            json!({
                "target_lufs": report.target_lufs,
                "adjusted_count": report.adjusted_clips.len(),
                "silent_count": report.silent_clips,
                "ducked_bgm_count": ducked,
            }),
        ))
    })?;
    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_grade(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let raw_ids = req_string_array(args, "clip_ids")?;
    if raw_ids.is_empty() {
        return Err(McpToolError::InvalidArg {
            name: "clip_ids",
            message: "clip_ids cannot be empty".to_string(),
        });
    }
    let reset = opt_bool(args, "reset")?.unwrap_or(false);
    let look_arg = opt_str(args, "look")?.map(str::to_string);
    let exposure = opt_f64(args, "exposure")?;
    let contrast = opt_f64(args, "contrast")?;
    let saturation = opt_f64(args, "saturation")?;

    if !reset
        && look_arg.is_none()
        && exposure.is_none()
        && contrast.is_none()
        && saturation.is_none()
    {
        return Err(McpToolError::InvalidArg {
            name: "look",
            message: "provide at least one of look, exposure, contrast, saturation, or reset=true"
                .to_string(),
        });
    }
    if let Some(c) = contrast
        && c < 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "contrast",
            message: "contrast must be non-negative".to_string(),
        });
    }
    if let Some(s) = saturation
        && s < 0.0
    {
        return Err(McpToolError::InvalidArg {
            name: "saturation",
            message: "saturation must be non-negative".to_string(),
        });
    }

    let resolved_look: Option<String> = if let Some(ref raw) = look_arg {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            Some(String::new())
        } else {
            let parsed = LookId::from_name(trimmed);
            if parsed == LookId::None {
                return Err(McpToolError::InvalidArg {
                    name: "look",
                    message: format!(
                        "unknown look '{trimmed}'; call list_looks to see valid looks"
                    ),
                });
            }
            Some(parsed.display_name().to_string())
        }
    } else {
        None
    };

    let out = mutate_active(host, draft_token, "Set grade", |project, _| {
        let mut updated = Vec::new();
        let mut any_changed = false;
        for raw in &raw_ids {
            let cid = ClipId::from_string(raw);
            let track_id = {
                let clip = project
                    .clip(&cid)
                    .ok_or_else(|| McpToolError::ClipNotFound(raw.clone()))?;
                if clip.kind == ClipKind::Audio {
                    return Err(McpToolError::OperationFailed(format!(
                        "cannot grade audio clip '{raw}'"
                    )));
                }
                clip.track_id.clone()
            };
            if project.is_track_locked(&track_id) {
                return Err(McpToolError::OperationFailed(format!(
                    "track '{}' is locked",
                    track_label(project, &track_id)
                )));
            }

            let clip = project.clip_mut(&cid).expect("clip exists");
            let prev = clip.grade.clone();
            if reset {
                clip.grade = None;
            } else {
                let mut g = clip.grade.clone().unwrap_or_default();
                if let Some(ref l) = resolved_look {
                    g.look = l.clone();
                }
                if let Some(e) = exposure {
                    g.exposure = (e as f32).clamp(-4.0, 4.0);
                }
                if let Some(c) = contrast {
                    g.contrast = (c as f32).clamp(0.0, 3.0);
                }
                if let Some(s) = saturation {
                    g.saturation = (s as f32).clamp(0.0, 3.0);
                }
                clip.grade = (!g.is_identity()).then_some(g);
            }
            if clip.grade != prev {
                any_changed = true;
            }
            updated.push(raw.clone());
        }
        Ok((
            any_changed,
            json!({
                "updated_clip_ids": updated,
                "changed": any_changed,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_audio(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let gain_db = opt_f64(args, "gain_db")?.map(|v| (v as f32).clamp(-60.0, 12.0));
    let fade_in_us = opt_f64(args, "fade_in")?
        .map(|s| non_neg_secs_to_us("fade_in", s))
        .transpose()?;
    let fade_out_us = opt_f64(args, "fade_out")?
        .map(|s| non_neg_secs_to_us("fade_out", s))
        .transpose()?;
    let preserve_pitch = opt_bool(args, "preserve_pitch")?;
    let audio_enhance_spec: Option<AudioEnhanceSpec> = match args.get("audio_enhance") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| {
            McpToolError::InvalidArg {
                name: "audio_enhance",
                message: format!(
                    "invalid audio_enhance (expected preset string or object): {e}"
                ),
            }
        })?),
    };

    if gain_db.is_none()
        && fade_in_us.is_none()
        && fade_out_us.is_none()
        && preserve_pitch.is_none()
        && audio_enhance_spec.is_none()
    {
        return Err(McpToolError::InvalidArg {
            name: "gain_db",
            message: "provide at least one of gain_db, fade_in, fade_out, audio_enhance, or preserve_pitch".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set audio", |project, _| {
        let (track_id, link_id, kind) = {
            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
            (clip.track_id.clone(), clip.link_id.clone(), clip.kind)
        };
        if project.is_track_locked(&track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &track_id)
            )));
        }

        let base_enhance = crate::surgical::effective_audio_enhance_base(project, &clip_id);
        let resolved_enhance = match audio_enhance_spec {
            Some(ref spec) => Some(spec.resolve(base_enhance).map_err(|msg| {
                McpToolError::InvalidArg {
                    name: "audio_enhance",
                    message: msg,
                }
            })?),
            None => None,
        };

        if let Some(clip) = project.clip_mut(&clip_id) {
            if let Some(db) = gain_db {
                clip.gain_db = db;
            }
            if let Some(fi) = fade_in_us {
                clip.fade_in_us = fi;
            }
            if let Some(fo) = fade_out_us {
                clip.fade_out_us = fo;
            }
            if let Some(pp) = preserve_pitch {
                clip.preserve_pitch = pp;
            }
            if let Some(ae) = resolved_enhance {
                clip.audio_enhance = ae;
            }
            clip.clamp_fades();
        }

        // Mirror audio settings onto unlocked linked partner(s) so A/V pairs stay in sync.
        if let Some(link) = link_id {
            let linked_partner_ids: Vec<(ClipId, ClipKind)> = project
                .clips
                .iter()
                .filter(|c| {
                    c.id != clip_id
                        && c.link_id.as_ref() == Some(&link)
                        && !project.is_track_locked(&c.track_id)
                })
                .map(|c| (c.id.clone(), c.kind))
                .collect();
            for (pid, pkind) in linked_partner_ids {
                if let Some(pc) = project.clip_mut(&pid) {
                    if kind == ClipKind::Video
                        && pkind == ClipKind::Audio
                        && let Some(db) = gain_db
                    {
                        pc.gain_db = db;
                    }
                    let is_av_pair = (kind == ClipKind::Video && pkind == ClipKind::Audio)
                        || (kind == ClipKind::Audio && pkind == ClipKind::Video);
                    if is_av_pair && let Some(ae) = resolved_enhance {
                        pc.audio_enhance = ae;
                    }
                    if let Some(pp) = preserve_pitch {
                        pc.preserve_pitch = pp;
                    }
                }
            }
        }

        let updated = project.clip(&clip_id).expect("clip exists");
        Ok((
            true,
            json!({
                "clip_id": updated.id.as_str(),
                "gain_db": updated.gain_db,
                "fade_in": us_to_secs(updated.fade_in_us),
                "fade_out": us_to_secs(updated.fade_out_us),
                "preserve_pitch": updated.preserve_pitch,
                "audio_enhance": updated.audio_enhance,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_transition(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clip_id = ClipId::from_string(req_str(args, "clip_id")?);
    let kind_raw = req_str(args, "kind")?.trim().to_ascii_lowercase();
    let req_dur = opt_f64(args, "duration")?
        .map(|s| secs_to_us("duration", s))
        .transpose()?;

    if let Some(d) = req_dur
        && d <= 0
    {
        return Err(McpToolError::InvalidArg {
            name: "duration",
            message: "transition duration must be positive".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set transition", |project, _| {
        let min_dur = project.min_clip_duration_us();
        let track_id = {
            let clip = project
                .clip(&clip_id)
                .ok_or_else(|| McpToolError::ClipNotFound(clip_id.to_string()))?;
            if clip.kind == ClipKind::Audio {
                return Err(McpToolError::OperationFailed(
                    "transitions apply only to visual clips".to_string(),
                ));
            }
            clip.track_id.clone()
        };
        if project.is_track_locked(&track_id) {
            return Err(McpToolError::OperationFailed(format!(
                "track '{}' is locked",
                track_label(project, &track_id)
            )));
        }

        let new_transition = if kind_raw == "none" {
            None
        } else if let Some(kind) = TransitionKind::from_slug(&kind_raw) {
            let default_dur = if kind == TransitionKind::CrossDissolve {
                DEFAULT_TRANSITION_DURATION_US
            } else {
                400_000
            };
            Some(Transition {
                kind,
                duration_us: req_dur.unwrap_or(default_dur).max(min_dur),
            })
        } else {
            return Err(McpToolError::InvalidArg {
                name: "kind",
                message: format!(
                    "unsupported transition kind '{kind_raw}' (use dissolve, whip_pan, zoom_blur, flash_white, dip_to_black, slide_left, slide_up, glitch_cut, light_leak, circle_reveal, or none)"
                ),
            });
        };

        let clip = project.clip_mut(&clip_id).expect("clip exists");
        clip.transition_in = new_transition;

        let tr_json = clip.transition_in.map(|tr| {
            json!({
                "kind": tr.kind.slug(),
                "duration": us_to_secs(tr.duration_us),
            })
        });
        Ok((
            true,
            json!({
                "clip_id": clip_id.as_str(),
                "transition_in": tr_json,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_add_track(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let kind = match req_str(args, "kind")?.trim().to_ascii_lowercase().as_str() {
        "video" => TrackKind::Video,
        "audio" => TrackKind::Audio,
        "text" | "subtitle" => TrackKind::Text,
        other => {
            return Err(McpToolError::InvalidArg {
                name: "kind",
                message: format!("expected 'video', 'audio', or 'text', got '{other}'"),
            });
        }
    };

    let out = mutate_active(host, draft_token, "Add track", |project, _| {
        let tid = project.add_track(kind);
        let label = track_label(project, &tid);
        Ok((
            true,
            json!({
                "track_id": tid.as_str(),
                "label": label,
                "kind": match kind {
                    TrackKind::Video => "video",
                    TrackKind::Audio => "audio",
                    TrackKind::Text => "text",
                },
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn parse_fps_rational(fps: f64) -> Result<FrameRate, McpToolError> {
    if !fps.is_finite() || fps <= 0.0 || fps > 240.0 {
        return Err(McpToolError::InvalidArg {
            name: "fps",
            message: "fps must be in (0, 240]".to_string(),
        });
    }
    let ntsc = [
        (23.976, FrameRate { num: 24_000, den: 1001 }),
        (29.97, FrameRate { num: 30_000, den: 1001 }),
        (59.94, FrameRate { num: 60_000, den: 1001 }),
        (119.88, FrameRate { num: 120_000, den: 1001 }),
    ];
    for (val, rate) in ntsc {
        if (fps - val).abs() < 0.015 {
            return Ok(rate);
        }
    }
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.001 && rounded >= 1.0 {
        return Ok(FrameRate {
            num: rounded as u32,
            den: 1,
        });
    }
    Ok(FrameRate {
        num: (fps * 1000.0).round().max(1.0) as u32,
        den: 1000,
    })
}

pub(super) fn tool_set_sequence(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let aspect = opt_str(args, "aspect")?.map(str::to_string);
    let width = opt_u64(args, "width")?;
    let height = opt_u64(args, "height")?;
    let fps = opt_f64(args, "fps")?;

    if aspect.is_none() && width.is_none() && height.is_none() && fps.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "aspect",
            message: "provide at least one of aspect, width, height, or fps".to_string(),
        });
    }

    let preset = if let Some(ref a) = aspect {
        match a.trim().to_ascii_lowercase().as_str() {
            "16:9" | "widescreen" | "landscape" => Some(AspectPreset::Widescreen16x9),
            "4k" | "uhd" => Some(AspectPreset::Widescreen4K),
            "9:16" | "vertical" | "portrait" => Some(AspectPreset::Vertical9x16),
            "1:1" | "square" => Some(AspectPreset::Square1x1),
            "4:5" => Some(AspectPreset::Portrait4x5),
            other => {
                return Err(McpToolError::InvalidArg {
                    name: "aspect",
                    message: format!("unsupported aspect '{other}' (use 16:9, 9:16, 1:1, 4:5)"),
                });
            }
        }
    } else {
        None
    };

    if let Some(w) = width
        && (!(2..=7680).contains(&w) || !w.is_multiple_of(2))
    {
        return Err(McpToolError::InvalidArg {
            name: "width",
            message: "width must be an even integer in [2, 7680]".to_string(),
        });
    }
    if let Some(h) = height
        && (!(2..=7680).contains(&h) || !h.is_multiple_of(2))
    {
        return Err(McpToolError::InvalidArg {
            name: "height",
            message: "height must be an even integer in [2, 7680]".to_string(),
        });
    }

    let parsed_fps = fps.map(parse_fps_rational).transpose()?;

    let out = mutate_active(host, draft_token, "Set sequence", |project, _| {
        if let Some(p) = preset {
            project.apply_aspect_preset(p);
        }
        if let Some(w) = width {
            project.width = w as u32;
        }
        if let Some(h) = height {
            project.height = h as u32;
        }
        if let Some(rate) = parsed_fps {
            project.fps = rate;
        }
        Ok((
            true,
            json!({
                "width": project.width,
                "height": project.height,
                "fps": fps_as_f64(project.fps),
                "fps_num": project.fps.num,
                "fps_den": project.fps.den,
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_marker(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let action = req_str(args, "action")?.trim().to_ascii_lowercase();
    let req_time = opt_f64(args, "time")?
        .map(|s| non_neg_secs_to_us("time", s))
        .transpose()?;
    let name = opt_str(args, "name")?.map(str::to_string);
    let tint = opt_str(args, "tint")?.map(parse_marker_tint).transpose()?;
    let marker_id = opt_str(args, "marker_id")?.map(MarkerId::from_string);

    let out = mutate_active(host, draft_token, "Set marker", |project, playhead_us| {
        match action.as_str() {
            "add" => {
                let time_us = req_time.unwrap_or(playhead_us.max(0));
                let label = name.clone().unwrap_or_else(|| "Marker".to_string());
                let chosen_tint = tint.unwrap_or(MarkerTint::Yellow);
                let id = project.add_marker(time_us, label.clone(), chosen_tint);
                Ok((
                    true,
                    json!({
                        "action": "add",
                        "marker_id": id.as_str(),
                        "time": us_to_secs(time_us),
                        "name": label,
                        "tint": marker_tint_str(chosen_tint),
                    }),
                ))
            }
            "remove" => {
                let target_id = if let Some(ref mid) = marker_id {
                    mid.clone()
                } else if let Some(t_us) = req_time {
                    project
                        .markers
                        .iter()
                        .filter(|m| (m.time_us - t_us).abs() <= 100_000)
                        .min_by_key(|m| (m.time_us - t_us).abs())
                        .map(|m| m.id.clone())
                        .ok_or_else(|| {
                            McpToolError::OperationFailed(format!(
                                "no marker found near {:.3}s",
                                us_to_secs(t_us)
                            ))
                        })?
                } else {
                    return Err(McpToolError::InvalidArg {
                        name: "marker_id",
                        message: "provide marker_id or time to remove a marker".to_string(),
                    });
                };

                if !project.remove_marker(&target_id) {
                    return Err(McpToolError::OperationFailed(format!(
                        "marker '{}' not found",
                        target_id.as_str()
                    )));
                }
                Ok((
                    true,
                    json!({
                        "action": "remove",
                        "marker_id": target_id.as_str(),
                    }),
                ))
            }
            other => Err(McpToolError::InvalidArg {
                name: "action",
                message: format!("expected 'add' or 'remove', got '{other}'"),
            }),
        }
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_set_in_out(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let clear = opt_bool(args, "clear")?.unwrap_or(false);
    let in_us = opt_f64(args, "in")?
        .map(|s| non_neg_secs_to_us("in", s))
        .transpose()?;
    let out_us = opt_f64(args, "out")?
        .map(|s| non_neg_secs_to_us("out", s))
        .transpose()?;

    if !clear && in_us.is_none() && out_us.is_none() {
        return Err(McpToolError::InvalidArg {
            name: "in",
            message: "provide in, out, or clear=true".to_string(),
        });
    }

    let out = mutate_active(host, draft_token, "Set In/Out", |project, _| {
        if clear {
            project.in_point_us = None;
            project.out_point_us = None;
        } else {
            if let Some(i) = in_us {
                project.in_point_us = Some(i);
            }
            if let Some(o) = out_us {
                project.out_point_us = Some(o);
            }
        }
        Ok((
            true,
            json!({
                "in_s": project.in_point_us.map(us_to_secs),
                "out_s": project.out_point_us.map(us_to_secs),
            }),
        ))
    })?;

    Ok(ToolResult::json(&out))
}

pub(super) fn tool_history(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let action = req_str(args, "action")?.trim().to_ascii_lowercase();
    let mut guard = host.state();
    let history = match draft_token {
        Some(tok) => {
            let entry = guard
                .drafts
                .get_mut(tok)
                .ok_or_else(|| McpToolError::DraftNotFound(tok.to_string()))?;
            entry.calls += 1;
            &mut entry.history
        }
        None => &mut guard.history,
    };

    let performed = match action.as_str() {
        "undo" => history.undo().is_some(),
        "redo" => history.redo().is_some(),
        other => {
            return Err(McpToolError::InvalidArg {
                name: "action",
                message: format!("expected 'undo' or 'redo', got '{other}'"),
            });
        }
    };

    Ok(ToolResult::json(&json!({
        "action": action,
        "performed": performed,
        "can_undo": history.can_undo(),
        "can_redo": history.can_redo(),
        "undo_len": history.undo_len(),
        "redo_len": history.redo_len(),
    })))
}

pub(super) fn tool_auto_edit(
    host: &SharedProjectHost,
    draft_token: Option<&str>,
    args: &Value,
) -> Result<ToolResult, McpToolError> {
    let request = opt_str(args, "request")?.unwrap_or("").to_string();
    let ctx = snapshot_active(host, draft_token)?;
    let recipe = parse_recipe(&request, &ctx.project);

    // Direct talking-head cleanup shortcut when user asks to remove silences/fillers or add
    // captions on an already-assembled timeline without asking for a visual recut.
    let talking_head_only = (recipe.remove_silences || recipe.remove_fillers || recipe.captions)
        && !ctx.project.clips.is_empty()
        && recipe.target_duration_us.is_none()
        && recipe.look.is_none()
        && recipe.music == MusicPref::Unchanged
        && recipe.title.is_none()
        && recipe.shots.is_none()
        && !recipe.every_clip
        && recipe.keep_only.is_empty()
        && recipe.take_out.is_empty();
    if talking_head_only {
        let th_opts = TalkingHeadCutOptions {
            remove_silences: recipe.remove_silences,
            remove_fillers: recipe.remove_fillers,
            enable_captions: recipe.captions,
            ..TalkingHeadCutOptions::default()
        };
        let (report, dur_us) = mutate_active(host, draft_token, "Auto talking-head edit", |project, _| {
            let vad_cfg = VadConfig::default();
            let rep = plan_talking_head_cut(
                project,
                &th_opts,
                Some(|p: &Path| analyze_file_vad(p, &vad_cfg).ok()),
            );
            Ok((true, (rep, project.duration_us())))
        })?;
        return Ok(ToolResult::json(&json!({
            "mode": "talking_head",
            "removed_silence_s": us_to_secs(report.removed_silence_us),
            "removed_filler_count": report.removed_filler_count,
            "kept_segments": report.kept_segments,
            "captions_enabled": report.captions_enabled,
            "timeline_duration_s": us_to_secs(dur_us),
            "recipe_summary": recipe.summary(),
        })));
    }

    let mut analyzed_clips: Vec<(MediaAsset, ClipAnalysis)> = Vec::new();
    for asset in &ctx.project.assets {
        if asset.kind == MediaKind::Audio {
            continue;
        }
        if !recipe.keep_only.is_empty() && !recipe.keep_only.contains(&asset.id) {
            continue;
        }
        if recipe.take_out.contains(&asset.id) {
            continue;
        }
        match analyze_clip(
            Path::new(&asset.path),
            asset.kind,
            ctx.decode_backend,
            ctx.cache_dir.as_deref(),
        ) {
            Ok(analysis) => analyzed_clips.push((asset.clone(), analysis)),
            Err(err) => {
                warn!(
                    asset = %asset.name,
                    error = %err,
                    "skipping clip that failed analysis during auto_edit"
                );
            }
        }
    }

    if analyzed_clips.is_empty() {
        return Err(McpToolError::OperationFailed(
            "no usable video or image clips in the media library for auto_edit".to_string(),
        ));
    }

    let mut analyzed_music: Option<(MediaAsset, MusicAnalysis)> = None;
    if recipe.music != MusicPref::Off {
        for asset in &ctx.project.assets {
            if asset.kind != MediaKind::Audio || recipe.take_out.contains(&asset.id) {
                continue;
            }
            match analyze_music(Path::new(&asset.path), ctx.cache_dir.as_deref()) {
                Ok(Some(m)) => {
                    analyzed_music = Some((asset.clone(), m));
                    break;
                }
                Ok(None) => {}
                Err(err) => {
                    warn!(
                        asset = %asset.name,
                        error = %err,
                        "failed to analyze audio track during auto_edit"
                    );
                }
            }
        }
    }

    let decision = AutoPlanner::decide(
        &ctx.project,
        &analyzed_clips,
        analyzed_music.as_ref(),
        &recipe,
    )
    .ok_or_else(|| {
        McpToolError::OperationFailed(
            "could not build an auto-edit cut from the current media library".to_string(),
        )
    })?;

    let summary = mutate_active(host, draft_token, "Auto edit", |project, _| {
        let applied = apply_decision_to_project(project, &decision);
        if recipe.remove_silences || recipe.remove_fillers {
            let vad_cfg = VadConfig::default();
            let _ = plan_talking_head_cut(
                project,
                &TalkingHeadCutOptions {
                    remove_silences: recipe.remove_silences,
                    remove_fillers: recipe.remove_fillers,
                    enable_captions: recipe.captions,
                    ..TalkingHeadCutOptions::default()
                },
                Some(|p: &Path| analyze_file_vad(p, &vad_cfg).ok()),
            );
        } else if recipe.captions {
            project.enable_captions(None);
        }
        Ok((true, applied))
    })?;

    Ok(ToolResult::json(&json!({
        "shot_count": summary.shot_count,
        "timeline_duration_s": us_to_secs(summary.timeline_duration_us),
        "has_music": summary.has_music,
        "has_title": summary.has_title,
        "captions_enabled": recipe.captions,
        "look_applied": summary.look_applied,
        "bpm": decision.bpm.map(|b| (b * 100.0).round() / 100.0),
        "recipe_summary": recipe.summary(),
    })))
}

