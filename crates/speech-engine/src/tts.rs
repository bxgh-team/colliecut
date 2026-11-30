//! Cross-platform Text-to-Speech (TTS / Voiceover) synthesis engine for CollieCut.
//!
//! Supports two engines with zero extra Rust dependencies and strict MIT/LGPL compliance:
//! 1. [`TtsProvider::LocalSystem`] — zero-config, free, offline OS voices:
//!    - macOS: native `/usr/bin/say` (Tingting, Meijia, Sinji, Samantha, Daniel, ...)
//!    - Windows: native .NET `System.Speech.Synthesis.SpeechSynthesizer` (Huihui, Kangkang, Zira, ...)
//!    - Linux: `espeak-ng` / `espeak` / `piper`
//! 2. [`TtsProvider::OpenAiCompat`] — any OpenAI-compatible `POST /v1/audio/speech` endpoint
//!    (OpenAI TTS, CosyVoice, FishAudio, SiliconFlow, local Edge-TTS / Kokoro proxies).
//!
//! All outputs are decoded via FFmpeg LGPL (`audio-engine`) and written as canonical 48 kHz
//! stereo 16-bit PCM `.wav` files with exact headers, plus an automatically word-timed
//! [`Transcript`] aligned to the real speech onset/offset for instant karaoke captions.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use audio_engine::decode_audio_48k_stereo;
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{Transcript, TranscriptWord};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::SpeechError;
use crate::plugins::{
    PluginCategory, PluginTransport, detect_local_neural_binary, find_user_plugin,
    render_template, resolve_tool_binary,
};

const SAMPLE_RATE_48K: u32 = 48_000;
const CHANNELS_STEREO: u16 = 2;

/// Text-to-Speech backend provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsProvider {
    /// Free, zero-config local OS voice engine (macOS `say`, Windows SAPI, Linux `espeak-ng`).
    #[default]
    LocalSystem,
    /// Free Microsoft Edge Neural voices via `edge-tts` / `uvx` (natural broadcast & ad cadence).
    EdgeNeural,
    /// Alibaba Cloud Bailian DashScope CosyVoice (`cosyvoice-v2` / `cosyvoice-v1`).
    AliyunDashScope,
    /// Local open-source offline neural CLI (`kokoro-tts`, `sherpa-onnx-offline-tts`, `piper`).
    LocalNeural,
    /// OpenAI-compatible `POST /v1/audio/speech` cloud or self-hosted AI voice API.
    OpenAiCompat,
    /// User-imported custom JSON plugin manifest (`category: "tts"`).
    CustomPlugin,
}

/// Metadata describing an available TTS voice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsVoiceInfo {
    pub id: String,
    pub label: String,
    pub locale: String,
    pub provider: TtsProvider,
}

/// Parameters for synthesizing a voiceover clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsRequest {
    pub text: String,
    pub provider: TtsProvider,
    /// Voice identifier (`""` or `"auto"` picks Chinese vs English automatically).
    pub voice: String,
    /// Playback/speaking rate multiplier clamped to `[0.5, 2.0]` (default `1.0`).
    pub speed: f32,
    /// Target `.wav` output path (canonical 48 kHz stereo `pcm_s16le`).
    pub output_path: PathBuf,
    /// Base URL for cloud/OpenAI-compatible providers (e.g. `https://api.openai.com/v1`).
    pub cloud_base_url: Option<String>,
    /// Bearer API key for cloud providers (optional for local proxies; falls back to env vars).
    pub cloud_api_key: Option<String>,
    /// Model name for cloud providers (e.g. `tts-1`, `cosyvoice-v2`).
    pub cloud_model: Option<String>,
    /// Plugin manifest `id` when `provider == TtsProvider::CustomPlugin`.
    #[serde(default)]
    pub plugin_id: Option<String>,
    /// Optional natural-language style / emotion prompt (e.g. for Qwen3-TTS, CosyVoice, IndexTTS2).
    #[serde(default)]
    pub instruct: Option<String>,
    /// Optional 3-10s reference voice clip for zero-shot voice cloning plugins.
    #[serde(default)]
    pub reference_audio: Option<PathBuf>,
}

/// Result of a completed TTS synthesis pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsOutput {
    pub path: PathBuf,
    pub duration_us: Micros,
    pub voice_used: String,
    pub provider: TtsProvider,
    pub transcript: Transcript,
}

/// Returns true if `text` contains any CJK Unified Ideographs.
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x3000..=0x303F
        )
    })
}

/// Lists built-in free Microsoft Edge Neural voices (`edge-tts`).
pub fn edge_neural_voices() -> Vec<TtsVoiceInfo> {
    const VOICES: &[(&str, &str, &str)] = &[
        ("auto", "Auto (自动匹配中/英神经语音)", "auto"),
        ("zh-CN-YunjianNeural", "云健 · 磁性广告男声 (zh-CN)", "zh-CN"),
        ("zh-CN-YunxiNeural", "云希 · 阳光叙事男声 (zh-CN)", "zh-CN"),
        ("zh-CN-XiaoxiaoNeural", "晓晓 · 温暖自然女声 (zh-CN)", "zh-CN"),
        ("zh-CN-XiaoyiNeural", "晓伊 · 灵动解说女声 (zh-CN)", "zh-CN"),
        ("zh-CN-YunyangNeural", "云扬 · 专业新闻男声 (zh-CN)", "zh-CN"),
        ("zh-TW-HsiaoChenNeural", "晓臻 · 温柔台湾女声 (zh-TW)", "zh-TW"),
        ("zh-HK-HiuMaanNeural", "晓曼 · 自然粤语女声 (zh-HK)", "zh-HK"),
        ("en-US-AndrewNeural", "Andrew · Warm Ad Narrator (en-US)", "en-US"),
        ("en-US-AriaNeural", "Aria · Expressive Female (en-US)", "en-US"),
        ("en-US-GuyNeural", "Guy · Confident Male (en-US)", "en-US"),
        ("en-GB-SoniaNeural", "Sonia · Crisp British (en-GB)", "en-GB"),
        ("ja-JP-NanamiNeural", "Nanami · Natural Japanese (ja-JP)", "ja-JP"),
    ];
    VOICES
        .iter()
        .map(|(id, label, locale)| TtsVoiceInfo {
            id: (*id).to_string(),
            label: (*label).to_string(),
            locale: (*locale).to_string(),
            provider: TtsProvider::EdgeNeural,
        })
        .collect()
}

