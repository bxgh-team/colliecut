---
name: colliecut-video-editor
description: Use when editing, assembling, cutting, color grading, adding voiceover/captions, removing watermarks, searching/remembering footage in the Global Asset Library, or producing promo/story/social videos using CollieCut (declarative storyboard.json, native SVG brand_frame/story_card templates, CLI surgical patch & smart-render, or 74 MCP tools), from raw footage and creative brief to verified final render.
---

# CollieCut AI-Native Video Editing Workflow

## Overview

Think and work like a senior commercial film editor wielding a programmable Rust + GPU video compiler. Never drop raw footage blindly onto a timeline without seeing every frame, never guess watermark coordinates without the `0.1` UV grid, and never deliver a render without visually auditing the output.

**Core Loop:**
`Preflight (--doctor)` -> `Visual Audit (--contact-sheet --grid)` -> `Decision Gates` -> `Declarative Storyboard (storyboard.json -> --build / apply_storyboard)` -> `Visual & Audio QC` -> `Delivery`

## When to Use

- Turning raw clips, photos, or screen recordings into a promo, documentary, tutorial, vlog, or social reel in CollieCut.
- Re-cutting, dubbing (TTS voiceover), removing watermarks (GPU Delogo), or reframing (16:9 / 9:16 / 1:1 / 4:5) an existing `.ccut.json` project.
- Driving CollieCut headlessly via CLI (`colliecut --build`, `--smart-render`, `--inspect-at`, `--patch`, `--preview-range`, `--gui-mode review|live`, `--contact-sheet`, `library`, `templates`, `render-template`, `--doctor`) or live via its 74 MCP tools (`colliecut --mcp`).

For specialized formats, also check sibling skills:
- `colliecut-product-promo` — SaaS/app launch trailers & feature showcases.
- `colliecut-talking-head` — podcast/interview silence removal, 9:16 auto-reframe & karaoke shorts.
- `colliecut-remotion-bridge` — compositing Remotion/HTML motion graphics with real footage in CollieCut.

## Phase 1: Preflight & Visual Footage Audit (Mandatory)

Never pick timestamps or Delogo boxes from filenames alone.

1. **Preflight environment & plugins:**
   - CLI: run `colliecut --doctor` (returns JSON with GPU status, ASR backend, MLX runtime, `recommended_tts_plugin`, and all 16+ TTS/Delogo plugins).
   - MCP: call `get_project`, `list_media`, and `list_plugins`.
2. **Inspect every candidate clip with the `0.1` UV Coordinate Grid:**
   - CLI:
     ```bash
     colliecut --contact-sheet <video.mp4> --count 6 --grid --out /tmp/clip_grid.jpg
     ```
     Then inspect `/tmp/clip_grid.jpg` directly with your image-reading tool.
   - MCP: call `look_at_media(asset_id="<id>", frames=6, grid=true)` and `analyze_media(asset_id="<id>")`.
3. **Read exact visual metadata from the gridded sheet:**
   - Best hero timestamp windows (`source_start` / duration) and camera motion.
   - **Exact normalized `[x, y, w, h]` Delogo coordinates** directly off the `.2/.4/.6/.8` amber grid & `.5` cyan centerlines (e.g., top-right corner logo = `x: 0.80, y: 0.02, w: 0.19, h: 0.10`).
   - Burned-in bottom subtitles (note whether to overscan crop with `scale: 1.18..1.35, y: 0.04`).
   - Record notes via `note_media` when working in an MCP session, or persist cross-project mood tags, Delogo coordinates, and favorite clip ranges via `colliecut library remember` / MCP `library_remember`.
