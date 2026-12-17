#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app_egui::agent_cli::{
    BuildStoryboardOptions, Cli, CliCommand, DEFAULT_PUBLISH_PLUGIN_ID, publish_exported_video,
    resolve_default_search_download_dir, run_align_lyrics, run_audit_media, run_build_storyboard,
    run_contact_sheet, run_doctor, run_inspect_at, run_install_mcp, run_install_skills,
    run_library_command, run_list_templates, run_patch_clip, run_preview_range, run_publish,
    run_publish_kit, run_render_motion, run_render_template, run_search_media, run_setup_publish,
    run_setup_tts,
};
use app_egui::file_dialog;
use app_egui::headless::{
    HeadlessRenderOptions, parse_aspect_flag, parse_codec_flag, parse_quality_flag,
    run_headless_pipeline,
};
use app_egui::i18n::{Lang, TextKey, tr};
use app_egui::shortcuts;
use app_egui::state::{
    DroppedAction, EditorState, ExportUiState, LeftPanelTab, MIN_RECORDING_DURATION_US,
    RecordingTimelineOverlay, UpdateCheckUiStatus, VoiceoverBarPhase, VoiceoverUiState,
    classify_dropped_paths, compute_recording_playhead_us, resolve_recording_output_path,
};
use app_egui::update_check::{self, UpdateCheckJob, UpdateCheckOutcome};
use app_egui::theme;
use app_egui::ui::export_modal::{
    ExportJob, codec_extension, update_export_path_extension,
};
use app_egui::ui::magic_panel::MagicJob;
use app_egui::ui::agent_presence::AgentPresenceOverlay;
use app_egui::ui::magic_show::{MagicCompletionToast, MagicShow, UiLayoutAnchors};
use app_egui::ui::monitor::{
    MonitorRenderer, compute_preview_render_size, next_edit_point, prev_edit_point,
    step_playhead_frames,
};
use app_egui::ui::settings_modal::{ProbeJob, validate_magic_config};
use app_egui::ui::timeline::TimelineInteraction;
use app_egui::ui::tts_modal::TtsJob;
use app_egui::ui::{self, UiActions};
use audio_engine::{
    AudioRecorder, InputChannelMode, InputLevels, RecorderError, list_input_devices,
};
use clap::Parser;
use eframe::egui::{self, Color32, CornerRadius, Stroke};
use magic_agent::{MagicMode, MagicOutcome, MagicProgressEvent};
use mcp_server::{
    AssetLibraryStore, LibraryScanReport, McpHttpServer, MediaNotesStore, PlaybackCommand,
    SharedProjectHost,
};
use media_engine::{ExportCodec, ExportError, generate_720p_proxy, needs_proxy};
use project_model::time::Micros;
use project_model::{AssetId, Transcript, parse_srt};
use speech_engine::plugins::plugin_search_dirs;
use speech_engine::{
    PluginCategory, TranscriptCache, TtsProvider, TtsRequest, WhisperModelSpec,
    default_plugins_dir, default_tts_output_path, download_ggml_model, install_plugin_manifest,
    models_dir, spawn_wav_preview, transcribe_file,
};
use timeline_engine::{ProjectExportConfig, ResolvedFrame, TimelinePlaybackController};
use tracing::{debug, warn};
use tracing_subscriber::EnvFilter;

const PREVIEW_SETTLE_TIMEOUT: Duration = Duration::from_millis(350);
const THUMB_POLL_TIMEOUT: Duration = Duration::from_secs(6);
const VOICEOVER_COUNTDOWN_SECS: u64 = 3;
const VOICEOVER_SILENT_MONITOR_SECS: u64 = 2;