/// Lists built-in Alibaba Cloud Bailian DashScope CosyVoice voices.
pub fn aliyun_dashscope_voices() -> Vec<TtsVoiceInfo> {
    const VOICES: &[(&str, &str, &str)] = &[
        ("auto", "Auto (自动推荐龙小淳)", "auto"),
        ("longxiaochun", "龙小淳 · 知性广告女声 (zh-CN)", "zh-CN"),
        ("longxiaoxia", "龙小夏 · 沉稳纪录片女声 (zh-CN)", "zh-CN"),
        ("longcheng", "龙橙 · 活力解说男声 (zh-CN)", "zh-CN"),
        ("longshu", "龙书 · 磁性有声书男声 (zh-CN)", "zh-CN"),
        ("longlaotie", "龙老铁 · 幽默东北男声 (zh-CN)", "zh-CN"),
        ("longwan", "龙婉 · 温柔叙事女声 (zh-CN)", "zh-CN"),
        ("longyue", "龙悦 · 悦耳播音女声 (zh-CN)", "zh-CN"),
        ("longjing", "龙婧 · 干练职场女声 (zh-CN)", "zh-CN"),
    ];
    VOICES
        .iter()
        .map(|(id, label, locale)| TtsVoiceInfo {
            id: (*id).to_string(),
            label: (*label).to_string(),
            locale: (*locale).to_string(),
            provider: TtsProvider::AliyunDashScope,
        })
        .collect()
}

/// Lists curated presets for local open-source offline neural CLI engines (Kokoro / Sherpa / Piper).
pub fn local_neural_voices() -> Vec<TtsVoiceInfo> {
    const VOICES: &[(&str, &str, &str)] = &[
        ("auto", "Auto (默认本机开源音色)", "auto"),
        ("zf_xiaoxiao", "Kokoro · zf_xiaoxiao (zh-CN)", "zh-CN"),
        ("zm_yunjian", "Kokoro · zm_yunjian (zh-CN)", "zh-CN"),
        ("af_heart", "Kokoro · af_heart (en-US)", "en-US"),
        ("am_adam", "Kokoro · am_adam (en-US)", "en-US"),
    ];
    VOICES
        .iter()
        .map(|(id, label, locale)| TtsVoiceInfo {
            id: (*id).to_string(),
            label: (*label).to_string(),
            locale: (*locale).to_string(),
            provider: TtsProvider::LocalNeural,
        })
        .collect()
}

/// Lists voices for a given [`TtsProvider`] (and optional custom `plugin_id`).
pub fn voices_for_provider(provider: TtsProvider, plugin_id: Option<&str>) -> Vec<TtsVoiceInfo> {
    match provider {
        TtsProvider::EdgeNeural => edge_neural_voices(),
        TtsProvider::AliyunDashScope => aliyun_dashscope_voices(),
        TtsProvider::LocalNeural => local_neural_voices(),
        TtsProvider::OpenAiCompat => openai_compat_voices(),
        TtsProvider::LocalSystem => list_local_voices(),
        TtsProvider::CustomPlugin => {
            if let Some(pid) = plugin_id
                && let Some(manifest) = find_user_plugin(pid)
                && !manifest.voices.is_empty()
            {
                return manifest
                    .voices
                    .into_iter()
                    .map(|v| TtsVoiceInfo {
                        id: v.id,
                        label: v.label,
                        locale: v.locale,
                        provider: TtsProvider::CustomPlugin,
                    })
                    .collect();
            }
            vec![TtsVoiceInfo {
                id: "auto".to_string(),
                label: "Auto (插件默认音色)".to_string(),
                locale: "auto".to_string(),
                provider: TtsProvider::CustomPlugin,
            }]
        }
    }
}

/// Lists built-in OpenAI-compatible AI voices.
pub fn openai_compat_voices() -> Vec<TtsVoiceInfo> {
    const VOICES: &[(&str, &str)] = &[
        ("nova", "Nova (Warm / Natural)"),
        ("alloy", "Alloy (Balanced)"),
        ("shimmer", "Shimmer (Clear / Bright)"),
        ("echo", "Echo (Calm Male)"),
        ("fable", "Fable (Storyteller)"),
        ("onyx", "Onyx (Deep Male)"),
        ("coral", "Coral (Expressive)"),
        ("sage", "Sage (Documentary)"),
        ("ash", "Ash (Crisp)"),
        ("verse", "Verse (Dynamic)"),
    ];
    VOICES
        .iter()
        .map(|(id, label)| TtsVoiceInfo {
            id: (*id).to_string(),
            label: (*label).to_string(),
            locale: "multi".to_string(),
            provider: TtsProvider::OpenAiCompat,
        })
        .collect()
}

