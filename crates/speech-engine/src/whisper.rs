//! Cross-platform local ASR orchestration (`whisper.cpp` CLI, macOS `whisperkit-cli`, and
//! sidecar `.srt` / `.transcript.json` auto-discovery) plus MIT GGML model registry.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use project_model::{Transcript, TranscriptWord, parse_srt, time::Micros};
use serde_json::Value;

use crate::{SpeechError, TranscriptCache};

/// Official MIT `whisper.cpp` GGML quantized models downloaded on demand to user cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WhisperModelSpec {
    Tiny,
    Base,
    Small,
    LargeV3Turbo,
}

impl WhisperModelSpec {
    pub const ALL: [Self; 4] = [Self::Tiny, Self::Base, Self::Small, Self::LargeV3Turbo];

    pub const fn filename(self) -> &'static str {
        match self {
            Self::Tiny => "ggml-tiny.bin",
            Self::Base => "ggml-base.bin",
            Self::Small => "ggml-small.bin",
            Self::LargeV3Turbo => "ggml-large-v3-turbo-q5_0.bin",
        }
    }

    pub const fn approx_mb(self) -> u32 {
        match self {
            Self::Tiny => 75,
            Self::Base => 142,
            Self::Small => 466,
            Self::LargeV3Turbo => 574,
        }
    }

    pub const fn download_url(self) -> &'static str {
        match self {
            Self::Tiny => "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin",
            Self::Base => "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin",
            Self::Small => "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin",
            Self::LargeV3Turbo => {
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
            }
        }
    }
}

/// Discovered local ASR backend on the current machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsrBackendKind {
    WhisperCppCli { binary: PathBuf, model: PathBuf },
    WhisperKitCli { binary: PathBuf },
    SidecarOnly,
}

/// Standard user directory where on-demand GGML Whisper models are stored.
pub fn models_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join("Library/Application Support/CollieCut/models");
    }
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join(r"CollieCut\Models");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/share/colliecut/models");
    }
    std::env::temp_dir().join("colliecut_models")
}

/// Detects the best available local ASR engine on this machine.
pub fn detect_asr_backend(preferred_model: Option<&Path>) -> AsrBackendKind {
    if let Some(binary) = find_binary(&["whisper-cli", "whisper-cpp"])
        && let Some(model) = find_ggml_model(preferred_model)
    {
        return AsrBackendKind::WhisperCppCli { binary, model };
    }
    if let Some(binary) = find_binary(&["whisperkit-cli"]) {
        return AsrBackendKind::WhisperKitCli { binary };
    }
    AsrBackendKind::SidecarOnly
}

/// Downloads a MIT `whisper.cpp` GGML model into `dest_dir` atomically via `.part` + rename.
pub fn download_ggml_model(
    spec: WhisperModelSpec,
    dest_dir: &Path,
) -> Result<PathBuf, SpeechError> {
    fs::create_dir_all(dest_dir)?;
    let target = dest_dir.join(spec.filename());
    if target.is_file() {
        return Ok(target);
    }
    let tmp = target.with_extension("bin.part");
    let resp = ureq::get(spec.download_url())
        .call()
        .map_err(|e| SpeechError::Download(e.to_string()))?;
    let mut reader = resp.into_reader();
    let mut file = fs::File::create(&tmp)?;
    std::io::copy(&mut reader, &mut file)?;
    file.flush()?;
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// Loads a transcript from zero-latency local sources only:
/// (1) on-disk fingerprint cache, (2) sidecar `.transcript.json`, or (3) sidecar `.srt`.
/// Never spawns an external ASR subprocess or downloads models.
pub fn load_cached_or_sidecar_transcript(
    media_path: &Path,
    language: Option<&str>,
    cache: &TranscriptCache,
) -> Result<Option<Transcript>, SpeechError> {
    if !media_path.is_file() {
        return Err(SpeechError::MissingFile(media_path.display().to_string()));
    }

    if let Some(hit) = cache.get_for_file(media_path) {
        return Ok(Some(hit));
    }

    // Sidecar `.transcript.json` or `.srt` next to the media file (instant zero-latency import).
    let sidecar_json = media_path.with_extension("transcript.json");
    if sidecar_json.is_file() {
        let raw = fs::read_to_string(&sidecar_json)?;
        let tr: Transcript =
            serde_json::from_str(&raw).map_err(|e| SpeechError::Parse(e.to_string()))?;
        let _ = cache.put_for_file(media_path, &tr);
        return Ok(Some(tr));
    }
    let sidecar_srt = media_path.with_extension("srt");
    if sidecar_srt.is_file() {
        let raw = fs::read_to_string(&sidecar_srt)?;
        let tr = parse_srt(&raw, language.unwrap_or("auto"));
        let _ = cache.put_for_file(media_path, &tr);
        return Ok(Some(tr));
    }

    Ok(None)
}

/// Optional tuning parameters for local Whisper transcription and script/lyric alignment.
#[derive(Debug, Clone, Default)]
pub struct TranscribeOptions<'a> {
    pub language: Option<&'a str>,
    pub preferred_model: Option<&'a Path>,
    /// Optional conditioning prompt (e.g. script or lyrics excerpt) passed to `--prompt`.
    pub prompt: Option<&'a str>,
    /// Enable `whisper.cpp` native cross-attention DTW (`-dtw`) token timestamps when supported.
    pub enable_dtw: bool,
    /// Skip on-disk transcript cache lookup (useful when transcribing an isolated vocal stem or
    /// running a prompted alignment pass).
    pub bypass_cache: bool,
}

