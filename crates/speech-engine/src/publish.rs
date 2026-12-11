//! Canonical publish manifest (`publish.json` v1.0), compliance linter,
//! custom blocklist loader, lossless re-run merger, and Markdown summary renderer.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const PUBLISH_SCHEMA_VERSION: &str = "1.0";

const BUILTIN_FORBIDDEN_TOKENS: &[&str] = &[
    "卷一",
    "卷二",
    "卷三",
    "第一幕",
    "第二幕",
    "第三幕",
    "act 1",
    "act 2",
    "chapter 1",
    "chapter 2",
];

const AI_DECLARATION_CHECKLIST_ITEM: &str = "确认勾选「AI 辅助生成」声明";
const LARGE_VIDEO_WARNING_BYTES: u64 = 500 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishPlatform {
    Douyin,
    Xiaohongshu,
    WeixinChannels,
    Bilibili,
}

impl PublishPlatform {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Douyin => "douyin",
            Self::Xiaohongshu => "xiaohongshu",
            Self::WeixinChannels => "weixin_channels",
            Self::Bilibili => "bilibili",
        }
    }

    pub fn parse_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "douyin" => Some(Self::Douyin),
            "xiaohongshu" => Some(Self::Xiaohongshu),
            "weixin_channels" => Some(Self::WeixinChannels),
            "bilibili" => Some(Self::Bilibili),
            _ => None,
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Douyin,
            Self::Xiaohongshu,
            Self::WeixinChannels,
            Self::Bilibili,
        ]
    }

    pub fn default_cover_ratio(&self) -> &'static str {
        match self {
            Self::Douyin => "9:16",
            Self::Xiaohongshu => "3:4",
            Self::WeixinChannels => "9:16",
            Self::Bilibili => "16:9",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishManifest {
    pub schema_version: String,
    pub title: String,
    pub project_dir: String,
    pub video: PublishVideoInfo,
    #[serde(default)]
    pub covers: BTreeMap<String, String>,
    #[serde(default)]
    pub compliance: PublishCompliance,
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformPublishSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PublishVideoInfo {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub duration_sec: f64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PublishCompliance {
    pub passed: bool,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformPublishSpec {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub cover_ratio: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_cover_ratio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default)]
    pub declared_ai: bool,
    #[serde(default = "default_true")]
    pub original: bool,
    #[serde(default)]
    pub checklist: Vec<String>,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

struct PlatformLimits {
    max_title_chars: usize,
    max_description_chars: Option<usize>,
    max_tags: Option<usize>,
    max_tag_chars: Option<usize>,
}

fn platform_limits(platform: PublishPlatform) -> PlatformLimits {
    match platform {
        PublishPlatform::Douyin => PlatformLimits {
            max_title_chars: 30,
            max_description_chars: Some(1000),
            max_tags: None,
            max_tag_chars: None,
        },
        PublishPlatform::Xiaohongshu => PlatformLimits {
            max_title_chars: 20,
            max_description_chars: Some(1000),
            max_tags: None,
            max_tag_chars: None,
        },
        PublishPlatform::WeixinChannels => PlatformLimits {
            max_title_chars: 16,
            max_description_chars: Some(1000),
            max_tags: None,
            max_tag_chars: None,
        },
        PublishPlatform::Bilibili => PlatformLimits {
            max_title_chars: 80,
            max_description_chars: None,
            max_tags: Some(10),
            max_tag_chars: Some(20),
        },
    }
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let trimmed = input.trim();
    if max_chars == 0 {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    if max_chars == 1 {
        return trimmed.chars().take(1).collect();
    }
    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn contains_token_boundary(text: &str, token_lower: &str) -> bool {
    let lower = text.to_lowercase();
    let mut start = 0;
    while let Some(rel_idx) = lower[start..].find(token_lower) {
        let idx = start + rel_idx;
        let end = idx + token_lower.len();
        let prev_ok = lower[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let next_ok = lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if prev_ok && next_ok {
            return true;
        }
        if let Some(ch) = lower[idx..].chars().next() {
            start = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    false
}

fn has_ai_checklist_item(checklist: &[String]) -> bool {
    checklist.iter().any(|item| {
        contains_token_boundary(item, "ai")
            || contains_token_boundary(item, "aigc")
            || item.contains("人工智能")
    })
}

/// Build default publish specification for a target platform, respecting its character limits.
pub fn default_platform_spec(
    platform: PublishPlatform,
    title: &str,
    subtitle_or_summary: &str,
    declared_ai: bool,
) -> PlatformPublishSpec {
    let limits = platform_limits(platform);
    let safe_title = truncate_chars(title, limits.max_title_chars);
    let safe_description = match limits.max_description_chars {
        Some(limit) => truncate_chars(subtitle_or_summary, limit),
        None => subtitle_or_summary.trim().to_string(),
    };
    let secondary_cover_ratio = match platform {
        PublishPlatform::Douyin => Some("3:4".to_string()),
        _ => None,
    };
    let mut checklist = match platform {
        PublishPlatform::Douyin => vec![
            "确认音乐/原创声明".to_string(),
            "确认封面裁切与标题无遮挡".to_string(),
        ],
        PublishPlatform::Xiaohongshu => vec![
            "检查 3:4 封面首图裁切".to_string(),
            "确认正文与话题标签格式".to_string(),
        ],
        PublishPlatform::WeixinChannels => vec![
            "视频号登录态易过期，如跳转登录页请扫码后点 HUD 重试".to_string(),
            "确认原创声明与合集".to_string(),
        ],
        PublishPlatform::Bilibili => vec![
            "确认分区与自制标签".to_string(),
            "确认 16:9 封面清晰无裁切".to_string(),
        ],
    };
    if declared_ai && !has_ai_checklist_item(&checklist) {
        checklist.push(AI_DECLARATION_CHECKLIST_ITEM.to_string());
    }

    PlatformPublishSpec {
        enabled: true,
        title: safe_title,
        description: safe_description,
        tags: Vec::new(),
        cover_ratio: platform.default_cover_ratio().to_string(),
        secondary_cover_ratio,
        category: None,
        declared_ai,
        original: true,
        checklist,
        extra: BTreeMap::new(),
    }
}

fn scan_forbidden_tokens(
    field_label: &str,
    text: &str,
    extra_blocklist: &[String],
    errors: &mut Vec<String>,
) {
    if text.trim().is_empty() {
        return;
    }
    let lower = text.to_lowercase();
    for token in BUILTIN_FORBIDDEN_TOKENS {
        if lower.contains(&token.to_lowercase()) {
            errors.push(format!(
                "{field_label} contains forbidden short-drama/review token '{token}'"
            ));
        }
    }
    for custom in extra_blocklist {
        let token = custom.trim();
        if token.is_empty() {
            continue;
        }
        if lower.contains(&token.to_lowercase()) {
            errors.push(format!(
                "{field_label} contains custom blocklist token '{token}'"
            ));
        }
    }
}

/// Builds the combined description + appended `#tag` string matching the browser adapter
/// (`buildDescriptionWithTags` in `adapters/common.js`): trims description, normalizes
/// each non-empty tag with a leading `#`, omits tags already contained in `description`,
/// and joins missing tags separated by `\n\n` when description is non-empty.
fn build_description_with_tags(description: &str, tags: &[String]) -> String {
    let desc = description.trim();
    let missing: Vec<String> = tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(|t| {
            if t.starts_with('#') {
                t.to_string()
            } else {
                format!("#{t}")
            }
        })
        .filter(|tag| !desc.contains(tag.as_str()))
        .collect();
    if missing.is_empty() {
        return desc.to_string();
    }
    let joined = missing.join(" ");
    if desc.is_empty() {
        joined
    } else {
        format!("{desc}\n\n{joined}")
    }
}

/// Lint video/cover files, platform Unicode character limits, forbidden redline tokens
/// (across copy and optional `.srt`), and inject AI declaration checklist reminders.
pub fn lint_publish_manifest(
    manifest: &mut PublishManifest,
    srt_text: Option<&str>,
    extra_blocklist: &[String],
) -> PublishCompliance {
    lint_publish_manifest_for_platforms(manifest, srt_text, extra_blocklist, &[])
}

/// Lint a publish manifest, treating every platform in `forced_active_platforms` as active
/// even if its `enabled` flag in `publish.json` is `false`.
pub fn lint_publish_manifest_for_platforms(
    manifest: &mut PublishManifest,
    srt_text: Option<&str>,
    extra_blocklist: &[String],
    forced_active_platforms: &[String],
) -> PublishCompliance {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if manifest.video.path.trim().is_empty() {
        errors.push("video.path is empty".to_string());
    } else if !Path::new(&manifest.video.path).is_file() {
        errors.push(format!(
            "video file does not exist: {}",
            manifest.video.path
        ));
    }

    if manifest.video.size_bytes > LARGE_VIDEO_WARNING_BYTES {
        warnings.push(format!(
            "video size ({:.1} MB) exceeds 500 MB; browser extension upload may require manual drag-and-drop on low-memory machines",
            manifest.video.size_bytes as f64 / (1024.0 * 1024.0)
        ));
    }

    scan_forbidden_tokens("manifest.title", &manifest.title, extra_blocklist, &mut errors);

    if let Some(srt) = srt_text {
        scan_forbidden_tokens("subtitles.srt", srt, extra_blocklist, &mut errors);
    }

    let mut any_declared_ai = false;

    for (key, spec) in manifest.platforms.iter_mut() {
        scan_forbidden_tokens(
            &format!("platforms.{key}.title"),
            &spec.title,
            extra_blocklist,
            &mut errors,
        );
        scan_forbidden_tokens(
            &format!("platforms.{key}.description"),
            &spec.description,
            extra_blocklist,
            &mut errors,
        );
        for (idx, tag) in spec.tags.iter().enumerate() {
            scan_forbidden_tokens(
                &format!("platforms.{key}.tags[{idx}]"),
                tag,
                extra_blocklist,
                &mut errors,
            );
        }

        let is_active = spec.enabled
            || forced_active_platforms
                .iter()
                .any(|p| p.eq_ignore_ascii_case(key));
        if !is_active {
            continue;
        }

        if spec.cover_ratio.trim().is_empty() {
            errors.push(format!("platforms.{key}.cover_ratio is empty"));
        } else if let Some(cover_path) = manifest.covers.get(&spec.cover_ratio) {
            if !Path::new(cover_path).is_file() {
                errors.push(format!(
                    "platforms.{key} cover file for ratio '{}' does not exist: {cover_path}",
                    spec.cover_ratio
                ));
            }
        } else {
            errors.push(format!(
                "platforms.{key} requires cover ratio '{}' which is missing from covers",
                spec.cover_ratio
            ));
        }

        if let Some(platform) = PublishPlatform::parse_key(key) {
            let limits = platform_limits(platform);
            let title_chars = spec.title.chars().count();
            if title_chars > limits.max_title_chars {
                errors.push(format!(
                    "platforms.{key}.title exceeds max length ({title_chars} > {} chars)",
                    limits.max_title_chars
                ));
            }
            if let Some(max_desc) = limits.max_description_chars {
                let desc_chars = spec.description.chars().count();
                if desc_chars > max_desc {
                    errors.push(format!(
                        "platforms.{key}.description exceeds max length ({desc_chars} > {max_desc} chars)"
                    ));
                } else if matches!(
                    platform,
                    PublishPlatform::Douyin | PublishPlatform::Xiaohongshu
                ) {
                    let combined = build_description_with_tags(&spec.description, &spec.tags);
                    let combined_chars = combined.chars().count();
                    if combined_chars > max_desc {
                        errors.push(format!(
                            "platforms.{key}.description + #tags exceeds max length ({combined_chars} > {max_desc} chars)"
                        ));
                    }
                }
            }
            if let Some(max_tags) = limits.max_tags
                && spec.tags.len() > max_tags
            {
                errors.push(format!(
                    "platforms.{key}.tags exceeds max count ({} > {max_tags})",
                    spec.tags.len()
                ));
            }
            if let Some(max_tag_chars) = limits.max_tag_chars {
                for (idx, tag) in spec.tags.iter().enumerate() {
                    let tag_chars = tag.chars().count();
                    if tag_chars > max_tag_chars {
                        errors.push(format!(
                            "platforms.{key}.tags[{idx}] exceeds max length ({tag_chars} > {max_tag_chars} chars)"
                        ));
                    }
                }
            }
        }

        if spec.declared_ai {
            any_declared_ai = true;
            if !has_ai_checklist_item(&spec.checklist) {
                spec.checklist.push(AI_DECLARATION_CHECKLIST_ITEM.to_string());
            }
        }
    }

    if any_declared_ai {
        warnings.push(
            "检测到已标记 AI 辅助生成内容（declared_ai: true），发布前请确认勾选各平台「AI 生成/辅助声明」"
                .to_string(),
        );
    }

    let compliance = PublishCompliance {
        passed: errors.is_empty(),
        errors,
        warnings,
    };
    manifest.compliance = compliance.clone();
    compliance
}

fn default_blocklist_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("colliecut").join("publish_blocklist.txt"));
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("colliecut")
                .join("publish_blocklist.txt"),
        );
    }
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return Some(
            PathBuf::from(profile)
                .join(".config")
                .join("colliecut")
                .join("publish_blocklist.txt"),
        );
    }
    None
}

/// Load custom blocklist tokens from `~/.config/colliecut/publish_blocklist.txt`
/// (or a specified path), ignoring empty lines and `#` comments.
pub fn load_custom_blocklist(path: Option<&Path>) -> Vec<String> {
    let resolved = match path {
        Some(p) => p.to_path_buf(),
        None => match default_blocklist_path() {
            Some(p) => p,
            None => return Vec::new(),
        },
    };
    let Ok(contents) = fs::read_to_string(resolved) else {
        return Vec::new();
    };
    let mut tokens = Vec::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let s = trimmed.to_string();
        if !tokens.contains(&s) {
            tokens.push(s);
        }
    }
    tokens
}

/// Losslessly merge an existing `publish.json` with a freshly generated manifest:
/// refreshes `video`, `covers`, and `compliance`, while preserving existing authored
/// platform copy (`title`, `description`, `tags`, `checklist`, metadata) unless `overwrite` is true.
pub fn merge_publish_manifest(
    existing: Option<&PublishManifest>,
    fresh: PublishManifest,
    overwrite: bool,
) -> PublishManifest {
    let Some(prev) = existing else {
        return fresh;
    };
    if overwrite {
        return fresh;
    }

    let mut merged = fresh;
    if merged.title.trim().is_empty() && !prev.title.trim().is_empty() {
        merged.title = prev.title.clone();
    }

    for (key, prev_spec) in &prev.platforms {
        if let Some(fresh_spec) = merged.platforms.get_mut(key) {
            fresh_spec.enabled = prev_spec.enabled;
            if !prev_spec.title.is_empty() {
                fresh_spec.title = prev_spec.title.clone();
            }
            if !prev_spec.description.is_empty() {
                fresh_spec.description = prev_spec.description.clone();
            }
            if !prev_spec.tags.is_empty() {
                fresh_spec.tags = prev_spec.tags.clone();
            }
            if !prev_spec.cover_ratio.trim().is_empty() {
                fresh_spec.cover_ratio = prev_spec.cover_ratio.clone();
            }
            if prev_spec.secondary_cover_ratio.is_some() {
                fresh_spec.secondary_cover_ratio = prev_spec.secondary_cover_ratio.clone();
            }
            if prev_spec.category.is_some() {
                fresh_spec.category = prev_spec.category.clone();
            }
            fresh_spec.declared_ai = prev_spec.declared_ai;
            fresh_spec.original = prev_spec.original;
            if !prev_spec.checklist.is_empty() {
                fresh_spec.checklist = prev_spec.checklist.clone();
            }
            for (extra_k, extra_v) in &prev_spec.extra {
                fresh_spec.extra.insert(extra_k.clone(), extra_v.clone());
            }
        } else {
            merged.platforms.insert(key.clone(), prev_spec.clone());
        }
    }

    merged
}

/// Render a human-readable Markdown review summary (`publish_summary.md`).
pub fn render_publish_summary_md(manifest: &PublishManifest) -> String {
    let mut out = String::new();
    out.push_str(&format!("# 发布清单审阅稿：{}\n\n", manifest.title));
    out.push_str(&format!("- **Schema Version:** `{}`\n", manifest.schema_version));
    out.push_str(&format!("- **Project Dir:** `{}`\n", manifest.project_dir));
    out.push_str(&format!(
        "- **Video:** `{}` ({}×{}, {:.1}s, {} bytes)\n",
        manifest.video.path,
        manifest.video.width,
        manifest.video.height,
        manifest.video.duration_sec,
        manifest.video.size_bytes
    ));

    out.push_str("\n## 封面资源 (Covers)\n\n");
    if manifest.covers.is_empty() {
        out.push_str("_无可用封面_\n");
    } else {
        for (ratio, path) in &manifest.covers {
            out.push_str(&format!("- `{ratio}`: `{path}`\n"));
        }
    }

    let status = if manifest.compliance.passed {
        "PASSED"
    } else {
        "FAILED"
    };
    out.push_str(&format!("\n## 合规预检 (Compliance: {status})\n\n"));
    if manifest.compliance.errors.is_empty() {
        out.push_str("- Errors: 无\n");
    } else {
        out.push_str("- **Errors:**\n");
        for err in &manifest.compliance.errors {
            out.push_str(&format!("  - {err}\n"));
        }
    }
    if !manifest.compliance.warnings.is_empty() {
        out.push_str("- **Warnings:**\n");
        for warn in &manifest.compliance.warnings {
            out.push_str(&format!("  - {warn}\n"));
        }
    }

    out.push_str("\n## 平台发布文案 (Platforms)\n");
    for (key, spec) in &manifest.platforms {
        let state = if spec.enabled { "启用" } else { "禁用" };
        out.push_str(&format!("\n### {key} ({state})\n\n"));
        out.push_str(&format!(
            "- **Cover Ratio:** `{}`",
            spec.cover_ratio
        ));
        if let Some(sec) = &spec.secondary_cover_ratio {
            out.push_str(&format!(" (secondary: `{sec}`)"));
        }
        out.push('\n');
        if let Some(cat) = &spec.category {
            out.push_str(&format!("- **Category:** {cat}\n"));
        }
        out.push_str(&format!(
            "- **Flags:** original={}, declared_ai={}\n",
            spec.original, spec.declared_ai
        ));
        out.push_str(&format!(
            "- **Title ({} chars):** {}\n",
            spec.title.chars().count(),
            spec.title
        ));
        if !spec.tags.is_empty() {
            out.push_str(&format!("- **Tags:** {}\n", spec.tags.join(", ")));
        }
        if !spec.description.is_empty() {
            out.push_str("\n**Description:**\n\n```text\n");
            out.push_str(&spec.description);
            if !spec.description.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("```\n");
        }
        if !spec.checklist.is_empty() {
            out.push_str("\n**Checklist:**\n");
            for item in &spec.checklist {
                out.push_str(&format!("- [ ] {item}\n"));
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "colliecut_publish_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_valid_manifest(dir: &Path) -> PublishManifest {
        let video_path = dir.join("demo_MV.mp4");
        fs::write(&video_path, b"dummy mp4").unwrap();
        let cover_9x16 = dir.join("cover_9x16.jpg");
        let cover_3x4 = dir.join("cover_3x4.jpg");
        let cover_16x9 = dir.join("cover_16x9.jpg");
        fs::write(&cover_9x16, b"jpg").unwrap();
        fs::write(&cover_3x4, b"jpg").unwrap();
        fs::write(&cover_16x9, b"jpg").unwrap();

        let mut covers = BTreeMap::new();
        covers.insert("9:16".to_string(), cover_9x16.to_string_lossy().into_owned());
        covers.insert("3:4".to_string(), cover_3x4.to_string_lossy().into_owned());
        covers.insert("16:9".to_string(), cover_16x9.to_string_lossy().into_owned());

        let mut platforms = BTreeMap::new();
        for &p in PublishPlatform::all() {
            platforms.insert(
                p.as_str().to_string(),
                default_platform_spec(p, "生日快乐", "有爱的日子天天快乐", false),
            );
        }

        PublishManifest {
            schema_version: PUBLISH_SCHEMA_VERSION.to_string(),
            title: "生日快乐".to_string(),
            project_dir: dir.to_string_lossy().into_owned(),
            video: PublishVideoInfo {
                path: video_path.to_string_lossy().into_owned(),
                width: 1080,
                height: 1920,
                duration_sec: 120.0,
                size_bytes: 9,
            },
            covers,
            compliance: PublishCompliance {
                passed: true,
                errors: Vec::new(),
                warnings: Vec::new(),
            },
            platforms,
        }
    }

    #[test]
    fn lint_counts_unicode_chars_not_utf8_bytes() {
        let dir = unique_temp_dir("unicode");
        let mut manifest = make_valid_manifest(&dir);

        // 19 Chinese chars = 57 UTF-8 bytes, must PASS Xiaohongshu's <= 20 char limit.
        let title_19 = "一二三四五六七八九十一二三四五六七八九";
        assert_eq!(title_19.chars().count(), 19);
        assert_eq!(title_19.len(), 57);
        manifest
            .platforms
            .get_mut("xiaohongshu")
            .unwrap()
            .title = title_19.to_string();

        let res_ok = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(res_ok.passed, "expected 19 chars to pass: {:?}", res_ok.errors);
        assert!(res_ok.errors.is_empty());

        // 21 Chinese chars = 63 UTF-8 bytes, must FAIL Xiaohongshu's <= 20 char limit.
        let title_21 = "一二三四五六七八九十一二三四五六七八九十一";
        assert_eq!(title_21.chars().count(), 21);
        manifest
            .platforms
            .get_mut("xiaohongshu")
            .unwrap()
            .title = title_21.to_string();

        let res_fail = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(!res_fail.passed);
        assert!(
            res_fail
                .errors
                .iter()
                .any(|e| e.contains("xiaohongshu") && e.contains("20")),
            "expected xiaohongshu title-length error, got: {:?}",
            res_fail.errors
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lint_blocks_short_drama_tokens_in_copy_and_srt() {
        let dir = unique_temp_dir("short_drama");
        let mut manifest = make_valid_manifest(&dir);

        // Clean titles/copy, but SRT contains "第一幕 深夜街头"
        let srt = "1\n00:00:01,000 --> 00:00:04,000\n第一幕 深夜街头\n";
        let res_srt = lint_publish_manifest(&mut manifest, Some(srt), &[]);
        assert!(!res_srt.passed);
        assert!(
            res_srt.errors.iter().any(|e| e.contains("第一幕")),
            "expected SRT forbidden token error, got: {:?}",
            res_srt.errors
        );

        // Title contains "卷一"
        let mut manifest2 = make_valid_manifest(&dir);
        manifest2.platforms.get_mut("douyin").unwrap().title = "卷一 晚风".to_string();
        let res_title = lint_publish_manifest(&mut manifest2, None, &[]);
        assert!(!res_title.passed);
        assert!(
            res_title.errors.iter().any(|e| e.contains("卷一")),
            "expected title forbidden token error, got: {:?}",
            res_title.errors
        );

        // Case-insensitive English token in description ("Act 1")
        let mut manifest3 = make_valid_manifest(&dir);
        manifest3
            .platforms
            .get_mut("bilibili")
            .unwrap()
            .description = "Opening Act 1 scene".to_string();
        let res_eng = lint_publish_manifest(&mut manifest3, None, &[]);
        assert!(!res_eng.passed);
        assert!(
            res_eng.errors.iter().any(|e| e.to_lowercase().contains("act 1")),
            "expected case-insensitive act 1 error, got: {:?}",
            res_eng.errors
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lint_respects_custom_blocklist_and_ai_checklist() {
        let dir = unique_temp_dir("custom_ai");
        let blocklist_path = dir.join("publish_blocklist.txt");
        fs::write(
            &blocklist_path,
            "# user custom blocklist\n\n绝对违禁词\n  测试敏感词  \n",
        )
        .unwrap();

        let custom_words = load_custom_blocklist(Some(&blocklist_path));
        assert_eq!(custom_words, vec!["绝对违禁词", "测试敏感词"]);

        let mut manifest = make_valid_manifest(&dir);
        for spec in manifest.platforms.values_mut() {
            spec.declared_ai = true;
            spec.checklist.clear();
        }
        manifest
            .platforms
            .get_mut("douyin")
            .unwrap()
            .description = "这里出现了测试敏感词需要拦截".to_string();

        let res1 = lint_publish_manifest(&mut manifest, None, &custom_words);
        assert!(!res1.passed);
        assert!(res1.errors.iter().any(|e| e.contains("测试敏感词")));

        let ai_items_first: Vec<usize> = manifest
            .platforms
            .values()
            .map(|s| {
                s.checklist
                    .iter()
                    .filter(|c| c.contains("AI"))
                    .count()
            })
            .collect();
        assert!(ai_items_first.iter().all(|&count| count == 1));

        // Repeat lint must not duplicate AI checklist item
        manifest
            .platforms
            .get_mut("douyin")
            .unwrap()
            .description = "干净文案".to_string();
        let res2 = lint_publish_manifest(&mut manifest, None, &custom_words);
        assert!(res2.passed, "expected clean copy to pass: {:?}", res2.errors);
        let ai_items_second: Vec<usize> = manifest
            .platforms
            .values()
            .map(|s| {
                s.checklist
                    .iter()
                    .filter(|c| c.contains("AI"))
                    .count()
            })
            .collect();
        assert!(ai_items_second.iter().all(|&count| count == 1));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lint_ai_checklist_checks_word_boundaries() {
        let dir = unique_temp_dir("ai_boundaries");
        let mut manifest = make_valid_manifest(&dir);

        // "Verify original claim" contains "ai" inside "claim" — must NOT suppress AI injection
        {
            let douyin = manifest.platforms.get_mut("douyin").unwrap();
            douyin.declared_ai = true;
            douyin.checklist = vec!["Verify original claim".to_string()];
        }
        // "AI生成声明" and "AI 辅助" DO represent AI declaration — must NOT duplicate
        {
            let xhs = manifest.platforms.get_mut("xiaohongshu").unwrap();
            xhs.declared_ai = true;
            xhs.checklist = vec!["AI生成声明".to_string()];
        }
        {
            let wx = manifest.platforms.get_mut("weixin_channels").unwrap();
            wx.declared_ai = true;
            wx.checklist = vec!["AI 辅助".to_string()];
        }

        let res = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(res.passed, "expected valid manifest: {:?}", res.errors);

        let douyin_cl = &manifest.platforms["douyin"].checklist;
        assert_eq!(douyin_cl.len(), 2, "expected AI item injected alongside 'Verify original claim': {douyin_cl:?}");
        assert!(douyin_cl.iter().any(|c| c == AI_DECLARATION_CHECKLIST_ITEM));

        let xhs_cl = &manifest.platforms["xiaohongshu"].checklist;
        assert_eq!(xhs_cl, &vec!["AI生成声明".to_string()]);

        let wx_cl = &manifest.platforms["weixin_channels"].checklist;
        assert_eq!(wx_cl, &vec!["AI 辅助".to_string()]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_preserves_authored_copy_unless_overwrite() {
        let dir = unique_temp_dir("merge");
        let mut existing = make_valid_manifest(&dir);
        {
            let xhs = existing.platforms.get_mut("xiaohongshu").unwrap();
            xhs.title = "手工精修标题".to_string();
            xhs.description = "手工精修正文".to_string();
            xhs.tags = vec!["低速滑行".to_string(), "原创MV".to_string()];
        }
        existing.video.size_bytes = 100;

        let mut fresh = make_valid_manifest(&dir);
        fresh.video.size_bytes = 9999;
        fresh.video.duration_sec = 200.0;
        fresh.covers.insert("3:4".to_string(), "/new/cover_3x4.jpg".to_string());
        fresh.compliance = PublishCompliance {
            passed: false,
            errors: vec!["refreshed compliance".to_string()],
            warnings: Vec::new(),
        };
        {
            let xhs_fresh = fresh.platforms.get_mut("xiaohongshu").unwrap();
            xhs_fresh.title = "默认标题".to_string();
            xhs_fresh.description = "默认正文".to_string();
            xhs_fresh.tags = vec![];
        }

        let merged = merge_publish_manifest(Some(&existing), fresh.clone(), false);
        assert_eq!(merged.video.size_bytes, 9999);
        assert_eq!(merged.video.duration_sec, 200.0);
        assert_eq!(merged.covers.get("3:4").unwrap(), "/new/cover_3x4.jpg");
        assert!(!merged.compliance.passed);
        assert_eq!(merged.compliance.errors, vec!["refreshed compliance"]);
        let xhs_merged = merged.platforms.get("xiaohongshu").unwrap();
        assert_eq!(xhs_merged.title, "手工精修标题");
        assert_eq!(xhs_merged.description, "手工精修正文");
        assert_eq!(
            xhs_merged.tags,
            vec!["低速滑行".to_string(), "原创MV".to_string()]
        );

        let overwritten = merge_publish_manifest(Some(&existing), fresh, true);
        let xhs_overwritten = overwritten.platforms.get("xiaohongshu").unwrap();
        assert_eq!(xhs_overwritten.title, "默认标题");
        assert_eq!(xhs_overwritten.description, "默认正文");
        assert!(xhs_overwritten.tags.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn publish_schema_json_is_valid_and_matches_struct_keys() {
        let schema_str = include_str!("../../../schemas/publish.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(schema_str).expect("publish.schema.json must be valid JSON");

        assert_eq!(
            schema.get("$schema").and_then(|v| v.as_str()),
            Some("https://json-schema.org/draft/2020-12/schema")
        );

        let required_keys: Vec<&str> = schema["required"]
            .as_array()
            .expect("top-level required must be array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();

        let dir = unique_temp_dir("schema");
        let manifest = make_valid_manifest(&dir);
        let serialized = serde_json::to_value(&manifest).unwrap();
        let obj = serialized.as_object().unwrap();

        for key in &required_keys {
            assert!(
                obj.contains_key(*key),
                "serialized PublishManifest missing schema required key '{key}'"
            );
        }
        assert_eq!(required_keys.len(), obj.len());

        let platforms_props = schema["properties"]["platforms"]["properties"]
            .as_object()
            .unwrap();
        for &p in PublishPlatform::all() {
            assert!(
                platforms_props.contains_key(p.as_str()),
                "schema missing platform '{}'",
                p.as_str()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lint_checks_platform_limits_and_missing_files() {
        let dir = unique_temp_dir("limits_files");
        let mut manifest = make_valid_manifest(&dir);

        // Remove video file and one cover file
        fs::remove_file(&manifest.video.path).unwrap();
        let xhs_cover = manifest.covers.get("3:4").unwrap().clone();
        fs::remove_file(&xhs_cover).unwrap();

        // Exceed Douyin title (30), Weixin title (16), Bilibili tags count (10) & tag length (20)
        manifest.platforms.get_mut("douyin").unwrap().title = "a".repeat(31);
        manifest.platforms.get_mut("weixin_channels").unwrap().title = "微".repeat(17);
        let bili = manifest.platforms.get_mut("bilibili").unwrap();
        bili.title = "b".repeat(81);
        bili.tags = (0..11).map(|i| format!("tag{i}")).collect();
        bili.tags[0] = "标".repeat(21);

        let res = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(!res.passed);
        assert!(res.errors.iter().any(|e| e.contains("video")));
        assert!(res.errors.iter().any(|e| e.contains("xiaohongshu") && e.contains("cover")));
        assert!(res.errors.iter().any(|e| e.contains("douyin") && e.contains("30")));
        assert!(res.errors.iter().any(|e| e.contains("weixin_channels") && e.contains("16")));
        assert!(res.errors.iter().any(|e| e.contains("bilibili") && e.contains("80")));
        assert!(res.errors.iter().any(|e| e.contains("bilibili") && e.contains("10")));
        assert!(res.errors.iter().any(|e| e.contains("bilibili") && e.contains("20")));

        let md = render_publish_summary_md(&manifest);
        assert!(md.contains("生日快乐"));
        assert!(md.contains("douyin"));
        assert!(md.contains("FAILED"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lint_checks_combined_description_and_tags_length_for_douyin_and_xhs() {
        let dir = unique_temp_dir("combined_desc_tags");
        let mut manifest = make_valid_manifest(&dir);

        // Description is 995 chars (<= 1000 alone), but appending "\n\n#原创音乐 #低速滑行"
        // pushes combined length to 995 + 2 + 11 = 1008 > 1000 chars.
        {
            let douyin = manifest.platforms.get_mut("douyin").unwrap();
            douyin.description = "风".repeat(995);
            douyin.tags = vec!["原创音乐".to_string(), "低速滑行".to_string()];
        }
        {
            let xhs = manifest.platforms.get_mut("xiaohongshu").unwrap();
            xhs.description = "夜".repeat(996);
            xhs.tags = vec!["#深夜歌单".to_string()];
        }

        let res = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(!res.passed);
        assert!(
            res.errors
                .iter()
                .any(|e| e.contains("douyin") && e.contains("#tags") && e.contains("1000")),
            "expected douyin combined description + #tags error, got: {:?}",
            res.errors
        );
        assert!(
            res.errors
                .iter()
                .any(|e| e.contains("xiaohongshu") && e.contains("#tags") && e.contains("1000")),
            "expected xiaohongshu combined description + #tags error, got: {:?}",
            res.errors
        );

        // If the tag is already embedded in description and total <= 1000, it must pass.
        {
            let douyin = manifest.platforms.get_mut("douyin").unwrap();
            douyin.description = format!("{} #原创音乐", "风".repeat(990));
            douyin.tags = vec!["原创音乐".to_string()];
        }
        {
            let xhs = manifest.platforms.get_mut("xiaohongshu").unwrap();
            xhs.description = "短正文".to_string();
            xhs.tags = vec!["深夜歌单".to_string()];
        }
        let res_ok = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(
            res_ok.passed,
            "expected embedded/short tags to pass, got: {:?}",
            res_ok.errors
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lint_for_platforms_validates_disabled_platform_when_explicitly_targeted() {
        let dir = unique_temp_dir("forced_active");
        let mut manifest = make_valid_manifest(&dir);

        {
            let xhs = manifest.platforms.get_mut("xiaohongshu").unwrap();
            xhs.enabled = false;
            xhs.title = "超".repeat(25); // exceeds Xiaohongshu's 20-char limit
        }

        // Standard lint skips disabled xiaohongshu
        let res_default = lint_publish_manifest(&mut manifest, None, &[]);
        assert!(
            res_default.passed,
            "disabled platform should be skipped by default: {:?}",
            res_default.errors
        );

        // Targeting xiaohongshu explicitly must lint it as active without mutating `enabled`
        let res_forced = lint_publish_manifest_for_platforms(
            &mut manifest,
            None,
            &[],
            &["xiaohongshu".to_string()],
        );
        assert!(!res_forced.passed);
        assert!(
            res_forced
                .errors
                .iter()
                .any(|e| e.contains("xiaohongshu") && e.contains("20")),
            "expected xiaohongshu title limit error when targeted, got: {:?}",
            res_forced.errors
        );
        assert!(
            !manifest.platforms["xiaohongshu"].enabled,
            "enabled flag in manifest should not be mutated"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
