use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app_egui::i18n::{Lang, TextKey, tr};
use app_egui::state::{
    EditorState, MIN_RECORDING_DURATION_US, RecordingTimelineOverlay, VoiceoverBarPhase,
    VoiceoverUiState, compute_recording_playhead_us, resolve_recording_output_path,
};
use audio_engine::{
    AudioRecorder, InputChannelMode, InputLevels, RecorderError, list_input_devices,
};
use eframe::egui;
use project_model::time::Micros;
use tracing::warn;

use crate::CollieCutApp;

const VOICEOVER_COUNTDOWN_SECS: u64 = 3;
const VOICEOVER_SILENT_MONITOR_SECS: u64 = 2;

pub(super) enum VoiceoverPhase {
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
pub(super) enum VoiceoverCommitOutcome {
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

impl CollieCutApp {
    pub(super) fn is_voiceover_active(&self) -> bool {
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

    pub(super) fn close_voiceover_bar(&mut self) {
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

    pub(super) fn toggle_voiceover_bar(&mut self) {
        if self.state.voiceover.open {
            if !self.is_voiceover_active() {
                self.close_voiceover_bar();
            }
        } else {
            self.open_voiceover_bar();
        }
    }

    pub(super) fn refresh_voiceover_devices(&mut self) {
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

    pub(super) fn select_voiceover_device(&mut self, device_id: String) {
        if self.is_voiceover_active() {
            return;
        }
        self.state.voiceover.selected_device_id = Some(device_id);
        self.reopen_voiceover_recorder();
    }

    pub(super) fn set_voiceover_channel_mode(&mut self, mode: InputChannelMode) {
        if self.is_voiceover_active() {
            return;
        }
        self.state.voiceover.channel_mode = mode;
        self.reopen_voiceover_recorder();
    }

    pub(super) fn start_voiceover_recording(&mut self) {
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
        self.state.editing_marker_name.clear();
        self.state.review_editing_pin_id = None;
        self.state.review_editing_buf.clear();
        self.state.clear_track_rename_state();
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
        self.state.editing_marker_name.clear();
        self.state.review_editing_pin_id = None;
        self.state.review_editing_buf.clear();
        self.state.clear_track_rename_state();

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

    pub(super) fn poll_voiceover_session(&mut self, ctx: &egui::Context) {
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

    pub(super) fn stop_and_commit_voiceover(&mut self) -> VoiceoverCommitOutcome {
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

    pub(super) fn discard_voiceover(&mut self) {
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
        let mut vo = VoiceoverUiState {
            silent_hint: true,
            input_levels: InputLevels {
                rms_db: -12.0,
                peak_db: -6.0,
                peak_linear: 0.5,
            },
            ..Default::default()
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
        let mut vo = VoiceoverUiState {
            silent_hint: true,
            ..Default::default()
        };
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
        let mut vo = VoiceoverUiState {
            silent_hint: true,
            error_message: Some("Recording I/O error: disk full".to_string()),
            ..Default::default()
        };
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
        let mut vo = VoiceoverUiState {
            phase: VoiceoverBarPhase::Countdown { remaining_secs: 1 },
            active_overlay: Some(RecordingTimelineOverlay {
                start_us: 0,
                duration_us: 1_000_000,
                target_track_id: None,
                peaks: vec![0.5],
            }),
            error_message: Some("Failed to open input stream: device busy".to_string()),
            ..Default::default()
        };

        finalize_missing_recorder_state(&mut vo, Lang::En);
        assert_eq!(vo.phase, VoiceoverBarPhase::Idle);
        assert!(vo.active_overlay.is_none());
        assert_eq!(
            vo.error_message.as_deref(),
            Some("Failed to open input stream: device busy")
        );

        let mut vo_empty = VoiceoverUiState {
            phase: VoiceoverBarPhase::Countdown { remaining_secs: 1 },
            ..Default::default()
        };
        finalize_missing_recorder_state(&mut vo_empty, Lang::En);
        assert_eq!(vo_empty.phase, VoiceoverBarPhase::Idle);
        assert_eq!(
            vo_empty.error_message.as_deref(),
            Some(tr(Lang::En, TextKey::VoiceoverNoMic))
        );
    }
}
