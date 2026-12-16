#[allow(unused_imports)]
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_and_interact_lanes(
    ui: &mut egui::Ui,
    area_top_y: f32,
    lanes_rect: Rect,
    rows: &[LaneRowMeta],
    state: &mut EditorState,
    interaction: &mut TimelineInteraction,
    actions: &mut UiActions,
    anchors: &mut UiLayoutAnchors,
    magic_preview: Option<(&Project, &MagicShowVisualMask)>,
) {
    let lane_left_x = lanes_rect.min.x;
    let zoom = state.zoom_px_per_sec;
    let scroll_x = state.scroll_x_px;
    let voiceover_locked = !matches!(state.voiceover.phase, VoiceoverBarPhase::Idle);

    if voiceover_locked && interaction.active_drag.is_some() {
        interaction.cancel_drag(state);
    }

    let lanes_resp = ui.interact(
        lanes_rect,
        ui.make_persistent_id("timeline_lanes_viewport"),
        if voiceover_locked {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        },
    );

    // Map TrackId -> row rect for O(1) clip layout & hit-testing
    let mut track_rects: HashMap<TrackId, Rect> = HashMap::with_capacity(rows.len());
    let mut track_meta_by_id: HashMap<TrackId, &LaneRowMeta> = HashMap::with_capacity(rows.len());
    for row in rows {
        let r = Rect::from_min_max(
            pos2(lanes_rect.min.x, area_top_y + row.y_min),
            pos2(lanes_rect.max.x, area_top_y + row.y_max),
        );
        track_rects.insert(row.track.id.clone(), r);
        track_meta_by_id.insert(row.track.id.clone(), row);
    }

    // MagicShow playback path: zero per-frame Project cloning, renders ghosts/pop-ins/highlights,
    // registers every clip Rect for incoming cursors, and temporarily disables direct editing.
    if let Some((preview_project, visual_mask)) = magic_preview {
        let painter = ui.painter().with_clip_rect(lanes_rect);
        let touching_edges = compute_touching_clip_edges(preview_project);
        for clip in &preview_project.clips {
            let Some(&row_rect) = track_rects.get(&clip.track_id) else {
                continue;
            };
            let x0 = us_to_x(clip.start_us, lane_left_x, scroll_x, zoom);
            let x1 = us_to_x(clip.end_us(), lane_left_x, scroll_x, zoom).max(x0 + 3.0);
            let clip_rect = Rect::from_min_max(
                pos2(x0, row_rect.min.y + 3.0),
                pos2(x1, row_rect.max.y - 3.0),
            );
            anchors.clip_rects.insert(clip.id.clone(), clip_rect);

            if x1 < lanes_rect.min.x || x0 > lanes_rect.max.x {
                continue;
            }

            if visual_mask.ghost_clips.contains(&clip.id) {
                let name = preview_project.clip_name(clip);
                paint_magic_ghost_clip(&painter, lanes_rect, clip_rect, &name);
                continue;
            }

            let is_locked = track_meta_by_id
                .get(&clip.track_id)
                .is_some_and(|m| m.track.locked);

            let (draw_rect, pop_glow) = if let Some(&pop_t) = visual_mask.popping_clips.get(&clip.id) {
                let inset = (1.0 - pop_t).clamp(0.0, 1.0) * 2.5;
                (clip_rect.shrink(inset), Some(pop_t))
            } else {
                (clip_rect, None)
            };
            let (touching_left, touching_right) =
                touching_edges.get(&clip.id).copied().unwrap_or((false, false));

            paint_clip(
                ui.ctx(),
                &painter,
                lanes_rect,
                draw_rect,
                clip,
                preview_project,
                &state.asset_cache,
                interaction,
                lane_left_x,
                scroll_x,
                zoom,
                false,
                false,
                is_locked,
                touching_left,
                touching_right,
            );

            if let Some(pop_t) = pop_glow {
                let glow_a = ((1.0 - pop_t).clamp(0.0, 1.0) * 220.0).round() as u8;
                painter.rect_stroke(
                    draw_rect,
                    CornerRadius::same(4),
                    Stroke::new(
                        2.0,
                        Color32::from_rgba_unmultiplied(0x9B, 0x5D, 0xF7, glow_a),
                    ),
                    egui::StrokeKind::Inside,
                );
            }

            if let Some(&glow_color) = visual_mask.highlight_clips.get(&clip.id) {
                painter.rect_filled(
                    draw_rect,
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(glow_color.r(), glow_color.g(), glow_color.b(), 36),
                );
                painter.rect_stroke(
                    draw_rect,
                    CornerRadius::same(4),
                    Stroke::new(2.0, glow_color),
                    egui::StrokeKind::Inside,
                );
            }
        }
        return;
    }

    // Collect render snapshot of clips & assets so we can paint cleanly without borrow conflicts
    let project_snapshot = state.active_project().clone();
    let selected_links: HashSet<_> = project_snapshot
        .clips
        .iter()
        .filter(|c| state.selected_clips.contains(&c.id))
        .filter_map(|c| c.link_id.as_ref())
        .cloned()
        .collect();

    // While AI/AutoPlanner is thinking on an empty timeline, paint subtle pulsing dashed placeholders.
    if state.magic_running && project_snapshot.clips.is_empty() {
        let time_sec = ui.ctx().input(|i| i.time) as f32;
        paint_thinking_placeholders(&ui.painter().with_clip_rect(lanes_rect), lanes_rect, area_top_y, rows, time_sec);
    }

    // Build visible clip rects for painting & hit testing
    let touching_edges = compute_touching_clip_edges(&project_snapshot);
    let mut visible_clips: Vec<(ClipId, Rect, TrackId)> = Vec::new();
    {
        let painter = ui.painter().with_clip_rect(lanes_rect);
        for clip in &project_snapshot.clips {
            let Some(&row_rect) = track_rects.get(&clip.track_id) else {
                continue;
            };
            let x0 = us_to_x(clip.start_us, lane_left_x, scroll_x, zoom);
            let x1 = us_to_x(clip.end_us(), lane_left_x, scroll_x, zoom).max(x0 + 3.0);
            let clip_rect = Rect::from_min_max(
                pos2(x0, row_rect.min.y + 3.0),
                pos2(x1, row_rect.max.y - 3.0),
            );
            anchors.clip_rects.insert(clip.id.clone(), clip_rect);
            if x1 < lanes_rect.min.x || x0 > lanes_rect.max.x {
                continue;
            }
            let is_selected = state.selected_clips.contains(&clip.id);
            let is_linked_highlight = !is_selected
                && clip
                    .link_id
                    .as_ref()
                    .is_some_and(|lid| selected_links.contains(lid));
            let is_locked = track_meta_by_id
                .get(&clip.track_id)
                .is_some_and(|m| m.track.locked);
            let (touching_left, touching_right) =
                touching_edges.get(&clip.id).copied().unwrap_or((false, false));

            paint_clip(
                ui.ctx(),
                &painter,
                lanes_rect,
                clip_rect,
                clip,
                &project_snapshot,
                &state.asset_cache,
                interaction,
                lane_left_x,
                scroll_x,
                zoom,
                is_selected,
                is_linked_highlight,
                is_locked,
                touching_left,
                touching_right,
            );
            visible_clips.push((clip.id.clone(), clip_rect, clip.track_id.clone()));
        }
    }

    // Lock all destructive lane edits (DnD, Blade, Move/Trim/Keyframe/Marquee drags, context menu)
    // during active voiceover countdown/recording while keeping clips & live crimson overlay undimmed.
    if voiceover_locked {
        interaction.active_snap_guide_us = None;
        return;
    }

    // ------------------------------------------------------------------------
    // Media Bin Drag-and-Drop Ghost Preview & Insertion
    // ------------------------------------------------------------------------
    let dnd_asset = egui::DragAndDrop::payload::<AssetId>(ui.ctx());
    if let Some(asset_id_arc) = dnd_asset
        && lanes_resp.contains_pointer()
        && let Some(pointer) = ui.ctx().pointer_hover_pos()
    {
        let asset_id = asset_id_arc.as_ref();
        if let Some(asset) = project_snapshot.asset(asset_id) {
            let needed_kind = match asset.kind {
                MediaKind::Audio => TrackKind::Audio,
                MediaKind::Video | MediaKind::Image => TrackKind::Video,
            };
            let hovered_row = row_at_y(rows, area_top_y, pointer.y);
            let target_track_id = resolve_media_drop_track(
                &project_snapshot,
                needed_kind,
                hovered_row.map(|r| &r.track.id),
            );
            let target_row = target_track_id
                .as_ref()
                .and_then(|tid| track_meta_by_id.get(tid).copied());

            if let Some(row) = target_row {
                let raw_us = x_to_us(pointer.x, lane_left_x, scroll_x, zoom);
                let drop_dur = asset.duration_us.max(project_snapshot.min_clip_duration_us());
                let drop_us = if state.snap_enabled {
                    let mut cands = project_snapshot.snap_targets(&HashSet::new());
                    cands.push(state.playhead_us);
                    let snap = snap_clip_span_us(
                        raw_us,
                        drop_dur,
                        &cands,
                        lane_left_x,
                        scroll_x,
                        zoom,
                        SNAP_THRESHOLD_PX,
                    );
                    interaction.active_snap_guide_us = snap.guide_us;
                    snap.time_us
                } else {
                    interaction.active_snap_guide_us = None;
                    project_snapshot.snap_frame_us(raw_us)
                };

                // Paint translucent ghost clip preview
                let gx0 = us_to_x(drop_us, lane_left_x, scroll_x, zoom);
                let gx1 = us_to_x(drop_us.saturating_add(drop_dur), lane_left_x, scroll_x, zoom)
                    .max(gx0 + 12.0);
                let ghost_rect = Rect::from_min_max(
                    pos2(gx0, area_top_y + row.y_min + 3.0),
                    pos2(gx1, area_top_y + row.y_max - 3.0),
                );
                let painter = ui.painter().with_clip_rect(lanes_rect);
                painter.rect_filled(
                    ghost_rect,
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(0xF2, 0x5C, 0x3B, 72),
                );
                painter.rect_stroke(
                    ghost_rect,
                    CornerRadius::same(4),
                    Stroke::new(1.5, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    pos2(ghost_rect.min.x + 6.0, ghost_rect.min.y + 5.0),
                    Align2::LEFT_TOP,
                    &asset.name,
                    FontId::proportional(11.0),
                    theme::TEXT_PRIMARY,
                );

                // Commit drop when pointer releases payload over lanes
                if lanes_resp.dnd_release_payload::<AssetId>().is_some() {
                    let tid = row.track.id.clone();
                    state.insert_asset_on_track(asset_id, Some(&tid), drop_us);
                    interaction.active_snap_guide_us = None;
                }
            } else {
                interaction.active_snap_guide_us = None;
                ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
            }
        }
        return;
    } else if interaction.active_drag.is_none() {
        interaction.active_snap_guide_us = None;
    }

    // ------------------------------------------------------------------------
    // Hover Cursor & Blade Cut Line Preview
    // ------------------------------------------------------------------------
    let hover_pos = lanes_resp.hover_pos();
    let hovered_clip = hover_pos.and_then(|pos| hit_test_clip(&visible_clips, pos));

    if interaction.active_drag.is_none() {
        match state.tool {
            EditTool::Blade => {
                if let (Some(pos), Some((cid, crect, tid))) = (hover_pos, hovered_clip.as_ref())
                    && !project_snapshot.is_track_locked(tid)
                {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                    let raw_us = x_to_us(pos.x, lane_left_x, scroll_x, zoom);
                    let cut_us = if state.snap_enabled {
                        let mut cands = project_snapshot.snap_targets(&HashSet::new());
                        cands.push(state.playhead_us);
                        let snap = snap_time_us(
                            raw_us,
                            &cands,
                            lane_left_x,
                            scroll_x,
                            zoom,
                            SNAP_THRESHOLD_PX,
                        );
                        snap.time_us
                    } else {
                        project_snapshot.snap_frame_us(raw_us)
                    };
                    let cut_x = us_to_x(cut_us, lane_left_x, scroll_x, zoom);
                    if cut_x > crect.min.x && cut_x < crect.max.x {
                        let painter = ui.painter().with_clip_rect(lanes_rect);
                        painter.line_segment(
                            [pos2(cut_x, crect.min.y), pos2(cut_x, crect.max.y)],
                            Stroke::new(2.0, theme::ACCENT),
                        );
                    }
                    if lanes_resp.clicked() {
                        let alt = ui.input(|i| i.modifiers.alt);
                        let target_cid = cid.clone();
                        let created = {
                            let mut targets = HashSet::from([target_cid]);
                            if !alt {
                                targets = project_snapshot.linked_clip_ids(&targets);
                            }
                            let mut created_ids = Vec::new();
                            state.commit_edit("Blade Split", |p| {
                                created_ids = p.split_clips_at(&targets, cut_us);
                            });
                            created_ids
                        };
                        if !created.is_empty() {
                            state.selected_clips = created.into_iter().collect();
                            state.show_inspector = true;
                        }
                        return;
                    }
                } else if lanes_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                }
            }
            EditTool::Select => {
                if let (Some(pos), Some((cid, crect, tid))) = (hover_pos, hovered_clip.as_ref())
                    && !project_snapshot.is_track_locked(tid)
                {
                    let over_kf = project_snapshot
                        .clip(cid)
                        .and_then(|c| hit_test_keyframe_diamond(c, *crect, pos, zoom))
                        .is_some();
                    let over_tr = project_snapshot
                        .clip(cid)
                        .and_then(|c| c.transition_in.map(|tr| (c, tr)))
                        .is_some_and(|(c, tr)| {
                            if tr.duration_us <= 0 {
                                return false;
                            }
                            let tr_w = ((tr.duration_us.min(c.duration_us) as f64
                                / MICROS_PER_SEC as f64)
                                * zoom as f64) as f32;
                            let handle_x = (crect.min.x + tr_w).min(crect.max.x);
                            tr_w >= 8.0 && (pos.x - handle_x).abs() <= 6.0
                        });
                    if over_kf || over_tr {
                        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    } else {
                        match classify_clip_hit_zone(*crect, pos.x) {
                            ClipHitZone::HeadTrim | ClipHitZone::TailTrim => {
                                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                            }
                            ClipHitZone::Body => {
                                ui.ctx().set_cursor_icon(CursorIcon::Grab);
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Select Mode Click, Move Drag & Trim Drag
    // ------------------------------------------------------------------------
    if state.tool == EditTool::Select {
        let (shift, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));

        if lanes_resp.clicked()
            && let Some(pos) = lanes_resp.interact_pointer_pos()
        {
            if let Some((cid, _, _)) = hit_test_clip(&visible_clips, pos) {
                state.select_clip(&cid, shift, !alt);
            } else {
                state.clear_selection();
                let raw_us = x_to_us(pos.x, lane_left_x, scroll_x, zoom);
                let target_us = project_snapshot
                    .snap_frame_us(raw_us)
                    .clamp(0, project_snapshot.duration_us().max(0));
                actions.seek_to_us = Some(target_us);
            }
        }

        if lanes_resp.drag_started_by(egui::PointerButton::Primary) {
            let press_pos = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| lanes_resp.interact_pointer_pos());
            if let Some(pos) = press_pos {
                if let Some((cid, crect, tid)) = hit_test_clip(&visible_clips, pos)
                    && !project_snapshot.is_track_locked(&tid)
                    && let Some(anchor) = project_snapshot.clip(&cid)
                {
                    // Check bottom-edge gold keyframe diamond hit-test first so diamonds near clip edges stay grabbable
                    if let Some(kf_us) = hit_test_keyframe_diamond(anchor, crect, pos, zoom) {
                        if !state.selected_clips.contains(&cid) {
                            state.select_clip(&cid, false, !alt);
                        }
                        interaction.active_drag = Some(ActiveTimelineDrag::MoveKeyframe {
                            clip_id: cid,
                            origin_kf_us: kf_us,
                            origin_pointer_x: pos.x,
                        });
                        state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                    } else {
                    // Check draggable right-edge handle of incoming transition before head/body hit-test
                    let hit_transition_handle = anchor.transition_in.and_then(|tr_in| {
                        if tr_in.duration_us <= 0 {
                            return None;
                        }
                        let tr_w = ((tr_in.duration_us.min(anchor.duration_us) as f64
                            / MICROS_PER_SEC as f64)
                            * zoom as f64) as f32;
                        let handle_x = (crect.min.x + tr_w).min(crect.max.x);
                        (tr_w >= 8.0 && (pos.x - handle_x).abs() <= 6.0).then_some(tr_in.duration_us)
                    });
                    if let Some(orig_tr_dur) = hit_transition_handle {
                        if !state.selected_clips.contains(&cid) {
                            state.select_clip(&cid, false, !alt);
                        }
                        interaction.active_drag = Some(ActiveTimelineDrag::ResizeTransition {
                            clip_id: cid,
                            origin_pointer_x: pos.x,
                            origin_dur_us: orig_tr_dur,
                        });
                        state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                    } else {
                    match classify_clip_hit_zone(crect, pos.x) {
                        ClipHitZone::HeadTrim => {
                            if !state.selected_clips.contains(&cid) {
                                state.select_clip(&cid, false, !alt);
                            }
                            let linked_partner = (!alt)
                                .then(|| {
                                    find_matching_linked_partner(
                                        &project_snapshot,
                                        anchor,
                                        true,
                                    )
                                })
                                .flatten();
                            interaction.active_drag = Some(ActiveTimelineDrag::TrimHead {
                                clip_id: cid,
                                linked_partner,
                                origin_pointer_x: pos.x,
                                origin_start_us: anchor.start_us,
                            });
                            state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                        }
                        ClipHitZone::TailTrim => {
                            if !state.selected_clips.contains(&cid) {
                                state.select_clip(&cid, false, !alt);
                            }
                            let linked_partner = (!alt)
                                .then(|| {
                                    find_matching_linked_partner(
                                        &project_snapshot,
                                        anchor,
                                        false,
                                    )
                                })
                                .flatten();
                            interaction.active_drag = Some(ActiveTimelineDrag::TrimTail {
                                clip_id: cid,
                                linked_partner,
                                origin_pointer_x: pos.x,
                                origin_end_us: anchor.end_us(),
                            });
                            state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                        }
                        ClipHitZone::Body => {
                            if !state.selected_clips.contains(&cid) {
                                state.select_clip(&cid, shift, !alt);
                            }
                            let mut drag_set = state.selected_clips.clone();
                            drag_set.insert(cid.clone());
                            if !alt {
                                drag_set = project_snapshot.linked_clip_ids(&drag_set);
                            }
                            let movable = project_snapshot.unlocked_clip_ids(&drag_set);
                            if !movable.is_empty()
                                && let Some(anchor_meta) = track_meta_by_id.get(&anchor.track_id)
                            {
                                let mut track_offsets = HashMap::with_capacity(movable.len());
                                for mid in &movable {
                                    if let Some(mc) = project_snapshot.clip(mid)
                                        && let Some(mmeta) = track_meta_by_id.get(&mc.track_id)
                                    {
                                        track_offsets.insert(
                                            mid.clone(),
                                            (mmeta.track.kind, mmeta.track_index),
                                        );
                                    }
                                }
                                interaction.active_drag = Some(ActiveTimelineDrag::Move {
                                    anchor_clip: cid,
                                    clip_ids: movable,
                                    origin_pointer_x: pos.x,
                                    origin_start_us: anchor.start_us,
                                    origin_duration_us: anchor.duration_us,
                                    anchor_kind: anchor_meta.track.kind,
                                    anchor_track_index: anchor_meta.track_index,
                                    track_offsets,
                                });
                                state.begin_drag_edit_for(TIMELINE_DRAG_OWNER);
                            }
                        }
                    }
                    }
                    }
                } else {
                    // Drag started on empty timeline space -> rectangular Marquee Box Selection!
                    let baseline = if shift {
                        state.selected_clips.clone()
                    } else {
                        HashSet::new()
                    };
                    interaction.active_drag = Some(ActiveTimelineDrag::Marquee {
                        origin: pos,
                        current: pos,
                        additive: shift,
                        baseline_selection: baseline,
                    });
                }
            }
        }
    }

    // Right-click Context Menu on timeline clips / empty lane space
    if lanes_resp.secondary_clicked()
        && let Some(pos) = lanes_resp.interact_pointer_pos()
        && let Some((cid, _, _)) = hit_test_clip(&visible_clips, pos)
        && !state.selected_clips.contains(&cid)
    {
        state.select_clip(&cid, false, true);
    }
    lanes_resp.context_menu(|ui| {
        let zh = state.lang == Lang::ZhCn;
        let has_sel = !state.selected_clips.is_empty();
        let has_clip = !state.clipboard_clips.is_empty();
        let has_attrs = state.clipboard_attrs.is_some();

        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "在播放头分割 (S)" } else { "Split at Playhead (S)" }),
            )
            .clicked()
        {
            state.split_at_playhead();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "复制片段与属性 (⌘C)" } else { "Copy Clips & FX (⌘C)" }),
            )
            .clicked()
        {
            state.copy_selected_clips();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_clip,
                egui::Button::new(if zh { "粘贴到播放头 (⌘V)" } else { "Paste at Playhead (⌘V)" }),
            )
            .clicked()
        {
            state.paste_clipboard_at_playhead();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel && has_attrs,
                egui::Button::new(if zh {
                    "粘贴特效与调色属性 (⇧⌘V)"
                } else {
                    "Paste FX & Grade Attributes (⇧⌘V)"
                }),
            )
            .clicked()
        {
            state.paste_attributes_to_selected();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "原地复制 (⌘D)" } else { "Duplicate (⌘D)" }),
            )
            .clicked()
        {
            state.duplicate_selected();
            ui.close_menu();
        }

        ui.separator();
        if ui
            .button(if zh {
                "选择播放头之后全部片段 (A)"
            } else {
                "Select Forward from Playhead (A)"
            })
            .clicked()
        {
            state.select_clips_from_playhead_forward();
            ui.close_menu();
        }
        if ui
            .button(if zh { "全选全部片段 (⌘A)" } else { "Select All Clips (⌘A)" })
            .clicked()
        {
            state.select_all_clips();
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "重置速度为 1.0x" } else { "Reset Speed to 1.0x" }),
            )
            .clicked()
        {
            let ids = state.selected_clips.clone();
            state.commit_edit("Reset Speed 1.0x", |p| {
                p.set_clips_speed(&ids, 1.0);
            });
            ui.close_menu();
        }

        // Vocal / accompaniment stem separation for any selected audio clip or video clip with audio
        let sep_target_clip = if state.selected_clips.len() <= 2 {
            let p = state.active_project();
            state.selected_clips.iter().find_map(|cid| {
                let c = p.clip(cid)?;
                if c.kind == ClipKind::Audio && c.asset_id.is_some() {
                    return Some(c.id.clone());
                }
                if c.kind == ClipKind::Video {
                    if let Some(link) = c.link_id.as_ref()
                        && let Some(ac) = p.clips.iter().find(|x| {
                            x.kind == ClipKind::Audio
                                && x.link_id.as_ref() == Some(link)
                                && x.asset_id.is_some()
                        })
                    {
                        return Some(ac.id.clone());
                    }
                    if c.asset_id
                        .as_ref()
                        .and_then(|aid| p.asset(aid))
                        .is_some_and(|a| a.has_audio)
                    {
                        return Some(c.id.clone());
                    }
                }
                None
            })
        } else {
            None
        };
        if let Some(sep_cid) = sep_target_clip {
            let busy = state.bg_task_running.is_some();
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(if zh {
                        "分离人声 / 伴奏 (AI)"
                    } else {
                        "Separate Vocals / BGM (AI)"
                    }),
                )
                .clicked()
            {
                actions.separate_vocals_for_clip = Some(sep_cid);
                ui.close_menu();
            }
        }

        let playhead_us = state.playhead_us;
        let can_add_kf = has_sel
            && state.selected_clips.iter().any(|cid| {
                state.active_project().clip(cid).is_some_and(|c| {
                    !state.active_project().is_track_locked(&c.track_id)
                        && playhead_us >= c.start_us
                        && playhead_us <= c.end_us()
                })
            });
        let has_any_kf = has_sel
            && state.selected_clips.iter().any(|cid| {
                state.active_project().clip(cid).is_some_and(|c| {
                    !state.active_project().is_track_locked(&c.track_id)
                        && c.keyframes.as_ref().is_some_and(|k| !k.is_empty())
                })
            });
        if ui
            .add_enabled(
                can_add_kf,
                egui::Button::new(if zh {
                    "◆ 在播放头打关键帧"
                } else {
                    "◆ Add Keyframe at Playhead"
                }),
            )
            .clicked()
        {
            let ids = state.selected_clips.clone();
            let easing = state.keyframe_easing;
            state.commit_edit("Add Keyframe at Playhead", |p| {
                for cid in &ids {
                    let Some(c_ro) = p.clip(cid).cloned() else {
                        continue;
                    };
                    if p.is_track_locked(&c_ro.track_id)
                        || playhead_us < c_ro.start_us
                        || playhead_us > c_ro.end_us()
                    {
                        continue;
                    }
                    let local_us = (playhead_us - c_ro.start_us).clamp(0, c_ro.duration_us);
                    let is_audio = p
                        .tracks(TrackKind::Audio)
                        .iter()
                        .any(|t| t.id == c_ro.track_id);
                    if let Some(c) = p.clip_mut(cid) {
                        let tf = c.transform.unwrap_or_default();
                        let base_rot = c.effects.map(|e| e.rotation_deg).unwrap_or(0.0);
                        let base_gain = c.gain_db;
                        let kf = c.keyframes.get_or_insert_with(Default::default);
                        if is_audio {
                            let vol = kf.volume_db.evaluate(local_us).unwrap_or(base_gain);
                            kf.volume_db.set_point(local_us, vol, easing);
                        } else {
                            let sc = kf.scale.evaluate(local_us).unwrap_or(tf.scale);
                            let px = kf.x.evaluate(local_us).unwrap_or(tf.x);
                            let py = kf.y.evaluate(local_us).unwrap_or(tf.y);
                            let rot = kf.rotation_deg.evaluate(local_us).unwrap_or(base_rot);
                            let op = kf.opacity.evaluate(local_us).unwrap_or(1.0);
                            kf.scale.set_point(local_us, sc, easing);
                            kf.x.set_point(local_us, px, easing);
                            kf.y.set_point(local_us, py, easing);
                            kf.rotation_deg.set_point(local_us, rot, easing);
                            kf.opacity.set_point(local_us, op, easing);
                        }
                    }
                }
            });
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_any_kf,
                egui::Button::new(if zh { "清除关键帧" } else { "Clear Keyframes" }),
            )
            .clicked()
        {
            let ids = state.selected_clips.clone();
            state.commit_edit("Clear Keyframes", |p| {
                for cid in &ids {
                    let locked = p
                        .clip(cid)
                        .is_some_and(|c| p.is_track_locked(&c.track_id));
                    if !locked && let Some(c) = p.clip_mut(cid) {
                        c.keyframes = None;
                    }
                }
            });
            ui.close_menu();
        }

        ui.separator();
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "删除 (⌫)" } else { "Delete (⌫)" }),
            )
            .clicked()
        {
            state.delete_selected(false);
            ui.close_menu();
        }
        if ui
            .add_enabled(
                has_sel,
                egui::Button::new(if zh { "波纹删除 (⇧⌫)" } else { "Ripple Delete (⇧⌫)" }),
            )
            .clicked()
        {
            state.delete_selected(true);
            ui.close_menu();
        }
    });

    // Guard against stale active_drag if an external action (Undo/Redo/Shortcut) cancelled drag ownership
    if interaction.active_drag.is_some()
        && !matches!(interaction.active_drag, Some(ActiveTimelineDrag::Marquee { .. }))
        && state.drag_owner() != Some(TIMELINE_DRAG_OWNER)
    {
        interaction.active_drag = None;
        interaction.active_snap_guide_us = None;
    }

    // Active drag continuation & completion
    if let Some(drag_clone) = interaction.active_drag.clone() {
        let primary_down = ui.input(|i| i.pointer.primary_down());
        let dragged_primary = lanes_resp.dragged_by(egui::PointerButton::Primary);
        let stopped_primary = lanes_resp.drag_stopped_by(egui::PointerButton::Primary);
        if (dragged_primary || primary_down)
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
        {
            match drag_clone {
                ActiveTimelineDrag::Move {
                    ref clip_ids,
                    origin_pointer_x,
                    origin_start_us,
                    origin_duration_us,
                    anchor_kind,
                    anchor_track_index,
                    ref track_offsets,
                    ..
                } => {
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let raw_delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let raw_start = origin_start_us.saturating_add(raw_delta_us).max(0);

                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let hovered_row = row_at_y(rows, area_top_y, pointer.y);
                    let hovered_locked = hovered_row.is_some_and(|r| r.track.locked);
                    let track_delta: isize = match hovered_row {
                        Some(r) if r.track.kind == anchor_kind => {
                            (r.track_index as isize) - (anchor_track_index as isize)
                        }
                        _ => 0,
                    };

                    let mut snap_guide: Option<Micros> = None;
                    let mut vertical_blocked = hovered_locked;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let snapped_start = if snap_enabled {
                            let mut cands = p.snap_targets(clip_ids);
                            cands.push(playhead_us);
                            let snap = snap_clip_span_us(
                                raw_start,
                                origin_duration_us,
                                &cands,
                                lane_left_x,
                                scroll_x,
                                zoom,
                                SNAP_THRESHOLD_PX,
                            );
                            snap_guide = snap.guide_us;
                            snap.time_us
                        } else {
                            p.snap_frame_us(raw_start)
                        };
                        let final_delta = snapped_start.saturating_sub(origin_start_us);

                        let target_tracks = match resolve_vertical_move_tracks(
                            p,
                            anchor_kind,
                            track_offsets,
                            track_delta,
                        ) {
                            Some(map) => map,
                            None => {
                                vertical_blocked = true;
                                HashMap::new()
                            }
                        };
                        p.move_clips(clip_ids, final_delta, &target_tracks);
                    });
                    ui.ctx().set_cursor_icon(if vertical_blocked {
                        CursorIcon::NotAllowed
                    } else {
                        CursorIcon::Grabbing
                    });
                    interaction.active_snap_guide_us = snap_guide;
                }
                ActiveTimelineDrag::TrimHead {
                    ref clip_id,
                    ref linked_partner,
                    origin_pointer_x,
                    origin_start_us,
                } => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let raw_delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let raw_start = origin_start_us.saturating_add(raw_delta_us).max(0);
                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let mut excluding = HashSet::from([clip_id.clone()]);
                    if let Some(lp) = linked_partner {
                        excluding.insert(lp.clone());
                    }

                    let mut snap_guide: Option<Micros> = None;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let target_start = if snap_enabled {
                            let mut cands = p.snap_targets(&excluding);
                            cands.push(playhead_us);
                            let snap = snap_time_us(
                                raw_start,
                                &cands,
                                lane_left_x,
                                scroll_x,
                                zoom,
                                SNAP_THRESHOLD_PX,
                            );
                            snap_guide = snap.guide_us;
                            snap.time_us
                        } else {
                            p.snap_frame_us(raw_start)
                        };
                        let clamped_start = clamp_head_trim_for_pair(
                            p,
                            clip_id,
                            linked_partner.as_ref(),
                            target_start,
                        );
                        if clamped_start != target_start {
                            snap_guide = None;
                        }
                        p.trim_clip_head(clip_id, clamped_start);
                        if let Some(lp) = linked_partner {
                            p.trim_clip_head(lp, clamped_start);
                        }
                    });
                    interaction.active_snap_guide_us = snap_guide;
                }
                ActiveTimelineDrag::TrimTail {
                    ref clip_id,
                    ref linked_partner,
                    origin_pointer_x,
                    origin_end_us,
                } => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let raw_delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let raw_end = origin_end_us.saturating_add(raw_delta_us).max(0);
                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let mut excluding = HashSet::from([clip_id.clone()]);
                    if let Some(lp) = linked_partner {
                        excluding.insert(lp.clone());
                    }

                    let mut snap_guide: Option<Micros> = None;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let target_end = if snap_enabled {
                            let mut cands = p.snap_targets(&excluding);
                            cands.push(playhead_us);
                            let snap = snap_time_us(
                                raw_end,
                                &cands,
                                lane_left_x,
                                scroll_x,
                                zoom,
                                SNAP_THRESHOLD_PX,
                            );
                            snap_guide = snap.guide_us;
                            snap.time_us
                        } else {
                            p.snap_frame_us(raw_end)
                        };
                        let clamped_end = clamp_tail_trim_for_pair(
                            p,
                            clip_id,
                            linked_partner.as_ref(),
                            target_end,
                        );
                        if clamped_end != target_end {
                            snap_guide = None;
                        }
                        p.trim_clip_tail(clip_id, clamped_end);
                        if let Some(lp) = linked_partner {
                            p.trim_clip_tail(lp, clamped_end);
                        }
                    });
                    interaction.active_snap_guide_us = snap_guide;
                }
                ActiveTimelineDrag::Marquee {
                    origin,
                    additive: _,
                    ref baseline_selection,
                    ..
                } => {
                    let marquee_rect = Rect::from_two_pos(origin, pointer);
                    let mut next_sel = baseline_selection.clone();
                    for (cid, crect, tid) in &visible_clips {
                        if !project_snapshot.is_track_locked(tid)
                            && crect.intersects(marquee_rect)
                        {
                            next_sel.insert(cid.clone());
                        }
                    }
                    let marquee_alt = ui.input(|i| i.modifiers.alt);
                    if !marquee_alt && !next_sel.is_empty() {
                        next_sel = project_snapshot.linked_clip_ids(&next_sel);
                    }
                    state.selected_clips = next_sel;
                    if !state.selected_clips.is_empty() {
                        state.show_inspector = true;
                    }
                    // Paint crisp translucent selection marquee overlay
                    let painter = ui.painter();
                    painter.rect_filled(
                        marquee_rect,
                        CornerRadius::same(2),
                        Color32::from_rgba_unmultiplied(88, 140, 255, 42),
                    );
                    painter.rect_stroke(
                        marquee_rect,
                        CornerRadius::same(2),
                        Stroke::new(1.5, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if let Some(ActiveTimelineDrag::Marquee { current, .. }) =
                        interaction.active_drag.as_mut()
                    {
                        *current = pointer;
                    }
                }
                ActiveTimelineDrag::ResizeTransition {
                    ref clip_id,
                    origin_pointer_x,
                    origin_dur_us,
                } => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let cid_t = clip_id.clone();
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        if let Some(c) = p.clip_mut(&cid_t)
                            && let Some(ref mut tr) = c.transition_in
                        {
                            let max_dur = (c.duration_us / 2).clamp(50_000, 3_000_000);
                            tr.duration_us =
                                origin_dur_us.saturating_add(delta_us).clamp(50_000, max_dur);
                        }
                    });
                }
                ActiveTimelineDrag::MoveKeyframe {
                    ref clip_id,
                    origin_kf_us,
                    origin_pointer_x,
                } => {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let dx = pointer.x - origin_pointer_x;
                    let delta_sec = (dx as f64) / (zoom.max(1.0) as f64);
                    let delta_us = (delta_sec * (MICROS_PER_SEC as f64)).round() as Micros;
                    let cid_k = clip_id.clone();
                    let snap_enabled = state.snap_enabled;
                    let playhead_us = state.playhead_us;
                    let mut snapped_target_us: Option<(Micros, Micros)> = None;
                    let mut snap_guide: Option<Micros> = None;
                    state.update_drag_edit_from_baseline_for(TIMELINE_DRAG_OWNER, |p| {
                        let Some(c_start) = p.clip(&cid_k).map(|c| c.start_us) else {
                            return;
                        };
                        let Some(c_dur) = p.clip(&cid_k).map(|c| c.duration_us) else {
                            return;
                        };
                        let raw_local = origin_kf_us.saturating_add(delta_us).clamp(0, c_dur);
                        let mut target_local = p.snap_frame_us(raw_local).clamp(0, c_dur);
                        if snap_enabled {
                            let ph_local = playhead_us - c_start;
                            if ph_local >= 0 && ph_local <= c_dur {
                                let raw_x = us_to_x(c_start + raw_local, lane_left_x, scroll_x, zoom);
                                let ph_x = us_to_x(playhead_us, lane_left_x, scroll_x, zoom);
                                if (raw_x - ph_x).abs() <= SNAP_THRESHOLD_PX {
                                    target_local = ph_local;
                                    snap_guide = Some(playhead_us);
                                }
                            }
                        }
                        if let Some(c) = p.clip_mut(&cid_k)
                            && let Some(ref mut kf) = c.keyframes
                        {
                            kf.move_timestamp(origin_kf_us, target_local, c_dur);
                            snapped_target_us = Some((c_start + target_local, target_local));
                        }
                    });
                    interaction.active_snap_guide_us = snap_guide;
                    if let Some((abs_us, local_us)) = snapped_target_us {
                        let bx = us_to_x(abs_us, lane_left_x, scroll_x, zoom);
                        let badge_text = format!("◆ {:.2}s", local_us as f64 / MICROS_PER_SEC as f64);
                        let badge_pos = pos2(bx, (pointer.y - 18.0).max(lanes_rect.min.y + 10.0));
                        let painter = ui.painter();
                        let pill = Rect::from_center_size(badge_pos, vec2(54.0, 16.0));
                        painter.rect_filled(
                            pill,
                            CornerRadius::same(4),
                            Color32::from_rgba_unmultiplied(18, 18, 22, 235),
                        );
                        painter.rect_stroke(
                            pill,
                            CornerRadius::same(4),
                            Stroke::new(1.0, Color32::from_rgb(0xFB, 0xBF, 0x24)),
                            egui::StrokeKind::Inside,
                        );
                        painter.text(
                            badge_pos,
                            Align2::CENTER_CENTER,
                            badge_text,
                            FontId::monospace(9.5),
                            Color32::from_rgb(0xFB, 0xBF, 0x24),
                        );
                    }
                }
            }
        }

        if stopped_primary || !primary_down {
            let finished = interaction.active_drag.take();
            interaction.active_snap_guide_us = None;
            if !matches!(finished, Some(ActiveTimelineDrag::Marquee { .. })) {
                let label = match finished {
                    Some(ActiveTimelineDrag::Move { .. }) => "Move Clip",
                    Some(ActiveTimelineDrag::TrimHead { .. })
                    | Some(ActiveTimelineDrag::TrimTail { .. }) => "Trim Clip",
                    Some(ActiveTimelineDrag::ResizeTransition { .. }) => "Resize Transition",
                    Some(ActiveTimelineDrag::MoveKeyframe { .. }) => "Move Keyframe",
                    _ => "Edit Clip",
                };
                state.finish_drag_edit_for(TIMELINE_DRAG_OWNER, label);
            }
        }
    }
}