/// Lists local OS voices available for offline synthesis.
pub fn list_local_voices() -> Vec<TtsVoiceInfo> {
    let mut out = vec![TtsVoiceInfo {
        id: "auto".to_string(),
        label: "Auto (自动匹配中/英)".to_string(),
        locale: "auto".to_string(),
        provider: TtsProvider::LocalSystem,
    }];

    #[cfg(target_os = "macos")]
    {
        if let Ok(cmd) = Command::new("/usr/bin/say").arg("-v").arg("?").output()
            && cmd.status.success()
        {
            let stdout = String::from_utf8_lossy(&cmd.stdout);
            let mut zh_voices = Vec::new();
            let mut en_voices = Vec::new();
            const SKIP_NOVELTY: &[&str] = &[
                "Albert",
                "Bad News",
                "Bahh",
                "Bells",
                "Boing",
                "Bubbles",
                "Cellos",
                "Good News",
                "Jester",
                "Organ",
                "Superstar",
                "Trinoids",
                "Whisper",
                "Wobble",
                "Zarvox",
            ];
            for line in stdout.lines() {
                let Some((head, _comment)) = line.split_once('#') else {
                    continue;
                };
                let trimmed = head.trim_end();
                let Some(idx) = trimmed.rfind(char::is_whitespace) else {
                    continue;
                };
                let name = trimmed[..idx].trim();
                let locale = trimmed[idx..].trim();
                if name.is_empty()
                    || locale.is_empty()
                    || SKIP_NOVELTY.iter().any(|s| name.eq_ignore_ascii_case(s))
                {
                    continue;
                }
                let info = TtsVoiceInfo {
                    id: name.to_string(),
                    label: format!("{name} ({locale})"),
                    locale: locale.to_string(),
                    provider: TtsProvider::LocalSystem,
                };
                if locale.starts_with("zh_") || locale.starts_with("zh-") {
                    zh_voices.push(info);
                } else if matches!(locale, "en_US" | "en_GB" | "en_AU") {
                    en_voices.push(info);
                }
            }
            // Prioritize Tingting / Meijia / Sinji for Chinese and Samantha / Daniel for English.
            zh_voices.sort_by_key(|v| match v.id.as_str() {
                "Tingting" => (0, v.id.clone()),
                "Meijia" => (1, v.id.clone()),
                "Sinji" => (2, v.id.clone()),
                _ => (3, v.id.clone()),
            });
            en_voices.sort_by_key(|v| match v.id.as_str() {
                "Samantha" => (0, v.id.clone()),
                "Daniel" => (1, v.id.clone()),
                "Karen" => (2, v.id.clone()),
                "Moira" => (3, v.id.clone()),
                _ => (4, v.id.clone()),
            });
            out.extend(zh_voices);
            out.extend(en_voices.into_iter().take(10));
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let ps_script = "Add-Type -AssemblyName System.Speech; \
            $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
            $s.GetInstalledVoices() | Where-Object { $_.Enabled } | ForEach-Object { \
                Write-Output ($_.VoiceInfo.Name + '|' + $_.VoiceInfo.Culture.Name) \
            }";
        let mut found = Vec::new();
        if let Ok(cmd) = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            && cmd.status.success()
        {
            for line in String::from_utf8_lossy(&cmd.stdout).lines() {
                let Some((name, locale)) = line.trim().split_once('|') else {
                    continue;
                };
                if !name.is_empty() {
                    found.push(TtsVoiceInfo {
                        id: name.to_string(),
                        label: format!("{name} ({locale})"),
                        locale: locale.to_string(),
                        provider: TtsProvider::LocalSystem,
                    });
                }
            }
        }
        if found.is_empty() {
            for (name, locale) in [
                ("Microsoft Huihui Desktop", "zh-CN"),
                ("Microsoft Kangkang", "zh-CN"),
                ("Microsoft Zira Desktop", "en-US"),
                ("Microsoft David Desktop", "en-US"),
            ] {
                found.push(TtsVoiceInfo {
                    id: name.to_string(),
                    label: format!("{name} ({locale})"),
                    locale: locale.to_string(),
                    provider: TtsProvider::LocalSystem,
                });
            }
        }
        out.extend(found);
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        for (id, label, locale) in [
            ("zh", "Chinese (zh)", "zh"),
            ("en-us", "English US (en-us)", "en-us"),
            ("en-gb", "English UK (en-gb)", "en-gb"),
        ] {
            out.push(TtsVoiceInfo {
                id: id.to_string(),
                label: label.to_string(),
                locale: locale.to_string(),
                provider: TtsProvider::LocalSystem,
            });
        }
    }

    out
}

/// Returns a persistent, collision-free `.wav` path under the user's CollieCut data directory.
pub fn default_tts_output_path(text: &str) -> PathBuf {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let slug: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(18)
        .collect();
    let suffix = if slug.is_empty() {
        "voiceover".to_string()
    } else {
        slug.to_lowercase()
    };
    default_tts_dir().join(format!("tts_{ts_ms}_{suffix}.wav"))
}

fn default_tts_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("CollieCut")
            .join("tts");
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))
    {
        return PathBuf::from(appdata).join("CollieCut").join("tts");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("colliecut").join("tts");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("colliecut")
            .join("tts");
    }
    std::env::temp_dir().join("colliecut-tts")
}

