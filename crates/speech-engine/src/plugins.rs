//! Unified plugin registry for CollieCut TTS (Text-to-Speech) and Delogo (Watermark Removal)
//! engines. Supports built-in local/cloud engines plus user-importable JSON plugin manifests
//! stored in [`default_plugins_dir`].

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::SpeechError;

/// Capability category provided by a CollieCut plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCategory {
    Tts,
    Delogo,
    MediaSearch,
    AudioSeparate,
    MotionRender,
    Publish,
}

/// Execution model of a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    Builtin,
    LocalCli,
    CloudHttp,
    #[default]
    Custom,
}

/// Transport definition for external user-imported plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginTransport {
    /// Invokes a local executable/CLI with template placeholders such as
    /// `{{text}}`, `{{voice}}`, `{{speed}}`, `{{rate_pct}}`, `{{out}}`, `{{api_key}}`.
    Cli {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    /// Sends an HTTP POST request to a cloud or self-hosted endpoint.
    Http {
        url: String,
        #[serde(default = "default_http_method")]
        method: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        body_template: String,
        #[serde(default = "default_response_format")]
        response_format: String,
    },
}

fn default_http_method() -> String {
    "POST".to_string()
}

fn default_response_format() -> String {
    "wav".to_string()
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_true() -> bool {
    true
}

/// Voice metadata declared inside a TTS plugin manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginVoiceSpec {
    pub id: String,
    pub label: String,
    #[serde(default = "default_multi_locale")]
    pub locale: String,
}

fn default_multi_locale() -> String {
    "multi".to_string()
}

/// Declarative manifest for a CollieCut TTS or Delogo plugin (`.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColliePluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub name_zh: Option<String>,
    pub category: PluginCategory,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub runtime: PluginRuntime,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub description_zh: Option<String>,
    #[serde(default)]
    pub requires_api_key: bool,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_base_url: Option<String>,
    /// Whether this TTS plugin supports natural-language style / emotion instructions (`instruct`).
    #[serde(default)]
    pub supports_instruct: bool,
    /// Optional default emotion / style instruction prompt (e.g. for Qwen3-TTS / CosyVoice).
    #[serde(default)]
    pub default_instruct: Option<String>,
    /// Whether this TTS plugin supports zero-shot voice cloning via a reference audio clip.
    #[serde(default)]
    pub supports_voice_clone: bool,
    #[serde(default)]
    pub voices: Vec<PluginVoiceSpec>,
    #[serde(default)]
    pub transport: Option<PluginTransport>,
    #[serde(default = "default_true")]
    pub available: bool,
    #[serde(skip)]
    pub source_path: Option<PathBuf>,
}

/// Returns the canonical directory where CollieCut stores imported user plugin manifests.
pub fn default_plugins_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("COLLIECUT_PLUGINS_DIR") {
        let p = PathBuf::from(override_dir);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("CollieCut")
            .join("plugins");
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))
    {
        return PathBuf::from(appdata).join("CollieCut").join("plugins");
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("colliecut").join("plugins");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("colliecut")
            .join("plugins");
    }
    std::env::temp_dir().join("colliecut-plugins")
}

/// Returns all search directories for user-installed and bundled plugin manifests.
pub fn plugin_search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![default_plugins_dir()];
    if let Some(home) = std::env::var_os("HOME") {
        let xdg_fallback = PathBuf::from(home)
            .join(".config")
            .join("colliecut")
            .join("plugins");
        if !dirs.contains(&xdg_fallback) {
            dirs.push(xdg_fallback);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        // macOS CollieCut.app/Contents/Resources/plugins
        if let Some(contents_dir) = exe_dir.parent() {
            let mac_res = contents_dir.join("Resources").join("plugins");
            if mac_res.is_dir() && !dirs.contains(&mac_res) {
                dirs.push(mac_res);
            }
            // Linux tarball layout bin/colliecut -> ../plugins
            let parent_plugins = contents_dir.join("plugins");
            if parent_plugins.is_dir() && !dirs.contains(&parent_plugins) {
                dirs.push(parent_plugins);
            }
        }
        // Windows / portable <exe_dir>/plugins
        let sibling = exe_dir.join("plugins");
        if sibling.is_dir() && !dirs.contains(&sibling) {
            dirs.push(sibling);
        }
    }
    // Do not load `./plugins` from the process working directory. A cloned repository
    // could ship manifests whose CLI transport would then run as a trusted plugin.
    dirs
}

/// Discovers all valid `.json` plugin manifests from user plugin directories.
pub fn discover_user_plugins() -> Vec<ColliePluginManifest> {
    discover_user_plugins_in(&plugin_search_dirs())
}

/// Discovers all valid `.json` plugin manifests inside the provided directories.
pub fn discover_user_plugins_in(dirs: &[PathBuf]) -> Vec<ColliePluginManifest> {
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        paths.sort();

        for path in paths {
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut manifest) = serde_json::from_str::<ColliePluginManifest>(&raw) else {
                continue;
            };
            let id = manifest.id.trim().to_string();
            if id.is_empty() || !seen_ids.insert(id.clone()) {
                continue;
            }
            manifest.id = id;
            manifest.source_path = Some(path);
            manifest.available = true;
            out.push(manifest);
        }
    }

    out
}

/// Validates and copies an external `.json` plugin manifest into [`default_plugins_dir`].
pub fn install_plugin_manifest(src: &Path) -> Result<ColliePluginManifest, SpeechError> {
    install_plugin_manifest_to(src, &default_plugins_dir())
}

