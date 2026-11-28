use std::collections::HashMap;

use app_egui::i18n::{Lang, TextKey, tr};
use app_egui::state::EditorState;
use app_egui::ui::magic_panel::append_mention_chip;
use app_egui::ui::media_bin::filter_assets_with_notes;
use app_egui::ui::settings_modal::{
    apply_provider_preset, mcp_cli_command, mcp_http_url, validate_magic_config,
};
use magic_agent::{MagicConfig, MagicMode, MagicOutcome, ProviderPreset, ToolImageMode};
use mcp_server::MediaNotesStore;
use project_model::time::FrameRate;
use project_model::{AssetId, MediaAsset, MediaKind};

fn sample_asset(name: &str, path: &str, kind: MediaKind) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: path.to_string(),
        relative_path: None,
        name: name.to_string(),
        kind,
        duration_us: 5_000_000,
        width: if kind == MediaKind::Audio { 0 } else { 1920 },
        height: if kind == MediaKind::Audio { 0 } else { 1080 },
        fps: FrameRate { num: 30, den: 1 },
        has_audio: kind != MediaKind::Image,
    }
}

#[test]
fn append_mention_chip_formats_spacing_and_prefix_cleanly() {
    let mut prompt = String::new();
    append_mention_chip(&mut prompt, "@playhead");
    assert_eq!(prompt, "@playhead");

    append_mention_chip(&mut prompt, "@selected");
    assert_eq!(prompt, "@playhead @selected");

    prompt.push(' ');
    append_mention_chip(&mut prompt, "@in-out");
    assert_eq!(prompt, "@playhead @selected @in-out");

    // Passing a bare asset name auto-prefixes '@'
    append_mention_chip(&mut prompt, "beach_sunset.mp4");
    assert_eq!(prompt, "@playhead @selected @in-out @beach_sunset.mp4");

    // Empty / whitespace chips are ignored
    append_mention_chip(&mut prompt, "   ");
    assert_eq!(prompt, "@playhead @selected @in-out @beach_sunset.mp4");

    // Works cleanly after newline without inserting a stray leading space
    let mut multiline = "Add title at\n".to_string();
    append_mention_chip(&mut multiline, "@playhead");
    assert_eq!(multiline, "Add title at\n@playhead");
}