/// Synthesizes `req.text` into a canonical 48 kHz stereo PCM `.wav` at `req.output_path`,
/// returning exact duration and a speech-aligned word-level [`Transcript`].
pub fn synthesize_tts(req: &TtsRequest) -> Result<TtsOutput, SpeechError> {
    let text = req.text.trim();
    if text.is_empty() {
        return Err(SpeechError::Tts("voiceover text cannot be empty".into()));
    }
    let speed = if req.speed.is_finite() {
        req.speed.clamp(0.5, 2.0)
    } else {
        1.0
    };

    if let Some(parent) = req.output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let raw_tmp = unique_temp_path(&req.output_path, req.provider);
    let voice_used = match req.provider {
        TtsProvider::LocalSystem => synthesize_local_system(text, &req.voice, speed, &raw_tmp)?,
        TtsProvider::EdgeNeural => synthesize_edge_neural(text, &req.voice, speed, &raw_tmp)?,
        TtsProvider::AliyunDashScope => synthesize_aliyun_dashscope(req, text, speed, &raw_tmp)?,
        TtsProvider::LocalNeural => synthesize_local_neural(text, &req.voice, speed, &raw_tmp)?,
        TtsProvider::OpenAiCompat => synthesize_openai_compat(req, text, speed, &raw_tmp)?,
        TtsProvider::CustomPlugin => synthesize_custom_plugin(req, text, speed, &raw_tmp)?,
    };

    // Decode via FFmpeg LGPL and re-emit a clean, canonical 44-byte RIFF 48 kHz stereo PCM WAV
    // so `probe_media`, timeline playback, and waveform rendering always see exact duration.
    let pcm_result = decode_audio_48k_stereo(&raw_tmp);
    let _ = fs::remove_file(&raw_tmp);
    let pcm = pcm_result.map_err(|e| SpeechError::Tts(format!("failed to decode TTS audio: {e}")))?;

    if pcm.is_empty() {
        return Err(SpeechError::Tts(
            "synthesized TTS audio contained zero samples".into(),
        ));
    }

    let frames = (pcm.len() / 2) as i64;
    let duration_us = (frames * MICROS_PER_SEC) / SAMPLE_RATE_48K as i64;
    write_canonical_wav_48k_stereo(&req.output_path, &pcm)?;

    let transcript = build_timed_transcript_from_pcm(text, &pcm, duration_us);

    Ok(TtsOutput {
        path: req.output_path.clone(),
        duration_us,
        voice_used,
        provider: req.provider,
        transcript,
    })
}

fn unique_temp_path(target: &Path, provider: TtsProvider) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("tts");
    let ext = match provider {
        TtsProvider::EdgeNeural => "mp3",
        TtsProvider::LocalSystem if cfg!(target_os = "macos") => "aiff",
        _ => "wav",
    };
    target.with_file_name(format!(".{stem}_{ts}.raw.{ext}"))
}