/// Validates and copies an external `.json` plugin manifest into `target_dir`.
pub fn install_plugin_manifest_to(
    src: &Path,
    target_dir: &Path,
) -> Result<ColliePluginManifest, SpeechError> {
    if !src.is_file() {
        return Err(SpeechError::MissingFile(src.display().to_string()));
    }
    let raw = fs::read_to_string(src)?;
    let mut manifest: ColliePluginManifest = serde_json::from_str(&raw)
        .map_err(|e| SpeechError::Parse(format!("invalid plugin manifest JSON: {e}")))?;

    manifest.id = manifest.id.trim().to_string();
    manifest.name = manifest.name.trim().to_string();
    if manifest.id.is_empty() {
        return Err(SpeechError::Parse(
            "plugin manifest requires a non-empty `id`".into(),
        ));
    }
    if manifest.name.is_empty() {
        return Err(SpeechError::Parse(
            "plugin manifest requires a non-empty `name`".into(),
        ));
    }
    if manifest.transport.is_none() {
        return Err(SpeechError::Parse(
            "external plugin manifest must define a `transport` (`cli` or `http`)".into(),
        ));
    }

    fs::create_dir_all(target_dir)?;
    let safe_id: String = manifest
        .id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dest = target_dir.join(format!("{safe_id}.json"));
    let pretty = serde_json::to_string_pretty(&manifest)
        .map_err(|e| SpeechError::Parse(format!("failed to serialize plugin manifest: {e}")))?;
    fs::write(&dest, pretty)?;
    manifest.source_path = Some(dest);
    manifest.available = true;
    Ok(manifest)
}

/// Looks up a user-installed plugin manifest by `id`.
pub fn find_user_plugin(id: &str) -> Option<ColliePluginManifest> {
    let target = id.trim();
    if target.is_empty() {
        return None;
    }
    discover_user_plugins()
        .into_iter()
        .find(|p| p.id.eq_ignore_ascii_case(target))
}