4. **Global Asset Library & Path-Independent Memory (Zero-Copy Cross-Project Reuse):**
   - CollieCut maintains a zero-copy local SQLite FTS5 asset library (`asset_library.sqlite`) with a customizable cross-platform default directory (macOS `~/Movies/CollieCut/Library`, Windows `%USERPROFILE%\Videos\CollieCut\Library`, Linux `$XDG_VIDEOS_DIR/CollieCut/Library` or `~/Videos/CollieCut/Library`, overridable via `COLLIECUT_LIBRARY_DIR`, `colliecut library config --default-dir <DIR>`, MCP `library_config`, or the GUI Media Bin `Library` tab).
   - **CLI workflow:**
     ```bash
     colliecut library config [--default-dir <DIR>] [--reset-default]
     colliecut library add [<DIR>] [--label "禅意素材库"]
     colliecut library scan [<DIR>] [--fast]
     colliecut library search "竹林" --orientation landscape --has-delogo --limit 20
     colliecut library remember <FILE> --tags "禅意,微距" --notes "竹叶水滴" \
       --delogos '[{"x":0.80,"y":0.02,"w":0.19,"h":0.10,"mode":"edge_inpaint"}]' \
       --range 2.0:7.5:水滴落下
     ```
   - **MCP workflow (5 dedicated tools):** `library_config`, `library_add_root`, `library_scan`, `library_search`, and `library_remember`. Unspecified download directories (`colliecut --search-media`, MCP `download_media`, GUI URL download) default to `<effective_default_library_dir>/downloads` and auto-index on save.
   - **Automatic Delogo Inheritance & `library://` Shot Paths:**
     - `storyboard.json` `shots[].path` accepts `"library://<filename-or-query>"` for zero-copy direct referencing without duplicating files into each project's `media/`.
     - Memory is keyed by `fast_content_hash` (file length + first/last 64 KiB), so moving, renaming, or copying a clip still hits its saved `delogos[]`, `ranges[]`, and `mood_tags`.
     - Whenever a shot omits explicit `delogo`/`delogos`, `storyboard.json` (`inherit_delogo: true` by default — set `"inherit_delogo": false` per shot to opt out), MCP `add_clip` (`inherit_delogo: true` by default), and GUI timeline insertion (`append` / drag-and-drop) all automatically inherit remembered `delogos[]` in 1 atomic Undo step.

## Phase 2: Interactive Decision Gates (Ask Before Deciding)

Whenever a creative or provider fork is unspecified by the user, **combine all open gates into one concise multiple-choice round** before compiling:

| Gate | Ask when unspecified | Recommended default |
|---|---|---|
| **Narrative & Length** | Promo vs documentary vs tutorial? Target duration? | 3-Act structure (Hook / Body / Endcard), 30–45s |
| **Aspect Ratio** | 16:9 landscape vs 9:16 vertical vs 1:1 square? | 16:9 1080p for promos/demos; 9:16 for vertical feeds |
| **Voiceover Engine** | Offer currently `ready: true` TTS plugins from `--doctor` / `list_plugins` (`qwen3_tts_mlx`, `kokoro_tts_mlx`, `edge_neural`, `aliyun_dashscope`, `cosyvoice_local`, `indextts2_local`, `fish_speech_local`). | `recommended_tts_plugin` from `--doctor` (prefer `qwen3_tts_mlx` with tailored `instruct` emotion prompt on Apple Silicon) |
| **Watermark & Subtitle Cleanup** | GPU Delogo (`edge_inpaint` / `soft_blur` / `mosaic`) vs subtle overscan crop? | `edge_inpaint` for corner/floating logos + gentle crop for burned-in subtitles |
| **Color Look & Captions** | Built-in 3D LUT film look (`warm_film`, `golden_hour`, `film_print`, `teal_and_orange`, `pastel`, `bleach_bypass`, `mono`, `cool_night`) & captions/subtitles? | `warm_film` or `golden_hour`, karaoke captions (or native `subtitles` `.srt`/`.lrc` for MVs), `-14 LUFS` + `-10 dB` ducked BGM |

Skip any gate the user already answered explicitly.

## Phase 3: Declarative Storyboard-First Assembly (Preferred — Storyboard 2.0)

Instead of issuing 40+ error-prone imperative timeline tool calls, author a single Git-versionable **`storyboard.json`** (validated by `schemas/storyboard.schema.json`) and compile it deterministically with **guaranteed zero voiceover overlap**:

