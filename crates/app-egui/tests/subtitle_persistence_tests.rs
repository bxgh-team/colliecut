use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use app_egui::i18n::Lang;
use app_egui::shortcuts::{
    ShortcutEvent, ShortcutModifiers, handle_shortcuts, resolve_shortcut_key,
};
use app_egui::state::{EditorState, TemplateEditorDraft};
use app_egui::ui::timeline::TimelineInteraction;
use app_egui::ui::{self, UiActions};
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
use project_model::time::MICROS_PER_SEC;
use project_model::{Clip, ClipKind, Project, SvgTemplateBinding, load_project};
use serde_json::json;

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "colliecut_{prefix}_{}_{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Pos2> {
    fn walk(shape: &Shape, needle: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(ts) => {
                if ts.galley.text().contains(needle) {
                    Some(ts.visual_bounding_rect().center())
                } else {
                    None
                }
            }
            Shape::Vec(children) => children.iter().find_map(|s| walk(s, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|cs| walk(&cs.shape, needle))
}

fn raw_input(events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360.0, 640.0))),
        events,
        ..Default::default()
    }
}

fn click_events(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn make_two_subtitle_state() -> (EditorState, project_model::ClipId, project_model::ClipId) {
    let mut state = EditorState::new();
    state.lang = Lang::ZhCn;
    let mut proj = Project::new("字幕保存测试");
    let id1 = proj
        .insert_text_clip("原始字幕一", None, 0, 3 * MICROS_PER_SEC)
        .expect("insert sub 1");
    let t1 = proj.clip(&id1).unwrap().track_id.clone();
    let id2 = proj
        .insert_text_clip(
            "原始字幕二",
            Some(&t1),
            4 * MICROS_PER_SEC,
            3 * MICROS_PER_SEC,
        )
        .expect("insert sub 2");
    state.history = project_model::ProjectHistory::new(proj);
    (state, id1, id2)
}

#[test]
fn subtitle_panel_edit_updates_live_preview_and_persists_on_save_while_focused() {
    let tmp = TempDirGuard::new("sub_save_focused");
    let save_path = tmp.path().join("demo.ccut.json");
    let (mut state, id1, _id2) = make_two_subtitle_state();
    let ctx = egui::Context::default();
    let mut actions = UiActions::default();

    // Frame 1: locate row #1 text edit center
    let out1 = ctx.run(raw_input(vec![]), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });
    let pos1 = find_text_center(&out1.shapes, "原始字幕一").expect("row 1 text rect");

    // Frame 2: click row #1 to focus
    let _ = ctx.run(raw_input(click_events(pos1)), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });

    // Frame 3: append text while keeping focus (user has NOT pressed Enter or clicked outside)
    let _ = ctx.run(raw_input(vec![Event::Text("已修改".to_string())]), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });

    // Live preview / playback reads active_project(): must reflect edit immediately!
    let live_text = state
        .active_project()
        .clip(&id1)
        .unwrap()
        .text
        .text
        .clone();
    assert!(
        live_text.contains("已修改"),
        "expected active_project() to reflect live subtitle edit, got {live_text:?}"
    );

    // Simulate clicking Top Bar Save while TextEdit is still focused
    state
        .save_project_as(&save_path)
        .expect("save project while editing subtitle");

    // Reload from disk ("回看") and verify the edit actually persisted
    let reloaded = load_project(&save_path).expect("reload saved project").project;
    let saved_text = &reloaded.clip(&id1).unwrap().text.text;
    assert!(
        saved_text.contains("已修改"),
        "reloaded project must contain edited subtitle, got {saved_text:?}"
    );
}

#[test]
fn subtitle_panel_clicking_earlier_row_preserves_lower_row_edit() {
    let tmp = TempDirGuard::new("sub_focus_handoff");
    let save_path = tmp.path().join("handoff.ccut.json");
    let (mut state, id1, id2) = make_two_subtitle_state();
    let ctx = egui::Context::default();
    let mut actions = UiActions::default();

    // Frame 1: locate both rows
    let out1 = ctx.run(raw_input(vec![]), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });
    let pos1 = find_text_center(&out1.shapes, "原始字幕一").expect("row 1 text rect");
    let pos2 = find_text_center(&out1.shapes, "原始字幕二").expect("row 2 text rect");

    // Frame 2: focus row #2 (lower row)
    let _ = ctx.run(raw_input(click_events(pos2)), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });

    // Frame 3: type edit into row #2
    let _ = ctx.run(
        raw_input(vec![Event::Text("第二句新版".to_string())]),
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui::subtitle_panel::show(ui, &mut state, &mut actions);
            });
        },
    );

    // Frame 4: click directly into row #1 (ABOVE row #2 in the loop!)
    let _ = ctx.run(raw_input(click_events(pos1)), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });

    // Row #2's edit must NOT be overwritten/discarded by row #1's gained_focus()
    let row2_committed = &state.history.current().clip(&id2).unwrap().text.text;
    assert!(
        row2_committed.contains("第二句新版"),
        "clicking an earlier subtitle row must preserve the lower row's edit, got {row2_committed:?}"
    );
    assert_eq!(state.history.current().clip(&id1).unwrap().text.text, "原始字幕一");

    state.save_project_as(&save_path).expect("save project");
    let reloaded = load_project(&save_path).expect("reload project").project;
    assert!(reloaded.clip(&id2).unwrap().text.text.contains("第二句新版"));
}