#[test]
fn filter_assets_with_notes_matches_filename_and_sqlite_fts5_visual_notes() {
    let dir = std::env::temp_dir().join(format!("colliecut_p2_notes_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let beach_path = dir.join("VID_0001.mp4");
    let cafe_path = dir.join("VID_0002.mp4");
    let bgm_path = dir.join("lofi_track.wav");
    std::fs::write(&beach_path, b"video-a").unwrap();
    std::fs::write(&cafe_path, b"video-b").unwrap();
    std::fs::write(&bgm_path, b"audio-c").unwrap();

    let beach = sample_asset(
        "VID_0001.mp4",
        &beach_path.to_string_lossy(),
        MediaKind::Video,
    );
    let cafe = sample_asset(
        "VID_0002.mp4",
        &cafe_path.to_string_lossy(),
        MediaKind::Video,
    );
    let bgm = sample_asset("lofi_track.wav", &bgm_path.to_string_lossy(), MediaKind::Audio);
    let assets = vec![beach.clone(), cafe.clone(), bgm.clone()];

    // Persist notes in real SQLite FTS5 store and load them into the UI cache map.
    let store = MediaNotesStore::open_in_memory().unwrap();
    store
        .upsert_note(
            &beach.path,
            &beach.name,
            "Golden hour sunset over ocean waves; 海边夕阳与海浪",
        )
        .unwrap();
    store
        .upsert_note(
            &cafe.path,
            &cafe.name,
            "Cozy pour-over coffee latte art inside sunny cafe",
        )
        .unwrap();

    let mut notes_map: HashMap<AssetId, String> = HashMap::new();
    for asset in &assets {
        if let Ok(Some(note)) = store.get_note(&asset.path) {
            notes_map.insert(asset.id.clone(), note);
        }
    }

    // Empty query returns all assets in order
    assert_eq!(filter_assets_with_notes(&assets, "", &notes_map).len(), 3);

    // Matches filename directly
    let by_name = filter_assets_with_notes(&assets, "lofi", &notes_map);
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].id, bgm.id);

    // Matches English visual note
    let by_en_note = filter_assets_with_notes(&assets, "sunset", &notes_map);
    assert_eq!(by_en_note.len(), 1);
    assert_eq!(by_en_note[0].id, beach.id);

    // Matches Chinese CJK visual note
    let by_zh_note = filter_assets_with_notes(&assets, "海边", &notes_map);
    assert_eq!(by_zh_note.len(), 1);
    assert_eq!(by_zh_note[0].id, beach.id);

    // Combined multi-term query spanning filename + note
    let combined = filter_assets_with_notes(&assets, "VID_0002 coffee", &notes_map);
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].id, cafe.id);

    // Non-matching query returns empty
    assert!(filter_assets_with_notes(&assets, "mountain snow", &notes_map).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn apply_magic_outcome_commits_entire_ai_edit_as_one_atomic_undo_step() {
    let mut state = EditorState::new();
    assert_eq!(state.history.undo_len(), 0);
    assert!(state.active_project().clips.is_empty());

    // Simulate a multi-edit Magic Agent draft producing 2 new clips + renamed project.
    let mut draft_project = state.active_project().clone();
    draft_project.name = "Summer Reel".to_string();
    draft_project.insert_text_clip("Intro", None, 0, 2_000_000);
    draft_project.insert_solid_clip(project_model::Rgba::BLACK, None, 2_000_000, 3_000_000);

    let outcome = MagicOutcome {
        updated_project: Some(draft_project),
        summary: "Added intro title and solid bumper.".to_string(),
        tool_calls_used: 4,
        changed: true,
        mode: MagicMode::AiAgent,
    };

    assert!(state.apply_magic_outcome(outcome));
    assert_eq!(state.history.undo_len(), 1);
    assert_eq!(state.active_project().clips.len(), 2);
    assert_eq!(state.active_project().name, "Summer Reel");
    assert_eq!(
        state.magic_last_summary.as_deref(),
        Some("Added intro title and solid bumper.")
    );
    assert!(state.magic_last_changed);
    assert_eq!(state.magic_last_tool_calls, 4);

    // Single Cmd/Ctrl+Z reverts the ENTIRE multi-clip AI edit cleanly!
    assert!(state.undo());
    assert!(state.active_project().clips.is_empty());
    assert_eq!(state.active_project().name, "Untitled");
    assert_eq!(state.history.undo_len(), 0);

    // Redo restores the entire AI edit in 1 step!
    assert!(state.redo());
    assert_eq!(state.active_project().clips.len(), 2);
    assert_eq!(state.active_project().name, "Summer Reel");

    // No-op outcome does not push a spurious Undo entry
    let noop = MagicOutcome {
        updated_project: None,
        summary: "Nothing needed changing.".to_string(),
        tool_calls_used: 1,
        changed: false,
        mode: MagicMode::AiAgent,
    };
    assert!(!state.apply_magic_outcome(noop));
    assert_eq!(state.history.undo_len(), 1);
    assert!(!state.magic_last_changed);
}

#[test]
fn settings_preset_switching_preserves_api_key_and_validates_config() {
    let mut cfg = MagicConfig::default();
    assert_eq!(cfg.preset, ProviderPreset::DeepSeekV41);
    assert_eq!(cfg.model, "deepseek-flash");
    assert_eq!(cfg.base_url, "https://api.deepseek.com/v1");
    assert_eq!(cfg.tool_image_mode, ToolImageMode::FollowUpUserMessage);

    // DeepSeek requires an API key
    assert!(validate_magic_config(&cfg).is_err());

    cfg.api_key = "sk-user-secret-123".to_string();
    assert!(validate_magic_config(&cfg).is_ok());

    // Switching preset updates base_url & model while preserving user's api_key
    apply_provider_preset(&mut cfg, ProviderPreset::OpenAI);
    assert_eq!(cfg.preset, ProviderPreset::OpenAI);
    assert_eq!(cfg.base_url, "https://api.openai.com/v1");
    assert_eq!(cfg.model, "gpt-4o");
    assert_eq!(cfg.api_key, "sk-user-secret-123");
    assert!(validate_magic_config(&cfg).is_ok());

    // Switching to Custom preserves current base_url, model, and api_key
    apply_provider_preset(&mut cfg, ProviderPreset::Custom);
    assert_eq!(cfg.preset, ProviderPreset::Custom);
    assert_eq!(cfg.base_url, "https://api.openai.com/v1");
    assert_eq!(cfg.model, "gpt-4o");
    assert_eq!(cfg.api_key, "sk-user-secret-123");

    // Ollama does not require an API key
    apply_provider_preset(&mut cfg, ProviderPreset::Ollama);
    cfg.api_key.clear();
    assert_eq!(cfg.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(cfg.model, "llama3.2-vision");
    assert!(validate_magic_config(&cfg).is_ok());

    // Invalid base_url fails validation
    cfg.base_url = "not-a-url".to_string();
    assert!(validate_magic_config(&cfg).is_err());

    // MCP URL and CLI command helpers
    assert_eq!(mcp_http_url(17865), "http://127.0.0.1:17865/mcp");
    assert_eq!(mcp_cli_command(17865), "colliecut --mcp");
    assert_eq!(
        mcp_cli_command(19000),
        "colliecut --mcp --mcp-endpoint http://127.0.0.1:19000/mcp"
    );
}

#[test]
fn bilingual_i18n_keys_for_phase2_are_complete_and_non_empty() {
    let phase2_keys = [
        TextKey::MagicButton,
        TextKey::MagicTitle,
        TextKey::MagicTabAi,
        TextKey::MagicTabBeatCut,
        TextKey::MagicPromptHint,
        TextKey::MagicRun,
        TextKey::MagicStop,
        TextKey::MagicRunning,
        TextKey::MagicUndoLast,
        TextKey::MagicNoApiKeyHint,
        TextKey::MagicOpenSettings,
        TextKey::SettingsTitle,
        TextKey::SettingsProvider,
        TextKey::SettingsBaseUrl,
        TextKey::SettingsModel,
        TextKey::SettingsApiKey,
        TextKey::SettingsImageMode,
        TextKey::SettingsTestConnection,
        TextKey::SettingsTesting,
        TextKey::SettingsSave,
        TextKey::SettingsMcpSection,
        TextKey::SettingsMcpEnable,
        TextKey::SettingsMcpPort,
        TextKey::SettingsMcpRunning,
        TextKey::SettingsMcpCopyUrl,
        TextKey::SettingsMcpCopyCli,
        TextKey::SettingsCopied,
        TextKey::MediaNoteLabel,
    ];

    for key in phase2_keys {
        assert!(
            TextKey::ALL.contains(&key),
            "TextKey::ALL missing {key:?}"
        );
        assert!(
            !tr(Lang::ZhCn, key).trim().is_empty(),
            "ZhCn translation empty for {key:?}"
        );
        assert!(
            !tr(Lang::En, key).trim().is_empty(),
            "En translation empty for {key:?}"
        );
    }
}

#[test]
fn external_mcp_history_sync_updates_editor_state_and_live_revision() {
    let mut state = EditorState::new();
    let initial_live_rev = state.live_revision();

    let mut external_history = state.history.clone();
    let mut updated = (**external_history.current()).clone();
    updated.insert_text_clip("MCP Title", None, 0, 2_000_000);
    external_history.commit(updated, "MCP add_title");

    state.sync_from_external_history(external_history);
    assert_ne!(state.live_revision(), initial_live_rev);
    assert_eq!(state.active_project().clips.len(), 1);
    assert_eq!(state.history.undo_len(), 1);

    // User can undo the externally synced MCP edit cleanly in the GUI.
    assert!(state.undo());
    assert!(state.active_project().clips.is_empty());
}

#[test]
fn escape_shortcut_closes_settings_modal_and_idle_magic_panel() {
    use app_egui::shortcuts::{ShortcutEvent, apply_shortcut};
    use app_egui::ui::UiActions;
    use app_egui::ui::timeline::TimelineInteraction;

    let mut state = EditorState::new();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();

    state.settings_modal_open = true;
    state.magic_panel_open = true;
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert!(!state.settings_modal_open);
    assert!(state.magic_panel_open);

    // While Magic is running, Escape does not dismiss the drawer.
    state.magic_running = true;
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert!(state.magic_panel_open);

    // Once idle, Escape closes the Magic drawer.
    state.magic_running = false;
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert!(!state.magic_panel_open);
}

#[test]
fn escape_shortcut_skips_active_magic_show_and_dismisses_completion_toast() {
    use app_egui::shortcuts::{ShortcutEvent, apply_shortcut};
    use app_egui::ui::UiActions;
    use app_egui::ui::timeline::TimelineInteraction;

    let mut state = EditorState::new();
    let mut timeline = TimelineInteraction::new();
    let mut actions = UiActions::default();

    // Active MagicShow takes priority for Escape -> skips animation
    state.magic_show_active = true;
    state.magic_completion_toast_visible = true;
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions);
    assert!(actions.skip_magic_show);
    assert!(!actions.dismiss_magic_toast);

    // Once MagicShow finishes, Escape dismisses the floating completion toast
    state.magic_show_active = false;
    let mut actions2 = UiActions::default();
    apply_shortcut(ShortcutEvent::Escape, &mut state, &mut timeline, &mut actions2);
    assert!(!actions2.skip_magic_show);
    assert!(actions2.dismiss_magic_toast);
}

#[test]
fn magic_show_active_gates_background_shortcuts_except_escape() {
    use app_egui::shortcuts::{ShortcutEvent, is_shortcut_allowed_with_modals};

    let mut state = EditorState::new();
    state.magic_show_active = true;

    assert!(is_shortcut_allowed_with_modals(ShortcutEvent::Escape, &state));
    for blocked in [
        ShortcutEvent::TogglePlay,
        ShortcutEvent::Undo,
        ShortcutEvent::Redo,
        ShortcutEvent::DeleteSelected { ripple: false },
        ShortcutEvent::SetToolBlade,
        ShortcutEvent::ShuttleForward,
        ShortcutEvent::SplitAtPlayhead,
    ] {
        assert!(
            !is_shortcut_allowed_with_modals(blocked, &state),
            "{blocked:?} should be blocked while MagicShow is active"
        );
    }
}

#[test]
fn open_settings_modal_remasks_api_key_and_clears_stale_probe_state() {
    let mut state = EditorState::new();
    state.settings_show_api_key = true;
    state.settings_probe_error = Some("old error".to_string());

    state.open_settings_modal();

    assert!(state.settings_modal_open);
    assert!(!state.settings_show_api_key);
    assert!(state.settings_probe_error.is_none());
    assert!(state.settings_probe_report.is_none());
}

#[test]
fn bilingual_i18n_keys_for_phase3_polish_are_complete_and_non_empty() {
    let polish_keys = [TextKey::EmptyHeroTitle, TextKey::EmptyHeroSubtitle];
    for key in polish_keys {
        assert!(
            TextKey::ALL.contains(&key),
            "TextKey::ALL missing {key:?}"
        );
        assert!(
            !tr(Lang::ZhCn, key).trim().is_empty(),
            "ZhCn translation empty for {key:?}"
        );
        assert!(
            !tr(Lang::En, key).trim().is_empty(),
            "En translation empty for {key:?}"
        );
    }
}

#[test]
fn bilingual_i18n_keys_and_groups_for_help_modal_are_complete() {
    use app_egui::ui::help_modal::{primary_mod_label, shortcut_help_groups};

    let help_keys = [
        TextKey::HelpButtonTooltip,
        TextKey::HelpTitle,
        TextKey::HelpSubtitle,
        TextKey::HelpGroupPlayback,
        TextKey::HelpGroupEditing,
        TextKey::HelpGroupZoom,
        TextKey::HelpGroupProjectAi,
        TextKey::HelpPlayPause,
        TextKey::HelpShuttleJkl,
        TextKey::HelpStepFrames,
        TextKey::HelpJumpEdits,
        TextKey::HelpJumpStartEnd,
        TextKey::HelpSelectBlade,
        TextKey::HelpSplitSnap,
        TextKey::HelpDeleteRipple,
        TextKey::HelpDuplicate,
        TextKey::HelpInOutRange,
        TextKey::HelpAddMarker,
        TextKey::HelpZoomInOut,
        TextKey::HelpZoomFit,
        TextKey::HelpZoomScroll,
        TextKey::HelpFileOps,
        TextKey::HelpSaveExport,
        TextKey::HelpUndoRedo,
        TextKey::HelpToggleMagic,
        TextKey::HelpOpenSettings,
        TextKey::HelpToggleHelp,
    ];

    for key in help_keys {
        assert!(
            TextKey::ALL.contains(&key),
            "TextKey::ALL missing {key:?}"
        );
        assert!(
            !tr(Lang::ZhCn, key).trim().is_empty(),
            "ZhCn translation empty for {key:?}"
        );
        assert!(
            !tr(Lang::En, key).trim().is_empty(),
            "En translation empty for {key:?}"
        );
    }

    #[cfg(target_os = "macos")]
    assert_eq!(primary_mod_label(), "⌘");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(primary_mod_label(), "Ctrl");

    for lang in [Lang::ZhCn, Lang::En] {
        let groups = shortcut_help_groups(lang);
        assert_eq!(groups.len(), 4);
        for group in &groups {
            assert!(!group.title.trim().is_empty());
            assert!(!group.entries.is_empty());
            for entry in &group.entries {
                assert!(!entry.keys.trim().is_empty());
                assert!(!entry.description.trim().is_empty());
            }
        }
    }
}