pub(super) fn find_matching_linked_partner(project: &Project, clip: &Clip, head: bool) -> Option<ClipId> {
    let link = clip.link_id.as_ref()?;
    let tol = (project.fps.frame_duration_us() / 2).max(1);
    project
        .clips
        .iter()
        .find(|other| {
            other.id != clip.id
                && other.link_id.as_ref() == Some(link)
                && !project.is_track_locked(&other.track_id)
                && if head {
                    (other.start_us - clip.start_us).abs() <= tol
                } else {
                    (other.end_us() - clip.end_us()).abs() <= tol
                }
        })
        .map(|other| other.id.clone())
}

pub(super) fn clamp_head_trim_for_pair(
    project: &Project,
    clip_id: &ClipId,
    partner: Option<&ClipId>,
    desired_start: Micros,
) -> Micros {
    let Some(c) = project.clip(clip_id) else {
        return desired_start;
    };
    let Some((mut lo, mut hi)) = project.trim_limits(clip_id, true, &HashSet::new()) else {
        return desired_start;
    };
    if let Some(pid) = partner
        && let Some((plo, phi)) = project.trim_limits(pid, true, &HashSet::new())
    {
        lo = lo.max(plo);
        hi = hi.min(phi);
    }
    let delta = desired_start
        .saturating_sub(c.start_us)
        .clamp(lo.min(hi), hi);
    c.start_us.saturating_add(delta).max(0)
}

