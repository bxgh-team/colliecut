---
name: colliecut-publisher
description: Use when preparing and publishing a finished CollieCut video to Chinese social platforms (Douyin, Xiaohongshu, WeChat Channels, Bilibili) — deriving 9:16 / 3:4 / 16:9 covers, authoring platform-native differentiated copy, enforcing compliance redlines, and launching the publish plugin via prepare_publish_kit and publish_video.
---

# CollieCut Multi-Platform Video Publishing Workflow

## Overview

Never paste identical generic copy across all platforms, and never publish before checking cover crops and short-drama compliance redlines. CollieCut separates **asset preparation** (`prepare_publish_kit`), **AI copy authoring + visual cover inspection**, and **gated plugin launch** (`publish_video`).

**Core Loop:**
`list_plugins(category="publish")` -> `prepare_publish_kit` -> `Inspect Covers & Read lyrics_excerpt / storyboard.json` -> `Author Platform-Differentiated Copy` -> `publish_video(platform_overrides=...)`

> **Hard boundary:** `prepare_publish_kit` and `publish_video` only consume an already-rendered `.mp4` (and optional read-only `.ccut.json` / `storyboard.json` / `.srt`). If no rendered `.mp4` exists yet, render the video first — publishing tools never trigger storyboard compilation or TTS.

## Step 1: Preflight & Prepare Publish Kit

1. Check installed publish plugins via MCP `list_plugins(category="publish")` (or CLI `colliecut --doctor`).
2. Call `prepare_publish_kit`:
   ```json
   {
     "project_path": "/abs/path/to/project_or_ccut_or_storyboard",
     "cover_crop_anchor": "smart"
   }
   ```
   - Omit `project_path` if the project is already open in the active CollieCut host, or pass `video_path` explicitly to target a specific `.mp4`.
   - Generates `<project_dir>/publish/`:
     - `publish.json` (v1.0 canonical manifest; preserves previously authored platform copy unless `overwrite: true`)
     - `publish_summary.md` (human-readable review & checklist)
     - `covers/cover_9x16.jpg` (`1080x1920`), `covers/cover_3x4.jpg` (`1080x1440`), `covers/cover_16x9.jpg` (`1920x1080`)
   - Returns `manifest_path`, `summary_path`, `covers`, `compliance`, `lyrics_excerpt`, `platforms`, and `reused_existing_copy`.

## Step 2: Inspect Covers & Source Context

1. **Visually inspect all generated covers** (`covers["9:16"]`, `covers["3:4"]`, `covers["16:9"]`) with your image-reading tool:
   - Verify no awkward head/seal/title cutoff on `3:4` (`cover_crop_anchor`: try `"top"` if a top seal or portrait head is clipped, or `"center"` for centered cinema frames) and clean side fill on `16:9`.
   - If the hero frame is off, re-run `prepare_publish_kit` with `cover_at_sec=<seconds>` or `cover_crop_anchor="top"|"center"`.
2. **Read `lyrics_excerpt` and `storyboard.json` (if present)** to ground your copy in the video's actual story, hook, mood, and music.

## Step 3: Author Platform-Differentiated Copy & Respect Redlines

Craft native copy per platform inside `platform_overrides` — **never reuse one identical title/body across all 4 platforms**:

| Platform Key | Title Limit | Description / Tags | Primary Cover | Tone & Checklist |
|---|---|---|---|---|
| `douyin` | `<= 30` chars | Description `<= 1000` chars + `#话题` | `9:16` (secondary `3:4`) | Punchy hook or emotional resonance; confirm music/originality declaration |
| `xiaohongshu` | `<= 20` chars | Note body `<= 1000` chars + tags | `3:4` | Editorial/lifestyle note vibe, clean spacing, scannable `#话题` |
| `weixin_channels` | `<= 16` chars | Description `<= 1000` chars | `9:16` | Crisp, warm, shareable to Moments; note login sessions expire easily (scan QR & click HUD retry if prompted) |
| `bilibili` | `<= 80` chars | Unlimited description, `<= 10` tags (each `<= 20` chars), set `category` | `16:9` | Descriptive title + accurate partition/category + self-made (`自制`) tags |

### Mandatory Compliance Redlines (Checked Automatically Before Launch)

1. **Forbidden Short-Drama / Review Tokens:** NEVER include `卷一`, `卷二`, `卷三`, `第一幕`, `第二幕`, `第三幕`, `Act 1`, `Act 2`, `Chapter 1`, `Chapter 2` (or any custom blocklist tokens) anywhere in `title`, `description`, `tags`, or `.srt` subtitles — `publish_video` will block launch and report a compliance error.
2. **AI-Generated Content Declaration (`declared_ai`):** If the video uses AI-generated footage, AI music, or AI voiceover, set `"declared_ai": true` on each platform in `platform_overrides` so `publish.json` and `publish_summary.md` explicitly carry the `确认勾选「AI 辅助生成」声明` checklist item.

## Step 4: Validate & Launch Publish Plugin

Call `publish_video` with the `manifest_path` and your tailored `platform_overrides`:

```json
{
  "manifest_path": "/abs/path/to/publish/publish.json",
  "platforms": ["douyin", "xiaohongshu", "weixin_channels", "bilibili"],
  "platform_overrides": {
    "douyin": {
      "title": "晚风吹过旧街角，这首歌藏了太多回忆",
      "description": "深夜循环的一首小歌，把没说出口的话留在旋律里。#独立音乐 #深夜歌单 #情绪共鸣",
      "tags": ["独立音乐", "深夜歌单", "情绪共鸣"],
      "declared_ai": true
    },
    "xiaohongshu": {
      "title": "深夜单曲循环｜把温柔留给晚风",
      "description": "画面的颗粒感配这句歌词刚好，适合戴上耳机安静听完。\n\n#独立音乐 #复古MV #晚安曲",
      "tags": ["独立音乐", "复古MV", "晚安曲"],
      "declared_ai": true
    },
    "weixin_channels": {
      "title": "把温柔留给晚风",
      "description": "一首适合夜深人静时单曲循环的歌，愿今晚的晚风也温柔对你。",
      "tags": ["音乐", "晚安"],
      "declared_ai": true
    },
    "bilibili": {
      "title": "【原创MV】把温柔留给晚风｜深夜街角慢步调氛围感视觉",
      "description": "作词/视觉整理分享，感谢收看与三连支持！",
      "tags": ["原创MV", "氛围感", "独立音乐", "深夜歌单"],
      "category": "音乐",
      "declared_ai": true
    }
  }
}
```

`publish_video` merges `platform_overrides`, runs the compliance linter, persists updated `publish.json` and `publish_summary.md`, blocks if any error is found, and otherwise launches the registered `publish` plugin. Report `manifest_path`, `summary_path`, `compliance`, and `plugin_report` back to the user (including any login/QR or manual final-submit confirmation required by the browser HUD).