/// Transcribes `media_path` using (1) disk cache, (2) sidecar `.transcript.json` / `.srt`,
/// (3) local `whisper-cli` with GGML model, or (4) macOS `whisperkit-cli`.
pub fn transcribe_file(
    media_path: &Path,
    language: Option<&str>,
    cache: &TranscriptCache,
    preferred_model: Option<&Path>,
) -> Result<Transcript, SpeechError> {
    transcribe_file_with_options(
        media_path,
        &TranscribeOptions {
            language,
            preferred_model,
            prompt: None,
            enable_dtw: false,
            bypass_cache: false,
        },
        cache,
    )
}

/// Transcribes `media_path` with explicit [`TranscribeOptions`] (prompt conditioning, DTW
/// timestamps, and cache control).
pub fn transcribe_file_with_options(
    media_path: &Path,
    opts: &TranscribeOptions<'_>,
    cache: &TranscriptCache,
) -> Result<Transcript, SpeechError> {
    if !opts.bypass_cache
        && let Some(tr) = load_cached_or_sidecar_transcript(media_path, opts.language, cache)?
    {
        return Ok(tr);
    }

    // 2. Local Whisper CLI or macOS WhisperKit CLI.
    match detect_asr_backend(opts.preferred_model) {
        AsrBackendKind::WhisperCppCli { binary, model } => {
            let tr = run_whisper_cpp(
                &binary,
                &model,
                media_path,
                opts.language,
                opts.prompt,
                opts.enable_dtw,
            )?;
            if !opts.bypass_cache {
                let _ = cache.put_for_file(media_path, &tr);
            }
            Ok(tr)
        }
        AsrBackendKind::WhisperKitCli { binary } => {
            let tr = run_whisperkit(&binary, media_path, opts.language)?;
            if !opts.bypass_cache {
                let _ = cache.put_for_file(media_path, &tr);
            }
            Ok(tr)
        }
        AsrBackendKind::SidecarOnly => Err(SpeechError::NoAsrBackend),
    }
}