fn synthesize_local_system(
    text: &str,
    requested_voice: &str,
    speed: f32,
    raw_out: &Path,
) -> Result<String, SpeechError> {
    let is_cjk = contains_cjk(text);
    let req_clean = requested_voice.trim();
    let is_auto = req_clean.is_empty() || req_clean.eq_ignore_ascii_case("auto");

    #[cfg(target_os = "macos")]
    {
        let voice = if is_auto {
            pick_auto_local_voice(is_cjk)
        } else {
            req_clean.to_string()
        };
        let wpm = (185.0 * speed).round().clamp(90.0, 380.0) as u32;
        let mut cmd = Command::new("/usr/bin/say");
        if !voice.is_empty() && !voice.eq_ignore_ascii_case("auto") {
            cmd.arg("-v").arg(&voice);
        }
        cmd.arg("-r")
            .arg(wpm.to_string())
            .arg("-o")
            .arg(raw_out)
            .arg(text);
        let output = cmd
            .output()
            .map_err(|e| SpeechError::Tts(format!("failed to invoke macOS say: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(SpeechError::Tts(format!(
                "macOS say exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }
        Ok(if voice.is_empty() {
            "System Default".to_string()
        } else {
            voice
        })
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let rate = ((speed - 1.0) * 6.0).round().clamp(-10.0, 10.0) as i32;
        let ps_script = r#"
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
$voiceName = $env:COLLIECUT_TTS_VOICE
$wantZh = $env:COLLIECUT_TTS_ZH -eq '1'
if ($voiceName -and $voiceName -ne 'auto') {
    try { $synth.SelectVoice($voiceName) } catch {}
} else {
    $voices = $synth.GetInstalledVoices() | Where-Object { $_.Enabled }
    $picked = $null
    if ($wantZh) {
        $picked = $voices | Where-Object { $_.VoiceInfo.Culture.Name -like 'zh*' } | Select-Object -First 1
    } else {
        $picked = $voices | Where-Object { $_.VoiceInfo.Culture.Name -like 'en*' } | Select-Object -First 1
    }
    if ($picked) { $synth.SelectVoice($picked.VoiceInfo.Name) }
}
$synth.Rate = [int]$env:COLLIECUT_TTS_RATE
$synth.SetOutputToWaveFile($env:COLLIECUT_TTS_OUT)
$synth.Speak($env:COLLIECUT_TTS_TEXT)
$synth.SetOutputToNull()
Write-Output $synth.Voice.Name
"#;
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
            .env("COLLIECUT_TTS_TEXT", text)
            .env("COLLIECUT_TTS_VOICE", if is_auto { "auto" } else { req_clean })
            .env("COLLIECUT_TTS_ZH", if is_cjk { "1" } else { "0" })
            .env("COLLIECUT_TTS_RATE", rate.to_string())
            .env("COLLIECUT_TTS_OUT", raw_out)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| SpeechError::Tts(format!("failed to invoke Windows SAPI TTS: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(SpeechError::Tts(format!(
                "Windows SAPI TTS exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }
        let used = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if used.is_empty() {
            "Windows SAPI".to_string()
        } else {
            used
        })
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let voice = if is_auto {
            if is_cjk { "zh" } else { "en-us" }.to_string()
        } else {
            req_clean.to_string()
        };
        let wpm = (165.0 * speed).round().clamp(80.0, 350.0) as u32;
        let bin = ["espeak-ng", "espeak"]
            .into_iter()
            .find(|name| Command::new(name).arg("--version").output().is_ok())
            .ok_or_else(|| {
                SpeechError::Tts(
                    "no local Linux TTS binary found (install espeak-ng or switch to OpenAI-Compatible cloud TTS)".into(),
                )
            })?;
        let output = Command::new(bin)
            .arg("-v")
            .arg(&voice)
            .arg("-s")
            .arg(wpm.to_string())
            .arg("-w")
            .arg(raw_out)
            .arg(text)
            .output()
            .map_err(|e| SpeechError::Tts(format!("failed to invoke {bin}: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(SpeechError::Tts(format!(
                "{bin} exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }
        Ok(voice)
    }
}

#[cfg(target_os = "macos")]
fn pick_auto_local_voice(is_cjk: bool) -> String {
    let voices = list_local_voices();
    if is_cjk {
        if let Some(v) = voices
            .iter()
            .find(|v| v.locale.starts_with("zh_") || v.locale.starts_with("zh-"))
        {
            return v.id.clone();
        }
        "Tingting".to_string()
    } else {
        if let Some(v) = voices
            .iter()
            .find(|v| v.locale == "en_US" || v.locale.starts_with("en_"))
        {
            return v.id.clone();
        }
        "Samantha".to_string()
    }
}

fn format_edge_rate_pct(speed: f32) -> String {
    let pct = ((speed - 1.0) * 100.0).round().clamp(-50.0, 100.0) as i32;
    if pct >= 0 {
        format!("+{pct}%")
    } else {
        format!("{pct}%")
    }
}

fn synthesize_edge_neural(
    text: &str,
    requested_voice: &str,
    speed: f32,
    raw_out: &Path,
) -> Result<String, SpeechError> {
    let is_cjk = contains_cjk(text);
    let req_clean = requested_voice.trim();
    let voice = if req_clean.is_empty() || req_clean.eq_ignore_ascii_case("auto") {
        if is_cjk {
            "zh-CN-YunjianNeural"
        } else {
            "en-US-AndrewNeural"
        }
    } else {
        req_clean
    };
    let rate_arg = format!("--rate={}", format_edge_rate_pct(speed));

    let mut cmd = if let Some(edge_bin) = resolve_tool_binary(&["edge-tts"]) {
        Command::new(edge_bin)
    } else if let Some(uvx_bin) = resolve_tool_binary(&["uvx"]) {
        let mut c = Command::new(uvx_bin);
        c.args(["--from", "edge-tts", "edge-tts"]);
        c
    } else {
        return Err(SpeechError::Tts(
            "Edge Neural TTS requires `edge-tts` or `uvx` (install via `pip install edge-tts` or `brew install uv`, or switch provider to Aliyun / Local System)".into(),
        ));
    };

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd
        .arg("--voice")
        .arg(voice)
        .arg(&rate_arg)
        .arg("--text")
        .arg(text)
        .arg("--write-media")
        .arg(raw_out)
        .output()
        .map_err(|e| SpeechError::Tts(format!("failed to invoke edge-tts: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        return Err(SpeechError::Tts(format!(
            "edge-tts exited with {}: {}",
            output.status,
            detail.chars().take(280).collect::<String>()
        )));
    }
    Ok(voice.to_string())
}

fn synthesize_aliyun_dashscope(
    req: &TtsRequest,
    text: &str,
    speed: f32,
    raw_out: &Path,
) -> Result<String, SpeechError> {
    let api_key = req
        .cloud_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("DASHSCOPE_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            SpeechError::Tts(
                "Aliyun DashScope requires an API key (enter it in the dialog or set DASHSCOPE_API_KEY)".into(),
            )
        })?;

    let base_url = req
        .cloud_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://dashscope.aliyuncs.com/compatible-mode/v1")
        .trim_end_matches('/');
    let endpoint = if base_url.ends_with("/audio/speech") {
        base_url.to_string()
    } else {
        format!("{base_url}/audio/speech")
    };
    let model = req
        .cloud_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("cosyvoice-v2");
    let voice = {
        let v = req.voice.trim();
        if v.is_empty() || v.eq_ignore_ascii_case("auto") {
            "longxiaochun"
        } else {
            v
        }
    };

    let mut body = json!({
        "model": model,
        "input": text,
        "voice": voice,
        "response_format": "wav",
        "speed": speed,
    });
    if let Some(inst) = req
        .instruct
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("instructions".to_string(), json!(inst));
    }

    let resp = ureq::post(&endpoint)
        .timeout(std::time::Duration::from_secs(60))
        .set("Content-Type", "application/json")
        .set("Authorization", &format!("Bearer {api_key}"))
        .send_json(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => {
                let detail = r.into_string().unwrap_or_default();
                SpeechError::Tts(format!(
                    "Aliyun DashScope HTTP {code} from {endpoint}: {}",
                    detail.chars().take(240).collect::<String>()
                ))
            }
            other => SpeechError::Tts(format!(
                "Aliyun DashScope request failed ({endpoint}): {other}"
            )),
        })?;

    let mut bytes = Vec::new();
    resp.into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Err(SpeechError::Tts(
            "Aliyun DashScope returned an empty audio body".into(),
        ));
    }
    fs::write(raw_out, &bytes)?;
    Ok(format!("{model}/{voice}"))
}

fn synthesize_local_neural(
    text: &str,
    requested_voice: &str,
    speed: f32,
    raw_out: &Path,
) -> Result<String, SpeechError> {
    let Some((kind, bin)) = detect_local_neural_binary() else {
        return Err(SpeechError::Tts(
            "No local open-source neural TTS binary found (`kokoro-tts`, `sherpa-onnx-offline-tts`, or `piper`). Install one, import a JSON plugin, or use Edge Neural / Aliyun / Local System.".into(),
        ));
    };

    let is_cjk = contains_cjk(text);
    let req_clean = requested_voice.trim();
    let voice = if req_clean.is_empty() || req_clean.eq_ignore_ascii_case("auto") {
        if is_cjk { "zf_xiaoxiao" } else { "af_heart" }
    } else {
        req_clean
    };

    let mut cmd = Command::new(&bin);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = match kind {
        "kokoro-tts" => {
            let txt_tmp = raw_out.with_extension("txt");
            fs::write(&txt_tmp, text)?;
            let res = cmd
                .arg(&txt_tmp)
                .arg(raw_out)
                .arg("--voice")
                .arg(voice)
                .arg("--speed")
                .arg(format!("{speed:.2}"))
                .arg("--lang")
                .arg(if is_cjk { "cmn" } else { "en-us" })
                .output();
            let _ = fs::remove_file(&txt_tmp);
            res.map_err(|e| SpeechError::Tts(format!("failed to invoke kokoro-tts: {e}")))?
        }
        "piper" => {
            let mut child = cmd
                .arg("--output_file")
                .arg(raw_out)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| SpeechError::Tts(format!("failed to invoke piper: {e}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
                let _ = stdin.write_all(b"\n");
            }
            child
                .wait_with_output()
                .map_err(|e| SpeechError::Tts(format!("failed waiting on piper: {e}")))?
        }
        _ => {
            // sherpa-onnx-offline-tts
            cmd.arg(format!("--output-filename={}", raw_out.display()))
                .arg(text)
                .output()
                .map_err(|e| SpeechError::Tts(format!("failed to invoke {kind}: {e}")))?
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SpeechError::Tts(format!(
            "{kind} exited with {}: {}",
            output.status,
            stderr.trim().chars().take(240).collect::<String>()
        )));
    }
    Ok(format!("{kind}/{voice}"))
}

fn synthesize_custom_plugin(
    req: &TtsRequest,
    text: &str,
    speed: f32,
    raw_out: &Path,
) -> Result<String, SpeechError> {
    let plugin_id = req
        .plugin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SpeechError::Tts("custom_plugin provider requires `plugin_id`".into())
        })?;
    let manifest = find_user_plugin(plugin_id).ok_or_else(|| {
        SpeechError::Tts(format!(
            "custom TTS plugin '{plugin_id}' not found in plugins directory"
        ))
    })?;
    if manifest.category != PluginCategory::Tts {
        return Err(SpeechError::Tts(format!(
            "plugin '{plugin_id}' is not a TTS plugin"
        )));
    }
    let Some(transport) = manifest.transport.as_ref() else {
        return Err(SpeechError::Tts(format!(
            "plugin '{plugin_id}' has no transport configured"
        )));
    };

    let voice = {
        let v = req.voice.trim();
        if v.is_empty() || v.eq_ignore_ascii_case("auto") {
            manifest
                .voices
                .first()
                .map(|v| v.id.as_str())
                .unwrap_or("default")
        } else {
            v
        }
    };
    let api_key = req
        .cloud_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            manifest
                .api_key_env
                .as_deref()
                .and_then(|k| std::env::var(k).ok())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_default();

    let is_cjk = contains_cjk(text);
    let instruct = req
        .instruct
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| manifest.default_instruct.clone())
        .unwrap_or_default();
    let ref_audio = req
        .reference_audio
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let plugin_dir = manifest
        .source_path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let text_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    let instruct_json = serde_json::to_string(&instruct).unwrap_or_else(|_| "\"\"".to_string());

    let mut vars = BTreeMap::new();
    vars.insert("text", text.to_string());
    vars.insert("text_json", text_json);
    vars.insert("voice", voice.to_string());
    vars.insert("speed", format!("{speed:.2}"));
    vars.insert("rate_pct", format_edge_rate_pct(speed));
    vars.insert("out", raw_out.display().to_string());
    vars.insert("api_key", api_key);
    vars.insert("instruct", instruct);
    vars.insert("instruct_json", instruct_json);
    vars.insert("ref_audio", ref_audio);
    vars.insert("lang", if is_cjk { "Chinese" } else { "English" }.to_string());
    vars.insert("lang_code", if is_cjk { "z" } else { "a" }.to_string());
    vars.insert("plugin_dir", plugin_dir);
    vars.insert(
        "model",
        req.cloud_model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| manifest.default_model.clone())
            .unwrap_or_default(),
    );

    match transport {
        PluginTransport::Cli { command, args, env } => {
            let bin_str = render_template(command, &vars);
            let resolved = resolve_tool_binary(&[bin_str.as_str()])
                .unwrap_or_else(|| PathBuf::from(&bin_str));
            let mut cmd = Command::new(resolved);
            for arg in args {
                cmd.arg(render_template(arg, &vars));
            }
            for (k, v) in env {
                cmd.env(k, render_template(v, &vars));
            }
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x08000000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let output = cmd.output().map_err(|e| {
                SpeechError::Tts(format!("failed to run plugin '{}' CLI: {e}", manifest.id))
            })?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(SpeechError::Tts(format!(
                    "plugin '{}' exited with {}: {}",
                    manifest.id,
                    output.status,
                    stderr.trim().chars().take(240).collect::<String>()
                )));
            }
            Ok(format!("{}/{voice}", manifest.id))
        }
        PluginTransport::Http {
            url,
            method,
            headers,
            body_template,
            ..
        } => {
            let resolved_url = render_template(url, &vars);
            let http_method = method.trim().to_ascii_uppercase();
            let mut request = if http_method == "GET" {
                ureq::get(&resolved_url)
            } else {
                ureq::post(&resolved_url)
            }
            .timeout(std::time::Duration::from_secs(60));
            for (k, v) in headers {
                request = request.set(k, &render_template(v, &vars));
            }
            let resp = if http_method == "GET" {
                request.call()
            } else {
                let body = if body_template.trim().is_empty() {
                    json!({
                        "input": text,
                        "text": text,
                        "voice": voice,
                        "speed": speed,
                        "model": vars.get("model").cloned().unwrap_or_default(),
                    })
                    .to_string()
                } else {
                    render_template(body_template, &vars)
                };
                request.set("Content-Type", "application/json").send_string(&body)
            }
            .map_err(|e| {
                SpeechError::Tts(format!("plugin '{}' HTTP failed: {e}", manifest.id))
            })?;

            let mut bytes = Vec::new();
            resp.into_reader()
                .take(64 * 1024 * 1024)
                .read_to_end(&mut bytes)?;
            if bytes.is_empty() {
                return Err(SpeechError::Tts(format!(
                    "plugin '{}' returned empty audio body",
                    manifest.id
                )));
            }
            fs::write(raw_out, &bytes)?;
            Ok(format!("{}/{voice}", manifest.id))
        }
    }
}