/// Checks if a binary exists either on `PATH` or common macOS/Linux user bin directories.
pub fn resolve_tool_binary(candidates: &[&str]) -> Option<PathBuf> {
    let mut extra_dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        extra_dirs.push(h.join(".local").join("bin"));
        extra_dirs.push(h.join(".cargo").join("bin"));
        extra_dirs.push(h.join("bin"));
    }
    #[cfg(target_os = "macos")]
    {
        extra_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        extra_dirs.push(PathBuf::from("/usr/local/bin"));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let p = PathBuf::from(profile);
            extra_dirs.push(p.join(".local").join("bin"));
            extra_dirs.push(p.join(".cargo").join("bin"));
        }
    }

    let path_var = std::env::var_os("PATH");
    let path_dirs: Vec<PathBuf> = path_var
        .as_deref()
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();

    for &name in candidates {
        let direct = PathBuf::from(name);
        if direct.is_absolute() && direct.is_file() {
            return Some(direct);
        }
        for dir in path_dirs.iter().chain(extra_dirs.iter()) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(target_os = "windows")]
            {
                let exe = dir.join(format!("{name}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    None
}

/// Returns true if `edge-tts` or `uvx` is discoverable on this machine.
pub fn is_edge_neural_available() -> bool {
    resolve_tool_binary(&["edge-tts", "uvx"]).is_some()
}

/// Returns the first detected local open-source neural TTS CLI (`kokoro-tts`, `sherpa-onnx-offline-tts`, `piper`).
pub fn detect_local_neural_binary() -> Option<(&'static str, PathBuf)> {
    for name in ["kokoro-tts", "sherpa-onnx-offline-tts", "piper"] {
        if let Some(path) = resolve_tool_binary(&[name]) {
            return Some((name, path));
        }
    }
    None
}

/// Returns true if an external binary can be invoked cleanly with `--help` or `--version`.
pub fn binary_responds(bin: &Path) -> bool {
    Command::new(bin)
        .arg("--help")
        .output()
        .map(|o| o.status.success() || !o.stdout.is_empty() || !o.stderr.is_empty())
        .unwrap_or(false)
}

/// Built-in catalog of TTS and Delogo plugins shipped with CollieCut.
pub fn builtin_plugin_catalog() -> Vec<ColliePluginManifest> {
    let edge_avail = is_edge_neural_available();
    let local_neural_avail = detect_local_neural_binary().is_some();
    let aliyun_key_set = std::env::var("DASHSCOPE_API_KEY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);

    vec![
        // ── TTS Plugins ─────────────────────────────────────────────────────
        ColliePluginManifest {
            id: "edge_neural".to_string(),
            name: "Edge Neural TTS (Free)".to_string(),
            name_zh: Some("Edge 免费神经语音（推荐）".to_string()),
            category: PluginCategory::Tts,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::LocalCli,
            description: "Free Microsoft neural voices via edge-tts / uvx with natural ad & storytelling cadence.".to_string(),
            description_zh: Some("免费微软神经语音（edge-tts / uvx），自然广告男声与播音女声，开箱即用。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![
                PluginVoiceSpec { id: "zh-CN-YunjianNeural".into(), label: "云健 · 磁性广告男声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "zh-CN-YunxiNeural".into(), label: "云希 · 阳光叙事男声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "zh-CN-XiaoxiaoNeural".into(), label: "晓晓 · 温暖自然女声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "zh-CN-XiaoyiNeural".into(), label: "晓伊 · 灵动解说女声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "zh-CN-YunyangNeural".into(), label: "云扬 · 专业新闻男声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "en-US-AndrewNeural".into(), label: "Andrew · Warm Narrator (en-US)".into(), locale: "en-US".into() },
                PluginVoiceSpec { id: "en-US-AriaNeural".into(), label: "Aria · Expressive Female (en-US)".into(), locale: "en-US".into() },
                PluginVoiceSpec { id: "en-GB-SoniaNeural".into(), label: "Sonia · Crisp British (en-GB)".into(), locale: "en-GB".into() },
            ],
            transport: None,
            available: edge_avail,
            source_path: None,
        },
        ColliePluginManifest {
            id: "aliyun_dashscope".to_string(),
            name: "Aliyun Bailian CosyVoice".to_string(),
            name_zh: Some("阿里云百炼 CosyVoice（云端）".to_string()),
            category: PluginCategory::Tts,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::CloudHttp,
            description: "Alibaba Cloud DashScope CosyVoice v2 ultra-natural Chinese & English neural speech.".to_string(),
            description_zh: Some("阿里云百炼 CosyVoice v2 高拟真情绪配音，支持龙小淳、龙小夏、龙老铁等精品音色。".to_string()),
            requires_api_key: true,
            api_key_env: Some("DASHSCOPE_API_KEY".to_string()),
            default_model: Some("cosyvoice-v2".to_string()),
            default_base_url: Some("https://dashscope.aliyuncs.com/compatible-mode/v1".to_string()),
            supports_instruct: true,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![
                PluginVoiceSpec { id: "longxiaochun".into(), label: "龙小淳 · 知性广告女声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "longxiaoxia".into(), label: "龙小夏 · 沉稳纪录片女声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "longcheng".into(), label: "龙橙 · 活力解说男声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "longshu".into(), label: "龙书 · 磁性有声书男声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "longlaotie".into(), label: "龙老铁 · 幽默东北男声 (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "longwan".into(), label: "龙婉 · 温柔叙事女声 (zh-CN)".into(), locale: "zh-CN".into() },
            ],
            transport: None,
            available: aliyun_key_set,
            source_path: None,
        },
        ColliePluginManifest {
            id: "local_neural".to_string(),
            name: "Local Open-Source Neural TTS".to_string(),
            name_zh: Some("本地开源神经语音 (Kokoro / Sherpa / Piper)".to_string()),
            category: PluginCategory::Tts,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::LocalCli,
            description: "100% offline open-source neural TTS auto-detecting kokoro-tts, sherpa-onnx-offline-tts, or piper.".to_string(),
            description_zh: Some("100% 离线开源神经语音，自动检测本机 kokoro-tts / sherpa-onnx / piper。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![
                PluginVoiceSpec { id: "auto".into(), label: "Auto · 默认开源音色".into(), locale: "auto".into() },
                PluginVoiceSpec { id: "zf_xiaoxiao".into(), label: "Kokoro · zf_xiaoxiao (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "zm_yunjian".into(), label: "Kokoro · zm_yunjian (zh-CN)".into(), locale: "zh-CN".into() },
                PluginVoiceSpec { id: "af_heart".into(), label: "Kokoro · af_heart (en-US)".into(), locale: "en-US".into() },
            ],
            transport: None,
            available: local_neural_avail,
            source_path: None,
        },
        ColliePluginManifest {
            id: "openai_compat".to_string(),
            name: "OpenAI-Compatible TTS API".to_string(),
            name_zh: Some("OpenAI 兼容接口（自托管/云端）".to_string()),
            category: PluginCategory::Tts,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::CloudHttp,
            description: "Any /v1/audio/speech endpoint: OpenAI TTS, Fish-Speech, ChatTTS, CosyVoice self-hosted, SiliconFlow.".to_string(),
            description_zh: Some("兼容任意 /v1/audio/speech 服务：OpenAI、Fish-Speech、ChatTTS、硅基流动等。".to_string()),
            requires_api_key: true,
            api_key_env: Some("OPENAI_API_KEY".to_string()),
            default_model: Some("tts-1".to_string()),
            default_base_url: Some("https://api.openai.com/v1".to_string()),
            supports_instruct: true,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![
                PluginVoiceSpec { id: "nova".into(), label: "Nova (Warm / Natural)".into(), locale: "multi".into() },
                PluginVoiceSpec { id: "onyx".into(), label: "Onyx (Deep Male)".into(), locale: "multi".into() },
                PluginVoiceSpec { id: "coral".into(), label: "Coral (Expressive)".into(), locale: "multi".into() },
                PluginVoiceSpec { id: "alloy".into(), label: "Alloy (Balanced)".into(), locale: "multi".into() },
            ],
            transport: None,
            available: true,
            source_path: None,
        },
        ColliePluginManifest {
            id: "local_system".to_string(),
            name: "System Built-in Offline TTS".to_string(),
            name_zh: Some("系统内置离线语音（零依赖）".to_string()),
            category: PluginCategory::Tts,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::Builtin,
            description: "Built-in OS speech synthesizer (macOS say / Windows SAPI / Linux espeak-ng), zero setup.".to_string(),
            description_zh: Some("操作系统原生离线语音（macOS say / Windows SAPI / Linux espeak-ng），断网可用。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: true,
            source_path: None,
        },
        // ── Delogo / Watermark Removal Plugins ──────────────────────────────
        ColliePluginManifest {
            id: "gpu_delogo".to_string(),
            name: "GPU Edge Inpaint (Built-in)".to_string(),
            name_zh: Some("GPU 智能边界修补（内置 60fps）".to_string()),
            category: PluginCategory::Delogo,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::Builtin,
            description: "Real-time 60fps wgpu Coons-patch 4-edge bilinear inpainting with feathered edges. Works on both video and images.".to_string(),
            description_zh: Some("内置 60fps GPU 实时四边双线性修补（Coons-patch）+ 边缘羽化，视频和图片通用，零额外依赖。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: true,
            source_path: None,
        },
        ColliePluginManifest {
            id: "gpu_blur".to_string(),
            name: "GPU Soft Blur (Built-in)".to_string(),
            name_zh: Some("GPU 柔和模糊遮盖（内置 60fps）".to_string()),
            category: PluginCategory::Delogo,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::Builtin,
            description: "Real-time GPU Gaussian-style soft blur over the watermark rectangle.".to_string(),
            description_zh: Some("内置 GPU 实时柔和模糊，适合半透明台标或隐私文字遮盖。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: true,
            source_path: None,
        },
        ColliePluginManifest {
            id: "gpu_mosaic".to_string(),
            name: "GPU Mosaic (Built-in)".to_string(),
            name_zh: Some("GPU 马赛克遮盖（内置 60fps）".to_string()),
            category: PluginCategory::Delogo,
            version: "2.0.0".to_string(),
            runtime: PluginRuntime::Builtin,
            description: "Real-time GPU pixel mosaic redaction over the selected region.".to_string(),
            description_zh: Some("内置 GPU 实时马赛克，适合快速打码敏感信息与角标。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: true,
            source_path: None,
        },
        ColliePluginManifest {
            id: "local_ai_lama".to_string(),
            name: "Local AI Inpaint (IOPaint / LaMa)".to_string(),
            name_zh: Some("本地 AI 深度修补（IOPaint / LaMa 插件）".to_string()),
            category: PluginCategory::Delogo,
            version: "1.0.0".to_string(),
            runtime: PluginRuntime::LocalCli,
            description: "Pluggable local AI inpainting backend (import a JSON manifest pointing to iopaint or lama-cleaner).".to_string(),
            description_zh: Some("可扩展本地 AI 去水印插件位，导入 IOPaint / LaMa JSON 清单后启用。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: Some("lama".to_string()),
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: resolve_tool_binary(&["iopaint", "lama-cleaner"]).is_some(),
            source_path: None,
        },
        ColliePluginManifest {
            id: "aliyun_viapi".to_string(),
            name: "Aliyun VIAPI Watermark Removal".to_string(),
            name_zh: Some("阿里云视觉智能去水印（云端插件）".to_string()),
            category: PluginCategory::Delogo,
            version: "1.0.0".to_string(),
            runtime: PluginRuntime::CloudHttp,
            description: "Pluggable Alibaba Cloud VIAPI image/video logo removal endpoint (import JSON manifest with your gateway).".to_string(),
            description_zh: Some("可扩展阿里云视觉智能去水印插件位，导入自定义 JSON 清单后即可一键调用。".to_string()),
            requires_api_key: true,
            api_key_env: Some("ALIYUN_VIAPI_KEY".to_string()),
            default_model: Some("EraseVideoLogo".to_string()),
            default_base_url: Some("https://videoenhan.cn-shanghai.aliyuncs.com".to_string()),
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: false,
            source_path: None,
        },
        ColliePluginManifest {
            id: "mixkit".to_string(),
            name: "Mixkit Free Stock Video (Built-in)".to_string(),
            name_zh: Some("Mixkit 免版权视频检索（内置免 Key）".to_string()),
            category: PluginCategory::MediaSearch,
            version: "1.0.0".to_string(),
            runtime: PluginRuntime::Builtin,
            description: "Built-in royalty-free stock video search on Mixkit (zero API key).".to_string(),
            description_zh: Some("内置 Mixkit 免版权视频检索，无需 API Key，自动按横竖屏过滤并生成候选拼图。".to_string()),
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: Some("https://mixkit.co".to_string()),
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: true,
            source_path: None,
        },
        ColliePluginManifest {
            id: "pexels".to_string(),
            name: "Pexels Stock Video API (Built-in)".to_string(),
            name_zh: Some("Pexels 官方免版权视频 API（内置）".to_string()),
            category: PluginCategory::MediaSearch,
            version: "1.0.0".to_string(),
            runtime: PluginRuntime::CloudHttp,
            description: "Official Pexels Video Search API (set PEXELS_API_KEY for high-volume HD stock footage).".to_string(),
            description_zh: Some("官方 Pexels 视频检索接口（配置 PEXELS_API_KEY 后启用，素材量大且稳定）。".to_string()),
            requires_api_key: true,
            api_key_env: Some("PEXELS_API_KEY".to_string()),
            default_model: None,
            default_base_url: Some("https://api.pexels.com".to_string()),
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: None,
            available: std::env::var("PEXELS_API_KEY")
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false),
            source_path: None,
        },
    ]
}

/// Returns built-in plugins merged with user-installed plugins from [`plugin_search_dirs`].
pub fn all_plugins() -> Vec<ColliePluginManifest> {
    let mut catalog = builtin_plugin_catalog();
    let user_plugins = discover_user_plugins();
    for up in user_plugins {
        if let Some(existing) = catalog
            .iter_mut()
            .find(|p| p.id.eq_ignore_ascii_case(&up.id))
        {
            *existing = up;
        } else {
            catalog.push(up);
        }
    }
    catalog
}

/// Returns plugins filtered by [`PluginCategory`].
pub fn plugins_by_category(category: PluginCategory) -> Vec<ColliePluginManifest> {
    all_plugins()
        .into_iter()
        .filter(|p| p.category == category)
        .collect()
}

/// Returns the base directory of a plugin manifest (the parent of `source_path` when
/// discovered from disk, falling back to [`default_plugins_dir`]).
pub fn plugin_base_dir(plugin: &ColliePluginManifest) -> PathBuf {
    plugin
        .source_path
        .as_ref()
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(default_plugins_dir)
}

/// Renders a template string replacing `{{key}}` placeholders from `vars`.
pub fn render_template(template: &str, vars: &BTreeMap<&str, String>) -> String {
    let mut out = template.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

/// Result of running a [`PluginCategory::AudioSeparate`] plugin (vocals + optional accompaniment stem).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeparatedAudioStems {
    pub plugin_id: String,
    pub vocals_wav: PathBuf,
    pub accompaniment_wav: Option<PathBuf>,
}

/// Runs a registered [`PluginCategory::AudioSeparate`] CLI plugin (e.g. Demucs vocal/speech
/// isolation or custom denoiser) to produce a clean isolated speech/vocal WAV at `out_wav`.
///
/// Template variables exposed to plugin args: `{{input}}`, `{{out}}`.
pub fn run_audio_separate_plugin(
    plugin_id: Option<&str>,
    input_audio: &Path,
    out_wav: &Path,
) -> Result<(String, PathBuf), SpeechError> {
    let stems = run_audio_separate_stems_plugin(plugin_id, input_audio, out_wav, None)?;
    Ok((stems.plugin_id, stems.vocals_wav))
}

/// Runs a registered [`PluginCategory::AudioSeparate`] CLI plugin to separate `input_audio`
/// into an isolated vocals WAV (`out_vocals_wav`) and, when requested and supported by the
/// plugin, a companion accompaniment/BGM WAV (`out_accompaniment_wav`).
///
/// Template variables exposed to plugin args: `{{input}}`, `{{out}}`, `{{out_accompaniment}}`,
/// `{{plugin_dir}}`. Also sets `COLLIECUT_ACCOMPANIMENT_OUT` in the plugin environment so
/// existing 2-arg plugin manifests can opt-in to writing both stems without manifest edits.
pub fn run_audio_separate_stems_plugin(
    plugin_id: Option<&str>,
    input_audio: &Path,
    out_vocals_wav: &Path,
    out_accompaniment_wav: Option<&Path>,
) -> Result<SeparatedAudioStems, SpeechError> {
    if !input_audio.is_file() {
        return Err(SpeechError::MissingFile(input_audio.display().to_string()));
    }
    let candidates: Vec<ColliePluginManifest> = plugins_by_category(PluginCategory::AudioSeparate)
        .into_iter()
        .filter(|p| p.transport.is_some())
        .collect();
    let plugin = if let Some(req_id) = plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        candidates
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(req_id))
            .ok_or_else(|| {
                SpeechError::Audio(format!(
                    "audio_separate plugin '{req_id}' not found in {}",
                    default_plugins_dir().display()
                ))
            })?
    } else {
        candidates.into_iter().next().ok_or_else(|| {
            SpeechError::Audio(format!(
                "no audio_separate plugin installed in {}",
                default_plugins_dir().display()
            ))
        })?
    };

    let Some(PluginTransport::Cli { command, args, env }) = &plugin.transport else {
        return Err(SpeechError::Audio(format!(
            "audio_separate plugin '{}' requires CLI transport",
            plugin.id
        )));
    };
    if let Some(parent) = out_vocals_wav.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Some(acc) = out_accompaniment_wav
        && let Some(parent) = acc.parent()
    {
        fs::create_dir_all(parent)?;
    }

    let mut vars = BTreeMap::new();
    vars.insert("input", input_audio.display().to_string());
    vars.insert("out", out_vocals_wav.display().to_string());
    vars.insert(
        "out_accompaniment",
        out_accompaniment_wav
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    );
    vars.insert("plugin_dir", plugin_base_dir(&plugin).display().to_string());

    let resolved_cmd =
        resolve_tool_binary(&[command.as_str()]).unwrap_or_else(|| PathBuf::from(command));
    let mut cmd = Command::new(&resolved_cmd);
    for arg in args {
        cmd.arg(render_template(arg, &vars));
    }
    for (k, v) in env {
        cmd.env(k, render_template(v, &vars));
    }
    if let Some(acc) = out_accompaniment_wav {
        cmd.env("COLLIECUT_ACCOMPANIMENT_OUT", acc);
    }
    let output = cmd.output().map_err(|e| {
        SpeechError::Audio(format!(
            "failed to spawn audio_separate plugin '{}' ({}): {e}",
            plugin.id,
            resolved_cmd.display()
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SpeechError::Audio(format!(
            "audio_separate plugin '{}' exited {}: {}",
            plugin.id,
            output.status,
            stderr.trim()
        )));
    }
    if !out_vocals_wav.is_file() {
        return Err(SpeechError::Audio(format!(
            "audio_separate plugin '{}' succeeded but did not write '{}'",
            plugin.id,
            out_vocals_wav.display()
        )));
    }
    let accompaniment_wav = out_accompaniment_wav
        .filter(|p| p.is_file())
        .map(Path::to_path_buf);
    Ok(SeparatedAudioStems {
        plugin_id: plugin.id,
        vocals_wav: out_vocals_wav.to_path_buf(),
        accompaniment_wav,
    })
}

/// Runs a registered [`PluginCategory::MotionRender`] CLI plugin (e.g. Remotion, Manim, or
/// Playwright motion renderer) to render a programmatic video/overlay clip from a composition ID
/// and JSON props file.
///
/// Template variables exposed to plugin args: `{{composition}}`, `{{props}}`, `{{out}}`,
/// `{{plugin_dir}}`.
pub fn run_motion_render_plugin(
    plugin_id: Option<&str>,
    composition: &str,
    props_json: &Path,
    out_video: &Path,
) -> Result<(String, PathBuf), SpeechError> {
    if !props_json.is_file() {
        return Err(SpeechError::MissingFile(props_json.display().to_string()));
    }
    let candidates: Vec<ColliePluginManifest> = plugins_by_category(PluginCategory::MotionRender)
        .into_iter()
        .filter(|p| p.transport.is_some())
        .collect();
    let plugin = if let Some(req_id) = plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        candidates
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(req_id))
            .ok_or_else(|| {
                SpeechError::Audio(format!(
                    "motion_render plugin '{req_id}' not found in {}",
                    default_plugins_dir().display()
                ))
            })?
    } else {
        candidates.into_iter().next().ok_or_else(|| {
            SpeechError::Audio(format!(
                "no motion_render plugin installed in {}",
                default_plugins_dir().display()
            ))
        })?
    };

    let Some(PluginTransport::Cli { command, args, env }) = &plugin.transport else {
        return Err(SpeechError::Audio(format!(
            "motion_render plugin '{}' requires CLI transport",
            plugin.id
        )));
    };
    if let Some(parent) = out_video.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut vars = BTreeMap::new();
    vars.insert("composition", composition.to_string());
    vars.insert("props", props_json.display().to_string());
    vars.insert("out", out_video.display().to_string());
    vars.insert("plugin_dir", plugin_base_dir(&plugin).display().to_string());

    let resolved_cmd =
        resolve_tool_binary(&[command.as_str()]).unwrap_or_else(|| PathBuf::from(command));
    let mut cmd = Command::new(&resolved_cmd);
    for arg in args {
        cmd.arg(render_template(arg, &vars));
    }
    for (k, v) in env {
        cmd.env(k, render_template(v, &vars));
    }
    let output = cmd.output().map_err(|e| {
        SpeechError::Audio(format!(
            "failed to spawn motion_render plugin '{}' ({}): {e}",
            plugin.id,
            resolved_cmd.display()
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(SpeechError::Audio(format!(
            "motion_render plugin '{}' exited {}: {} {}",
            plugin.id,
            output.status,
            stderr.trim(),
            stdout.trim()
        )));
    }
    if !out_video.is_file() {
        return Err(SpeechError::Audio(format!(
            "motion_render plugin '{}' succeeded but did not write '{}'",
            plugin.id,
            out_video.display()
        )));
    }
    Ok((plugin.id, out_video.to_path_buf()))
}

/// Result of syncing a multi-file publish plugin bundle to a target plugins directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedPluginBundle {
    pub plugin_id: String,
    pub target_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub extension_dir: Option<PathBuf>,
    pub files_copied: usize,
}

/// Structured launch report returned on the last stdout JSON line by a
/// [`PluginCategory::Publish`] CLI plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishPluginReport {
    pub plugin_id: String,
    pub status: String,
    pub launch_url: Option<String>,
    pub bridge_pid: Option<u32>,
    pub port: Option<u16>,
    pub platforms_queued: Vec<String>,
    pub message: Option<String>,
    pub raw: serde_json::Value,
}

fn copy_bundle_dir_recursive(src: &Path, dst: &Path) -> Result<usize, SpeechError> {
    fs::create_dir_all(dst)?;
    let mut count = 0usize;
    let mut entries: Vec<PathBuf> = fs::read_dir(src)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    for from in entries {
        let Some(name) = from.file_name() else {
            continue;
        };
        let name_str = name.to_string_lossy();
        if name_str == "__pycache__" || name_str == ".DS_Store" {
            continue;
        }
        let to = dst.join(name);
        if from.is_dir() {
            count += copy_bundle_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Copies `<plugin_id>.json`, optional `scripts/`, and optional `<plugin_id>_ext/`
/// from `source_plugins_dir` into `target_plugins_dir`, overwriting files in place so
/// Chrome unpacked extension paths stay stable across upgrades.
pub fn sync_publish_plugin_bundle(
    source_plugins_dir: &Path,
    target_plugins_dir: &Path,
    plugin_id: &str,
) -> Result<SyncedPluginBundle, SpeechError> {
    let id = plugin_id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(SpeechError::Parse(format!(
            "invalid publish plugin id: '{plugin_id}'"
        )));
    }
    let manifest_filename = format!("{id}.json");
    let manifest_src = source_plugins_dir.join(&manifest_filename);
    if !manifest_src.is_file() {
        return Err(SpeechError::MissingFile(manifest_src.display().to_string()));
    }

    let ext_dir_name = format!("{id}_ext");
    let manifest_dst = target_plugins_dir.join(&manifest_filename);
    let ext_dst = target_plugins_dir.join(&ext_dir_name);

    if target_plugins_dir.exists()
        && let (Ok(src_canon), Ok(dst_canon)) = (
            fs::canonicalize(source_plugins_dir),
            fs::canonicalize(target_plugins_dir),
        )
        && src_canon == dst_canon
    {
        return Ok(SyncedPluginBundle {
            plugin_id: id.to_string(),
            target_dir: target_plugins_dir.to_path_buf(),
            manifest_path: manifest_dst,
            extension_dir: ext_dst.is_dir().then_some(ext_dst),
            files_copied: 0,
        });
    }

    fs::create_dir_all(target_plugins_dir)?;
    fs::copy(&manifest_src, &manifest_dst)?;
    let mut files_copied = 1usize;

    let scripts_src = source_plugins_dir.join("scripts");
    if scripts_src.is_dir() {
        files_copied +=
            copy_bundle_dir_recursive(&scripts_src, &target_plugins_dir.join("scripts"))?;
    }

    let ext_src = source_plugins_dir.join(&ext_dir_name);
    let extension_dir = if ext_src.is_dir() {
        files_copied += copy_bundle_dir_recursive(&ext_src, &ext_dst)?;
        Some(ext_dst)
    } else {
        None
    };

    Ok(SyncedPluginBundle {
        plugin_id: id.to_string(),
        target_dir: target_plugins_dir.to_path_buf(),
        manifest_path: manifest_dst,
        extension_dir,
        files_copied,
    })
}

/// Runs a registered [`PluginCategory::Publish`] CLI plugin against a `publish.json`
/// manifest and returns the parsed JSON report from the last non-empty stdout line.
///
/// Template variables exposed to plugin args/env: `{{publish_manifest}}`, `{{platforms}}`,
/// `{{chrome_profile}}`, `{{plugin_dir}}`. Sets `COLLIECUT_CHROME_PROFILE` when
/// `chrome_profile` is non-empty.
pub fn run_publish_plugin(
    plugin_id: Option<&str>,
    publish_json: &Path,
    platforms: &[String],
    chrome_profile: Option<&str>,
) -> Result<PublishPluginReport, SpeechError> {
    if !publish_json.is_file() {
        return Err(SpeechError::MissingFile(publish_json.display().to_string()));
    }
    let candidates: Vec<ColliePluginManifest> = plugins_by_category(PluginCategory::Publish)
        .into_iter()
        .filter(|p| p.transport.is_some())
        .collect();
    let plugin = if let Some(req_id) = plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        candidates
            .into_iter()
            .find(|p| p.id.eq_ignore_ascii_case(req_id))
            .ok_or_else(|| {
                SpeechError::Audio(format!(
                    "publish plugin '{req_id}' not found in {}",
                    default_plugins_dir().display()
                ))
            })?
    } else {
        candidates.into_iter().next().ok_or_else(|| {
            SpeechError::Audio(format!(
                "no publish plugin installed in {}",
                default_plugins_dir().display()
            ))
        })?
    };

    run_publish_plugin_with_manifest(&plugin, publish_json, platforms, chrome_profile)
}

fn run_publish_plugin_with_manifest(
    plugin: &ColliePluginManifest,
    publish_json: &Path,
    platforms: &[String],
    chrome_profile: Option<&str>,
) -> Result<PublishPluginReport, SpeechError> {
    if !publish_json.is_file() {
        return Err(SpeechError::MissingFile(publish_json.display().to_string()));
    }
    let Some(PluginTransport::Cli { command, args, env }) = &plugin.transport else {
        return Err(SpeechError::Audio(format!(
            "publish plugin '{}' requires CLI transport",
            plugin.id
        )));
    };

    let joined_platforms: String = platforms
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    let clean_profile = chrome_profile.map(str::trim).filter(|s| !s.is_empty());

    let mut vars = BTreeMap::new();
    vars.insert("publish_manifest", publish_json.display().to_string());
    vars.insert("platforms", joined_platforms);
    vars.insert("chrome_profile", clean_profile.unwrap_or("").to_string());
    vars.insert("plugin_dir", plugin_base_dir(plugin).display().to_string());

    let rendered_cmd = render_template(command, &vars);
    let resolved_cmd = resolve_tool_binary(&[rendered_cmd.as_str()])
        .unwrap_or_else(|| PathBuf::from(&rendered_cmd));
    let mut cmd = Command::new(&resolved_cmd);
    for arg in args {
        cmd.arg(render_template(arg, &vars));
    }
    for (k, v) in env {
        cmd.env(k, render_template(v, &vars));
    }
    if let Some(profile) = clean_profile {
        cmd.env("COLLIECUT_CHROME_PROFILE", profile);
    }

    let output = cmd.output().map_err(|e| {
        SpeechError::Audio(format!(
            "failed to spawn publish plugin '{}' ({}): {e}",
            plugin.id,
            resolved_cmd.display()
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = match (stderr.trim(), stdout.trim()) {
            ("", "") => "no output".to_string(),
            (err, "") => err.to_string(),
            ("", out) => out.to_string(),
            (err, out) => format!("{err} ({out})"),
        };
        return Err(SpeechError::Audio(format!(
            "publish plugin '{}' exited {}: {}",
            plugin.id, output.status, detail
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let last_line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| {
            SpeechError::Parse(format!(
                "publish plugin '{}' produced empty stdout (expected JSON report line)",
                plugin.id
            ))
        })?;
    let raw: serde_json::Value = serde_json::from_str(last_line).map_err(|e| {
        SpeechError::Parse(format!(
            "publish plugin '{}' returned malformed JSON on last stdout line: {e}",
            plugin.id
        ))
    })?;
    let obj = raw.as_object().ok_or_else(|| {
        SpeechError::Parse(format!(
            "publish plugin '{}' JSON output must be an object",
            plugin.id
        ))
    })?;
    let status = obj
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SpeechError::Parse(format!(
                "publish plugin '{}' JSON output missing string `status`",
                plugin.id
            ))
        })?
        .to_string();

    Ok(PublishPluginReport {
        plugin_id: plugin.id.clone(),
        status,
        launch_url: obj
            .get("launch_url")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        bridge_pid: obj
            .get("bridge_pid")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok()),
        port: obj
            .get("port")
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok()),
        platforms_queued: obj
            .get("platforms_queued")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        message: obj
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_search_dirs_ignore_the_process_working_directory() {
        let cwd_plugins = std::env::current_dir().unwrap().join("plugins");
        let dirs = plugin_search_dirs();
        assert!(
            !dirs.iter().any(|dir| dir == &cwd_plugins),
            "cwd plugins must not be trusted automatically: {dirs:?}"
        );
    }

    #[test]
    fn builtin_catalog_exposes_tts_and_delogo_plugins() {
        let catalog = builtin_plugin_catalog();
        assert!(catalog.iter().any(|p| p.id == "edge_neural" && p.category == PluginCategory::Tts));
        assert!(catalog.iter().any(|p| p.id == "aliyun_dashscope" && p.category == PluginCategory::Tts));
        assert!(catalog.iter().any(|p| p.id == "gpu_delogo" && p.category == PluginCategory::Delogo && p.available));
        assert!(catalog.iter().any(|p| p.id == "aliyun_viapi" && p.category == PluginCategory::Delogo));
    }

    #[test]
    fn install_and_discover_custom_tts_plugin_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_plugin_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src_my_tts.json");
        let manifest_json = r#"{
            "id": "my_custom_tts",
            "name": "My Custom TTS",
            "name_zh": "我的自定义配音插件",
            "category": "tts",
            "runtime": "local_cli",
            "description": "Test custom CLI TTS plugin",
            "voices": [{"id": "narrator", "label": "Narrator", "locale": "zh-CN"}],
            "transport": {
                "kind": "cli",
                "command": "echo",
                "args": ["{{text}}", "{{out}}"]
            }
        }"#;
        fs::write(&src, manifest_json).unwrap();

        let install_dir = dir.join("installed");
        let installed = install_plugin_manifest_to(&src, &install_dir).unwrap();
        assert_eq!(installed.id, "my_custom_tts");
        assert!(installed.source_path.as_ref().unwrap().is_file());

        let discovered = discover_user_plugins_in(&[install_dir]);
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, "my_custom_tts");
        assert_eq!(discovered[0].voices.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_rejects_manifest_without_transport() {
        let dir = std::env::temp_dir().join(format!(
            "colliecut_plugin_bad_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("bad.json");
        fs::write(&src, r#"{"id":"x","name":"X","category":"tts"}"#).unwrap();
        let err = install_plugin_manifest_to(&src, &dir.join("out")).unwrap_err();
        assert!(err.to_string().contains("transport"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn template_renderer_substitutes_all_vars() {
        let mut vars = BTreeMap::new();
        vars.insert("text", "Hello".to_string());
        vars.insert("voice", "zh-CN-YunjianNeural".to_string());
        let rendered = render_template("--voice {{voice}} --text {{text}}", &vars);
        assert_eq!(rendered, "--voice zh-CN-YunjianNeural --text Hello");
    }

    fn unique_test_dir(prefix: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn publish_category_deserializes_and_resolves_plugin_dir_from_manifest_parent() {
        let dir = unique_test_dir("colliecut_publish_cat");
        let manifest_path = dir.join("chrome_publish.json");
        let raw = r#"{
            "id": "chrome_publish",
            "name": "Chrome Publish Bridge",
            "category": "publish",
            "runtime": "local_cli",
            "transport": {
                "kind": "cli",
                "command": "python3",
                "args": ["{{plugin_dir}}/scripts/chrome_publish_bridge.py"]
            }
        }"#;
        let mut manifest: ColliePluginManifest = serde_json::from_str(raw).unwrap();
        assert_eq!(manifest.category, PluginCategory::Publish);
        assert_eq!(plugin_base_dir(&manifest), default_plugins_dir());

        manifest.source_path = Some(manifest_path);
        assert_eq!(plugin_base_dir(&manifest), dir);
    }

    #[test]
    fn sync_publish_plugin_bundle_copies_manifest_scripts_and_extension_dir() {
        let root = unique_test_dir("colliecut_sync_bundle");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::create_dir_all(src.join("chrome_publish_ext").join("platforms")).unwrap();

        let manifest_body = r#"{"id":"chrome_publish","name":"Chrome Publish","category":"publish"}"#;
        fs::write(src.join("chrome_publish.json"), manifest_body).unwrap();
        fs::write(
            src.join("scripts").join("chrome_publish_bridge.py"),
            "print('bridge v1')",
        )
        .unwrap();
        fs::write(
            src.join("chrome_publish_ext").join("manifest.json"),
            r#"{"manifest_version":3}"#,
        )
        .unwrap();
        fs::write(
            src.join("chrome_publish_ext")
                .join("platforms")
                .join("douyin.js"),
            "// douyin",
        )
        .unwrap();

        let synced = sync_publish_plugin_bundle(&src, &dst, "chrome_publish").unwrap();
        assert_eq!(synced.plugin_id, "chrome_publish");
        assert_eq!(synced.target_dir, dst);
        assert_eq!(synced.manifest_path, dst.join("chrome_publish.json"));
        assert_eq!(
            synced.extension_dir,
            Some(dst.join("chrome_publish_ext"))
        );
        assert_eq!(synced.files_copied, 4);
        assert_eq!(
            fs::read_to_string(dst.join("scripts/chrome_publish_bridge.py")).unwrap(),
            "print('bridge v1')"
        );
        assert_eq!(
            fs::read_to_string(dst.join("chrome_publish_ext/platforms/douyin.js")).unwrap(),
            "// douyin"
        );

        // Same-directory sync must be a clean no-op without truncating files.
        let noop = sync_publish_plugin_bundle(&dst, &dst, "chrome_publish").unwrap();
        assert_eq!(noop.files_copied, 0);
        assert_eq!(
            fs::read_to_string(dst.join("chrome_publish.json")).unwrap(),
            manifest_body
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn run_publish_plugin_parses_last_json_stdout_line() {
        let root = unique_test_dir("colliecut_run_publish_ok");
        fs::create_dir_all(&root).unwrap();
        let publish_json = root.join("publish.json");
        fs::write(&publish_json, r#"{"schema_version":1}"#).unwrap();

        let script = r#"
if [ "$COLLIECUT_CHROME_PROFILE" != "Profile 1" ]; then echo "unexpected env profile: $COLLIECUT_CHROME_PROFILE" >&2; exit 3; fi
if [ "$4" != "Profile 1" ]; then echo "unexpected arg profile: $4" >&2; exit 4; fi
if [ "$3" != "douyin,xiaohongshu" ]; then echo "unexpected platforms: $3" >&2; exit 5; fi
if [ ! -f "$2" ]; then echo "missing manifest arg: $2" >&2; exit 6; fi
printf 'starting bridge in %s...\n' "$1"
printf '{"status":"session_accepted","launch_url":"http://127.0.0.1:9999/launch?token=x","bridge_pid":42,"port":9999,"platforms_queued":["douyin"],"message":"%s"}\n' "$1"
"#;
        let plugin = ColliePluginManifest {
            id: "chrome_publish".into(),
            name: "Chrome Publish".into(),
            name_zh: None,
            category: PluginCategory::Publish,
            version: "1.0.0".into(),
            runtime: PluginRuntime::LocalCli,
            description: String::new(),
            description_zh: None,
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: Some(PluginTransport::Cli {
                command: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    script.into(),
                    "sh".into(),
                    "{{plugin_dir}}".into(),
                    "{{publish_manifest}}".into(),
                    "{{platforms}}".into(),
                    "{{chrome_profile}}".into(),
                ],
                env: BTreeMap::new(),
            }),
            available: true,
            source_path: Some(root.join("chrome_publish.json")),
        };

        let report = run_publish_plugin_with_manifest(
            &plugin,
            &publish_json,
            &["douyin".into(), "xiaohongshu".into()],
            Some("Profile 1"),
        )
        .unwrap();

        assert_eq!(report.plugin_id, "chrome_publish");
        assert_eq!(report.status, "session_accepted");
        assert_eq!(
            report.launch_url.as_deref(),
            Some("http://127.0.0.1:9999/launch?token=x")
        );
        assert_eq!(report.bridge_pid, Some(42));
        assert_eq!(report.port, Some(9999));
        assert_eq!(report.platforms_queued, vec!["douyin".to_string()]);
        assert_eq!(
            report.message.as_deref(),
            Some(root.to_string_lossy().as_ref())
        );
        assert_eq!(report.raw["status"], "session_accepted");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn run_publish_plugin_surfaces_error_on_nonzero_exit_or_malformed_json() {
        let root = unique_test_dir("colliecut_run_publish_err");
        fs::create_dir_all(&root).unwrap();
        let publish_json = root.join("publish.json");
        fs::write(&publish_json, r#"{"schema_version":1}"#).unwrap();

        let make_plugin = |script: &str| ColliePluginManifest {
            id: "chrome_publish".into(),
            name: "Chrome Publish".into(),
            name_zh: None,
            category: PluginCategory::Publish,
            version: "1.0.0".into(),
            runtime: PluginRuntime::LocalCli,
            description: String::new(),
            description_zh: None,
            requires_api_key: false,
            api_key_env: None,
            default_model: None,
            default_base_url: None,
            supports_instruct: false,
            default_instruct: None,
            supports_voice_clone: false,
            voices: vec![],
            transport: Some(PluginTransport::Cli {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                env: BTreeMap::new(),
            }),
            available: true,
            source_path: Some(root.join("chrome_publish.json")),
        };

        let nonzero = make_plugin("echo 'chrome binary missing' >&2; exit 2");
        let err = run_publish_plugin_with_manifest(&nonzero, &publish_json, &[], None).unwrap_err();
        match err {
            SpeechError::Audio(msg) => assert!(msg.contains("chrome binary missing"), "got: {msg}"),
            other => panic!("expected SpeechError::Audio, got {other:?}"),
        }

        let malformed = make_plugin("echo 'not valid json'");
        let err =
            run_publish_plugin_with_manifest(&malformed, &publish_json, &[], None).unwrap_err();
        assert!(
            matches!(err, SpeechError::Parse(_)),
            "expected SpeechError::Parse, got {err:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