/// Parses `whisper-cli -ojf` JSON output (word/token timestamps) into a CollieCut [`Transcript`].
pub fn parse_whisper_cpp_json(json_str: &str) -> Result<Transcript, SpeechError> {
    let root: Value =
        serde_json::from_str(json_str).map_err(|e| SpeechError::Parse(e.to_string()))?;
    let language = root
        .get("result")
        .and_then(|r| r.get("language"))
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();

    let mut words = Vec::new();
    let Some(segments) = root.get("transcription").and_then(Value::as_array) else {
        return Err(SpeechError::Parse(
            "missing `transcription` array in whisper.cpp JSON".into(),
        ));
    };

    for seg in segments {
        if let Some(tokens) = seg.get("tokens").and_then(Value::as_array)
            && !tokens.is_empty()
        {
            for tok in tokens {
                let text = tok.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if text.is_empty() || (text.starts_with('[') && text.ends_with(']')) {
                    continue;
                }
                let start_ms = tok
                    .get("offsets")
                    .and_then(|o| o.get("from"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let end_ms = tok
                    .get("offsets")
                    .and_then(|o| o.get("to"))
                    .and_then(Value::as_i64)
                    .unwrap_or(start_ms + 100);
                words.push(TranscriptWord {
                    start_us: start_ms.max(0) * 1_000,
                    end_us: end_ms.max(start_ms + 1) * 1_000,
                    text: text.to_string(),
                });
            }
            continue;
        }

        // Segment-level fallback when `-oj` without `-ojf` token array was produced.
        let text = seg.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let start_ms = seg
            .get("offsets")
            .and_then(|o| o.get("from"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let end_ms = seg
            .get("offsets")
            .and_then(|o| o.get("to"))
            .and_then(Value::as_i64)
            .unwrap_or(start_ms + 500);
        let sub_srt = format!(
            "1\n{} --> {}\n{text}\n",
            ms_to_srt(start_ms.max(0)),
            ms_to_srt(end_ms.max(start_ms + 10))
        );
        words.extend(parse_srt(&sub_srt, &language).words);
    }

    Ok(Transcript { words, language })
}

/// Parses `whisperkit-cli --word-timestamps --report` JSON output into a CollieCut [`Transcript`].
pub fn parse_whisperkit_json(json_str: &str) -> Result<Transcript, SpeechError> {
    let root: Value =
        serde_json::from_str(json_str).map_err(|e| SpeechError::Parse(e.to_string()))?;
    let language = root
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();

    let mut words = Vec::new();
    let Some(segments) = root.get("segments").and_then(Value::as_array) else {
        return Err(SpeechError::Parse(
            "missing `segments` array in whisperkit JSON".into(),
        ));
    };

    for seg in segments {
        if let Some(word_arr) = seg.get("words").and_then(Value::as_array)
            && !word_arr.is_empty()
        {
            for w in word_arr {
                let text = w
                    .get("word")
                    .or_else(|| w.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() || (text.starts_with("<|") && text.ends_with("|>")) {
                    continue;
                }
                let start_s = w.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                let end_s = w.get("end").and_then(Value::as_f64).unwrap_or(start_s + 0.1);
                let start_us = (start_s.max(0.0) * 1_000_000.0).round() as Micros;
                let end_us = ((end_s.max(start_s + 0.01)) * 1_000_000.0).round() as Micros;
                words.push(TranscriptWord {
                    start_us,
                    end_us,
                    text: text.to_string(),
                });
            }
            continue;
        }
        let text = seg.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let start_s = seg.get("start").and_then(Value::as_f64).unwrap_or(0.0);
        let end_s = seg
            .get("end")
            .and_then(Value::as_f64)
            .unwrap_or(start_s + 0.5);
        let sub_srt = format!(
            "1\n{} --> {}\n{text}\n",
            ms_to_srt((start_s.max(0.0) * 1000.0).round() as i64),
            ms_to_srt((end_s.max(start_s + 0.05) * 1000.0).round() as i64)
        );
        words.extend(parse_srt(&sub_srt, &language).words);
    }

    Ok(Transcript { words, language })
}

fn infer_whisper_cpp_dtw_preset(model: &Path) -> Option<&'static str> {
    let name = model.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name.contains("large-v3-turbo") {
        Some("large.v3.turbo")
    } else if name.contains("large-v3") {
        Some("large.v3")
    } else if name.contains("medium") {
        Some("medium")
    } else if name.contains("small") {
        Some("small")
    } else if name.contains("base") {
        Some("base")
    } else if name.contains("tiny") {
        Some("tiny")
    } else {
        None
    }
}

fn sanitize_whisper_prompt(prompt: &str) -> String {
    let cleaned: String = prompt
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('['))
        .collect::<Vec<_>>()
        .join(" ");
    cleaned.chars().take(160).collect()
}

fn run_whisper_cpp(
    binary: &Path,
    model: &Path,
    media_path: &Path,
    language: Option<&str>,
    prompt: Option<&str>,
    enable_dtw: bool,
) -> Result<Transcript, SpeechError> {
    // Decode audio cleanly via audio-engine and downsample 48k stereo -> 16k mono 16-bit WAV.
    let pcm_48k = audio_engine::decode_audio_48k_stereo(media_path)
        .map_err(|e| SpeechError::Audio(e.to_string()))?;
    let tmp_dir = std::env::temp_dir().join(format!("colliecut_asr_{}", std::process::id()));
    fs::create_dir_all(&tmp_dir)?;
    let wav_path = tmp_dir.join("input_16k.wav");
    write_wav_16k_mono(&wav_path, &pcm_48k)?;
    let out_prefix = tmp_dir.join("out");
    let out_json = tmp_dir.join("out.json");
    let _ = fs::remove_file(&out_json);

    let mut cmd = Command::new(binary);
    cmd.args([
        "-m",
        model.to_str().unwrap_or_default(),
        "-f",
        wav_path.to_str().unwrap_or_default(),
        "-ojf",
        "-ml",
        "1",
        "-of",
        out_prefix.to_str().unwrap_or_default(),
    ]);
    if enable_dtw && let Some(preset) = infer_whisper_cpp_dtw_preset(model) {
        cmd.args(["-dtw", preset]);
    }
    if let Some(p) = prompt {
        let s = sanitize_whisper_prompt(p);
        if !s.is_empty() {
            cmd.args(["--prompt", &s]);
        }
    }
    if let Some(lang) = language
        && !lang.is_empty()
    {
        cmd.args(["-l", lang]);
    } else {
        cmd.args(["-l", "auto"]);
    }

    let output = cmd.output()?;
    let _ = fs::remove_file(&wav_path);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SpeechError::AsrProcess(format!(
            "{} exited {}: {}",
            binary.display(),
            output.status,
            stderr.trim()
        )));
    }
    let raw = fs::read_to_string(&out_json)?;
    let _ = fs::remove_file(&out_json);
    parse_whisper_cpp_json(&raw)
}

fn run_whisperkit(
    binary: &Path,
    media_path: &Path,
    language: Option<&str>,
) -> Result<Transcript, SpeechError> {
    let tmp_dir = std::env::temp_dir().join(format!("colliecut_wk_{}", std::process::id()));
    fs::create_dir_all(&tmp_dir)?;
    let mut cmd = Command::new(binary);
    cmd.args([
        "transcribe",
        "--audio-path",
        media_path.to_str().unwrap_or_default(),
        "--word-timestamps",
        "--chunking-strategy",
        "none",
        "--report",
        "--report-path",
        tmp_dir.to_str().unwrap_or_default(),
    ]);
    if let Some(lang) = language
        && !lang.is_empty()
        && lang != "auto"
    {
        cmd.args(["--language", lang]);
    }
    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SpeechError::AsrProcess(format!(
            "{} exited {}: {}",
            binary.display(),
            output.status,
            stderr.trim()
        )));
    }
    let json_file = fs::read_dir(&tmp_dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .ok_or_else(|| SpeechError::Parse("whisperkit-cli produced no JSON report".into()))?;
    let raw = fs::read_to_string(&json_file)?;
    let _ = fs::remove_dir_all(&tmp_dir);
    parse_whisperkit_json(&raw)
}