fn synthesize_openai_compat(
    req: &TtsRequest,
    text: &str,
    speed: f32,
    raw_out: &Path,
) -> Result<String, SpeechError> {
    let base_url = req
        .cloud_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://api.openai.com/v1")
        .trim_end_matches('/');
    let endpoint = if base_url.ends_with("/audio/speech") {
        base_url.to_string()
    } else {
        format!("{base_url}/audio/speech")
    };
    let model = req
        .cloud_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tts-1");
    let voice = {
        let v = req.voice.trim();
        if v.is_empty() || v.eq_ignore_ascii_case("auto") {
            "nova"
        } else {
            v
        }
    };

    let mut body = json!({
        "model": model,
        "input": text,
        "voice": voice,
        "response_format": "wav",
        "speed": speed,
    });
    if let Some(inst) = req
        .instruct
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("instructions".to_string(), json!(inst));
    }

    let mut http = ureq::post(&endpoint)
        .timeout(std::time::Duration::from_secs(60))
        .set("Content-Type", "application/json");
    if let Some(key) = req
        .cloud_api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("OPENAI_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
    {
        http = http.set("Authorization", &format!("Bearer {key}"));
    }

    let resp = http.send_json(body).map_err(|e| match e {
        ureq::Error::Status(code, r) => {
            let detail = r.into_string().unwrap_or_default();
            SpeechError::Tts(format!(
                "TTS API HTTP {code} from {endpoint}: {}",
                detail.chars().take(240).collect::<String>()
            ))
        }
        other => SpeechError::Tts(format!("TTS API request failed ({endpoint}): {other}")),
    })?;

    let mut bytes = Vec::new();
    resp.into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Err(SpeechError::Tts("TTS API returned an empty body".into()));
    }
    fs::write(raw_out, &bytes)?;
    Ok(format!("{model}/{voice}"))
}