- **`cover` & `--cover` (Automatic Video Homepage Poster, `v0.5.1`)** — every `--build --render output.mp4` automatically emits `<output>.cover.jpg` (inheriting the exact GPU 3D LUT, grain, vignette, letterbox, and clean title/subtitle without competing lyrics). Customize via `"cover": { "at": 74.0, "title": "...", "subtitle": "...", "font": "Songti SC" }` or render standalone via `--cover cover.jpg`.
- **`subtitles` & `title_cards` (MV / Documentary Native Dual-Line Typography, `v0.11+`)** — load independent timed `.srt` or `.lrc` lyrics/subtitles as single-clip atomic dual-line subtitles (`"preset": "retro_poster_1964" | "bilingual_cinema" | "editorial_minimal"`, `"shadow_opacity": 0.0` for flat print, `"letter_spacing"`, `"stroke_color"`/`"stroke_width"`, `"layout": "split_columns"` for automatic `< 1px` phrase-aligned pinyin/bilingual columns, `"sub_line"`, offline `"auto_pinyin": { "enabled": true, "case": "upper", "overrides": {...} }`, `"long_line_scale"`, `"bg_band"` with `full_width`/`fixed_y_range`/`pill`, and beat/range `"zones"`) plus cross-beat `"title_cards"` — zero external Swift/Python/Pillow post-processing scripts needed. Dual-line `.srt` cues automatically split into primary + locked `sub_line`.
- **`--align-lyrics` & `--search-media`** — use `colliecut --align-lyrics song.m4a --lyrics lyrics.txt --lang zh --out lyrics.srt` (powered by local WhisperKit/whisper.cpp + global character DP) to auto-time unaligned lyrics, and `colliecut --search-media "beijing night" --orientation landscape --limit 6 --out candidates.jpg` (downloads default to `<effective_default_library_dir>/downloads` and auto-index into the Global Asset Library unless `--download-dir` is passed) to retrieve stock clips + a visual candidate contact sheet in one command.
- **`library://` & `inherit_delogo` (Global Asset Library Integration)** — reference indexed footage directly via `"path": "library://05_竹叶水滴微距慢镜.mp4"` (zero-copy) and automatically inherit remembered `delogos[]` from `asset_memory` by content hash (set `"inherit_delogo": false` on a shot to disable).
- **`fit_mode` & `blur_radius` (GPU-Native Vertical Framing, `v0.4.0`)** — when placing 16:9 or 4:3 footage with important lyrics/subtitles/full-frame composition onto a `9:16` vertical canvas, set `"fit_mode": "contain_blurred_bg"` on the shot instead of cropping or writing external Python/FFmpeg letterboxing scripts. The WGSL shader renders a 17-tap radial Gaussian bokeh background + 100% uncropped foreground in one GPU pass.
- **Content-Addressed TTS Cache (`v0.4.0`)** — `--build` automatically caches synthesized voiceover WAV + transcript JSON by 128-bit FNV-1a hash (`tts_cache_hits` / `tts_cache_misses`), so tweaking one beat never re-synthesizes unchanged lines.
- **`delogos: [...]`** — erase up to **4 simultaneous watermarks/logos per shot** in one WGSL GPU pass (e.g. top-left AI tag + top-right platform watermark).
- **`source_end`** — hard source-out boundary guard on any shot; prevents clips from accidentally spilling past the intended scene window (auto-adjusts speed & logs a compile warning).
- **`brand_frame` & `story_card` Parametric SVG Templates (`v0.6.4`)** — zero external Swift/Pillow scripts! Declare persistent portrait letterbox frames and multi-line story/prologue cards directly in `storyboard.json` using CollieCut's built-in Rust OpenType-measured SVG template engine (or external `<id>.json` + `<id>.svg` templates in `<project_dir>/templates/` or the global templates directory):
  - Top-level **`brand_frame`** (default track `V2`, auto-extending via `"duration": "auto"` or starting cleanly after a prologue via `"start_after_beat": 1`):
    ```json
    "brand_frame": {
      "template": "cinema_frame",
      "preset": "cream",
      "start_after_beat": 1,
      "duration": "auto",
      "params": {
        "eyebrow": "STUDIO  ·  SHORT FILM",
        "title": "My Film Title",
        "subtitle": "Optional subtitle",
        "motto": "Bottom editorial motto",
        "seal_text": ""
      }
    }
    ```
    Presets: `"cream"`, `"dark"`, `"minimal"`. Supports adaptive title sizing + optional 2×2 stamp seal (`seal_text`, up to 4 chars; omitted when empty).
  - Beat-level **`story_card`** (inside `beats[].shots` or `beats[].overlays` with `"template": "story_card"`):
    - `"preset": "paper_prologue"` — full-bleed cream/dark letterpress card (works on `9:16`, `16:9`, `1:1`, `4:5`) with eyebrow, auto-wrapped `lines`, optional `seal_text`/`motto`.
    - `"preset": "cinema_scrim"` — portrait translucent dark scrim (`scrim_opacity`, default `0.58`; optional `scrim_gradient: true` vertical gradient & `text_stroke`) inside the centered `16:9` window with champagne-gold eyebrow & centered poetic `lines` over video footage. Supports `transparent_matte: true` (auto-enabled by `storyboard.json` whenever top-level `brand_frame` is present) so top/bottom cream or dark brand frames stay 100% visible.
  - **CLI & MCP Template Workflow**:
    - Discover templates & typed schemas: `colliecut templates [--project-dir <DIR>]` (MCP: `list_templates`).
    - Preview/render standalone `.png`/`.svg`: `colliecut render-template cinema_frame --preset cream --params '{"title":"Hello"}' --out /tmp/preview.png` (MCP: `render_template`).
    - Live/surgical editing on existing `.ccut.json` projects: MCP `add_template_clip` & `update_clip_template` (or CLI `--patch` with `template_preset`/`template_params`, or CollieCut GUI Inspector's in-place SVG Template editor) — automatically regenerates a content-hashed SVG to bust GPU & Smart-Render caches in 1 atomic Undo step.
- **`overlays: [...]` & Native Cross-Platform SVG (`v0.6.3`)** — declarative `V2`/`V3` PNG/SVG badges, transparent cinema frames, stamps/seals, PiP videos, or Chroma-Key (`#00B140`) graphics on any beat. Both `shots` and `overlays` accept `.svg`/`.svgz` files, inline `"svg": "<svg ...>...</svg>"` XML, OR parametric `"template"` bindings rendered natively by CollieCut's built-in pure-Rust `resvg` engine with automatic cross-platform CJK font fallback (`Songti SC` / `PingFang SC` / `Kaiti SC` ↔ `Source Han` / `Noto CJK` / `Microsoft YaHei` / `SimSun`). Use `colliecut render-svg card.svg --out preview.png` or `colliecut render-template ... --out preview.png` to visually inspect any SVG card. **NEVER write macOS-only `.swift`/`osascript` or OS-dependent Python Pillow/Playwright scripts to draw graphic overlays or title cards** — always use CollieCut's built-in SVG / parametric template engine so every workflow works identically on macOS, Windows, and Linux.
- **`sfx`** — beat-level or shot-level sound effects on `A4`/`A5+` (external file `path` OR built-in pure-Rust 48kHz stereo presets: `"whoosh"`, `"riser"`, `"pop"`, `"chime"`).
- **`captions.preset`** — 4 studio caption presets: `"cinema_minimal"` (sleek A24/Keynote tracking + shadow), `"viral_pop"` (bold Shorts karaoke + `1.12x` word pop), `"clean_box"` (frosted rounded lower-third pill), `"editorial_gold"` (warm ivory + burnished gold ribbon). Master export bus automatically applies a `-1.5 dBFS` 4× oversampled True-Peak Limiter.

```json
{
  "$schema": "./schemas/storyboard.schema.json",
  "name": "My Film",
  "aspect": "16:9",
  "fps": 60,
  "look": "golden_hour",
  "tts": {
    "provider": "custom_plugin",
    "plugin_id": "qwen3_tts_mlx",
    "voice": "Vivian",
    "speed": 1.05,
    "instruct": "温暖克制的商业宣传片解说女声，吐字清晰"
  },
  "bgm": { "path": "./bgm.mp3", "gain_db": -12.0, "fade_in": 0.4, "fade_out": 1.2 },
  "captions": { "enabled": true, "size": 48, "y": 0.86, "highlight": true },
  "normalize_lufs": -14.0,
  "duck_bgm_db": -10.0,
  "beats": [
    {
      "marker": "Act 1 Hook",
      "lead_pad": 0.18,
      "tail_breath": 0.35,
      "voiceover": "一份 JSON 分镜，直接编译出 60 帧电影感成片。",
      "title": { "text": "CollieCut", "size": 68, "x": 0.5, "y": 0.16, "bold": true },
      "overlays": [
        { "path": "./badge.png", "scale": 0.16, "x": 0.40, "y": 0.36, "opacity": 0.92 }
      ],
      "sfx": { "preset": "whoosh", "offset": 0.0, "gain_db": -8.0 },
      "shots": [
        {
          "path": "./hero.mp4",
          "source_start": 12.0,
          "source_end": 18.5,
          "scale": 1.08,
          "zoom": "in",
          "delogos": [
            { "x": 0.0, "y": 0.0, "w": 0.24, "h": 0.07, "mode": "edge_inpaint" },
            { "x": 0.80, "y": 0.02, "w": 0.19, "h": 0.10, "mode": "edge_inpaint" }
          ]
        }
      ]
    }
  ]
}
```

**Compile & Render in one step (with Smart Segment Render & optional Live Review GUI):**
- **CLI (Initial Build + Smart Segment Cache + Live Review Window):**
  ```bash
  colliecut --build storyboard.json \
    --critique-fix \
    --save-out project.ccut.json \
    --srt subtitles.srt \
    --smart-render \
    --render output.mp4 \
    --gui-mode review
  ```
  *(Pass `--gui-mode headless` or omit it for silent batch/CI runs; pass `--gui-mode review` when the user wants to visually inspect the timeline live.)*
- **Surgical Timestamp Iterations (NEVER rebuild from scratch for localized fixes!):**
  When the user says *"fix something at 28s"* or sends Review Pins:
  1. Inspect exact clip IDs and frame at the timestamp:
     ```bash
     colliecut --project project.ccut.json --inspect-at 28.0 --out /tmp/check_28s.jpg
     ```
     (Or MCP: `inspect_at(time=28.0, include_frame=true)`.)
  2. Patch only the target clip in-place (auto-seeks the live Review GUI playhead to that frame):
     ```bash
     colliecut --project project.ccut.json \
       --patch '{"clip_id":"clip_3","fit_mode":"contain_blurred_bg","title_text":"Updated"}'
     ```
     (Or MCP: `patch_clip(clip_id="clip_3", fit_mode="contain_blurred_bg", ...)`.)
  3. Fast 1–2s local preview of just the edited range:
     ```bash
     colliecut --project project.ccut.json --preview-range 26.5:30.0 --render /tmp/preview_28s.mp4
     ```
     (Or MCP: `preview_range(start=26.5, end=30.0, output_path="/tmp/preview_28s.mp4")`.)
  4. Re-export the full video via `--smart-render` (hashes every segment, re-encodes only dirty segments, and losslessly remuxes unchanged segments in milliseconds):
     ```bash
     colliecut --project project.ccut.json --smart-render --render output.mp4
     ```
- **MCP (Live GUI or Draft-Isolated):**
  Call `begin_draft` -> `apply_storyboard(storyboard_path="...")` -> fine-tune individual clips if needed (`inspect_at`, `patch_clip`, `preview_range`, `add_template_clip`, `update_clip_template`, `set_keyframes`, `set_effects`, `set_title_style`) -> `commit_draft` (1 atomic Undo step!).

**Pacing discipline:**
- Voiceover leads picture automatically in `storyboard.json` (`beat_duration = lead_pad + actual_vo_duration + tail_breath`).
- Keep each beat's line concise (8–22 Chinese characters or 6–15 English words) so captions remain crisp and readable.
- Use `whip_pan` / `zoom_blur` only on Act transitions; use crisp cuts or `dissolve` inside an Act.

## Phase 4: Mandatory Visual & Audio QC (Never Skip)

Before claiming completion:

1. Check the JSON report from `--build --critique-fix` (or call `visual_critique`) — ensure `critique_score >= 95` with zero gaps or clipping.
2. Run one-stop QC audit on the rendered `.mp4` (metadata + audio RMS/peak dBFS + contact sheet):
   ```bash
   colliecut audit output.mp4 --count 9 --out /tmp/final_audit.jpg
   ```
   Inspect `/tmp/final_audit.jpg` (or call `get_frame` at every act boundary & Delogo shot) and verify:
   - Watermarks are genuinely erased (no ghost edges or shifted boxes).
   - Titles and karaoke captions never collide and stay within safe margins.
   - No blank/corrupted frames or awkward crop cutoffs.
3. If anything is off, tweak the exact beat/coordinate in `storyboard.json`, re-run `--build`, and visually re-verify.

## Phase 5: Delivery & Workspace Storage Convention

**Never store CollieCut projects, source media, or rendered `.mp4` exports inside `~/.gemini/.../brain/` or inside a Git source repository.**

Always organize user projects under **`~/Movies/CollieCut/<project_name>/`** (or the user's explicitly requested folder):
```text
~/Movies/CollieCut/<project_name>/
├── storyboard.json        # Declarative edit source
├── <project>.ccut.json    # Editable CollieCut GUI project
├── lyrics.srt             # Timed subtitles / lyrics (if any)
├── media/                 # Only the source clips used by this project
├── <project>.mp4          # Final rendered video
└── <project>.cover.jpg    # Auto-generated homepage cover poster
```
Place disposable intermediate files (candidate contact sheets, unpicked stock downloads, audit frames) in `/tmp/colliecut_tmp/` and delete them once final QC passes.

Return cleanly to the user:
- Final `.mp4` path + verified duration, resolution, FPS, loudness (`-14 LUFS`), and `critique_score`.
- Editable `.ccut.json` + `storyboard.json` (so the user can tweak in the GUI or re-compile anytime) plus `.srt`/`.ass`/`.fcpxml` if generated.
- Summary of which TTS/Delogo plugins were used and what was confirmed in visual QC.