enum VoiceoverPhase {
    Idle,
    Countdown {
        start_at: Instant,
        duration: Duration,
        record_start_us: Micros,
    },
    Recording {
        started_at: Instant,
        record_start_us: Micros,
        target_track_id: Option<project_model::TrackId>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceoverCommitOutcome {
    Committed,
    DiscardedShort,
    Failed,
}

fn finalize_missing_recorder_state(voiceover: &mut VoiceoverUiState, lang: Lang) {
    if voiceover.error_message.is_none() {
        voiceover.error_message = Some(tr(lang, TextKey::VoiceoverNoMic).to_string());
    }
    voiceover.phase = VoiceoverBarPhase::Idle;
    voiceover.active_overlay = None;
}

fn apply_mid_recording_disconnect_ui(
    voiceover: &mut VoiceoverUiState,
    lang: Lang,
    outcome: VoiceoverCommitOutcome,
    stream_err: &str,
) {
    voiceover.input_levels = InputLevels::default();
    match outcome {
        VoiceoverCommitOutcome::Committed => {
            // Preserve `voiceover.silent_hint` set by `insert_recorded_voiceover`
            // if the salvaged take was completely silent.
            voiceover.error_message = Some(match lang {
                Lang::ZhCn => format!("麦克风输入中断，已自动保存已录片段：{stream_err}"),
                Lang::En => format!("Microphone interrupted; salvaged recorded audio: {stream_err}"),
            });
        }
        VoiceoverCommitOutcome::DiscardedShort => {
            voiceover.silent_hint = false;
            voiceover.error_message = Some(match lang {
                Lang::ZhCn => format!("麦克风输入中断，录制时长过短未保存：{stream_err}"),
                Lang::En => {
                    format!("Microphone interrupted; recording was too short to save: {stream_err}")
                }
            });
        }
        VoiceoverCommitOutcome::Failed => {
            voiceover.silent_hint = false;
            let existing = voiceover.error_message.take();
            voiceover.error_message = Some(match (lang, existing) {
                (Lang::ZhCn, Some(detail)) => format!("麦克风输入中断（{stream_err}）：{detail}"),
                (Lang::En, Some(detail)) => format!("Microphone interrupted ({stream_err}): {detail}"),
                (Lang::ZhCn, None) => format!("麦克风输入中断，未能保存录音：{stream_err}"),
                (Lang::En, None) => {
                    format!("Microphone interrupted; failed to save recording: {stream_err}")
                }
            });
        }
    }
}

fn voiceover_timestamp_string() -> String {
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_utc_timestamp(epoch_secs)
}

fn format_utc_timestamp(epoch_secs: u64) -> String {
    let secs_of_day = (epoch_secs % 86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = (epoch_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}{month:02}{day:02}_{hour:02}{minute:02}{second:02}")
}

enum PendingDialogResult {
    OpenProject(Option<PathBuf>),
    SaveProject(Option<PathBuf>),
    ImportMedia(Vec<PathBuf>),
    BrowseExport(Option<PathBuf>),
    ImportSrt(AssetId, Option<PathBuf>),
    ImportTimelineSrt(Option<PathBuf>),
    ExportTimelineSrt(Option<PathBuf>),
    PickFontFile(Vec<project_model::ClipId>, Option<PathBuf>),
    ImportPlugin(Option<PathBuf>),
    PickTtsRefAudio(Option<PathBuf>),
    PickLibraryDefaultDir(Option<PathBuf>),
    PickLibraryAddFolder(Option<PathBuf>),
}

enum LibraryBgAction {
    RefreshAll,
    SetDefaultDirAndScan(PathBuf),
    AddRootAndScan(PathBuf),
}

enum BgUtilityOutcome {
    Transcribed {
        asset_id: AssetId,
        result: Result<Transcript, String>,
    },
    VocalsSeparated {
        source_clip_id: project_model::ClipId,
        start_us: project_model::time::Micros,
        result: Result<speech_engine::SeparatedAudioStems, String>,
    },
    WhisperDownloaded(Result<PathBuf, String>),
    ProxiesGenerated {
        ready_ids: Vec<AssetId>,
        errors: Vec<String>,
    },
    MediaDownloaded(Result<PathBuf, String>),
    Published(Result<String, String>),
    LibraryScanned {
        action_zh: &'static str,
        action_en: &'static str,
        result: Result<LibraryScanReport, String>,
    },
}

struct BgUtilityJob {
    rx: mpsc::Receiver<BgUtilityOutcome>,
}

impl BgUtilityJob {
    fn spawn(f: impl FnOnce() -> BgUtilityOutcome + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("colliecut-bg-util".to_string())
            .spawn(move || {
                let _ = tx.send(f());
            });
        Self { rx }
    }

    fn try_recv(&self) -> Option<BgUtilityOutcome> {
        self.rx.try_recv().ok()
    }
}

/// Runs native OS file dialogs off the GUI thread so macOS Cocoa / `eframe` never blocks
/// `App::update()`, loses window events, or corrupts state when the user clicks Cancel.
struct PendingFileDialog {
    rx: mpsc::Receiver<PendingDialogResult>,
    handle: Option<JoinHandle<()>>,
}

impl PendingFileDialog {
    fn spawn(f: impl FnOnce() -> PendingDialogResult + Send + 'static) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("colliecut-file-dialog".to_string())
            .spawn(move || {
                let _ = tx.send(f());
            })
            .ok()?;
        Some(Self {
            rx,
            handle: Some(handle),
        })
    }

    fn try_finish(&mut self) -> Option<PendingDialogResult> {
        match self.rx.try_recv() {
            Ok(res) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                Some(res)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                Some(PendingDialogResult::OpenProject(None))
            }
        }
    }
}

struct CollieCutApp {
    state: EditorState,
    renderer: MonitorRenderer,
    playback: TimelinePlaybackController,
    timeline_interaction: TimelineInteraction,
    export_job: Option<ExportJob>,
    magic_job: Option<MagicJob>,
    magic_started_at: Option<Instant>,
    magic_show: Option<MagicShow>,
    magic_completion_toast: Option<MagicCompletionToast>,
    agent_presence: AgentPresenceOverlay,
    ui_anchors: UiLayoutAnchors,
    playback_showing_magic_preview: bool,
    probe_job: Option<ProbeJob>,
    update_check_job: Option<UpdateCheckJob>,
    tts_job: Option<TtsJob>,
    tts_preview_child: Option<std::process::Child>,
    tts_preview_temp_file: Option<PathBuf>,
    voiceover_recorder: Option<AudioRecorder>,
    voiceover_phase: VoiceoverPhase,
    voiceover_zero_signal_since: Option<Instant>,
    bg_util_job: Option<BgUtilityJob>,
    mcp_host: Option<SharedProjectHost>,
    mcp_server: Option<McpHttpServer>,
    mcp_port_running: Option<u16>,
    mcp_last_host_rev: u64,
    mcp_last_ui_live_rev: u64,
    last_notes_poll: Instant,
    pending_dialog: Option<PendingFileDialog>,
    confirm_new_project_open: bool,
    last_synced_live_rev: u64,
    last_seen_frame: Option<Arc<ResolvedFrame>>,
    pending_preview_until: Option<Instant>,
    thumbs_poll_until: Option<Instant>,
    was_scrubbing: bool,
    watch_enabled: bool,
    last_watch_poll: Instant,
    last_watched_path: Option<PathBuf>,
    last_watched_mtime: Option<SystemTime>,
    last_focus_updated_ms: u128,
}

impl CollieCutApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        initial_project: Option<PathBuf>,
        watch_enabled: bool,
        initial_seek_s: Option<f64>,
    ) -> anyhow::Result<Self> {
        theme::configure_fonts_and_style(&cc.egui_ctx);
        let render_state = cc
            .wgpu_render_state
            .clone()
            .ok_or_else(|| anyhow::anyhow!("eframe must be configured with the wgpu renderer"))?;

        let mut state = EditorState::new();
        state.load_persisted_config();
        let mut opened_any = false;
        if let Some(path) = initial_project {
            match state.open_project(&path) {
                Ok(()) => opened_any = true,
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "failed to open startup project");
                    state.status_message = Some(format!(
                        "{}: {err}",
                        tr(state.lang, TextKey::StatusProjectOpenFailed)
                    ));
                }
            }
        }
        state.refresh_asset_notes_from_default();

        let renderer = MonitorRenderer::new(render_state)?;
        let playback = TimelinePlaybackController::new(
            Arc::clone(state.history.current()),
            state.asset_cache.audio_pcm.clone(),
            state.decode_backend,
        );
        let last_synced_live_rev = state.live_revision();

        let initial_watched_path = state.project_path.clone();
        let initial_watched_mtime = initial_watched_path
            .as_deref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        let initial_focus_ms = initial_watched_path
            .as_deref()
            .and_then(mcp_server::read_focus_sidecar)
            .map(|sig| sig.updated_ms)
            .unwrap_or(0);

        let mut app = Self {
            state,
            renderer,
            playback,
            timeline_interaction: TimelineInteraction::new(),
            export_job: None,
            magic_job: None,
            magic_started_at: None,
            magic_show: None,
            magic_completion_toast: None,
            agent_presence: AgentPresenceOverlay::new(),
            ui_anchors: UiLayoutAnchors::default(),
            playback_showing_magic_preview: false,
            probe_job: None,
            update_check_job: None,
            tts_job: None,
            tts_preview_child: None,
            tts_preview_temp_file: None,
            voiceover_recorder: None,
            voiceover_phase: VoiceoverPhase::Idle,
            voiceover_zero_signal_since: None,
            bg_util_job: None,
            mcp_host: None,
            mcp_server: None,
            mcp_port_running: None,
            mcp_last_host_rev: 0,
            mcp_last_ui_live_rev: last_synced_live_rev,
            last_notes_poll: Instant::now(),
            pending_dialog: None,
            confirm_new_project_open: false,
            last_synced_live_rev,
            last_seen_frame: None,
            pending_preview_until: Some(Instant::now() + PREVIEW_SETTLE_TIMEOUT),
            thumbs_poll_until: opened_any.then(|| Instant::now() + THUMB_POLL_TIMEOUT),
            was_scrubbing: false,
            watch_enabled,
            last_watch_poll: Instant::now(),
            last_watched_path: initial_watched_path,
            last_watched_mtime: initial_watched_mtime,
            last_focus_updated_ms: initial_focus_ms,
        };
        if let Some(seek_s) = initial_seek_s {
            let dur = app.state.active_project().duration_us().max(0);
            let target_us = ((seek_s.max(0.0) * 1_000_000.0).round() as i64).clamp(0, dur);
            app.state.playhead_us = target_us;
            app.playback.seek(target_us);
        }
        app.reconcile_mcp_server();
        if update_check::should_run_auto_check(
            &app.state.update_prefs,
            update_check::now_epoch_secs(),
        ) {
            app.start_update_check(false);
        }
        Ok(app)
    }

    fn poll_watched_project(&mut self) {
        if !self.watch_enabled || self.state.is_dragging_edit() || self.is_voiceover_active() {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.last_watch_poll) < Duration::from_millis(350) {
            return;
        }
        self.last_watch_poll = now;

        let Some(path) = self.state.project_path.clone() else {
            return;
        };
        if self.last_watched_path.as_ref() != Some(&path) {
            self.last_watched_path = Some(path.clone());
            self.last_watched_mtime = std::fs::metadata(&path)
                .ok()
                .and_then(|m| m.modified().ok());
            self.last_focus_updated_ms = mcp_server::read_focus_sidecar(&path)
                .map(|s| s.updated_ms)
                .unwrap_or(0);
            return;
        }

        let focus_sig = mcp_server::read_focus_sidecar(&path)
            .filter(|sig| sig.updated_ms > self.last_focus_updated_ms);

        let project_changed = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .filter(|&mtime| self.last_watched_mtime.is_none_or(|prev| mtime > prev));

        if let Some(mtime) = project_changed {
            self.last_watched_mtime = Some(mtime);
            match project_model::load_project(&path) {
                Ok(loaded) => {
                    let prev_project = self.state.active_project().clone();
                    let prev_playhead = self.state.playhead_us;
                    self.state
                        .sync_from_external_history(project_model::ProjectHistory::new(
                            loaded.project,
                        ));
                    let dur = self.state.active_project().duration_us().max(0);
                    let auto_seek = if let Some(ref sig) = focus_sig {
                        self.last_focus_updated_ms = sig.updated_ms;
                        Some((sig.seek_us.clamp(0, dur), sig.note.clone()))
                    } else {
                        mcp_server::first_changed_clip_start_us(
                            &prev_project,
                            self.state.active_project(),
                        )
                        .map(|t| (t.clamp(0, dur), String::new()))
                    };
                    if let Some((target_us, note)) = auto_seek {
                        self.state.playhead_us = target_us;
                        let secs = target_us as f64 / 1_000_000.0;
                        let mm = (secs / 60.0).floor() as u32;
                        let ss = secs % 60.0;
                        let suffix = if note.is_empty() {
                            String::new()
                        } else {
                            format!(" · {note}")
                        };
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => {
                                format!("已热重载并定位至 {mm:02}:{ss:04.1}{suffix}")
                            }
                            Lang::En => {
                                format!("Hot-reloaded & sought to {mm:02}:{ss:04.1}{suffix}")
                            }
                        });
                    } else {
                        self.state.playhead_us = prev_playhead.clamp(0, dur);
                        let fname = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!("已热重载最新工程：{fname}"),
                            Lang::En => format!("Hot-reloaded project: {fname}"),
                        });
                    }
                    self.playback.seek(self.state.playhead_us);
                    self.mark_preview_pending();
                    self.mark_thumbs_pending();
                }
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "watch hot-reload skipped (likely mid-write)");
                }
            }
        } else if let Some(sig) = focus_sig {
            // Focus-only jump (e.g. external inspect/review command highlighting a timestamp).
            self.last_focus_updated_ms = sig.updated_ms;
            let dur = self.state.active_project().duration_us().max(0);
            let target_us = sig.seek_us.clamp(0, dur);
            self.state.playhead_us = target_us;
            self.playback.seek(target_us);
            self.mark_preview_pending();
            let secs = target_us as f64 / 1_000_000.0;
            self.state.status_message = Some(match self.state.lang {
                Lang::ZhCn => format!("已跳转至审片点 {:.1}s · {}", secs, sig.note),
                Lang::En => format!("Sought to {:.1}s · {}", secs, sig.note),
            });
        }
    }

    fn reconcile_mcp_server(&mut self) {
        if !self.state.magic_config.mcp_enabled {
            if let Some(mut srv) = self.mcp_server.take() {
                srv.stop();
            }
            self.mcp_host = None;
            self.mcp_port_running = None;
            self.state.mcp_status_url = None;
            self.state.mcp_error = None;
            return;
        }

        let desired_port = self.state.magic_config.mcp_port;
        if self.mcp_server.is_some() && self.mcp_port_running == Some(desired_port) {
            return;
        }

        if let Some(mut srv) = self.mcp_server.take() {
            srv.stop();
        }
        self.mcp_host = None;
        self.mcp_port_running = None;

        let notes = match MediaNotesStore::open_default() {
            Ok(store) => store,
            Err(err) => {
                warn!(error = %err, "failed to open default MediaNotesStore; using in-memory store");
                match MediaNotesStore::open_in_memory() {
                    Ok(store) => store,
                    Err(mem_err) => {
                        self.state.mcp_status_url = None;
                        self.state.mcp_error = Some(mem_err.to_string());
                        return;
                    }
                }
            }
        };

        let host = SharedProjectHost::with_history(self.state.history.clone(), notes);
        host.set_playhead_us(self.state.playhead_us);
        host.set_decode_backend(self.state.decode_backend);
        let host_rev = host.state().history.current_revision();

        match McpHttpServer::start(host.clone(), desired_port) {
            Ok(server) => {
                let url = server.endpoint_url();
                let bound_port = server.addr().port();
                self.mcp_host = Some(host);
                self.mcp_server = Some(server);
                self.mcp_port_running = Some(bound_port);
                self.mcp_last_host_rev = host_rev;
                self.mcp_last_ui_live_rev = self.state.live_revision();
                self.state.mcp_status_url = Some(url);
                self.state.mcp_error = None;
            }
            Err(err) => {
                warn!(port = desired_port, error = %err, "failed to start local MCP HTTP server");
                self.state.mcp_status_url = None;
                self.state.mcp_error = Some(err.to_string());
            }
        }
    }

    fn sync_mcp_host(&mut self) {
        if self.is_voiceover_active() {
            return;
        }
        let Some(host) = self.mcp_host.clone() else {
            return;
        };

        let ui_live_rev = self.state.live_revision();
        let mut pulled_history = None;

        {
            let mut guard = host.state();
            let host_rev = guard.history.current_revision();
            if host_rev != self.mcp_last_host_rev {
                pulled_history = Some((guard.history.clone(), host_rev));
            } else if !self.state.is_dragging_edit() && ui_live_rev != self.mcp_last_ui_live_rev {
                guard.history = self.state.history.clone();
                guard.playhead_us = self.state.playhead_us;
                guard.decode_backend = self.state.decode_backend;
                guard.project_path = self.state.project_path.clone();
                self.mcp_last_host_rev = guard.history.current_revision();
                self.mcp_last_ui_live_rev = ui_live_rev;
            } else {
                guard.playhead_us = self.state.playhead_us;
                guard.decode_backend = self.state.decode_backend;
                guard.project_path = self.state.project_path.clone();
            }
        }

        // Phase 6: Execute external MCP playback transport commands & ingest AgentPresence events.
        for cmd in host.drain_playback_commands() {
            match cmd {
                PlaybackCommand::Play => {
                    self.start_playback();
                }
                PlaybackCommand::Pause => {
                    self.pause_playback();
                }
                PlaybackCommand::Seek(t_us) => {
                    self.seek_to(t_us);
                }
            }
        }
        let presence_events = host.presence_events_since(self.agent_presence.last_seq());
        if !presence_events.is_empty() {
            let fallback = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
            let screen = self
                .ui_anchors
                .timeline_lanes_rect
                .or(self.ui_anchors.inspector_rect)
                .unwrap_or(fallback);
            self.agent_presence
                .ingest(&presence_events, &self.ui_anchors, screen);
        }

        if let Some((next_history, host_rev)) = pulled_history {
            self.cancel_magic_show();
            self.pause_playback();
            self.timeline_interaction.cancel_drag(&mut self.state);
            self.state.sync_from_external_history(next_history);
            self.state.refresh_asset_notes_from_default();
            self.mcp_last_host_rev = host_rev;
            self.mcp_last_ui_live_rev = self.state.live_revision();
            self.renderer.invalidate_preview();
            self.mark_thumbs_pending();
            self.mark_preview_pending();
        } else if self.last_notes_poll.elapsed() >= Duration::from_secs(2) {
            self.last_notes_poll = Instant::now();
            self.state.refresh_asset_notes_from_default();
        }
    }

    fn start_magic(&mut self) {
        if self.magic_job.is_some() || self.magic_show.is_some() {
            return;
        }
        self.pause_playback();
        self.magic_completion_toast = None;
        self.state.magic_completion_toast_visible = false;
        self.state.flush_pending_edits();

        if self.state.magic_mode == MagicMode::AiAgent
            && let Err(err) = validate_magic_config(&self.state.magic_config)
        {
            self.state.magic_last_error = Some(err);
            return;
        }

        let project = self.state.active_project().clone();
        let pointers = self.state.magic_pointers();
        let request = self.state.magic_prompt.clone();
        let mode = self.state.magic_mode;
        let config = self.state.magic_config.clone();
        let backend = self.state.decode_backend;
        let lang_is_zh = self.state.lang == Lang::ZhCn;

        match MagicJob::spawn(project, pointers, request, mode, config, backend, lang_is_zh) {
            Ok(job) => {
                self.magic_job = Some(job);
                self.magic_started_at = Some(Instant::now());
                self.state.magic_running = true;
                self.state.magic_status =
                    Some(tr(self.state.lang, TextKey::MagicRunning).to_string());
                self.state.magic_steps.clear();
                self.state.magic_last_error = None;
                self.state.magic_last_summary = None;
                self.state.magic_last_changed = false;
            }
            Err(err) => {
                self.state.magic_running = false;
                self.state.magic_last_error = Some(err);
            }
        }
    }

    fn stop_magic(&mut self) {
        if let Some(ref job) = self.magic_job {
            job.cancel();
            self.state.magic_status = Some(if self.state.lang == Lang::ZhCn {
                "正在停止...".to_string()
            } else {
                "Stopping...".to_string()
            });
        }
    }

    fn cancel_magic_show(&mut self) {
        if self.magic_show.take().is_some() {
            self.state.magic_show_active = false;
            if self.playback_showing_magic_preview {
                self.playback_showing_magic_preview = false;
                self.last_synced_live_rev = self.state.live_revision().wrapping_sub(1);
                self.sync_project_to_playback();
            }
        }
        self.magic_completion_toast = None;
        self.state.magic_completion_toast_visible = false;
    }

    fn commit_magic_outcome_and_celebrate(
        &mut self,
        outcome: MagicOutcome,
        run_elapsed_sec: f32,
        actions: &mut UiActions,
    ) {
        let summary = outcome.summary.clone();
        let committed = self.state.apply_magic_outcome(outcome);
        if self.playback_showing_magic_preview {
            self.playback_showing_magic_preview = false;
            self.last_synced_live_rev = self.state.live_revision().wrapping_sub(1);
        }
        if committed {
            self.renderer.invalidate_preview();
            self.mark_thumbs_pending();
            self.mark_preview_pending();

            let dur = self.state.active_project().duration_us();
            let fit = ui::timeline::compute_zoom_fit_px_per_sec(
                dur,
                self.state.last_timeline_lane_width,
            );
            self.state.set_zoom(fit);
            self.state.scroll_x_px = 0.0;
            self.state.magic_panel_open = false;

            self.magic_completion_toast = Some(MagicCompletionToast {
                elapsed_sec: run_elapsed_sec.max(0.1),
                summary,
                can_undo: self.state.history.can_undo(),
            });
            self.state.magic_completion_toast_visible = true;

            if dur > 0 {
                self.state.playhead_us = 0;
                actions.start_playback = true;
            }
        }
    }

    fn complete_magic_show(&mut self, actions: &mut UiActions) {
        let Some(show) = self.magic_show.take() else {
            return;
        };
        self.state.magic_show_active = false;
        if self.state.live_revision() != show.base_live_rev {
            if self.playback_showing_magic_preview {
                self.playback_showing_magic_preview = false;
                self.last_synced_live_rev = self.state.live_revision().wrapping_sub(1);
                self.sync_project_to_playback();
            }
            return;
        }
        self.commit_magic_outcome_and_celebrate(show.pending_outcome, show.run_elapsed_sec, actions);
    }

    fn poll_magic_job(&mut self, actions: &mut UiActions) {
        let Some(ref mut job) = self.magic_job else {
            return;
        };
        let events = job.poll_events();
        let finished = job.is_finished();
        let mut saw_terminal = false;

        for event in events {
            match event {
                MagicProgressEvent::Status(msg) => {
                    self.state.magic_status = Some(msg);
                }
                MagicProgressEvent::ToolCall { step, name } => {
                    let line = format!("Step {step}: {name}");
                    self.state.magic_status = Some(line.clone());
                    self.state.magic_steps.push(line);
                }
                MagicProgressEvent::Finished(outcome) => {
                    saw_terminal = true;
                    let run_elapsed_sec = self
                        .magic_started_at
                        .take()
                        .map(|t| t.elapsed().as_secs_f32())
                        .unwrap_or(0.1);

                    if self.state.magic_show_enabled {
                        match MagicShow::try_from_outcome(
                            self.state.active_project(),
                            outcome,
                            run_elapsed_sec,
                        ) {
                            Ok(show) => {
                                self.state.magic_running = false;
                                self.state.magic_status = None;
                                self.state.magic_last_error = None;
                                self.state.magic_panel_open = false;

                                // Frame the full choreography cleanly on the timeline
                                let dur = show.pending_project.duration_us();
                                let fit = ui::timeline::compute_zoom_fit_px_per_sec(
                                    dur,
                                    self.state.last_timeline_lane_width,
                                );
                                self.state.set_zoom(fit);
                                self.state.scroll_x_px = 0.0;

                                for asset in &show.pending_project.assets {
                                    self.state.asset_cache.load_asset_extras(asset);
                                }

                                // Push pending_project into playback (paused) for smooth landed-clip
                                // frame previews without mutating EditorState history yet.
                                self.pause_playback();
                                self.playback.set_project(
                                    Arc::new(show.pending_project.clone()),
                                    self.state.asset_cache.audio_pcm.clone(),
                                );
                                self.playback_showing_magic_preview = true;
                                self.magic_show =
                                    Some(show.with_base_live_rev(self.state.live_revision()));
                                self.state.magic_show_active = true;
                                self.mark_thumbs_pending();
                            }
                            Err(outcome) => {
                                self.commit_magic_outcome_and_celebrate(
                                    outcome,
                                    run_elapsed_sec,
                                    actions,
                                );
                            }
                        }
                    } else {
                        self.commit_magic_outcome_and_celebrate(outcome, run_elapsed_sec, actions);
                    }
                }
                MagicProgressEvent::Failed(err) => {
                    saw_terminal = true;
                    self.magic_started_at = None;
                    self.state.magic_running = false;
                    self.state.magic_status = None;
                    self.state.magic_last_error = Some(err);
                }
            }
        }

        if finished {
            self.magic_job = None;
            if !saw_terminal && self.state.magic_running {
                self.magic_started_at = None;
                self.state.magic_running = false;
                self.state.magic_status = None;
            }
        }
    }

    fn start_probe(&mut self) {
        if self.probe_job.is_some() {
            return;
        }
        self.state.settings_probe_report = None;
        self.state.settings_probe_error = None;
        if let Err(err) = validate_magic_config(&self.state.settings_draft) {
            self.state.settings_probe_error = Some(err);
            return;
        }
        match ProbeJob::spawn(self.state.settings_draft.clone()) {
            Ok(job) => {
                self.probe_job = Some(job);
                self.state.settings_probe_running = true;
            }
            Err(err) => {
                self.state.settings_probe_running = false;
                self.state.settings_probe_error = Some(err);
            }
        }
    }

    fn poll_probe_job(&mut self) {
        let Some(ref mut job) = self.probe_job else {
            return;
        };
        if let Some(result) = job.try_finish() {
            self.probe_job = None;
            self.state.settings_probe_running = false;
            match result {
                Ok(report) => {
                    self.state.settings_probe_report = Some(report);
                    self.state.settings_probe_error = None;
                }
                Err(err) => {
                    self.state.settings_probe_report = None;
                    self.state.settings_probe_error = Some(err);
                }
            }
        }
    }

    fn mark_preview_pending(&mut self) {
        self.pending_preview_until = Some(Instant::now() + PREVIEW_SETTLE_TIMEOUT);
    }

    fn mark_thumbs_pending(&mut self) {
        self.thumbs_poll_until = Some(Instant::now() + THUMB_POLL_TIMEOUT);
    }

    fn sync_project_to_playback(&mut self) {
        if self.magic_show.is_some() && self.playback_showing_magic_preview {
            return;
        }
        let rev = self.state.live_revision();
        if rev != self.last_synced_live_rev {
            let snapshot = Arc::new(self.state.active_project().clone());
            self.renderer.retain_thumbnails(&snapshot.assets);
            self.timeline_interaction.retain_assets(&snapshot.assets);
            self.playback
                .set_project(snapshot, self.state.asset_cache.audio_pcm.clone());
            self.last_synced_live_rev = rev;
            self.state.project_revision_synced = self.state.history.current_revision();
            if !self.state.playing {
                self.mark_preview_pending();
            }
        }
    }

    fn open_project_in_gui(&mut self, path: &Path) {
        if self.is_voiceover_active() {
            return;
        }
        self.cancel_magic_show();
        self.pause_playback();
        self.timeline_interaction.cancel_drag(&mut self.state);
        match self.state.open_project_or_storyboard(path) {
            Ok(()) => {
                self.renderer.clear_thumbnails();
                self.timeline_interaction.clear_textures();
                self.renderer.invalidate_preview();
                self.mark_thumbs_pending();
                self.playback.seek(0);
                self.mark_preview_pending();
                if let Some(ref p) = self.state.project_path {
                    self.last_watched_path = Some(p.clone());
                    self.last_watched_mtime = std::fs::metadata(p)
                        .ok()
                        .and_then(|m| m.modified().ok());
                }
                let ext = codec_extension(self.state.export_codec);
                let stem = file_dialog::sanitize_filename_stem(&self.state.active_project().name);
                let dir = file_dialog::default_export_dir(
                    self.state.project_path.as_deref().or(Some(path)),
                );
                self.state.export_path = dir.join(format!("{stem}.{ext}"));
            }
            Err(err) => {
                self.state.status_message = Some(format!(
                    "{}: {err}",
                    tr(self.state.lang, TextKey::StatusProjectOpenFailed)
                ));
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        if self.is_voiceover_active() {
            return;
        }
        let paths: Vec<PathBuf> = ctx
            .input(|i| i.raw.dropped_files.clone())
            .into_iter()
            .filter_map(|f| f.path)
            .collect();
        if paths.is_empty() {
            return;
        }
        match classify_dropped_paths(&paths) {
            DroppedAction::OpenProject(project_path) => {
                self.open_project_in_gui(&project_path);
            }
            DroppedAction::ImportSrt(srt_path) => match std::fs::read_to_string(&srt_path) {
                Ok(raw) => {
                    let count = self.state.import_srt_as_text_clips(&raw);
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => format!("已导入 {count} 条字幕到时间线"),
                        Lang::En => format!("Imported {count} subtitles onto timeline"),
                    });
                    if count > 0 {
                        self.state.left_panel_tab = LeftPanelTab::Subtitles;
                        self.mark_preview_pending();
                    }
                }
                Err(err) => {
                    self.state.status_message = Some(format!("SRT import failed: {err}"));
                }
            },
            DroppedAction::ImportMedia(media_paths) => {
                if self.state.import_media_paths(&media_paths) > 0 {
                    self.cancel_magic_show();
                    self.mark_thumbs_pending();
                }
            }
            DroppedAction::None => {
                self.state.status_message = Some(format!(
                    "{}: no project or media files found",
                    tr(self.state.lang, TextKey::StatusProjectOpenFailed)
                ));
            }
        }
    }

    fn poll_export_job(&mut self) {
        let Some(ref mut job) = self.export_job else {
            return;
        };
        let progress = job.progress();
        if let ExportUiState::Running {
            progress: ref mut ui_prog,
            ..
        } = self.state.export_state
        {
            *ui_prog = progress;
        }
        let finished_path = job.output_path().to_path_buf();
        if let Some(result) = job.try_finish() {
            self.export_job = None;
            match result {
                Ok(report) => {
                    self.state.export_state = ExportUiState::Done {
                        report,
                        last_export_path: Some(finished_path),
                    };
                }
                Err(ExportError::HevcHardwareUnavailable(detail)) => {
                    self.state.export_state = ExportUiState::HevcUnavailable(detail);
                }
                Err(err) => {
                    self.state.export_state = ExportUiState::Failed(err.to_string());
                }
            }
        }
    }

    fn start_playback(&mut self) {
        if self.state.playing {
            return;
        }
        if self.state.is_text_drag_edit() || self.state.subtitle_editing_clip.is_some() {
            self.state.flush_pending_edits();
        }
        let dur = self.state.active_project().duration_us();
        if dur > 0 {
            if self.state.playhead_us >= dur {
                self.state.playhead_us = 0;
            }
            self.sync_project_to_playback();
            self.playback.seek(self.state.playhead_us);
            self.playback.play();
            self.state.playing = true;
        }
    }

    fn pause_playback(&mut self) {
        if self.state.playing {
            self.playback.pause();
            self.state.playing = false;
            let dur = self.state.active_project().duration_us().max(0);
            self.state.playhead_us = self.playback.position_us().clamp(0, dur);
        }
    }

    fn seek_to(&mut self, target_us: Micros) {
        let dur = self.state.active_project().duration_us().max(0);
        let clamped = target_us.clamp(0, dur);
        self.state.playhead_us = clamped;
        self.playback.seek(clamped);
        if !self.state.playing {
            self.mark_preview_pending();
        }
    }

    fn start_export(&mut self) {
        if self.export_job.is_some() || self.is_voiceover_active() {
            return;
        }
        self.pause_playback();
        self.state.flush_pending_edits();
        if self.state.flush_dirty_template_draft() {
            self.renderer.invalidate_preview();
            self.mark_thumbs_pending();
            self.mark_preview_pending();
        }
        let project = self.state.active_project().clone();
        if project.duration_us() <= 0 {
            self.state.export_state =
                ExportUiState::Failed("Timeline is empty (zero duration).".to_string());
            return;
        }
        let raw_path = self.state.export_path.to_string_lossy();
        let parsed = file_dialog::parse_user_path(&raw_path);
        let ext = codec_extension(self.state.export_codec);
        let out_path = file_dialog::resolve_export_output_path(
            &parsed,
            self.state.project_path.as_deref(),
            &project.name,
            ext,
        );
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            self.state.export_state = ExportUiState::Failed(format!(
                "Cannot create export folder '{}': {err}",
                parent.display()
            ));
            return;
        }
        self.state.export_path = out_path.clone();
        self.state.export_publish_status = None;
        let config = ProjectExportConfig {
            output_path: out_path,
            codec: self.state.export_codec,
            quality: self.state.export_quality,
            use_in_out: self.state.export_use_in_out,
            backend: self.state.decode_backend,
        };
        match ExportJob::spawn(project, config) {
            Ok(job) => {
                self.state.export_state = ExportUiState::Running {
                    started: Instant::now(),
                    progress: 0.0,
                };
                self.export_job = Some(job);
            }
            Err(err) => {
                self.state.export_state = ExportUiState::Failed(err);
            }
        }
    }

    fn poll_file_dialog(&mut self, ctx: &egui::Context) {
        let Some(ref mut dialog) = self.pending_dialog else {
            return;
        };
        let Some(result) = dialog.try_finish() else {
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        };
        self.pending_dialog = None;

        // Always re-present preview after an OS modal dialog closes so macOS focus/surface
        // transitions never leave a stale or blank monitor, even when the user clicked Cancel.
        self.renderer.invalidate_preview();
        self.mark_preview_pending();

        match result {
            PendingDialogResult::OpenProject(Some(path)) => {
                self.open_project_in_gui(&path);
            }
            PendingDialogResult::OpenProject(None) => {
                // User canceled Open dialog: preserve current project and edits completely untouched.
            }
            PendingDialogResult::SaveProject(Some(path)) => {
                let had_dirty_tpl = self
                    .state
                    .template_editor_draft
                    .as_ref()
                    .is_some_and(|d| d.dirty);
                if let Err(err) = self.state.save_project_as(&path) {
                    self.state.status_message = Some(format!(
                        "{}: {err}",
                        tr(self.state.lang, TextKey::StatusProjectSaveFailed)
                    ));
                } else {
                    if had_dirty_tpl {
                        self.renderer.invalidate_preview();
                        self.mark_thumbs_pending();
                        self.mark_preview_pending();
                    }
                    self.last_watched_path = Some(path.clone());
                    self.last_watched_mtime = std::fs::metadata(&path)
                        .ok()
                        .and_then(|m| m.modified().ok());
                }
            }
            PendingDialogResult::SaveProject(None) => {}
            PendingDialogResult::ImportMedia(paths) => {
                if !paths.is_empty() {
                    self.cancel_magic_show();
                    if self.state.import_media_paths(&paths) > 0 {
                        self.mark_thumbs_pending();
                    }
                }
            }
            PendingDialogResult::BrowseExport(Some(chosen)) => {
                self.state.export_path = chosen;
            }
            PendingDialogResult::BrowseExport(None) => {}
            PendingDialogResult::ImportSrt(asset_id, Some(srt_path)) => {
                match std::fs::read_to_string(&srt_path) {
                    Ok(raw) => {
                        let tr = parse_srt(&raw, "auto");
                        let word_count = tr.words.len();
                        let aid_c = asset_id.clone();
                        self.state.commit_edit("Import SRT Captions", |p| {
                            p.set_asset_transcript(aid_c, tr);
                            if p.captions.is_none() {
                                p.enable_captions(None);
                            }
                        });
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!("已导入 SRT 字幕（{word_count} 词）"),
                            Lang::En => format!("Imported SRT captions ({word_count} words)"),
                        });
                    }
                    Err(err) => {
                        self.state.status_message = Some(format!("SRT import failed: {err}"));
                    }
                }
            }
            PendingDialogResult::ImportSrt(_, None) => {}
            PendingDialogResult::ImportTimelineSrt(Some(srt_path)) => {
                match std::fs::read_to_string(&srt_path) {
                    Ok(raw) => {
                        let count = self.state.import_srt_as_text_clips(&raw);
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!("已导入 {count} 条字幕到时间线"),
                            Lang::En => format!("Imported {count} subtitles onto timeline"),
                        });
                        if count > 0 {
                            self.state.left_panel_tab = LeftPanelTab::Subtitles;
                            self.mark_preview_pending();
                        }
                    }
                    Err(err) => {
                        self.state.status_message = Some(format!("SRT import failed: {err}"));
                    }
                }
            }
            PendingDialogResult::ImportTimelineSrt(None) => {}
            PendingDialogResult::ExportTimelineSrt(Some(out_path)) => {
                self.state.flush_pending_edits();
                let content = self.state.export_text_clips_as_srt();
                match std::fs::write(&out_path, content) {
                    Ok(()) => {
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!("已导出字幕到 {}", out_path.display()),
                            Lang::En => format!("Exported SRT to {}", out_path.display()),
                        });
                    }
                    Err(err) => {
                        self.state.status_message = Some(format!("SRT export failed: {err}"));
                    }
                }
            }
            PendingDialogResult::ExportTimelineSrt(None) => {}
            PendingDialogResult::PickFontFile(clip_ids, Some(font_path)) => {
                let path_str = font_path.to_string_lossy().to_string();
                let label = font_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&path_str)
                    .to_string();
                self.state.commit_edit("Change Text Font", |p| {
                    for cid in &clip_ids {
                        if let Some(c) = p.clip_mut(cid)
                            && c.kind == project_model::ClipKind::Text
                        {
                            c.text.font_name = path_str.clone();
                        }
                    }
                });
                self.renderer.invalidate_preview();
                self.mark_preview_pending();
                self.state.status_message = Some(match self.state.lang {
                    Lang::ZhCn => format!("已应用字体：{label}"),
                    Lang::En => format!("Applied font: {label}"),
                });
            }
            PendingDialogResult::PickFontFile(_, None) => {}
            PendingDialogResult::ImportPlugin(Some(path)) => match install_plugin_manifest(&path) {
                Ok(manifest) => {
                    self.state.refresh_plugins();
                    if manifest.category == PluginCategory::Tts {
                        self.state.tts_provider = TtsProvider::CustomPlugin;
                        self.state.tts_plugin_id = manifest.id.clone();
                        self.state.tts_voice = manifest
                            .voices
                            .first()
                            .map(|v| v.id.clone())
                            .unwrap_or_else(|| "auto".to_string());
                        self.state.tts_status = Some(format!(
                            "已导入插件: {} ({})",
                            manifest.name_zh.as_deref().unwrap_or(&manifest.name),
                            manifest.id
                        ));
                    }
                    self.state.status_message = Some(format!(
                        "Plugin installed: {} ({})",
                        manifest.name, manifest.id
                    ));
                }
                Err(err) => {
                    self.state.tts_error = Some(err.to_string());
                    self.state.status_message = Some(format!("Plugin import failed: {err}"));
                }
            },
            PendingDialogResult::ImportPlugin(None) => {}
            PendingDialogResult::PickTtsRefAudio(Some(path)) => {
                self.state.tts_reference_audio = Some(path);
            }
            PendingDialogResult::PickTtsRefAudio(None) => {}
            PendingDialogResult::PickLibraryDefaultDir(Some(dir)) => {
                self.start_library_scan(LibraryBgAction::SetDefaultDirAndScan(dir));
            }
            PendingDialogResult::PickLibraryDefaultDir(None) => {}
            PendingDialogResult::PickLibraryAddFolder(Some(dir)) => {
                self.start_library_scan(LibraryBgAction::AddRootAndScan(dir));
            }
            PendingDialogResult::PickLibraryAddFolder(None) => {}
        }
        ctx.request_repaint();
    }

    fn execute_new_project(&mut self) {
        if self.is_voiceover_active() {
            return;
        }
        self.cancel_magic_show();
        self.pause_playback();
        self.timeline_interaction.cancel_drag(&mut self.state);
        self.state.new_project();
        self.renderer.clear_thumbnails();
        self.timeline_interaction.clear_textures();
        self.renderer.invalidate_preview();
        self.thumbs_poll_until = None;
        self.playback.seek(0);
        self.mark_preview_pending();
    }

    fn show_confirm_new_project_modal(&mut self, ctx: &egui::Context) {
        if !self.confirm_new_project_open {
            return;
        }
        let is_zh = self.state.lang == Lang::ZhCn;
        let title = if is_zh { "确认新建项目" } else { "New Project" };
        let body = if is_zh {
            "当前项目有未保存的编辑内容，确定要新建空白项目吗？"
        } else {
            "Current project has unsaved edits. Discard and create a blank project?"
        };
        let cancel_label = tr(self.state.lang, TextKey::Cancel);
        let confirm_label = if is_zh { "确定新建" } else { "Create New" };

        let mut close_modal = false;
        let mut confirmed = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.label(body);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button(cancel_label).clicked() {
                        close_modal = true;
                    }
                    let confirm_btn = egui::Button::new(
                        egui::RichText::new(confirm_label)
                            .color(Color32::WHITE)
                            .strong(),
                    )
                    .fill(theme::ACCENT);
                    if ui.add(confirm_btn).clicked() {
                        confirmed = true;
                        close_modal = true;
                    }
                });
            });

        if close_modal {
            self.confirm_new_project_open = false;
        }
        if confirmed {
            self.execute_new_project();
        }
    }

    fn apply_actions(&mut self, mut actions: UiActions) {
        let voiceover_was_active = self.is_voiceover_active();
        if actions.voiceover_discard_record {
            self.discard_voiceover();
        } else if actions.voiceover_stop_record {
            let _ = self.stop_and_commit_voiceover();
        }
        if voiceover_was_active || self.is_voiceover_active() {
            return;
        }

        if actions.voiceover_refresh_devices {
            self.refresh_voiceover_devices();
        }
        if let Some(device_id) = actions.voiceover_select_device.take() {
            self.select_voiceover_device(device_id);
        }
        if let Some(mode) = actions.voiceover_set_channel_mode.take() {
            self.set_voiceover_channel_mode(mode);
        }
        if actions.close_voiceover_bar {
            self.close_voiceover_bar();
        } else if actions.toggle_voiceover_bar {
            self.toggle_voiceover_bar();
        }
        if actions.voiceover_start_record {
            self.start_voiceover_recording();
            if self.is_voiceover_active() {
                return;
            }
        }

        if let Some(ref show) = self.magic_show {
            let state_mutated = self.state.live_revision() != show.base_live_rev;
            let conflicting_action = actions.undo
                || actions.redo
                || actions.toggle_play
                || actions.start_playback
                || actions.pause_playback
                || actions.seek_to_us.is_some()
                || actions.step_frames != 0
                || actions.jump_prev_edit
                || actions.jump_next_edit
                || actions.add_text_at_playhead
                || actions.add_solid_at_playhead
                || actions.append_asset.is_some()
                || actions.open_recent_project.is_some()
                || actions.apply_clip_template.is_some()
                || !actions.import_paths.is_empty();
            if state_mutated || conflicting_action {
                self.cancel_magic_show();
                actions.skip_magic_show = false;
            }
        }

        if actions.skip_magic_show {
            self.complete_magic_show(&mut actions);
        }
        if actions.dismiss_magic_toast {
            self.magic_completion_toast = None;
            self.state.magic_completion_toast_visible = false;
        }

        if actions.new_project {
            let has_unsaved_or_content = self.state.has_unsaved_changes()
                || !self.state.active_project().clips.is_empty()
                || !self.state.active_project().assets.is_empty();
            if has_unsaved_or_content {
                self.confirm_new_project_open = true;
            } else {
                self.execute_new_project();
            }
        }

        if let Some(recent_path) = actions.open_recent_project.clone() {
            self.state.flush_pending_edits();
            self.open_project_in_gui(&recent_path);
        }

        if actions.open_project_dialog && self.pending_dialog.is_none() {
            self.state.flush_pending_edits();
            let initial_dir = file_dialog::default_projects_dir(self.state.project_path.as_deref());
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::OpenProject(file_dialog::pick_open_project_in(
                    initial_dir.as_deref(),
                ))
            });
        }

        if actions.save_project {
            self.state.flush_pending_edits();
            let had_dirty_tpl = self
                .state
                .template_editor_draft
                .as_ref()
                .is_some_and(|d| d.dirty);
            match self.state.save_project() {
                Ok(true) => {
                    if had_dirty_tpl {
                        self.renderer.invalidate_preview();
                        self.mark_thumbs_pending();
                        self.mark_preview_pending();
                    }
                    if let Some(ref p) = self.state.project_path {
                        self.last_watched_path = Some(p.clone());
                        self.last_watched_mtime = std::fs::metadata(p)
                            .ok()
                            .and_then(|m| m.modified().ok());
                    }
                }
                Ok(false) => {
                    if self.pending_dialog.is_none() {
                        let default_name = self.state.active_project().name.clone();
                        self.pending_dialog = PendingFileDialog::spawn(move || {
                            PendingDialogResult::SaveProject(file_dialog::pick_save_project(
                                &default_name,
                            ))
                        });
                    }
                }
                Err(err) => {
                    self.state.status_message = Some(format!(
                        "{}: {err}",
                        tr(self.state.lang, TextKey::StatusProjectSaveFailed)
                    ));
                }
            }
        }

        if actions.save_project_as && self.pending_dialog.is_none() {
            self.state.flush_pending_edits();
            let default_name = self.state.active_project().name.clone();
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::SaveProject(file_dialog::pick_save_project(&default_name))
            });
        }

        if actions.undo {
            self.magic_completion_toast = None;
            self.state.magic_completion_toast_visible = false;
            self.timeline_interaction.cancel_drag(&mut self.state);
            self.state.undo();
        }
        if actions.redo {
            self.timeline_interaction.cancel_drag(&mut self.state);
            self.state.redo();
        }

        if actions.import_media_dialog && self.pending_dialog.is_none() {
            self.pending_dialog = PendingFileDialog::spawn(|| {
                PendingDialogResult::ImportMedia(file_dialog::pick_media_files())
            });
        }
        if !actions.import_paths.is_empty()
            && self.state.import_media_paths(&actions.import_paths) > 0
        {
            self.mark_thumbs_pending();
        }

        if let Some(asset_id) = actions.append_asset {
            self.state.append_asset_to_timeline(&asset_id);
        }
        if actions.add_text_at_playhead {
            self.state.add_text_at_playhead();
        }
        if actions.add_solid_at_playhead {
            self.state.add_solid_at_playhead();
        }
        if actions.open_tts_modal {
            self.state.open_tts_modal();
        }
        if actions.tts_stop_preview {
            self.stop_tts_preview();
        }
        if actions.tts_preview {
            self.start_tts_job(false);
        }
        if actions.tts_generate_insert {
            self.start_tts_job(true);
        }
        if actions.import_plugin_dialog && self.pending_dialog.is_none() {
            self.pending_dialog = PendingFileDialog::spawn(|| {
                PendingDialogResult::ImportPlugin(file_dialog::pick_plugin_json_file())
            });
        }
        if actions.pick_tts_ref_audio && self.pending_dialog.is_none() {
            self.pending_dialog = PendingFileDialog::spawn(|| {
                PendingDialogResult::PickTtsRefAudio(file_dialog::pick_audio_file())
            });
        }
        if actions.open_plugins_modal {
            self.state.open_plugins_modal();
        }
        if actions.open_plugins_folder {
            file_dialog::open_folder_in_os(&default_plugins_dir());
        }
        if actions.sync_publish_plugin {
            match run_setup_publish(None) {
                Ok(report) => {
                    self.state.refresh_plugins();
                    let ext_dir = report["extension_dir"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => {
                            if ext_dir.is_empty() {
                                "已同步发布插件，请刷新查看。".to_string()
                            } else {
                                format!("已同步发布插件，Chrome 扩展目录：{ext_dir}")
                            }
                        }
                        Lang::En => {
                            if ext_dir.is_empty() {
                                "Publish plugin synced.".to_string()
                            } else {
                                format!("Publish plugin synced. Extension folder: {ext_dir}")
                            }
                        }
                    });
                }
                Err(err) => {
                    self.state.status_message = Some(format!("Setup publish failed: {err}"));
                }
            }
        }
        if actions.open_publish_extension_folder {
            let ext_name = format!("{DEFAULT_PUBLISH_PLUGIN_ID}_ext");
            let found = plugin_search_dirs()
                .into_iter()
                .map(|d| d.join(&ext_name))
                .find(|p| p.is_dir());
            if let Some(ext_dir) = found {
                file_dialog::open_folder_in_os(&ext_dir);
                self.state.status_message = Some(match self.state.lang {
                    Lang::ZhCn => format!("已打开 Chrome 扩展目录：{}", ext_dir.display()),
                    Lang::En => format!("Opened Chrome extension folder: {}", ext_dir.display()),
                });
            } else {
                let plugins_dir = default_plugins_dir();
                file_dialog::open_folder_in_os(&plugins_dir);
                self.state.status_message = Some(match self.state.lang {
                    Lang::ZhCn => {
                        "尚未同步 Chrome 发布扩展目录，请先点击「安装/同步发布插件」".to_string()
                    }
                    Lang::En => {
                        "Chrome publish extension folder not found yet — click 'Install/Sync Publish Plugin' first"
                            .to_string()
                    }
                });
            }
        }
        if actions.quick_delogo {
            if !ui::plugins_modal::enable_delogo_on_best_visual_clip(
                &mut self.state,
                project_model::DelogoMode::EdgeInpaint,
            ) {
                self.state.plugins_filter_tab = ui::plugins_modal::PluginFilterTab::Delogo;
                self.state.open_plugins_modal();
            } else {
                self.mark_preview_pending();
            }
        }
        if actions.transcribe_selected_clip {
            self.start_transcribe_selected();
        }
        if let Some(cid) = actions.separate_vocals_for_clip {
            self.start_separate_vocals_for_clip(&cid);
        }
        if actions.import_srt_for_selected
            && self.pending_dialog.is_none()
            && let Some(aid) = ui::inspector::inspected_clip_id(&self.state)
                .and_then(|cid| self.state.active_project().clip(&cid))
                .and_then(|c| c.asset_id.clone())
        {
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::ImportSrt(aid, file_dialog::pick_srt_file())
            });
        }
        if actions.import_timeline_srt && self.pending_dialog.is_none() {
            self.pending_dialog = PendingFileDialog::spawn(|| {
                PendingDialogResult::ImportTimelineSrt(file_dialog::pick_srt_file())
            });
        }
        if actions.export_timeline_srt && self.pending_dialog.is_none() {
            let default_name = self.state.active_project().name.clone();
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::ExportTimelineSrt(file_dialog::pick_save_srt(&default_name))
            });
        }
        if !actions.pick_font_for_clips.is_empty() && self.pending_dialog.is_none() {
            let targets = actions.pick_font_for_clips.clone();
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::PickFontFile(targets, file_dialog::pick_font_file())
            });
        }
        if actions.download_whisper_model {
            self.start_download_whisper_model();
        }
        if actions.generate_proxies {
            self.start_generate_proxies();
        }
        if let Some(url) = actions.download_media_url {
            self.start_download_media_url(url);
        }
        if let Some((aid, note_text)) = actions.save_asset_note {
            self.save_asset_note_to_store(&aid, &note_text);
        }
        if let Some(req) = actions.apply_clip_template
            && let Ok((_svg_path, _warnings)) = self.state.apply_clip_template_update(
                &req.clip_id,
                req.preset,
                &req.params_patch,
            )
        {
            self.renderer.invalidate_preview();
            self.mark_thumbs_pending();
            self.mark_preview_pending();
        }
        if actions.library_change_default_dir
            && self.pending_dialog.is_none()
            && self.bg_util_job.is_none()
        {
            let initial_dir = Some(PathBuf::from(&self.state.library_default_dir))
                .filter(|p| !p.as_os_str().is_empty() && p.is_dir());
            let title = match self.state.lang {
                Lang::ZhCn => "选择默认素材库目录",
                Lang::En => "Choose Default Asset Library Folder",
            };
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::PickLibraryDefaultDir(file_dialog::pick_folder_in(
                    initial_dir.as_deref(),
                    title,
                ))
            });
        }
        if actions.library_add_folder
            && self.pending_dialog.is_none()
            && self.bg_util_job.is_none()
        {
            let initial_dir = Some(PathBuf::from(&self.state.library_default_dir))
                .filter(|p| !p.as_os_str().is_empty() && p.is_dir());
            let title = match self.state.lang {
                Lang::ZhCn => "添加素材库目录",
                Lang::En => "Add Asset Library Folder",
            };
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::PickLibraryAddFolder(file_dialog::pick_folder_in(
                    initial_dir.as_deref(),
                    title,
                ))
            });
        }
        if actions.library_refresh_scan {
            self.start_library_scan(LibraryBgAction::RefreshAll);
        }
        if let Some(clip_id) = actions.save_clip_delogo_to_library
            && let Err(err) = self.state.save_clip_delogo_to_library(&clip_id)
        {
            self.state.status_message = Some(match self.state.lang {
                Lang::ZhCn => format!("保存去水印到素材库失败：{err}"),
                Lang::En => format!("Failed to save Delogo to library: {err}"),
            });
        }

        if actions.toggle_play {
            if self.state.playing {
                self.pause_playback();
            } else {
                self.start_playback();
            }
        }
        if actions.pause_playback {
            self.pause_playback();
        }
        if actions.start_playback {
            self.start_playback();
        }

        if let Some(t_us) = actions.seek_to_us {
            self.seek_to(t_us);
        }

        if actions.step_frames != 0 {
            self.pause_playback();
            let project = self.state.active_project();
            let next_t = step_playhead_frames(
                self.state.playhead_us,
                actions.step_frames,
                project.fps,
                project.duration_us(),
            );
            self.seek_to(next_t);
        }

        if actions.jump_prev_edit {
            let target = prev_edit_point(self.state.active_project(), self.state.playhead_us);
            self.seek_to(target);
        }
        if actions.jump_next_edit {
            let target = next_edit_point(self.state.active_project(), self.state.playhead_us);
            self.seek_to(target);
        }

        if actions.set_in_point {
            self.state.set_in_point();
        }
        if actions.set_out_point {
            self.state.set_out_point();
        }
        if actions.clear_in_out {
            self.state.clear_in_out();
        }
        if actions.add_marker {
            self.state.add_marker_at_playhead();
        }
        if actions.ripple_trim_start && self.state.ripple_trim_at_playhead(true) {
            self.sync_project_to_playback();
            self.playback.seek(self.state.playhead_us);
            self.mark_preview_pending();
        }
        if actions.ripple_trim_end && self.state.ripple_trim_at_playhead(false) {
            self.sync_project_to_playback();
            self.playback.seek(self.state.playhead_us);
            self.mark_preview_pending();
        }

        if actions.open_export_modal {
            if self.export_job.is_none()
                && !matches!(self.state.export_state, ExportUiState::Idle)
            {
                self.state.export_state = ExportUiState::Idle;
            }
            self.state.export_publish_status = None;
            let ext = codec_extension(self.state.export_codec);
            let is_default_name = self
                .state
                .export_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("export.mp4"));
            if self.state.export_path.is_relative() || is_default_name {
                let stem = file_dialog::sanitize_filename_stem(&self.state.active_project().name);
                let dir = file_dialog::default_export_dir(self.state.project_path.as_deref());
                self.state.export_path = dir.join(format!("{stem}.{ext}"));
            }
            self.state.export_modal_open = true;
        }

        if actions.browse_export_path && self.pending_dialog.is_none() {
            let stem = self
                .state
                .export_path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("export")
                .to_string();
            let ext = codec_extension(self.state.export_codec).to_string();
            let initial_dir = self
                .state
                .export_path
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| {
                    file_dialog::default_export_dir(self.state.project_path.as_deref())
                });
            self.pending_dialog = PendingFileDialog::spawn(move || {
                PendingDialogResult::BrowseExport(file_dialog::pick_export_path_in(
                    &stem,
                    &ext,
                    Some(&initial_dir),
                ))
            });
        }

        if actions.switch_export_to_h264_and_retry {
            self.state.export_codec = ExportCodec::H264;
            update_export_path_extension(&mut self.state.export_path, ExportCodec::H264);
            self.start_export();
        } else if actions.start_export {
            self.start_export();
        }
        if let Some(ref export_path) = actions.open_export_folder {
            let folder = export_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(export_path.as_path());
            file_dialog::open_folder_in_os(folder);
        }
        if let Some(video_path) = actions.publish_export_video {
            self.start_publish_export_video(video_path);
        }

        if actions.start_magic {
            self.start_magic();
        }
        if actions.stop_magic {
            self.stop_magic();
        }
        if actions.open_settings_modal {
            self.state.open_settings_modal();
        }
        if actions.test_magic_connection {
            self.start_probe();
        }
        if actions.save_settings {
            let mut next_cfg = self.state.settings_draft.clone();
            next_cfg.normalize();
            match magic_agent::save_config(&next_cfg, None) {
                Ok(()) => {
                    self.state.magic_config = next_cfg.clone();
                    self.state.settings_draft = next_cfg;
                    self.reconcile_mcp_server();
                    if self.state.mcp_error.is_none() {
                        self.state.settings_modal_open = false;
                    }
                }
                Err(err) => {
                    self.state.settings_probe_error = Some(err.to_string());
                }
            }
        }
        if actions.check_for_updates {
            self.start_update_check(true);
        }
        if let Some(enabled) = actions.toggle_auto_update {
            self.state.update_prefs.auto_check = enabled;
            let _ = update_check::save_update_prefs(
                &update_check::default_update_prefs_path(),
                &self.state.update_prefs,
            );
        }
        if let Some(ref url) = actions.open_update_url {
            file_dialog::open_url_in_browser(url);
        }
        if let Some(version) = actions.skip_update_version {
            self.state.update_prefs.skipped_version = Some(version.clone());
            let _ = update_check::save_update_prefs(
                &update_check::default_update_prefs_path(),
                &self.state.update_prefs,
            );
            self.state.update_modal_open = false;
            self.state.status_message = Some(match self.state.lang {
                Lang::ZhCn => format!("已忽略版本 v{version} 的更新提醒"),
                Lang::En => format!("Skipped update notifications for v{version}"),
            });
        }
    }

    fn has_pending_thumbnails(&mut self) -> bool {
        let Some(until) = self.thumbs_poll_until else {
            return false;
        };
        if Instant::now() >= until {
            self.thumbs_poll_until = None;
            return false;
        }
        let any_unready = self
            .state
            .asset_cache
            .scrub_caches
            .values()
            .any(|cache| cache.ready_count() == 0);
        if !any_unready {
            self.thumbs_poll_until = None;
        }
        any_unready
    }

    fn has_pending_preview(&mut self) -> bool {
        let Some(until) = self.pending_preview_until else {
            return false;
        };
        if Instant::now() >= until {
            self.pending_preview_until = None;
            return false;
        }
        true
    }

    fn stop_tts_preview(&mut self) {
        if let Some(mut child) = self.tts_preview_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(tmp) = self.tts_preview_temp_file.take() {
            let _ = std::fs::remove_file(tmp);
        }
        self.state.tts_preview_playing = false;
    }

    fn start_tts_job(&mut self, insert_to_timeline: bool) {
        if self.tts_job.is_some() {
            return;
        }
        let text = self.state.tts_text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.stop_tts_preview();
        self.pause_playback();

        let output_path = if insert_to_timeline {
            default_tts_output_path(&text)
        } else {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            std::env::temp_dir().join(format!("colliecut_tts_preview_{ts}.wav"))
        };

        let (voice, cloud_base_url, cloud_api_key, cloud_model, plugin_id) =
            match self.state.tts_provider {
                TtsProvider::LocalSystem
                | TtsProvider::EdgeNeural
                | TtsProvider::LocalNeural => (self.state.tts_voice.clone(), None, None, None, None),
                TtsProvider::AliyunDashScope => {
                    let api_key = {
                        let ov = self.state.tts_api_key_override.trim();
                        if !ov.is_empty() {
                            Some(ov.to_string())
                        } else {
                            std::env::var("DASHSCOPE_API_KEY")
                                .ok()
                                .filter(|s| !s.trim().is_empty())
                        }
                    };
                    let base = {
                        let ov = self.state.tts_base_url_override.trim();
                        if !ov.is_empty() {
                            Some(ov.to_string())
                        } else {
                            None
                        }
                    };
                    let model = {
                        let m = self.state.tts_cloud_model.trim();
                        if m.is_empty() || m == "tts-1" {
                            "cosyvoice-v2".to_string()
                        } else {
                            m.to_string()
                        }
                    };
                    (self.state.tts_voice.clone(), base, api_key, Some(model), None)
                }
                TtsProvider::OpenAiCompat => {
                    let api_key = {
                        let k = self.state.magic_config.api_key.trim();
                        if !k.is_empty() {
                            Some(k.to_string())
                        } else {
                            self.state
                                .magic_config
                                .preset
                                .env_api_key_vars()
                                .iter()
                                .find_map(|v| std::env::var(v).ok().filter(|s| !s.trim().is_empty()))
                        }
                    };
                    (
                        self.state.tts_cloud_voice.clone(),
                        Some(self.state.magic_config.normalized_base_url()),
                        api_key,
                        Some(self.state.tts_cloud_model.clone()),
                        None,
                    )
                }
                TtsProvider::CustomPlugin => {
                    let api_key = {
                        let ov = self.state.tts_api_key_override.trim();
                        (!ov.is_empty()).then(|| ov.to_string())
                    };
                    (
                        self.state.tts_voice.clone(),
                        None,
                        api_key,
                        Some(self.state.tts_cloud_model.clone()),
                        Some(self.state.tts_plugin_id.clone()),
                    )
                }
            };

        let instruct = {
            let trimmed = self.state.tts_instruct.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let req = TtsRequest {
            text,
            provider: self.state.tts_provider,
            voice,
            speed: self.state.tts_speed,
            output_path,
            cloud_base_url,
            cloud_api_key,
            cloud_model,
            plugin_id,
            instruct,
            reference_audio: self.state.tts_reference_audio.clone(),
        };
        self.state.tts_running = true;
        self.state.tts_error = None;
        self.state.tts_status = None;
        self.tts_job = Some(TtsJob::spawn(req, insert_to_timeline));
    }

    fn poll_tts_job(&mut self) {
        // Check if an active preview playback process has finished naturally.
        if let Some(ref mut child) = self.tts_preview_child
            && matches!(child.try_wait(), Ok(Some(_)))
        {
            self.stop_tts_preview();
        }

        let Some(job) = self.tts_job.as_ref() else {
            return;
        };
        let Some(result) = job.try_recv() else {
            return;
        };
        self.tts_job = None;
        self.state.tts_running = false;

        match result.outcome {
            Ok(tts_out) => {
                if result.insert_to_timeline {
                    let enable_caps = self.state.tts_auto_captions;
                    let duck_bgm = self.state.tts_auto_duck_bgm;
                    match self
                        .state
                        .insert_tts_voiceover(&tts_out, enable_caps, duck_bgm)
                    {
                        Ok(_) => {
                            self.state.tts_modal_open = false;
                            self.state.tts_text.clear();
                            self.state.tts_status = None;
                            self.mark_preview_pending();
                        }
                        Err(err) => {
                            self.state.tts_error = Some(err);
                        }
                    }
                } else {
                    let dur_s = tts_out.duration_us as f64 / 1_000_000.0;
                    self.tts_preview_temp_file = Some(tts_out.path.clone());
                    match spawn_wav_preview(&tts_out.path) {
                        Ok(child) => {
                            self.tts_preview_child = Some(child);
                            self.state.tts_preview_playing = true;
                            self.state.tts_status = Some(match self.state.lang {
                                Lang::ZhCn => {
                                    format!("正在试听（{}，{dur_s:.1}s）", tts_out.voice_used)
                                }
                                Lang::En => {
                                    format!("Playing preview ({}, {dur_s:.1}s)", tts_out.voice_used)
                                }
                            });
                        }
                        Err(err) => {
                            self.stop_tts_preview();
                            self.state.tts_error = Some(err.to_string());
                        }
                    }
                }
            }
            Err(err) => {
                self.state.tts_error = Some(err);
            }
        }
    }

    fn save_asset_note_to_store(&mut self, asset_id: &AssetId, note: &str) {
        let Some(asset) = self.state.active_project().asset(asset_id).cloned() else {
            return;
        };
        if let Ok(store) = MediaNotesStore::open_default() {
            if note.is_empty() {
                let _ = store.delete_note(&asset.path);
            } else {
                let _ = store.upsert_note(&asset.path, &asset.name, note);
            }
        }
        if note.is_empty() {
            self.state.asset_notes_cache.remove(asset_id);
        } else {
            self.state
                .asset_notes_cache
                .insert(asset_id.clone(), note.to_string());
        }
        self.state.status_message = Some(match self.state.lang {
            Lang::ZhCn => format!("已保存素材备注：{}", asset.name),
            Lang::En => format!("Saved media note for {}", asset.name),
        });
    }

    fn start_separate_vocals_for_clip(&mut self, clip_id: &project_model::ClipId) {
        if self.bg_util_job.is_some() {
            return;
        }
        let Some((src_path, asset_name, start_us, source_start_us, source_span_us)) = ({
            let p = self.state.active_project();
            let c = p.clip(clip_id);
            c.and_then(|clip| {
                let aid = clip.asset_id.as_ref()?;
                let asset = p.asset(aid)?;
                let span_us = ((clip.duration_us as f64) * clip.clamped_speed())
                    .round()
                    .max(100_000.0) as i64;
                Some((
                    PathBuf::from(&asset.path),
                    asset.name.clone(),
                    clip.start_us,
                    clip.source_start_us.max(0),
                    span_us,
                ))
            })
        }) else {
            self.state.status_message = Some(match self.state.lang {
                Lang::ZhCn => "所选片段没有可分离的音频源文件".to_string(),
                Lang::En => "Selected clip has no audio source to separate".to_string(),
            });
            return;
        };

        let stems_dir = self
            .state
            .project_dir()
            .map(|d| d.join("stems"))
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join("Movies").join("CollieCut").join("stems"))
                    .unwrap_or_else(|| std::env::temp_dir().join("colliecut_stems"))
            });
        let raw_stem = PathBuf::from(&asset_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("audio")
            .chars()
            .map(|ch| {
                if ch.is_alphanumeric() || ch == '_' || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let stem_clean = raw_stem.trim_matches('_');
        let stem_prefix = if stem_clean.is_empty() {
            "clip"
        } else {
            stem_clean
        };
        let unix_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let out_vocals = stems_dir.join(format!("{stem_prefix}_{unix_ts}_vocals.wav"));
        let out_bgm = stems_dir.join(format!("{stem_prefix}_{unix_ts}_accompaniment.wav"));
        let src_clip_id = clip_id.clone();

        self.state.bg_task_running = Some(match self.state.lang {
            Lang::ZhCn => format!("正在 AI 分离人声与伴奏：{asset_name}..."),
            Lang::En => format!("Separating vocals & BGM for {asset_name}..."),
        });

        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let _ = std::fs::create_dir_all(&stems_dir);
            // Slice exact trimmed clip range into a clean 48kHz stereo WAV so screen recordings
            // (.mov/.mp4) and trimmed voice samples separate rapidly & reliably.
            let slice_wav =
                std::env::temp_dir().join(format!("colliecut_sep_in_{unix_ts}.wav"));
            let mut input_for_plugin = src_path.clone();
            let mut cleanup_slice = false;
            if let Some(ffmpeg) = speech_engine::resolve_tool_binary(&["ffmpeg"]) {
                let ss = format!("{:.3}", source_start_us as f64 / 1_000_000.0);
                let dur = format!("{:.3}", source_span_us as f64 / 1_000_000.0);
                let ok = std::process::Command::new(&ffmpeg)
                    .args([
                        "-y",
                        "-v",
                        "error",
                        "-ss",
                        &ss,
                        "-t",
                        &dur,
                        "-i",
                    ])
                    .arg(&src_path)
                    .args(["-vn", "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le"])
                    .arg(&slice_wav)
                    .status()
                    .is_ok_and(|s| s.success())
                    && slice_wav.is_file();
                if ok {
                    input_for_plugin = slice_wav.clone();
                    cleanup_slice = true;
                }
            }
            let result = speech_engine::run_audio_separate_stems_plugin(
                None,
                &input_for_plugin,
                &out_vocals,
                Some(&out_bgm),
            )
            .map_err(|e| e.to_string());
            if cleanup_slice {
                let _ = std::fs::remove_file(&slice_wav);
            }
            BgUtilityOutcome::VocalsSeparated {
                source_clip_id: src_clip_id,
                start_us,
                result,
            }
        }));
    }

    fn start_transcribe_selected(&mut self) {
        if self.bg_util_job.is_some() {
            return;
        }
        let Some((aid, path)) = ui::inspector::inspected_clip_id(&self.state)
            .and_then(|cid| self.state.active_project().clip(&cid))
            .and_then(|c| c.asset_id.as_ref())
            .and_then(|aid| self.state.active_project().asset(aid))
            .map(|a| (a.id.clone(), PathBuf::from(&a.path)))
        else {
            return;
        };
        self.state.bg_task_running = Some(match self.state.lang {
            Lang::ZhCn => "正在语音转文字识别字幕...".to_string(),
            Lang::En => "Transcribing speech to captions...".to_string(),
        });
        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let cache = TranscriptCache::default_location();
            let result = transcribe_file(&path, None, &cache, None).map_err(|e| e.to_string());
            BgUtilityOutcome::Transcribed {
                asset_id: aid,
                result,
            }
        }));
    }

    fn start_download_whisper_model(&mut self) {
        if self.bg_util_job.is_some() {
            return;
        }
        self.state.bg_task_running = Some(match self.state.lang {
            Lang::ZhCn => "正在下载 Whisper Base 模型 (~142MB)...".to_string(),
            Lang::En => "Downloading Whisper Base GGML model...".to_string(),
        });
        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let dir = models_dir();
            let res = download_ggml_model(WhisperModelSpec::Base, &dir).map_err(|e| e.to_string());
            BgUtilityOutcome::WhisperDownloaded(res)
        }));
    }

    fn start_generate_proxies(&mut self) {
        if self.bg_util_job.is_some() {
            return;
        }
        let assets: Vec<(AssetId, PathBuf, u32, u32)> = self
            .state
            .active_project()
            .assets
            .iter()
            .filter(|a| a.kind == project_model::MediaKind::Video)
            .map(|a| (a.id.clone(), PathBuf::from(&a.path), a.width, a.height))
            .collect();
        if assets.is_empty() {
            return;
        }
        self.state.bg_task_running = Some(match self.state.lang {
            Lang::ZhCn => "正在后台生成 720p 代理文件...".to_string(),
            Lang::En => "Generating 720p editing proxies...".to_string(),
        });
        let proxy_dir = std::env::temp_dir().join("colliecut_proxies");
        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let mut ready_ids = Vec::new();
            let mut errors = Vec::new();
            for (aid, path, w, h) in assets {
                if !needs_proxy(w, h) && h <= 720 {
                    ready_ids.push(aid);
                    continue;
                }
                match generate_720p_proxy(&path, Some(&proxy_dir)) {
                    Ok(_) => ready_ids.push(aid),
                    Err(err) => errors.push(format!("{}: {err}", path.display())),
                }
            }
            BgUtilityOutcome::ProxiesGenerated { ready_ids, errors }
        }));
    }

    fn start_library_scan(&mut self, action: LibraryBgAction) {
        if self.bg_util_job.is_some() {
            return;
        }
        let (running_zh, running_en, action_zh, action_en) = match &action {
            LibraryBgAction::RefreshAll => (
                "正在后台刷新扫描全局素材库...",
                "Scanning global asset library...",
                "素材库扫描完成",
                "Library scan complete",
            ),
            LibraryBgAction::SetDefaultDirAndScan(_) => (
                "正在切换默认素材库目录并扫描...",
                "Updating default library folder & scanning...",
                "已更新默认素材库并扫描",
                "Default library folder updated & scanned",
            ),
            LibraryBgAction::AddRootAndScan(_) => (
                "正在添加素材库目录并扫描...",
                "Adding library folder & scanning...",
                "已添加素材库目录并扫描",
                "Library folder added & scanned",
            ),
        };
        self.state.bg_task_running = Some(match self.state.lang {
            Lang::ZhCn => running_zh.to_string(),
            Lang::En => running_en.to_string(),
        });
        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let result = (|| -> Result<LibraryScanReport, String> {
                let store = AssetLibraryStore::open_default().map_err(|e| e.to_string())?;
                match action {
                    LibraryBgAction::RefreshAll => {
                        store.scan(None, false).map_err(|e| e.to_string())
                    }
                    LibraryBgAction::SetDefaultDirAndScan(dir) => {
                        store.set_default_dir(&dir).map_err(|e| e.to_string())?;
                        store.scan(Some(&dir), false).map_err(|e| e.to_string())
                    }
                    LibraryBgAction::AddRootAndScan(dir) => {
                        store.add_root(Some(&dir), None).map_err(|e| e.to_string())?;
                        store.scan(Some(&dir), false).map_err(|e| e.to_string())
                    }
                }
            })();
            BgUtilityOutcome::LibraryScanned {
                action_zh,
                action_en,
                result,
            }
        }));
    }

    fn start_download_media_url(&mut self, url: String) {
        if self.bg_util_job.is_some() {
            return;
        }
        self.state.bg_task_running = Some(match self.state.lang {
            Lang::ZhCn => "正在下载网络素材...".to_string(),
            Lang::En => "Downloading media from URL...".to_string(),
        });
        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let res = (|| -> Result<PathBuf, String> {
                use std::io::Read as _;
                let dl_dir = resolve_default_search_download_dir();
                std::fs::create_dir_all(&dl_dir).map_err(|e| e.to_string())?;
                let raw_name = url
                    .split('?')
                    .next()
                    .unwrap_or(&url)
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty() && s.contains('.'))
                    .unwrap_or("downloaded_media.mp4");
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
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let out_path = dl_dir.join(format!("{ts}_{safe_name}"));
                let resp = ureq::get(&url)
                    .timeout(Duration::from_secs(90))
                    .call()
                    .map_err(|e| format!("download failed: {e}"))?;
                let mut bytes = Vec::new();
                resp.into_reader()
                    .take(256 * 1024 * 1024)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())?;
                if bytes.is_empty() {
                    return Err("downloaded file is empty".to_string());
                }
                std::fs::write(&out_path, &bytes).map_err(|e| e.to_string())?;
                if let Ok(store) = AssetLibraryStore::open_default() {
                    let _ = store.index_single_file(&out_path, true);
                }
                Ok(out_path)
            })();
            BgUtilityOutcome::MediaDownloaded(res)
        }));
    }

    fn start_publish_export_video(&mut self, video_path: PathBuf) {
        if self.bg_util_job.is_some() {
            return;
        }
        let is_zh = self.state.lang == Lang::ZhCn;
        let project_path = self.state.project_path.clone();
        self.state.export_publish_status = None;
        self.state.bg_task_running = Some(if is_zh {
            "正在准备发布包并启动浏览器草稿发布...".to_string()
        } else {
            "Preparing publish kit & launching browser draft publisher...".to_string()
        });
        self.bg_util_job = Some(BgUtilityJob::spawn(move || {
            let res = publish_exported_video(&video_path, project_path.as_deref()).map(|report| {
                let launch_url = report["plugin_report"]["launch_url"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let plugin_msg = report["plugin_report"]["message"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match (launch_url, plugin_msg) {
                    (Some(url), _) => {
                        if is_zh {
                            format!("已启动浏览器发布工作流：{url}")
                        } else {
                            format!("Browser publish workflow launched: {url}")
                        }
                    }
                    (None, Some(msg)) => msg.to_string(),
                    (None, None) => {
                        if is_zh {
                            "已启动浏览器草稿发布插件".to_string()
                        } else {
                            "Browser draft publish plugin launched".to_string()
                        }
                    }
                }
            });
            BgUtilityOutcome::Published(res)
        }));
    }

    fn poll_bg_util_job(&mut self) {
        let Some(job) = self.bg_util_job.as_ref() else {
            return;
        };
        let Some(outcome) = job.try_recv() else {
            return;
        };
        self.bg_util_job = None;
        self.state.bg_task_running = None;

        match outcome {
            BgUtilityOutcome::VocalsSeparated {
                source_clip_id,
                start_us,
                result,
            } => match result {
                Ok(stems) => {
                    let mut paths = vec![stems.vocals_wav.clone()];
                    if let Some(ref bgm) = stems.accompaniment_wav {
                        paths.push(bgm.clone());
                    }
                    self.state.import_media_paths(&paths);
                    let vocals_norm = stems.vocals_wav.to_string_lossy().to_string();
                    let bgm_norm = stems
                        .accompaniment_wav
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string());
                    let vocals_asset_id = self
                        .state
                        .active_project()
                        .assets
                        .iter()
                        .find(|a| {
                            a.path == vocals_norm
                                || std::path::Path::new(&a.path) == stems.vocals_wav
                        })
                        .map(|a| a.id.clone());
                    let bgm_asset_id = bgm_norm.as_deref().and_then(|bp| {
                        self.state
                            .active_project()
                            .assets
                            .iter()
                            .find(|a| {
                                a.path == bp
                                    || stems
                                        .accompaniment_wav
                                        .as_deref()
                                        .is_some_and(|p| std::path::Path::new(&a.path) == p)
                            })
                            .map(|a| a.id.clone())
                    });

                    let mut created_vocals_clip: Option<project_model::ClipId> = None;
                    if let Some(v_aid) = vocals_asset_id {
                        self.state.commit_edit("Separate Vocals & Accompaniment", |p| {
                            // Silence original clip cleanly (digital zero at -60 dB) so stems don't double-play.
                            if let Some(orig) = p.clip_mut(&source_clip_id) {
                                orig.gain_db = -60.0;
                            }
                            let v_dur = p
                                .asset(&v_aid)
                                .map(|a| a.duration_us)
                                .unwrap_or(1_000_000);
                            let v_track = p
                                .free_track(project_model::TrackKind::Audio, start_us, v_dur)
                                .unwrap_or_else(|| p.add_track(project_model::TrackKind::Audio));
                            let v_ids = p.insert_asset_at(&v_aid, Some(&v_track), start_us);
                            created_vocals_clip = v_ids.into_iter().next();

                            if let Some(b_aid) = bgm_asset_id {
                                let b_dur = p
                                    .asset(&b_aid)
                                    .map(|a| a.duration_us)
                                    .unwrap_or(v_dur);
                                let b_track = p
                                    .free_track(project_model::TrackKind::Audio, start_us, b_dur)
                                    .unwrap_or_else(|| p.add_track(project_model::TrackKind::Audio));
                                let _ = p.insert_asset_at(&b_aid, Some(&b_track), start_us);
                            }
                        });
                    }
                    if let Some(ref cid) = created_vocals_clip {
                        self.state.select_clip(cid, false, true);
                    }
                    self.mark_thumbs_pending();
                    self.mark_preview_pending();
                    let vocals_disp = stems.vocals_wav.display().to_string();
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => {
                            if stems.accompaniment_wav.is_some() {
                                format!("人声与伴奏分离完成（已静默原音轨）：{vocals_disp}")
                            } else {
                                format!("人声分离完成（已静默原音轨）：{vocals_disp}")
                            }
                        }
                        Lang::En => format!("Vocals separated (original muted): {vocals_disp}"),
                    });
                }
                Err(err) => {
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => format!("人声分离失败：{err}"),
                        Lang::En => format!("Vocal separation failed: {err}"),
                    });
                }
            },
            BgUtilityOutcome::Transcribed { asset_id, result } => match result {
                Ok(tr) => {
                    let word_count = tr.words.len();
                    self.state.commit_edit("Transcribe Captions", |p| {
                        p.set_asset_transcript(asset_id, tr);
                        if p.captions.is_none() {
                            p.enable_captions(None);
                        }
                    });
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => format!("识别完成：已生成 {word_count} 词动态字幕"),
                        Lang::En => format!("Transcribed {word_count} word(s) into captions"),
                    });
                }
                Err(err) => {
                    self.state.status_message = Some(format!("ASR: {err}"));
                }
            },
            BgUtilityOutcome::WhisperDownloaded(res) => match res {
                Ok(path) => {
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => format!("Whisper 模型已就绪：{}", path.display()),
                        Lang::En => format!("Whisper model ready: {}", path.display()),
                    });
                }
                Err(err) => {
                    self.state.status_message = Some(format!("Model download failed: {err}"));
                }
            },
            BgUtilityOutcome::ProxiesGenerated { ready_ids, errors } => {
                let count = ready_ids.len();
                for id in ready_ids {
                    self.state.proxy_ready_assets.insert(id);
                }
                self.state.status_message = Some(if errors.is_empty() {
                    match self.state.lang {
                        Lang::ZhCn => format!("720p 代理已就绪（{count} 个视频素材）"),
                        Lang::En => format!("720p proxies ready for {count} video asset(s)"),
                    }
                } else {
                    format!("Proxies ready: {count}, errors: {}", errors.join("; "))
                });
            }
            BgUtilityOutcome::MediaDownloaded(res) => match res {
                Ok(path) => {
                    self.state.library_needs_reload = true;
                    if self.state.import_media_paths(std::slice::from_ref(&path)) > 0 {
                        self.mark_thumbs_pending();
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!("已下载并导入素材：{}", path.display()),
                            Lang::En => format!("Downloaded & imported: {}", path.display()),
                        });
                    }
                }
                Err(err) => {
                    self.state.status_message = Some(err);
                }
            },
            BgUtilityOutcome::Published(res) => match res {
                Ok(msg) => {
                    self.state.export_publish_status = Some(Ok(msg.clone()));
                    self.state.status_message = Some(msg);
                }
                Err(err) => {
                    let formatted = match self.state.lang {
                        Lang::ZhCn => format!("浏览器发布失败：{err}"),
                        Lang::En => format!("Publish failed: {err}"),
                    };
                    self.state.export_publish_status = Some(Err(formatted.clone()));
                    self.state.status_message = Some(formatted);
                }
            },
            BgUtilityOutcome::LibraryScanned {
                action_zh,
                action_en,
                result,
            } => {
                self.state.library_needs_reload = true;
                match result {
                    Ok(report) => {
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!(
                                "{action_zh}：共 {} 项（新增/更新 {}，跳过 {}）",
                                report.scanned_files,
                                report.indexed_new_or_updated,
                                report.skipped_unchanged
                            ),
                            Lang::En => format!(
                                "{action_en}: {} file(s) ({} indexed, {} unchanged)",
                                report.scanned_files,
                                report.indexed_new_or_updated,
                                report.skipped_unchanged
                            ),
                        });
                    }
                    Err(err) => {
                        self.state.status_message = Some(match self.state.lang {
                            Lang::ZhCn => format!("素材库扫描失败：{err}"),
                            Lang::En => format!("Library scan failed: {err}"),
                        });
                    }
                }
            }
        }
    }

    fn start_update_check(&mut self, manual: bool) {
        if self.update_check_job.is_some() {
            if manual && let Some(ref mut job) = self.update_check_job {
                job.manual = true;
                self.state.update_status = UpdateCheckUiStatus::Checking;
            }
            return;
        }
        if manual {
            self.state.update_status = UpdateCheckUiStatus::Checking;
        }
        self.update_check_job = Some(UpdateCheckJob::spawn(manual));
    }

    fn poll_update_check_job(&mut self) {
        let finished = self
            .update_check_job
            .as_ref()
            .and_then(|job| job.try_recv().map(|res| (job.manual, res)));
        let Some((manual, outcome)) = finished else {
            return;
        };
        self.update_check_job = None;

        match outcome {
            Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                self.state.update_prefs.last_checked_epoch_s = Some(update_check::now_epoch_secs());
                if manual
                    && update_check::is_version_skipped(
                        &self.state.update_prefs,
                        &info.latest_version,
                    )
                {
                    // Explicit user-triggered check re-enables notifications for a previously skipped release.
                    self.state.update_prefs.skipped_version = None;
                }
                let _ = update_check::save_update_prefs(
                    &update_check::default_update_prefs_path(),
                    &self.state.update_prefs,
                );
                let skipped = update_check::is_version_skipped(
                    &self.state.update_prefs,
                    &info.latest_version,
                );
                let latest = info.latest_version.clone();
                self.state.available_update = Some(info);
                self.state.update_status = UpdateCheckUiStatus::UpdateFound(latest.clone());
                if manual {
                    self.state.update_modal_open = true;
                } else if !skipped && self.state.status_message.is_none() {
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => {
                            format!("发现新版本 v{latest}，点击右上角更新徽章查看下载")
                        }
                        Lang::En => {
                            format!("Update v{latest} available — click the top-right badge")
                        }
                    });
                }
            }
            Ok(UpdateCheckOutcome::UpToDate { latest, .. }) => {
                self.state.update_prefs.last_checked_epoch_s = Some(update_check::now_epoch_secs());
                let _ = update_check::save_update_prefs(
                    &update_check::default_update_prefs_path(),
                    &self.state.update_prefs,
                );
                self.state.available_update = None;
                self.state.update_status = UpdateCheckUiStatus::UpToDate(latest);
            }
            Err(err) => {
                if manual {
                    self.state.update_status = UpdateCheckUiStatus::Error(err);
                } else {
                    debug!(error = %err, "silent background GitHub Release update check skipped");
                    if matches!(self.state.update_status, UpdateCheckUiStatus::Checking) {
                        self.state.update_status = UpdateCheckUiStatus::Idle;
                    }
                }
            }
        }
    }

    fn is_voiceover_active(&self) -> bool {
        !matches!(self.voiceover_phase, VoiceoverPhase::Idle)
    }

    fn format_recorder_error(&self, err: &RecorderError) -> String {
        match (self.state.lang, err) {
            (lang, RecorderError::NoInputDevice) => tr(lang, TextKey::VoiceoverNoMic).to_string(),
            (Lang::ZhCn, RecorderError::DeviceNotFound(id)) => {
                format!("未找到麦克风设备：{id}")
            }
            (Lang::En, RecorderError::DeviceNotFound(id)) => {
                format!("Microphone device not found: {id}")
            }
            (Lang::ZhCn, RecorderError::StreamOpen(detail)) => {
                format!("无法打开麦克风音频流：{detail}")
            }
            (Lang::En, RecorderError::StreamOpen(detail)) => {
                format!("Failed to open microphone stream: {detail}")
            }
            (Lang::ZhCn, RecorderError::Io(detail)) => format!("录音文件写入失败：{detail}"),
            (Lang::En, RecorderError::Io(detail)) => format!("Recording I/O error: {detail}"),
            (Lang::ZhCn, other) => format!("录音错误：{other}"),
            (Lang::En, other) => format!("Recording error: {other}"),
        }
    }

    fn reopen_voiceover_recorder(&mut self) {
        self.voiceover_recorder = None;
        self.state.voiceover.input_levels = InputLevels::default();
        self.voiceover_zero_signal_since = None;
        self.state.voiceover.silent_hint = false;

        if self.state.voiceover.devices.is_empty() {
            self.state.voiceover.error_message =
                Some(tr(self.state.lang, TextKey::VoiceoverNoMic).to_string());
            return;
        }

        let selected = self.state.voiceover.selected_device_id.as_deref();
        let mode = self.state.voiceover.channel_mode;
        match AudioRecorder::open(selected, mode) {
            Ok(rec) => {
                self.state.voiceover.selected_device_id = Some(rec.device_info().id.clone());
                self.state.voiceover.error_message = None;
                self.voiceover_recorder = Some(rec);
            }
            Err(err) => {
                warn!(error = %err, "failed to open AudioRecorder for voiceover bar");
                self.state.voiceover.error_message = Some(self.format_recorder_error(&err));
            }
        }
    }

    fn open_voiceover_bar(&mut self) {
        self.state.voiceover.open = true;
        self.state.voiceover.error_message = None;
        self.state.voiceover.silent_hint = false;
        self.voiceover_zero_signal_since = None;

        let devices = list_input_devices();
        let keep_selected = self
            .state
            .voiceover
            .selected_device_id
            .as_deref()
            .is_some_and(|id| devices.iter().any(|d| d.id == id));
        if !keep_selected {
            self.state.voiceover.selected_device_id = devices.first().map(|d| d.id.clone());
        }
        self.state.voiceover.devices = devices;
        self.reopen_voiceover_recorder();
    }

    fn close_voiceover_bar(&mut self) {
        if self.is_voiceover_active() {
            self.discard_voiceover();
        }
        self.playback.set_audio_muted(false);
        self.voiceover_recorder = None;
        self.voiceover_phase = VoiceoverPhase::Idle;
        self.voiceover_zero_signal_since = None;
        self.state.voiceover.open = false;
        self.state.voiceover.phase = VoiceoverBarPhase::Idle;
        self.state.voiceover.active_overlay = None;
        self.state.voiceover.input_levels = InputLevels::default();
        self.state.voiceover.silent_hint = false;
        self.state.voiceover.error_message = None;
    }

    fn toggle_voiceover_bar(&mut self) {
        if self.state.voiceover.open {
            if !self.is_voiceover_active() {
                self.close_voiceover_bar();
            }
        } else {
            self.open_voiceover_bar();
        }
    }

    fn refresh_voiceover_devices(&mut self) {
        if self.is_voiceover_active() {
            return;
        }
        let devices = list_input_devices();
        let keep_selected = self
            .state
            .voiceover
            .selected_device_id
            .as_deref()
            .is_some_and(|id| devices.iter().any(|d| d.id == id));
        if !keep_selected {
            self.state.voiceover.selected_device_id = devices.first().map(|d| d.id.clone());
        }
        self.state.voiceover.devices = devices;
        self.reopen_voiceover_recorder();
    }

    fn select_voiceover_device(&mut self, device_id: String) {
        if self.is_voiceover_active() {
            return;
        }
        self.state.voiceover.selected_device_id = Some(device_id);
        self.reopen_voiceover_recorder();
    }

    fn set_voiceover_channel_mode(&mut self, mode: InputChannelMode) {
        if self.is_voiceover_active() {
            return;
        }
        self.state.voiceover.channel_mode = mode;
        self.reopen_voiceover_recorder();
    }

    fn start_voiceover_recording(&mut self) {
        if self.is_voiceover_active() {
            return;
        }
        if self.voiceover_recorder.is_none() {
            self.reopen_voiceover_recorder();
        }
        if self.voiceover_recorder.is_none() {
            return;
        }

        self.cancel_magic_show();
        self.timeline_interaction.cancel_drag(&mut self.state);
        self.state.is_scrubbing = false;
        self.state.editing_marker_id = None;
        self.confirm_new_project_open = false;
        self.pause_playback();

        let record_start_us = self.state.playhead_us.max(0);
        self.state.voiceover.error_message = None;

        if self.state.voiceover.countdown_enabled {
            let duration = Duration::from_secs(VOICEOVER_COUNTDOWN_SECS);
            self.voiceover_phase = VoiceoverPhase::Countdown {
                start_at: Instant::now(),
                duration,
                record_start_us,
            };
            self.state.voiceover.phase = VoiceoverBarPhase::Countdown {
                remaining_secs: VOICEOVER_COUNTDOWN_SECS as u8,
            };
        } else {
            self.begin_active_recording(record_start_us);
        }
    }

    fn begin_active_recording(&mut self, record_start_us: Micros) {
        self.timeline_interaction.cancel_drag(&mut self.state);
        self.state.is_scrubbing = false;
        self.state.editing_marker_id = None;

        if self.voiceover_recorder.is_none() {
            self.reopen_voiceover_recorder();
        }
        if self.voiceover_recorder.is_none() {
            finalize_missing_recorder_state(&mut self.state.voiceover, self.state.lang);
            self.voiceover_phase = VoiceoverPhase::Idle;
            self.playback.set_audio_muted(false);
            return;
        }

        let output_path = resolve_recording_output_path(
            self.state.project_path.as_deref(),
            &EditorState::effective_library_dir_readonly(),
            &voiceover_timestamp_string(),
        );

        let target_track_id = {
            let proj = self.state.active_project();
            proj.audio_tracks
                .iter()
                .find(|t| {
                    !t.locked
                        && !proj.clips.iter().any(|c| {
                            c.track_id == t.id
                                && c.start_us <= record_start_us
                                && c.end_us() > record_start_us
                        })
                })
                .map(|t| t.id.clone())
        };

        let Some(recorder) = self.voiceover_recorder.as_mut() else {
            return;
        };
        if let Err(err) = recorder.start_recording(output_path) {
            warn!(error = %err, "failed to start voiceover recording");
            self.state.voiceover.error_message = Some(self.format_recorder_error(&err));
            self.voiceover_phase = VoiceoverPhase::Idle;
            self.state.voiceover.phase = VoiceoverBarPhase::Idle;
            self.state.voiceover.active_overlay = None;
            self.playback.set_audio_muted(false);
            return;
        }

        self.playback
            .set_audio_muted(self.state.voiceover.mute_timeline);

        if self.state.active_project().duration_us() > record_start_us {
            self.sync_project_to_playback();
            self.playback.seek(record_start_us);
            self.playback.play();
            self.state.playing = true;
        }

        self.state.playhead_us = record_start_us;
        self.voiceover_phase = VoiceoverPhase::Recording {
            started_at: Instant::now(),
            record_start_us,
            target_track_id: target_track_id.clone(),
        };
        self.state.voiceover.phase = VoiceoverBarPhase::Recording { elapsed_us: 0 };
        self.state.voiceover.active_overlay = Some(RecordingTimelineOverlay {
            start_us: record_start_us,
            duration_us: 0,
            target_track_id,
            peaks: Vec::new(),
        });
    }

    fn poll_voiceover_session(&mut self, ctx: &egui::Context) {
        if !self.state.voiceover.open
            && self.voiceover_recorder.is_none()
            && !self.is_voiceover_active()
        {
            return;
        }

        if let Some(ref recorder) = self.voiceover_recorder {
            let levels = recorder.levels();
            self.state.voiceover.input_levels = levels;
            if levels.peak_linear == 0.0 {
                let since = *self
                    .voiceover_zero_signal_since
                    .get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(VOICEOVER_SILENT_MONITOR_SECS) {
                    self.state.voiceover.silent_hint = true;
                }
            } else {
                self.voiceover_zero_signal_since = None;
                self.state.voiceover.silent_hint = false;
            }
        }

        match self.voiceover_phase {
            VoiceoverPhase::Idle => {
                self.state.voiceover.phase = VoiceoverBarPhase::Idle;
                if let Some(err) = self
                    .voiceover_recorder
                    .as_ref()
                    .and_then(AudioRecorder::take_stream_error)
                {
                    self.voiceover_recorder = None;
                    self.state.voiceover.input_levels = InputLevels::default();
                    self.voiceover_zero_signal_since = None;
                    self.state.voiceover.silent_hint = false;
                    self.state.voiceover.error_message = Some(match self.state.lang {
                        Lang::ZhCn => format!("麦克风输入流异常：{err}"),
                        Lang::En => format!("Microphone input stream error: {err}"),
                    });
                }
                if self.voiceover_recorder.is_some() {
                    ctx.request_repaint_after(Duration::from_millis(33));
                }
            }
            VoiceoverPhase::Countdown {
                start_at,
                duration,
                record_start_us,
            } => {
                if let Some(err) = self
                    .voiceover_recorder
                    .as_ref()
                    .and_then(AudioRecorder::take_stream_error)
                {
                    self.discard_voiceover();
                    self.voiceover_recorder = None;
                    self.state.voiceover.input_levels = InputLevels::default();
                    self.voiceover_zero_signal_since = None;
                    self.state.voiceover.silent_hint = false;
                    self.state.voiceover.error_message = Some(match self.state.lang {
                        Lang::ZhCn => format!("麦克风断开，已取消倒计时：{err}"),
                        Lang::En => format!("Microphone error during countdown: {err}"),
                    });
                    return;
                }
                let elapsed = start_at.elapsed();
                if elapsed >= duration {
                    self.begin_active_recording(record_start_us);
                } else {
                    let rem = duration.saturating_sub(elapsed);
                    let remaining_secs = rem.as_secs_f64().ceil().clamp(1.0, 9.0) as u8;
                    self.state.voiceover.phase = VoiceoverBarPhase::Countdown { remaining_secs };
                }
                ctx.request_repaint();
            }
            VoiceoverPhase::Recording {
                started_at,
                record_start_us,
                ref target_track_id,
            } => {
                let target_track_id = target_track_id.clone();
                if let Some(err) = self
                    .voiceover_recorder
                    .as_ref()
                    .and_then(AudioRecorder::take_stream_error)
                {
                    warn!(error = %err, "cpal input stream errored mid-recording; attempting salvage");
                    let outcome = self.stop_and_commit_voiceover();
                    self.voiceover_recorder = None;
                    self.voiceover_zero_signal_since = None;
                    apply_mid_recording_disconnect_ui(
                        &mut self.state.voiceover,
                        self.state.lang,
                        outcome,
                        &err,
                    );
                    return;
                }

                let wall_elapsed_us =
                    started_at.elapsed().as_micros().min(i64::MAX as u128) as Micros;
                let audio_elapsed_us = self
                    .voiceover_recorder
                    .as_ref()
                    .map_or(0, AudioRecorder::recorded_duration_us);
                let elapsed_us = wall_elapsed_us.max(audio_elapsed_us);

                let playhead_us = compute_recording_playhead_us(
                    record_start_us,
                    elapsed_us,
                    self.playback.position_us(),
                    self.playback.is_playing(),
                );
                self.state.playhead_us = playhead_us;
                self.state.voiceover.phase = VoiceoverBarPhase::Recording { elapsed_us };

                let peaks = self
                    .voiceover_recorder
                    .as_ref()
                    .map(AudioRecorder::live_peaks_snapshot)
                    .unwrap_or_default();
                let overlay_duration_us = (playhead_us - record_start_us).max(elapsed_us);
                self.state.voiceover.active_overlay = Some(RecordingTimelineOverlay {
                    start_us: record_start_us,
                    duration_us: overlay_duration_us,
                    target_track_id,
                    peaks,
                });
                ctx.request_repaint();
            }
        }
    }

    fn stop_and_commit_voiceover(&mut self) -> VoiceoverCommitOutcome {
        let VoiceoverPhase::Recording {
            record_start_us, ..
        } = self.voiceover_phase
        else {
            return VoiceoverCommitOutcome::Failed;
        };

        self.playback.set_audio_muted(false);
        self.playback.pause();
        self.state.playing = false;
        self.state.voiceover.active_overlay = None;
        self.voiceover_phase = VoiceoverPhase::Idle;
        self.state.voiceover.phase = VoiceoverBarPhase::Idle;

        let Some(ref mut recorder) = self.voiceover_recorder else {
            self.seek_to(record_start_us);
            return VoiceoverCommitOutcome::Failed;
        };

        match recorder.stop_recording() {
            Ok(recorded) => {
                if recorded.duration_us < MIN_RECORDING_DURATION_US {
                    let _ = std::fs::remove_file(&recorded.path);
                    self.seek_to(record_start_us);
                    self.state.status_message = Some(match self.state.lang {
                        Lang::ZhCn => "录制时长过短（不足 0.1 秒），已自动取消。".to_string(),
                        Lang::En => {
                            "Recording was too short (< 0.1s) and was discarded.".to_string()
                        }
                    });
                    return VoiceoverCommitOutcome::DiscardedShort;
                }

                match self.state.insert_recorded_voiceover(
                    &recorded.path,
                    record_start_us,
                    recorded.duration_us,
                    self.state.voiceover.auto_duck_bgm,
                    self.state.voiceover.clear_voice_enhance,
                    recorded.all_silent,
                ) {
                    Ok((_clip_id, _ducked)) => {
                        self.sync_project_to_playback();
                        self.playback.seek(record_start_us);
                        self.mark_preview_pending();
                        VoiceoverCommitOutcome::Committed
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to insert recorded voiceover");
                        self.state.voiceover.error_message = Some(err.clone());
                        self.state.status_message = Some(err);
                        self.seek_to(record_start_us);
                        VoiceoverCommitOutcome::Failed
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "failed to stop voiceover recording");
                self.state.voiceover.error_message = Some(self.format_recorder_error(&err));
                self.seek_to(record_start_us);
                VoiceoverCommitOutcome::Failed
            }
        }
    }

    fn discard_voiceover(&mut self) {
        let record_start_us = match self.voiceover_phase {
            VoiceoverPhase::Idle => return,
            VoiceoverPhase::Countdown {
                record_start_us, ..
            }
            | VoiceoverPhase::Recording {
                record_start_us, ..
            } => record_start_us,
        };

        self.playback.set_audio_muted(false);
        self.playback.pause();
        self.state.playing = false;
        if let Some(ref mut recorder) = self.voiceover_recorder {
            recorder.cancel_recording();
        }
        self.state.voiceover.active_overlay = None;
        self.voiceover_phase = VoiceoverPhase::Idle;
        self.state.voiceover.phase = VoiceoverBarPhase::Idle;
        self.seek_to(record_start_us);
    }
}