/// Spawns a lightweight non-blocking OS audio preview process for `wav_path`.
/// Caller may kill the returned [`Child`] handle to stop playback immediately.
pub fn spawn_wav_preview(wav_path: &Path) -> Result<Child, SpeechError> {
    if !wav_path.is_file() {
        return Err(SpeechError::MissingFile(wav_path.display().to_string()));
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/afplay")
            .arg(wav_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| SpeechError::Tts(format!("failed to start afplay preview: {e}")))
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(New-Object Media.SoundPlayer $env:COLLIECUT_PREVIEW_WAV).PlaySync()",
            ])
            .env("COLLIECUT_PREVIEW_WAV", wav_path)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| SpeechError::Tts(format!("failed to start Windows preview: {e}")))
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let bin = ["paplay", "aplay"]
            .into_iter()
            .find(|name| Command::new(name).arg("--help").output().is_ok())
            .ok_or_else(|| SpeechError::Tts("no audio preview tool (paplay/aplay) found".into()))?;
        Command::new(bin)
            .arg(wav_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| SpeechError::Tts(format!("failed to start {bin} preview: {e}")))
    }
}

/// Writes an interleaved 48 kHz stereo `f32` PCM buffer as a canonical 44-byte RIFF PCM16 WAV.
pub fn write_canonical_wav_48k_stereo(path: &Path, pcm_48k_stereo: &[f32]) -> Result<(), SpeechError> {
    let sample_count = pcm_48k_stereo.len();
    let data_bytes = (sample_count * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = SAMPLE_RATE_48K * u32::from(CHANNELS_STEREO) * 2;
    let block_align = CHANNELS_STEREO * 2;

    let tmp = path.with_extension("wav.part");
    let mut f = fs::File::create(&tmp)?;
    f.write_all(b"RIFF")?;
    f.write_all(&riff_size.to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&CHANNELS_STEREO.to_le_bytes())?;
    f.write_all(&SAMPLE_RATE_48K.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;

    let mut out = Vec::with_capacity(sample_count * 2);
    for &s in pcm_48k_stereo {
        let clamped = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&clamped.to_le_bytes());
    }
    f.write_all(&out)?;
    f.flush()?;
    drop(f);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Builds a word-level [`Transcript`] aligned to the real voiced span of `pcm_48k_stereo`.
pub fn build_timed_transcript_from_pcm(
    text: &str,
    pcm_48k_stereo: &[f32],
    duration_us: Micros,
) -> Transcript {
    let language = if contains_cjk(text) { "zh" } else { "en" }.to_string();
    let tokens = tokenize_for_karaoke(text);
    if tokens.is_empty() || duration_us <= 0 {
        return Transcript {
            language,
            words: Vec::new(),
        };
    }

    let (speech_start_us, speech_end_us) = detect_voiced_bounds_us(pcm_48k_stereo, duration_us);
    let span_us = (speech_end_us - speech_start_us).max(100_000);

    let total_weight: f64 = tokens.iter().map(|(_, w)| *w).sum::<f64>().max(1.0);
    let mut cursor = speech_start_us;
    let mut acc_weight = 0.0f64;
    let mut words = Vec::with_capacity(tokens.len());

    for (idx, (tok, weight)) in tokens.iter().enumerate() {
        acc_weight += *weight;
        let next_us = if idx + 1 == tokens.len() {
            speech_end_us
        } else {
            speech_start_us + ((acc_weight / total_weight) * span_us as f64).round() as Micros
        };
        let end_us = next_us.max(cursor + 20_000).min(duration_us);
        words.push(TranscriptWord {
            start_us: cursor,
            end_us,
            text: tok.clone(),
        });
        cursor = end_us;
    }

    Transcript { language, words }
}

fn detect_voiced_bounds_us(pcm_48k_stereo: &[f32], duration_us: Micros) -> (Micros, Micros) {
    let frames = pcm_48k_stereo.len() / 2;
    if frames < 960 {
        return (0, duration_us.max(1));
    }
    let win_frames = 480usize; // 10ms at 48kHz
    let threshold = 0.008f32;
    let mut first_voiced: Option<usize> = None;
    let mut last_voiced: Option<usize> = None;

    for (w_idx, chunk) in pcm_48k_stereo.chunks(win_frames * 2).enumerate() {
        let mut sum_sq = 0.0f32;
        for &s in chunk {
            sum_sq += s * s;
        }
        let rms = (sum_sq / chunk.len().max(1) as f32).sqrt();
        if rms >= threshold {
            if first_voiced.is_none() {
                first_voiced = Some(w_idx);
            }
            last_voiced = Some(w_idx);
        }
    }

    match (first_voiced, last_voiced) {
        (Some(s), Some(e)) if e >= s => {
            let start_us = ((s * win_frames) as i64 * MICROS_PER_SEC) / SAMPLE_RATE_48K as i64;
            let end_us = (((e + 1) * win_frames) as i64 * MICROS_PER_SEC) / SAMPLE_RATE_48K as i64;
            let clamped_start = start_us.clamp(0, duration_us.saturating_sub(50_000));
            let clamped_end = end_us.clamp(clamped_start + 50_000, duration_us);
            (clamped_start, clamped_end)
        }
        _ => (0, duration_us.max(1)),
    }
}

/// Tokenizes mixed Chinese/English text into karaoke-friendly chunks with relative timing weights.
fn tokenize_for_karaoke(text: &str) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = Vec::new();
    let mut chars = text.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if is_cjk_char(c) {
            // Group up to 2 contiguous CJK characters per karaoke word for smooth pacing.
            let mut chunk = String::new();
            chunk.push(chars.next().unwrap());
            if let Some(&next) = chars.peek()
                && is_cjk_char(next)
            {
                chunk.push(chars.next().unwrap());
            }
            let mut weight = chunk.chars().count() as f64 * 1.4;
            if let Some(&p) = chars.peek()
                && is_pause_punct(p)
            {
                chunk.push(chars.next().unwrap());
                weight += pause_weight(p);
            }
            out.push((chunk, weight));
        } else if is_pause_punct(c) {
            let p = chars.next().unwrap();
            if let Some(last) = out.last_mut() {
                last.0.push(p);
                last.1 += pause_weight(p);
            }
        } else {
            let mut word = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_whitespace() || is_cjk_char(next) {
                    break;
                }
                word.push(chars.next().unwrap());
            }
            let mut weight = (word.chars().count().max(2) as f64) * 0.55;
            if let Some(last_ch) = word.chars().last()
                && is_pause_punct(last_ch)
            {
                weight += pause_weight(last_ch);
            }
            if !word.is_empty() {
                out.push((word, weight));
            }
        }
    }

    out
}