pub(super) fn clamp_tail_trim_for_pair(
    project: &Project,
    clip_id: &ClipId,
    partner: Option<&ClipId>,
    desired_end: Micros,
) -> Micros {
    let Some(c) = project.clip(clip_id) else {
        return desired_end;
    };
    let Some((mut lo, mut hi)) = project.trim_limits(clip_id, false, &HashSet::new()) else {
        return desired_end;
    };
    if let Some(pid) = partner
        && let Some((plo, phi)) = project.trim_limits(pid, false, &HashSet::new())
    {
        lo = lo.max(plo);
        hi = hi.min(phi);
    }
    let current_end = c.end_us();
    let delta = desired_end
        .saturating_sub(current_end)
        .clamp(lo, hi.max(lo));
    current_end.saturating_add(delta)
}

pub(super) fn hit_test_keyframe_diamond(
    clip: &Clip,
    crect: Rect,
    pos: Pos2,
    zoom: f32,
) -> Option<Micros> {
    let kf = clip.keyframes.as_ref()?;
    if crect.width() <= 12.0 || pos.y < crect.max.y - 14.0 || pos.y > crect.max.y + 2.0 {
        return None;
    }
    let mut best: Option<(Micros, f32)> = None;
    for t_local in kf.unique_timestamps() {
        let kx = crect.min.x
            + ((t_local.clamp(0, clip.duration_us) as f64 / MICROS_PER_SEC as f64) * zoom as f64)
                as f32;
        let dist = (pos.x - kx).abs();
        if dist <= 7.0 && best.is_none_or(|(_, d)| dist < d) {
            best = Some((t_local, dist));
        }
    }
    best.map(|(t, _)| t)
}

pub(super) fn hit_test_clip(
    visible_clips: &[(ClipId, Rect, TrackId)],
    pos: Pos2,
) -> Option<(ClipId, Rect, TrackId)> {
    visible_clips
        .iter()
        .rev()
        .find(|(_, r, _)| r.contains(pos))
        .cloned()
}

pub(super) fn row_at_y(rows: &[LaneRowMeta], area_top_y: f32, pointer_y: f32) -> Option<&LaneRowMeta> {
    let local_y = pointer_y - area_top_y;
    rows.iter()
        .find(|r| local_y >= r.y_min && local_y <= r.y_max + TRACK_GAP)
}