#[test]
fn subtitle_panel_same_frame_ime_commit_and_enter_is_not_dropped() {
    let tmp = TempDirGuard::new("sub_ime_enter");
    let save_path = tmp.path().join("ime.ccut.json");
    let (mut state, id1, _id2) = make_two_subtitle_state();
    let ctx = egui::Context::default();
    let mut actions = UiActions::default();

    // Frame 1: locate row #1
    let out1 = ctx.run(raw_input(vec![]), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });
    let pos1 = find_text_center(&out1.shapes, "原始字幕一").expect("row 1 text rect");

    // Frame 2: click row #1 to focus
    let _ = ctx.run(raw_input(click_events(pos1)), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui::subtitle_panel::show(ui, &mut state, &mut actions);
        });
    });

    // Frame 3: macOS Chinese IME delivers Commit + Enter in the SAME frame (changed && lost_focus)
    let _ = ctx.run(
        raw_input(vec![
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Commit("新中文".to_string())),
            Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ]),
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui::subtitle_panel::show(ui, &mut state, &mut actions);
            });
        },
    );

    let committed = &state.history.current().clip(&id1).unwrap().text.text;
    assert!(
        committed.contains("新中文"),
        "same-frame IME commit + Enter must not be dropped, got {committed:?}"
    );

    state.save_project_as(&save_path).expect("save project");
    let reloaded = load_project(&save_path).expect("reload project").project;
    assert!(reloaded.clip(&id1).unwrap().text.text.contains("新中文"));
}

#[test]
fn cmd_s_works_while_typing_and_escape_does_not_wipe_subtitle_text_edit() {
    let (mut state, id1, id2) = make_two_subtitle_state();
    state.select_clip(&id1, false, false);

    // Cmd+S / Cmd+Shift+S must work even while a text box has keyboard focus.
    let cmd = ShortcutModifiers {
        command: true,
        ..Default::default()
    };
    let cmd_shift = ShortcutModifiers {
        command: true,
        shift: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_shortcut_key(Key::S, cmd, true, false),
        Some(ShortcutEvent::SaveProject)
    );
    assert_eq!(
        resolve_shortcut_key(Key::S, cmd_shift, true, false),
        Some(ShortcutEvent::SaveProjectAs)
    );

    // Simulate editing text in Inspector (`inspector_text_content`).
    state.begin_drag_edit_for(format!("inspector_text_content:{}", id1.as_str()));
    state.update_drag_edit_for(format!("inspector_text_content:{}", id1.as_str()), |p| {
        p.clip_mut(&id1).unwrap().text.text = "属性栏改好的字幕".to_string();
    });

    // Pressing Escape while typing in Inspector must NOT cancel/wipe the edited text!
    let ctx = egui::Context::default();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();
    let _ = ctx.run(
        raw_input(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]),
        |ctx| {
            handle_shortcuts(ctx, &mut state, &mut timeline, &mut actions);
        },
    );
    assert_eq!(
        state.active_project().clip(&id1).unwrap().text.text,
        "属性栏改好的字幕",
        "Escape must never wipe out typed subtitle text"
    );

    // Switching selection to another clip must commit clip 1's pending text edit to history.
    state.select_clip(&id2, false, false);
    assert_eq!(
        state.history.current().clip(&id1).unwrap().text.text,
        "属性栏改好的字幕"
    );
}

#[test]
fn save_project_flushes_dirty_svg_template_subtitle_draft() {
    let tmp = TempDirGuard::new("svg_tpl_save_flush");
    let save_path = tmp.path().join("mv.ccut.json");
    let mut state = EditorState::new();
    let mut proj = Project::new("MV");
    let v1 = proj.video_tracks[0].id.clone();
    let mut tpl_clip = Clip::new(v1, ClipKind::Image, None, 0, 5 * MICROS_PER_SEC);
    tpl_clip.svg_template = Some(SvgTemplateBinding {
        template: "cinema_frame".to_string(),
        preset: Some("dark".to_string()),
        width: 1080,
        height: 1920,
        params: BTreeMap::from([
            ("title".to_string(), json!("三个中年男人在喝酒")),
            ("subtitle".to_string(), json!("旧副标题")),
        ]),
    });
    let tpl_id = tpl_clip.id.clone();
    proj.clips.push(tpl_clip);
    state.history = project_model::ProjectHistory::new(proj);
    state.project_path = Some(save_path.clone());
    state.select_clip(&tpl_id, false, false);

    let mut draft = TemplateEditorDraft::from_binding(
        tpl_id.clone(),
        state
            .active_project()
            .clip(&tpl_id)
            .unwrap()
            .svg_template
            .as_ref()
            .unwrap(),
        Some(tmp.path()),
    );
    draft
        .string_fields
        .insert("subtitle".to_string(), "新副标题".to_string());
    draft.dirty = true;
    state.template_editor_draft = Some(draft);

    state.save_project().expect("save project flushes dirty template draft");

    let reloaded = load_project(&save_path).expect("reload project").project;
    let subtitle = reloaded
        .clip(&tpl_id)
        .unwrap()
        .svg_template
        .as_ref()
        .unwrap()
        .params
        .get("subtitle")
        .and_then(|v| v.as_str());
    assert_eq!(subtitle, Some("新副标题"));
}