fn is_cjk_char(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF)
}

fn is_pause_punct(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | '!' | '?' | ';' | ':' | '，' | '。' | '！' | '？' | '；' | '：' | '、'
    )
}

fn pause_weight(c: char) -> f64 {
    match c {
        '.' | '!' | '?' | '。' | '！' | '？' => 2.2,
        ',' | ';' | ':' | '，' | '；' | '：' | '、' => 1.1,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_and_build_transcript_handles_mixed_zh_en() {
        let pcm = vec![0.25f32; 48_000 * 2 * 2]; // 2.0s stereo voiced signal
        let tr = build_timed_transcript_from_pcm(
            "欢迎使用 CollieCut，轻松搞定配音！",
            &pcm,
            2 * MICROS_PER_SEC,
        );
        assert_eq!(tr.language, "zh");
        assert!(tr.words.len() >= 5, "expected >= 5 tokens, got {:?}", tr.words);
        assert_eq!(tr.words.first().unwrap().start_us, 0);
        assert_eq!(tr.words.last().unwrap().end_us, 2 * MICROS_PER_SEC);
        for w in &tr.words {
            assert!(w.end_us > w.start_us);
        }
    }

    #[test]
    fn canonical_wav_roundtrips_through_decoder() {
        let dir = std::env::temp_dir().join("colliecut_tts_wav_unit");
        let _ = fs::create_dir_all(&dir);
        let wav = dir.join("canonical.wav");
        let pcm = vec![0.1f32; 48_000 * 2]; // 1.0s stereo
        write_canonical_wav_48k_stereo(&wav, &pcm).expect("write wav");
        let decoded = decode_audio_48k_stereo(&wav).expect("decode wav");
        let _ = fs::remove_dir_all(&dir);
        assert!((decoded.len() as i64 - pcm.len() as i64).abs() <= 4);
    }
}
