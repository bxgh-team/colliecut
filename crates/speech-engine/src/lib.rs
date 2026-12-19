//! Local speech transcription, voice-activity silence detection, transcript disk caching,
//! and talking-head rough-cut planning for CollieCut.

pub mod cache;
pub mod cutter;
pub mod lyrics;
pub mod plugins;
pub mod publish;
pub mod tts;
pub mod vad;
pub mod whisper;

pub use cache::TranscriptCache;
pub use cutter::{
    TalkingHeadCutOptions, TalkingHeadCutReport, is_filler_word, plan_talking_head_cut,
};
pub use lyrics::{
    AlignedLyricLine, align_lyrics_to_transcript, apply_offset_ms, format_aligned_lrc,
    format_aligned_srt, parse_clean_lyric_lines, refine_line_durations_with_vad,
    snap_lines_to_vad_onsets,
};
pub use plugins::{
    ColliePluginManifest, PluginCategory, PluginRuntime, PluginTransport, PluginVoiceSpec,
    PublishPluginReport, SeparatedAudioStems, SyncedPluginBundle, all_plugins,
    builtin_plugin_catalog, default_plugins_dir, detect_local_neural_binary,
    discover_user_plugins, find_user_plugin, install_plugin_manifest, is_edge_neural_available,
    plugin_base_dir, plugin_search_dirs, plugins_by_category, resolve_tool_binary,
    run_audio_separate_plugin,
    run_audio_separate_stems_plugin, run_motion_render_plugin, run_publish_plugin,
    sync_publish_plugin_bundle,
};
pub use publish::{
    PUBLISH_SCHEMA_VERSION, PlatformPublishSpec, PublishCompliance, PublishManifest,
    PublishPlatform, PublishVideoInfo, default_platform_spec, lint_publish_manifest,
    lint_publish_manifest_for_platforms, load_custom_blocklist, merge_publish_manifest,
    render_publish_summary_md,
};
use thiserror::Error;
pub use tts::{
    TtsOutput, TtsProvider, TtsRequest, TtsVoiceInfo, aliyun_dashscope_voices,
    build_timed_transcript_from_pcm, contains_cjk, default_tts_output_path, edge_neural_voices,
    list_local_voices, local_neural_voices, openai_compat_voices, spawn_wav_preview,
    synthesize_tts, voices_for_provider, write_canonical_wav_48k_stereo,
};
pub use vad::{VadConfig, VadReport, analyze_file_vad, analyze_pcm_vad};
pub use whisper::{
    AsrBackendKind, TranscribeOptions, WhisperModelSpec, detect_asr_backend, download_ggml_model,
    load_cached_or_sidecar_transcript, models_dir, parse_whisper_cpp_json, parse_whisperkit_json,
    transcribe_file, transcribe_file_with_options,
};

#[derive(Debug, Error)]
pub enum SpeechError {
    #[error("media file not found: {0}")]
    MissingFile(String),
    #[error("no local ASR backend available (install whisper-cli with a ggml model, whisperkit-cli on macOS, or place a sidecar .srt next to the media)")]
    NoAsrBackend,
    #[error("ASR command failed: {0}")]
    AsrProcess(String),
    #[error("TTS synthesis failed: {0}")]
    Tts(String),
    #[error("failed to parse transcript payload: {0}")]
    Parse(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("audio decode error: {0}")]
    Audio(String),
    #[error("model download error: {0}")]
    Download(String),
}