/// Writes interleaved 48 kHz stereo `f32` PCM as a 16 kHz mono 16-bit PCM WAV file (exact 3:1
/// box-filtered decimation).
fn write_wav_16k_mono(path: &Path, pcm_48k_stereo: &[f32]) -> Result<(), SpeechError> {
    let frames_48k = pcm_48k_stereo.len() / 2;
    let frames_16k = frames_48k / 3;
    let data_bytes = (frames_16k * 2) as u32;
    let mut f = fs::File::create(path)?;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_bytes).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&1u16.to_le_bytes())?; // Mono
    f.write_all(&16_000u32.to_le_bytes())?;
    f.write_all(&(16_000u32 * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;

    let mut buf = Vec::with_capacity(frames_16k * 2);
    for i in 0..frames_16k {
        let mut acc = 0.0_f32;
        for k in 0..3 {
            let idx = (i * 3 + k) * 2;
            acc += 0.5 * (pcm_48k_stereo[idx] + pcm_48k_stereo[idx + 1]);
        }
        let sample = ((acc / 3.0).clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    f.write_all(&buf)?;
    Ok(())
}

fn find_binary(names: &[&str]) -> Option<PathBuf> {
    #[allow(unused_mut)]
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    for dir in dirs {
        for name in names {
            #[cfg(target_os = "windows")]
            let candidate = dir.join(format!("{name}.exe"));
            #[cfg(not(target_os = "windows"))]
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_ggml_model(preferred: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = preferred
        && p.is_file()
    {
        return Some(p.to_path_buf());
    }
    if let Ok(env_p) = std::env::var("COLLIECUT_WHISPER_MODEL") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    let dir = models_dir();
    for spec in [
        WhisperModelSpec::LargeV3Turbo,
        WhisperModelSpec::Small,
        WhisperModelSpec::Base,
        WhisperModelSpec::Tiny,
    ] {
        let p = dir.join(spec.filename());
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn ms_to_srt(ms: i64) -> String {
    let total = ms.max(0) as u64;
    let mls = total % 1000;
    let s = (total / 1000) % 60;
    let m = (total / 60_000) % 60;
    let h = total / 3_600_000;
    format!("{h:02}:{m:02}:{s:02},{mls:03}")
}