impl eframe::App for CollieCutApp {
    fn on_exit(&mut self) {
        self.close_voiceover_bar();
        self.cancel_magic_show();
        self.pause_playback();
        self.stop_tts_preview();
        let _ = self.tts_job.take();
        if let Some(mut job) = self.magic_job.take() {
            job.cancel_and_detach();
        }
        let _ = self.probe_job.take();
        let _ = self.update_check_job.take();
        if let Some(mut srv) = self.mcp_server.take() {
            srv.stop();
        }
        self.mcp_host = None;
        let _ = self.export_job.take();
        self.timeline_interaction.clear_textures();
        self.renderer.destroy();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut actions = UiActions::default();

        let voiceover_active_pre = self.is_voiceover_active();
        self.handle_dropped_files(ctx);
        if !voiceover_active_pre {
            self.poll_file_dialog(ctx);
        }
        self.poll_export_job();
        if !voiceover_active_pre {
            self.poll_magic_job(&mut actions);
        }
        self.poll_probe_job();
        self.poll_update_check_job();
        if !voiceover_active_pre {
            self.poll_tts_job();
            self.poll_bg_util_job();
        }
        self.poll_watched_project();
        self.sync_mcp_host();

        // Advance active MagicShow choreography & flash newly landed video frames on Monitor
        if self
            .magic_show
            .as_ref()
            .is_some_and(|show| self.state.live_revision() != show.base_live_rev)
        {
            self.cancel_magic_show();
        }
        let mut show_finished = false;
        if let Some(ref mut show) = self.magic_show {
            let elapsed = show.elapsed_sec();
            if show.is_finished_at(elapsed) {
                show_finished = true;
            } else if let Some(preview_us) = show.next_video_preview_target(elapsed) {
                let dur = show.pending_project.duration_us().max(0);
                let clamped = preview_us.clamp(0, dur);
                self.state.playhead_us = clamped;
                self.playback.seek(clamped);
                self.mark_preview_pending();
            }
        }
        if show_finished {
            self.complete_magic_show(&mut actions);
        }
        self.state.magic_show_active = self.magic_show.is_some();
        self.state.magic_completion_toast_visible = self.magic_completion_toast.is_some();

        if self.state.playing {
            let is_recording = matches!(self.voiceover_phase, VoiceoverPhase::Recording { .. });
            if !self.playback.is_playing() {
                self.state.playing = false;
                if !is_recording {
                    let dur = self.state.active_project().duration_us().max(0);
                    self.state.playhead_us = self.playback.position_us().clamp(0, dur);
                }
            } else if !is_recording {
                self.state.playhead_us = self.playback.position_us();
                ctx.request_repaint();
            }
        }

        self.poll_voiceover_session(ctx);
        self.sync_project_to_playback();

        // Update GPU preview texture from latest resolved timeline frame
        let effective_scale = self
            .state
            .scale_mode
            .resolve(self.state.playing, self.state.is_scrubbing);
        let (proj_w, proj_h) = if let Some(ref show) = self.magic_show {
            (show.pending_project.width, show.pending_project.height)
        } else {
            let p = self.state.active_project();
            (p.width, p.height)
        };
        let (target_w, target_h) = compute_preview_render_size(proj_w, proj_h, effective_scale);
        self.playback.set_render_size(target_w, target_h);

        let latest_frame = self.playback.latest_frame();
        let telemetry = self.playback.telemetry();
        let frame_changed = match (&self.last_seen_frame, &latest_frame) {
            (Some(prev), Some(next)) => !Arc::ptr_eq(prev, next),
            (None, None) => false,
            _ => true,
        };
        if frame_changed {
            self.last_seen_frame = latest_frame.clone();
            self.pending_preview_until = None;
        }
        let waiting_for_frame = latest_frame.is_none();
        self.renderer
            .update_preview(latest_frame, target_w, target_h, effective_scale);

        let pending_preview = self.has_pending_preview();
        let pending_thumbs = self.has_pending_thumbnails();
        if !self.state.playing
            && (self.state.is_scrubbing
                || self.export_job.is_some()
                || self.magic_job.is_some()
                || self.magic_show.is_some()
                || self.agent_presence.has_active()
                || self.state.magic_running
                || self.probe_job.is_some()
                || self.update_check_job.is_some()
                || self.tts_job.is_some()
                || self.tts_preview_child.is_some()
                || self.bg_util_job.is_some()
                || waiting_for_frame
                || pending_preview
                || pending_thumbs)
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if !self.state.playing && self.mcp_server.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        self.ui_anchors.clear();
        let voiceover_active = self.is_voiceover_active();

        // 1. Top Bar (~40px)
        let top_resp = egui::TopBottomPanel::top("top_bar")
            .exact_height(40.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ctx, |ui| {
                if voiceover_active {
                    ui.disable();
                }
                ui::top_bar::show(ui, &mut self.state, &mut actions, &mut self.ui_anchors);
            });
        theme::paint_top_specular_hairline(
            &ctx.layer_painter(top_resp.response.layer_id),
            top_resp.response.rect,
        );

        // 2. Bottom Magnetic Multi-Track Timeline Panel
        let magic_visual_mask = self
            .magic_show
            .as_ref()
            .map(|show| show.visual_mask_at(show.elapsed_sec()));
        let timeline_resp = egui::TopBottomPanel::bottom("timeline_panel")
            .resizable(true)
            .default_height(280.0)
            .min_height(180.0)
            .max_height(480.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ctx, |ui| {
                let magic_preview = self
                    .magic_show
                    .as_ref()
                    .zip(magic_visual_mask.as_ref())
                    .map(|(show, mask)| (&show.pending_project, mask));
                ui::timeline::show(
                    ui,
                    &mut self.state,
                    &mut self.timeline_interaction,
                    &mut actions,
                    &mut self.ui_anchors,
                    magic_preview,
                );
            });
        theme::paint_top_specular_hairline(
            &ctx.layer_painter(timeline_resp.response.layer_id),
            timeline_resp.response.rect,
        );

        // 3. Left Dock: Media Library / Manual Subtitle Editor (~255px, resizable up to 440px)
        let media_resp = egui::SidePanel::left("media_bin")
            .resizable(true)
            .default_width(255.0)
            .min_width(210.0)
            .max_width(440.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_PANEL)
                    .inner_margin(egui::Margin::same(10))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ctx, |ui| {
                if voiceover_active {
                    ui.disable();
                }
                let sub_count = self
                    .state
                    .active_project()
                    .clips
                    .iter()
                    .filter(|c| c.kind == project_model::ClipKind::Text)
                    .count();
                let zh = self.state.lang == Lang::ZhCn;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let tab_w = ((ui.available_width() - 8.0) / 3.0).max(52.0);
                    let media_active = self.state.left_panel_tab == LeftPanelTab::Media;
                    let fx_active = self.state.left_panel_tab == LeftPanelTab::Effects;
                    let sub_active = self.state.left_panel_tab == LeftPanelTab::Subtitles;

                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(if zh { "媒体库" } else { "Media" })
                                    .size(11.0)
                                    .color(if media_active {
                                        egui::Color32::WHITE
                                    } else {
                                        theme::TEXT_MUTED
                                    }),
                            )
                            .min_size(egui::Vec2::new(tab_w, 24.0))
                            .fill(if media_active {
                                theme::ACCENT
                            } else {
                                theme::BG_SURFACE
                            })
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(egui::CornerRadius::same(5)),
                        )
                        .clicked()
                    {
                        self.state.flush_pending_edits();
                        self.state.left_panel_tab = LeftPanelTab::Media;
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(if zh { "特效" } else { "FX" })
                                    .size(11.0)
                                    .color(if fx_active {
                                        egui::Color32::WHITE
                                    } else {
                                        theme::TEXT_MUTED
                                    }),
                            )
                            .min_size(egui::Vec2::new(tab_w, 24.0))
                            .fill(if fx_active {
                                theme::ACCENT
                            } else {
                                theme::BG_SURFACE
                            })
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(egui::CornerRadius::same(5)),
                        )
                        .clicked()
                    {
                        self.state.flush_pending_edits();
                        self.state.left_panel_tab = LeftPanelTab::Effects;
                    }

                    let sub_label = if zh {
                        if sub_count > 0 {
                            format!("字幕({sub_count})")
                        } else {
                            "字幕".to_string()
                        }
                    } else if sub_count > 0 {
                        format!("Sub({sub_count})")
                    } else {
                        "Sub".to_string()
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(sub_label)
                                    .size(11.0)
                                    .color(if sub_active {
                                        egui::Color32::WHITE
                                    } else {
                                        theme::TEXT_MUTED
                                    }),
                            )
                            .min_size(egui::Vec2::new(tab_w, 24.0))
                            .fill(if sub_active {
                                theme::ACCENT
                            } else {
                                theme::BG_SURFACE
                            })
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(egui::CornerRadius::same(5)),
                        )
                        .clicked()
                    {
                        self.state.left_panel_tab = LeftPanelTab::Subtitles;
                    }
                });
                ui.add_space(6.0);

                match self.state.left_panel_tab {
                    LeftPanelTab::Media => {
                        ui::media_bin::show(
                            ui,
                            &mut self.state,
                            &mut self.renderer,
                            &mut actions,
                            &mut self.ui_anchors,
                        );
                    }
                    LeftPanelTab::Effects => {
                        ui::effects_panel::show(ui, &mut self.state);
                    }
                    LeftPanelTab::Subtitles => {
                        ui::subtitle_panel::show(ui, &mut self.state, &mut actions);
                    }
                }
            });
        self.ui_anchors.media_bin_rect = Some(media_resp.response.rect);
        theme::paint_top_specular_hairline(
            &ctx.layer_painter(media_resp.response.layer_id),
            media_resp.response.rect,
        );

        // 4. Right Collapsible Inspector (~265px, shown for single clip OR multi-clip segment selection)
        if self.state.show_inspector && ui::inspector::has_inspector_content(&self.state) {
            let inspector_resp = egui::SidePanel::right("inspector")
                .resizable(true)
                .default_width(265.0)
                .min_width(240.0)
                .max_width(360.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG_PANEL)
                        .inner_margin(egui::Margin::same(10))
                        .stroke(Stroke::new(1.0, theme::BORDER)),
                )
                .show(ctx, |ui| {
                    if voiceover_active {
                        ui.disable();
                    }
                    ui::inspector::show_with_actions(ui, &mut self.state, &mut actions);
                });
            self.ui_anchors.inspector_rect = Some(inspector_resp.response.rect);
            theme::paint_top_specular_hairline(
                &ctx.layer_painter(inspector_resp.response.layer_id),
                inspector_resp.response.rect,
            );
        }

        // 5. Center Monitor + Transport
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_APP))
            .show(ctx, |ui| {
                ui::monitor::show(ui, &mut self.state, &self.renderer, telemetry, &mut actions);
            });

        // 6. Floating Magic drawer, Settings modal, Help modal, Export Modal & New Project confirmation modal
        if !voiceover_active {
            ui::magic_panel::show(ctx, &mut self.state, &mut actions);
            ui::settings_modal::show(ctx, &mut self.state, &mut actions);
            ui::help_modal::show(ctx, &mut self.state);
            ui::export_modal::show(ctx, &mut self.state, &mut actions);
            ui::tts_modal::show(ctx, &mut self.state, &mut actions);
            ui::plugins_modal::show(ctx, &mut self.state, &mut actions);
            ui::update_modal::show(ctx, &mut self.state, &mut actions);
            self.show_confirm_new_project_modal(ctx);
        }
        ui::voiceover_bar::show(ctx, &mut self.state, &mut actions);

        // 6b. MagicShow 60fps Multi-Cursor Overlay, Live External AgentPresence & Completion Toast
        if let Some(ref show) = self.magic_show {
            ui::magic_show::paint_overlay(ctx, show, &self.ui_anchors, self.state.lang);
        }
        self.agent_presence.paint(ctx);
        if let Some(ref toast) = self.magic_completion_toast {
            let keep = ui::magic_show::paint_completion_toast(
                ctx,
                toast,
                &self.ui_anchors,
                self.state.lang,
                &mut actions,
            );
            if !keep {
                self.magic_completion_toast = None;
                self.state.magic_completion_toast_visible = false;
            }
        }

        // 7. OS Drag-and-Drop hover overlay
        if !self.is_voiceover_active() && !ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let screen = ctx.screen_rect();
            egui::Area::new(egui::Id::new("os_drop_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let painter = ui.painter();
                    painter.rect_filled(
                        screen,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(17, 17, 19, 185),
                    );
                    painter.rect_stroke(
                        screen.shrink(16.0),
                        CornerRadius::same(8),
                        Stroke::new(2.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        screen.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(self.state.lang, TextKey::DropMediaHint),
                        egui::FontId::proportional(20.0),
                        theme::TEXT_PRIMARY,
                    );
                });
        }

        // 8. Global Keyboard Shortcuts (guarded during active voiceover countdown/recording,
        // and disabled while an OS file dialog, TTS modal, or confirm modal is active)
        if self.is_voiceover_active() {
            let wants_keyboard_input = ctx.wants_keyboard_input();
            let (space_pressed, escape_pressed) = ctx.input(|i| {
                let mut space = false;
                let mut esc = false;
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == egui::Key::Escape {
                            esc = true;
                        } else if *key == egui::Key::Space
                            && !wants_keyboard_input
                            && !modifiers.command
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.shift
                        {
                            space = true;
                        }
                    }
                }
                (space, esc)
            });
            if escape_pressed {
                actions.voiceover_discard_record = true;
            } else if space_pressed {
                match self.voiceover_phase {
                    VoiceoverPhase::Recording { .. } => {
                        actions.voiceover_stop_record = true;
                    }
                    VoiceoverPhase::Countdown { .. } => {
                        actions.voiceover_discard_record = true;
                    }
                    VoiceoverPhase::Idle => {}
                }
            }
        } else if self.pending_dialog.is_none()
            && !self.confirm_new_project_open
            && !self.state.tts_modal_open
            && !self.state.plugins_modal_open
            && !self.state.update_modal_open
        {
            shortcuts::handle_shortcuts(
                ctx,
                &mut self.state,
                &mut self.timeline_interaction,
                &mut actions,
            );
        }

        let scrub_transitioned = self.was_scrubbing != self.state.is_scrubbing;
        if self.was_scrubbing && !self.state.is_scrubbing && !self.state.playing {
            // Settle smoothly from Half scrubbing preview back to Full resolution.
            self.mark_preview_pending();
        }
        self.was_scrubbing = self.state.is_scrubbing;

        self.apply_actions(actions);
        self.sync_mcp_host();
        self.sync_project_to_playback();
        if scrub_transitioned {
            ctx.request_repaint();
        } else if !self.state.playing
            && (self.state.is_scrubbing
                || self.export_job.is_some()
                || self.magic_job.is_some()
                || self.magic_show.is_some()
                || self.agent_presence.has_active()
                || self.state.magic_running
                || self.probe_job.is_some()
                || self.update_check_job.is_some()
                || self.tts_job.is_some()
                || self.tts_preview_child.is_some()
                || self.bg_util_job.is_some()
                || self.has_pending_preview()
                || self.has_pending_thumbnails())
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if !self.state.playing && self.watch_enabled {
            ctx.request_repaint_after(Duration::from_millis(350));
        }
    }
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let mut cli = Cli::parse();

    // Normalize ergonomic subcommands (`colliecut build/patch/inspect/align-lyrics/motion/search-media/audit/doctor`)
    // into the unified CLI flags so both modern subcommands and legacy `--flags` share one code path.
    if let Some(cmd) = cli.command.take() {
        match cmd {
            CliCommand::Build {
                storyboard,
                render,
                save_out,
                cover,
                critique_fix,
                smart_render,
                gui_mode,
            } => {
                cli.build = Some(storyboard);
                if render.is_some() {
                    cli.render = render;
                }
                if save_out.is_some() {
                    cli.save_out = save_out;
                }
                if cover.is_some() {
                    cli.cover = cover;
                }
                cli.critique_fix |= critique_fix;
                cli.smart_render |= smart_render;
                cli.gui_mode = gui_mode;
            }
            CliCommand::Patch {
                project,
                patch,
                gui_mode,
            } => {
                cli.project = Some(project);
                cli.patch = Some(patch);
                cli.gui_mode = gui_mode;
            }
            CliCommand::Inspect {
                project,
                time_s,
                out,
            } => {
                cli.project = Some(project);
                cli.inspect_at = Some(time_s);
                if out.is_some() {
                    cli.out = out;
                }
            }
            CliCommand::AlignLyrics {
                audio,
                lyrics,
                lang,
                isolate_vocals,
                separator,
                offset_ms,
                out,
            } => {
                cli.align_lyrics = Some(audio);
                cli.lyrics = Some(lyrics);
                cli.lang = lang;
                cli.isolate_vocals = isolate_vocals;
                cli.separator = separator;
                cli.offset_ms = offset_ms;
                cli.out = out;
            }
            CliCommand::Motion {
                composition,
                props,
                out,
                plugin,
            } => {
                cli.render_motion = Some(composition);
                cli.props = Some(props);
                cli.out = Some(out);
                cli.motion_plugin = plugin;
            }
            CliCommand::SearchMedia {
                query,
                provider,
                orientation,
                limit,
                download_dir,
                out,
            } => {
                cli.search_media = Some(query);
                cli.provider = provider;
                cli.orientation = orientation;
                cli.limit = limit;
                cli.download_dir = download_dir;
                cli.out = out;
            }
            CliCommand::Audit {
                media,
                count,
                grid,
                out,
            } => {
                let out_path = out.unwrap_or_else(|| {
                    let stem = media
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "audit".to_string());
                    media.with_file_name(format!("{stem}.audit.jpg"))
                });
                match run_audit_media(&media, count, grid, &out_path) {
                    Ok(report) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report)
                                .unwrap_or_else(|_| "{}".to_string())
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("CollieCut audit error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            CliCommand::RenderSvg {
                input,
                out,
                width,
                height,
            } => {
                let is_stdin = input.as_os_str() == "-";
                let out_path = out.unwrap_or_else(|| {
                    if is_stdin {
                        PathBuf::from("render.png")
                    } else {
                        input.with_extension("png")
                    }
                });
                let result = if is_stdin {
                    let mut buf = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
                        .map_err(|e| format!("failed to read SVG from stdin: {e}"))
                        .and_then(|_| {
                            media_engine::render_svg_to_png(&buf, &out_path, width, height)
                                .map_err(|e| e.to_string())
                        })
                } else {
                    media_engine::render_svg_file_to_png(&input, &out_path, width, height)
                        .map_err(|e| e.to_string())
                };
                match result {
                    Ok((w, h)) => {
                        let report = serde_json::json!({
                            "ok": true,
                            "input": input.to_string_lossy(),
                            "out": out_path.to_string_lossy(),
                            "width": w,
                            "height": h,
                        });
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report)
                                .unwrap_or_else(|_| "{}".to_string())
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("CollieCut render-svg error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            CliCommand::Templates { project_dir } => {
                let report = run_list_templates(project_dir.as_deref());
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            CliCommand::RenderTemplate {
                template,
                preset,
                params,
                width,
                height,
                out,
                project_dir,
            } => {
                match run_render_template(
                    &template,
                    preset.as_deref(),
                    params.as_deref(),
                    width,
                    height,
                    &out,
                    project_dir.as_deref(),
                ) {
                    Ok(report) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report)
                                .unwrap_or_else(|_| "{}".to_string())
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("CollieCut render-template error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            CliCommand::PublishKit {
                input,
                video,
                out_dir,
                platforms,
                overwrite,
                cover_at,
                cover_anchor,
            } => {
                match run_publish_kit(
                    &input,
                    video.as_deref(),
                    out_dir.as_deref(),
                    platforms.as_deref(),
                    overwrite,
                    cover_at,
                    &cover_anchor,
                ) {
                    Ok(report) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report)
                                .unwrap_or_else(|_| "{}".to_string())
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("CollieCut publish-kit error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            CliCommand::Publish {
                publish_json,
                plugin,
                platforms,
                chrome_profile,
                skip_check,
            } => {
                match run_publish(
                    &publish_json,
                    plugin.as_deref(),
                    platforms.as_deref(),
                    chrome_profile.as_deref(),
                    skip_check,
                ) {
                    Ok(report) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report)
                                .unwrap_or_else(|_| "{}".to_string())
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("CollieCut publish error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            CliCommand::Ingest {
                input_dir,
                out_dir,
                strip_audio,
                qc_grid,
                out_manifest,
                max_clips,
            } => {
                match mcp_server::run_ingest_clips(&mcp_server::IngestOptions {
                    input_dir,
                    out_dir,
                    strip_audio,
                    qc_grid,
                    out_manifest,
                    max_clips,
                }) {
                    Ok(report) => {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report)
                                .unwrap_or_else(|_| "{}".to_string())
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(err) => {
                        eprintln!("CollieCut ingest error: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            CliCommand::Library { action } => match run_library_command(&action) {
                Ok(report) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report)
                            .unwrap_or_else(|_| "{}".to_string())
                    );
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    eprintln!("CollieCut library error: {err}");
                    return ExitCode::FAILURE;
                }
            },
            CliCommand::Doctor => {
                cli.doctor = true;
            }
        }
    }

    if cli.mcp {
        if let Err(err) =
            mcp_server::run_stdio_cli(cli.project.as_deref(), cli.mcp_endpoint.as_deref())
        {
            eprintln!("CollieCut MCP error: {err}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    if cli.doctor {
        let report = run_doctor();
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
        );
        return ExitCode::SUCCESS;
    }

    if cli.install_skills {
        match run_install_skills(cli.skills_dir.as_deref()) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --install-skills error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(ref client) = cli.install_mcp {
        match run_install_mcp(client) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --install-mcp error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(ref engine) = cli.setup_tts {
        match run_setup_tts(engine, None) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --setup-tts error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if cli.setup_publish {
        match run_setup_publish(None) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --setup-publish error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(ref media_path) = cli.contact_sheet {
        let out_path = cli.out.clone().unwrap_or_else(|| {
            let stem = media_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "contact".to_string());
            media_path.with_file_name(format!("{stem}.sheet.jpg"))
        });
        match run_contact_sheet(media_path, cli.count, cli.grid, &out_path) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --contact-sheet error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    // Surgical inspect_at CLI (`colliecut --project P --inspect-at 139.0 [--out frame.jpg]`)
    if let Some(time_s) = cli.inspect_at {
        let Some(ref proj_path) = cli.project else {
            eprintln!("CollieCut --inspect-at error: requires --project <PATH>");
            return ExitCode::FAILURE;
        };
        match run_inspect_at(proj_path, time_s, cli.out.as_deref()) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --inspect-at error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    // Surgical patch CLI (`colliecut --project P --patch '{...}' [--save-out Q] [--gui-mode review|live]`)
    let mut launch_gui_project: Option<PathBuf> = cli.project.clone();
    let mut launch_watch = cli.watch;
    let mut launch_seek = cli.seek;
    let want_gui_handoff = matches!(
        cli.gui_mode.trim().to_ascii_lowercase().as_str(),
        "review" | "live"
    );

    if let Some(ref patch_raw) = cli.patch {
        let Some(ref proj_path) = cli.project else {
            eprintln!("CollieCut --patch error: requires --project <PATH>");
            return ExitCode::FAILURE;
        };
        match run_patch_clip(proj_path, patch_raw, cli.save_out.as_deref()) {
            Ok((report, saved_path, seek_us)) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                if want_gui_handoff {
                    launch_gui_project = Some(saved_path);
                    launch_watch = true;
                    launch_seek = Some(seek_us as f64 / 1_000_000.0);
                } else if cli.render.is_none() && cli.preview_range.is_none() {
                    return ExitCode::SUCCESS;
                } else {
                    launch_gui_project = Some(saved_path);
                }
            }
            Err(err) => {
                eprintln!("CollieCut --patch error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    // Fast localized range preview export (`colliecut --project P --preview-range 135:145 --out preview.mp4`)
    if let Some(ref range_raw) = cli.preview_range {
        let Some(ref proj_path) = launch_gui_project else {
            eprintln!("CollieCut --preview-range error: requires --project <PATH>");
            return ExitCode::FAILURE;
        };
        let out_path = cli
            .render
            .clone()
            .or_else(|| cli.out.clone())
            .unwrap_or_else(|| proj_path.with_extension("preview.mp4"));
        let quality = match parse_quality_flag(&cli.quality) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        match run_preview_range(proj_path, range_raw, &out_path, quality) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --preview-range error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(ref audio_path) = cli.align_lyrics {
        let Some(ref lyrics_path) = cli.lyrics else {
            eprintln!("CollieCut --align-lyrics error: requires --lyrics <LYRICS_TXT>");
            return ExitCode::FAILURE;
        };
        match run_align_lyrics(
            audio_path,
            lyrics_path,
            cli.lang.as_deref(),
            cli.out.as_deref(),
            cli.isolate_vocals,
            cli.separator.as_deref(),
            cli.offset_ms,
        ) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --align-lyrics error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(ref composition) = cli.render_motion {
        let Some(ref props_path) = cli.props else {
            eprintln!("CollieCut --render-motion error: requires --props <PROPS_JSON>");
            return ExitCode::FAILURE;
        };
        let Some(ref out_path) = cli.out else {
            eprintln!("CollieCut --render-motion error: requires --out <OUT.MP4>");
            return ExitCode::FAILURE;
        };
        match run_render_motion(
            composition,
            props_path,
            cli.motion_plugin.as_deref(),
            out_path,
        ) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --render-motion error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(ref query) = cli.search_media {
        match run_search_media(
            query,
            &cli.provider,
            &cli.orientation,
            cli.limit,
            cli.download_dir.as_deref(),
            cli.out.as_deref(),
        ) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut --search-media error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(storyboard_path) = cli.build {
        let reframe = match cli.reframe.as_deref().map(parse_aspect_flag).transpose() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let codec = match parse_codec_flag(&cli.codec) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let quality = match parse_quality_flag(&cli.quality) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let save_out_resolved = cli.save_out.clone().or_else(|| {
            want_gui_handoff.then(|| storyboard_path.with_extension("ccut.json"))
        });
        let opts = BuildStoryboardOptions {
            storyboard_path,
            base_project_path: cli.project.clone(),
            reframe,
            critique_fix: cli.critique_fix,
            render_output: cli.render.clone(),
            smart_render: cli.smart_render,
            cache_dir: cli.cache_dir.clone(),
            codec,
            quality,
            save_project_output: save_out_resolved.clone(),
            cover_output: cli.cover.clone(),
            srt_output: cli.srt.clone(),
            ass_output: cli.ass.clone(),
            fcpxml_output: cli.fcpxml.clone(),
            edl_output: cli.edl.clone(),
            backend: media_engine::DecodeBackend::Auto,
        };
        match run_build_storyboard(&opts) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                );
                if want_gui_handoff && let Some(saved) = save_out_resolved {
                    launch_gui_project = Some(saved);
                    launch_watch = true;
                } else {
                    return ExitCode::SUCCESS;
                }
            }
            Err(err) => {
                eprintln!("CollieCut --build error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    // Phase 8: Headless batch render / programmatic AI-cut CLI (zero GUI required).
    let is_headless = !want_gui_handoff
        && (cli.render.is_some()
            || cli.auto_cut.is_some()
            || cli.studio
            || cli.fcpxml.is_some()
            || cli.edl.is_some());
    if is_headless {
        let reframe = match cli.reframe.as_deref().map(parse_aspect_flag).transpose() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let codec = match parse_codec_flag(&cli.codec) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let quality = match parse_quality_flag(&cli.quality) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("CollieCut CLI error: {e}");
                return ExitCode::FAILURE;
            }
        };
        let opts = HeadlessRenderOptions {
            project_path: launch_gui_project,
            auto_cut_dir: cli.auto_cut,
            prompt: cli.prompt,
            studio: cli.studio,
            reframe,
            critique_fix: cli.critique_fix,
            render_output: cli.render,
            smart_render: cli.smart_render,
            cache_dir: cli.cache_dir,
            codec,
            quality,
            fcpxml_output: cli.fcpxml,
            edl_output: cli.edl,
            save_project_output: cli.save_out,
            backend: media_engine::DecodeBackend::Auto,
        };
        match run_headless_pipeline(&opts) {
            Ok(summary) => {
                if let Some(ref srep) = summary.smart_report {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(srep).unwrap_or_else(|_| "{}".to_string())
                    );
                }
                eprintln!(
                    "CollieCut headless complete: clips={}, duration={:.2}s, critique={:?}, bytes={:?}, fcpxml={}, edl={}",
                    summary.clip_count,
                    summary.duration_secs,
                    summary.critique_score,
                    summary.rendered_bytes,
                    summary.fcpxml_written,
                    summary.edl_written
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("CollieCut headless error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([1024.0, 680.0]);
    if let Some(icon) = theme::load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let initial_project = launch_gui_project;
    let watch_enabled = launch_watch;
    let initial_seek_s = launch_seek;
    let result = eframe::run_native(
        "CollieCut",
        options,
        Box::new(move |cc| {
            let app = CollieCutApp::new(cc, initial_project, watch_enabled, initial_seek_s)
                .map_err(|err| Box::<dyn std::error::Error + Send + Sync>::from(err.to_string()))?;
            Ok(Box::new(app))
        }),
    );

    if let Err(err) = result {
        eprintln!("failed to start CollieCut: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::{
        VoiceoverCommitOutcome, apply_mid_recording_disconnect_ui, finalize_missing_recorder_state,
        format_utc_timestamp,
    };
    use app_egui::i18n::{Lang, TextKey, tr};
    use app_egui::state::{RecordingTimelineOverlay, VoiceoverBarPhase, VoiceoverUiState};
    use audio_engine::InputLevels;

    #[test]
    fn format_utc_timestamp_formats_epoch_and_leap_day() {
        assert_eq!(format_utc_timestamp(0), "19700101_000000");
        assert_eq!(format_utc_timestamp(1_709_210_096), "20240229_123456");
    }

    #[test]
    fn mid_recording_disconnect_ui_handles_commit_short_and_failure_outcomes() {
        // 1. Committed take preserves silent_hint (e.g. salvaged take was all-silent) and reports salvage.
        let mut vo = VoiceoverUiState::default();
        vo.silent_hint = true;
        vo.input_levels = InputLevels {
            rms_db: -12.0,
            peak_db: -6.0,
            peak_linear: 0.5,
        };
        apply_mid_recording_disconnect_ui(
            &mut vo,
            Lang::En,
            VoiceoverCommitOutcome::Committed,
            "USB unplugged",
        );
        assert!(vo.silent_hint, "silent_hint set on committed salvaged take must be preserved");
        assert_eq!(vo.input_levels.peak_linear, 0.0);
        assert!(
            vo.error_message
                .as_deref()
                .is_some_and(|m| m.contains("salvaged recorded audio") && m.contains("USB unplugged")),
            "unexpected committed error banner: {:?}",
            vo.error_message
        );

        // 2. DiscardedShort must NOT claim audio was salvaged and clears silent_hint.
        let mut vo = VoiceoverUiState::default();
        vo.silent_hint = true;
        apply_mid_recording_disconnect_ui(
            &mut vo,
            Lang::En,
            VoiceoverCommitOutcome::DiscardedShort,
            "USB unplugged",
        );
        assert!(!vo.silent_hint);
        let msg = vo.error_message.as_deref().unwrap_or("");
        assert!(
            !msg.contains("salvaged") && msg.contains("too short") && msg.contains("USB unplugged"),
            "unexpected short disconnect banner: {msg}"
        );

        // 3. Failed preserves a specific failure error without clobbering it or claiming salvage.
        let mut vo = VoiceoverUiState::default();
        vo.silent_hint = true;
        vo.error_message = Some("Recording I/O error: disk full".to_string());
        apply_mid_recording_disconnect_ui(
            &mut vo,
            Lang::En,
            VoiceoverCommitOutcome::Failed,
            "USB unplugged",
        );
        assert!(!vo.silent_hint);
        let msg = vo.error_message.as_deref().unwrap_or("");
        assert!(
            !msg.contains("salvaged")
                && msg.contains("disk full")
                && msg.contains("USB unplugged"),
            "unexpected failed disconnect banner: {msg}"
        );

        // 4. Failed with no prior error still emits an accurate disconnect failure message (ZhCn).
        let mut vo = VoiceoverUiState::default();
        apply_mid_recording_disconnect_ui(
            &mut vo,
            Lang::ZhCn,
            VoiceoverCommitOutcome::Failed,
            "device lost",
        );
        let msg = vo.error_message.as_deref().unwrap_or("");
        assert!(
            !msg.contains("已自动保存") && msg.contains("未能保存") && msg.contains("device lost"),
            "unexpected ZhCn failed disconnect banner: {msg}"
        );
    }

    #[test]
    fn finalize_missing_recorder_state_preserves_specific_error_and_falls_back_when_none() {
        let mut vo = VoiceoverUiState::default();
        vo.phase = VoiceoverBarPhase::Countdown { remaining_secs: 1 };
        vo.active_overlay = Some(RecordingTimelineOverlay {
            start_us: 0,
            duration_us: 1_000_000,
            target_track_id: None,
            peaks: vec![0.5],
        });
        vo.error_message = Some("Failed to open input stream: device busy".to_string());

        finalize_missing_recorder_state(&mut vo, Lang::En);
        assert_eq!(vo.phase, VoiceoverBarPhase::Idle);
        assert!(vo.active_overlay.is_none());
        assert_eq!(
            vo.error_message.as_deref(),
            Some("Failed to open input stream: device busy")
        );

        let mut vo_empty = VoiceoverUiState::default();
        vo_empty.phase = VoiceoverBarPhase::Countdown { remaining_secs: 1 };
        finalize_missing_recorder_state(&mut vo_empty, Lang::En);
        assert_eq!(vo_empty.phase, VoiceoverBarPhase::Idle);
        assert_eq!(
            vo_empty.error_message.as_deref(),
            Some(tr(Lang::En, TextKey::VoiceoverNoMic))
        );
    }
}
