<p align="center">
  <img src="assets/colliecut-icon-transparent.png" width="96" alt="CollieCut">
</p>

<h1 align="center">CollieCut</h1>

<p align="center">
  <strong>AI-Agent-Native Programmable Video Editing Engine — <em>Remotion for Real Footage &amp; Multi-Track NLE</em></strong><br>
  Declarative <code>storyboard.json</code> Compiler · 62 MCP Tools · Smart Segment Render · Surgical Timestamp Patch · 60fps Live Review GUI
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="CHANGELOG.md">Changelog (v0.4.0)</a> · <a href="docs/USER_GUIDE.md">User Guide</a> · <a href="docs/AI_AGENT_GUIDE.md">AI Agent MCP Guide (62 Tools)</a> · <a href="examples/declarative_promo.storyboard.json">Storyboard Example</a> · <a href="LICENSE">MIT License</a> · <a href="THIRD_PARTY_LICENSES.md">LGPL-2.1+ Notice</a>
</p>

<p align="center">
  <a href="https://github.com/johnathonstarkwill-jpg/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">
    <img src="assets/colliecut-v03-launch-preview.jpg" width="920" alt="CollieCut v0.3.0 Launch Demo — 4-Region WGSL GPU Delogo Wipe, Storyboard 2.0, 4 Studio Caption Presets, and Companion Review GUI with Review Pins">
  </a><br>
  <sub><em>Click preview to watch the 49s 1080p60 <a href="https://github.com/johnathonstarkwill-jpg/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">CollieCut v0.3.0 Launch Demo</a> — compiled &amp; mastered end-to-end by CollieCut itself (-14.8 LUFS / -1.4 dBFS True Peak)</em></sub>
</p>

---

## Why CollieCut?

Code-first motion frameworks (like Remotion) excel at programmatic SVG/React graphics, while traditional GUI NLEs (CapCut, Premiere, Resolve) require hundreds of manual clicks. **CollieCut bridges real camera footage and AI coding agents (Claude Code, Cursor, Codex, Antigravity)** in a single MIT-licensed Rust + `wgpu` binary:

- **Declarative Storyboard 2.0 Compiler (`--build`, MCP `apply_storyboard` & [`storyboard.schema.json`](schemas/storyboard.schema.json))**: Describe voiceover scripts with emotion prompts (backed by a **128-bit content-addressed TTS cache** so unchanged lines reuse audio in `0ms`), shot cuts with `source_end` boundary guards, **up to 4 simultaneous WGSL GPU Delogo regions (`delogos[]`)**, **GPU-native `fit_mode: "contain_blurred_bg"`** (17-tap radial bokeh fill + 100% uncropped foreground for 16:9→9:16 adaptation), `V2`/`V3` PiP & Chroma-Key `overlays[]`, pure-Rust procedural `sfx` (`whoosh`/`riser`/`pop`/`chime`), 4 studio caption presets (`cinema_minimal`, `viral_pop`, `clean_box`, `editorial_gold`), BGM ducking, and `-14 LUFS` + **`-1.5 dBFS` 4× True-Peak Limiter** mastering in one Git-versionable JSON.
- **Surgical Timestamp Editing & Smart Segment Render (`v0.4.0`)**: When you say *"fix 28s"*, AI agents don't rebuild from scratch. Run `--inspect-at 28.0` (or MCP `inspect_at`) to read exact active clip IDs + frame, apply an in-place `--patch` (or MCP `patch_clip`), verify a 2-second clip with `--preview-range 26.5:30.0`, and finish with **`--smart-render`** — hashing frame-aligned, transition-safe segments, re-encoding only dirty segments, and losslessly concatenating via pure LGPL `libavformat` packet-copy remuxing (**5–15× faster iterations**).
- **Configurable 60fps Live Review GUI (`--gui-mode review|live`, `--watch` Auto-Seek, 4-Region Gizmo & Review Pins)**: Keep `colliecut --project edit.ccut.json --watch` open (or auto-launch with `--gui-mode review`). Whenever the AI compiles or patches a clip, the live 60fps monitor **automatically seeks to the edited frame** with a status toast. Drag/resize up to 4 Delogo boxes, adjust Fit/Blurred BG, switch caption presets, and export timestamped **Review Pins (Markdown / `.review.json`)** straight back to your AI Agent.
- **`0.1` Normalized UV Grid Contact Sheets (`--contact-sheet --grid` & `look_at_media`)**: Lets vision agents inspect raw footage and read exact `[x, y, w, h]` watermark removal & title placement coordinates in one pass without trial-and-error.
- **62 Atomic MCP Tools + 4-Skill Scenario Matrix**: Connect Claude Code / Cursor / Codex / Antigravity in one command (`--install-mcp`, `--install-skills`) with curated workflows for general film editing, product launch trailers, talking-head/podcast shorts, and Remotion hybrid pipelines.
- **16-Plugin Open TTS & GPU Delogo Ecosystem**: Native support for local SOTA open-source TTS (**Qwen3-TTS 1.7B MLX** with natural-language emotion `instruct`, **Kokoro-82M MLX**, **Chatterbox Turbo**, **CosyVoice**, **IndexTTS2**, **Fish Speech**), **Edge Neural**, **Aliyun Bailian**, plus **60fps 4-region WGSL GPU EdgeInpaint / SoftBlur / Mosaic Delogo**.
- **Zero-Proxy 4K Hardware Pipeline & Strict MIT + LGPL-2.1+**: VideoToolbox / MediaFoundation / NVENC / VAAPI hardware decode & encode, dynamic LGPL FFmpeg 8.1+ (zero GPL `libx264`/`libx265`), and FCPXML v1.10 / CMX 3600 EDL / SRT / ASS interchange.

---

## 30-Second Agent & Developer Quickstart

### One-Line Install (macOS Apple Silicon & Linux x64)

```bash
curl -fsSL https://raw.githubusercontent.com/johnathonstarkwill-jpg/colliecut/main/scripts/install.sh | sh
```
*(Windows x64: download `CollieCut-Setup-x64.exe` or `CollieCut-win64-portable.zip` from [GitHub Releases](https://github.com/johnathonstarkwill-jpg/colliecut/releases/latest). Homebrew Cask formula is also provided at [`packaging/homebrew/colliecut.rb`](packaging/homebrew/colliecut.rb).)*

### Connect Your AI Agent & Compile Your First Video

```bash
# 1. Inspect GPU, ASR, MLX runtime, 16 TTS/Delogo plugins & skills as JSON
colliecut --doctor

# 2. Install all 4 bundled AI editor skills into ~/.agents/skills/ (and ~/.claude/skills/)
colliecut --install-skills

# 3. Register CollieCut's 62-tool MCP server in Claude Code / Cursor / Codex / Antigravity
colliecut --install-mcp all

# (Optional) One-click local SOTA open-source TTS setup (Qwen3-TTS 1.7B MLX on Apple Silicon)
colliecut --setup-tts qwen3

# 4. Inspect raw footage with a 0.1 normalized UV coordinate grid (read exact Delogo [x,y,w,h])
colliecut --contact-sheet raw_clip.mp4 --count 6 --grid --out audit_grid.jpg

# 5. Compile storyboard.json -> Smart Segment Render + auto-open 60fps Live Review GUI
colliecut --build examples/declarative_promo.storyboard.json \
  --critique-fix \
  --save-out promo.ccut.json \
  --srt promo.srt \
  --smart-render \
  --render promo.mp4 \
  --gui-mode review

# 6. Surgical 1-second edit at 28s (auto-seeks the live Review GUI & re-renders only the dirty segment)
colliecut --project promo.ccut.json --inspect-at 28.0 --out check_28s.jpg
colliecut --project promo.ccut.json --patch '{"clip_id":"clip_3","fit_mode":"contain_blurred_bg","title_text":"Updated Hook"}'
colliecut --project promo.ccut.json --preview-range 26.5:30.0 --render preview_28s.mp4
colliecut --project promo.ccut.json --smart-render --render promo.mp4
```

---

## 4-Skill Scenario Matrix (`skills/`)

| Skill | Use Case | Core Capabilities |
| --- | --- | --- |
| [`colliecut-video-editor`](skills/colliecut-video-editor/SKILL.md) | General commercial editing, promos, docs, social reels | `--doctor` preflight, `--contact-sheet --grid` UV audit, decision gates, declarative `storyboard.json` compilation, visual QC |
| [`colliecut-product-promo`](skills/colliecut-product-promo/SKILL.md) | SaaS, app & developer tool launch trailers (30–50s) | 3-Act Hook/Proof/CTA grammar, screen-demo pacing, Qwen3-TTS `instruct` direction, `-14 LUFS` + `-10 dB` BGM ducking |
| [`colliecut-talking-head`](skills/colliecut-talking-head/SKILL.md) | Podcasts, interviews, tutorials & 9:16 vertical shorts | WhisperKit/Whisper ASR, `cut_silences` filler removal, saliency `auto_reframe(9:16)`, word-highlighted karaoke captions |
| [`colliecut-remotion-bridge`](skills/colliecut-remotion-bridge/SKILL.md) | Hybrid Remotion/HTML motion graphics + real footage | Interleaved motion cards + `V2` rounded PiP / WGSL Chroma Key overlays with per-shot LUT isolation |

---

## Build from Source

### Prerequisites

- Rust toolchain (Edition 2024 / Rust 1.85+)
- FFmpeg 8.x development libraries (dynamically linked, strict LGPL build recommended for distribution)

### macOS (Apple Silicon / Intel)

```bash
brew install ffmpeg@8 pkg-config
FFMPEG_DIR="$(brew --prefix ffmpeg@8)" PKG_CONFIG_PATH="$(brew --prefix ffmpeg@8)/lib/pkgconfig" \
  cargo run --release -p app-egui --bin colliecut
```

### Windows (x64)

```powershell
.\scripts\setup-windows-ffmpeg-lgpl.ps1
$env:FFMPEG_DIR = "$PWD\vendor\ffmpeg-win64-lgpl"
$env:PATH = "$PWD\vendor\ffmpeg-win64-lgpl\bin;$env:PATH"
cargo run --release -p app-egui --bin colliecut
```

### Linux (x64)

```bash
sudo apt-get update && sudo apt-get install -y \
  pkg-config libavcodec-dev libavformat-dev libavutil-dev \
  libavfilter-dev libavdevice-dev libswscale-dev libswresample-dev \
  libasound2-dev libxkbcommon-dev libwayland-dev
cargo run --release -p app-egui --bin colliecut
```

---

## Keyboard Shortcuts (Companion Review GUI)

Press `?`, `F1`, or `⌘/` (`Ctrl+/`) inside CollieCut at any time to open the interactive cheatsheet.

| Category | Shortcut (macOS / Win & Linux) | Action |
| --- | --- | --- |
| **Playback** | `Space` / `J` `K` `L` | Play/Pause · Shuttle Reverse/Pause/Forward |
| | `←` / `→` · `↑` / `↓` | Step 1 Frame · Jump Prev/Next Edit Point |
| **Editing** | `V` / `B` / `S` / `N` | Select · Blade · Split at Playhead · Magnetic Snap |
| | `Del` / `⇧Del` · `⌘D` | Delete / Ripple Delete · Duplicate Clip |
| | `I` / `O` / `⌥X` · `M` | In/Out Range · Clear Range · Add Marker |
| **Project & AI** | `⌘N` / `⌘O` / `⌘I` / `⌘S` / `⌘E` | New · Open · Import · Save · Export |
| | `⌘Z` / `⌘⇧Z` · `⌘K` · `⌘,` | Undo/Redo · Toggle `✦ Magic` Panel · Settings |

---

## LGPL Compliance & Cross-Platform Packaging

CollieCut enforces strict **MIT + LGPL-2.1+ FFmpeg** boundaries (see [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)):

```bash
# Verify zero GPL encoders in runtime sources & built bundles
./scripts/verify-lgpl.sh --source-only
./scripts/verify-lgpl.sh --binary target/dist/CollieCut.app --ffmpeg "$(which ffmpeg)"

# Package self-contained macOS .app + .dmg (with bundled LGPL Frameworks & skills/)
./scripts/package-macos.sh --strict-lgpl
```

```powershell
# Package Windows portable ZIP + NSIS/Inno installer
.\scripts\package-windows.ps1 -BuildInstaller
```

```bash
# Package Linux self-contained tarball
./scripts/package-linux.sh --strict-lgpl
```

---

## License

- **CollieCut**: [MIT License](LICENSE) © 2026 CollieCut Contributors
- **Bundled FFmpeg Shared Libraries**: LGPL-2.1-or-later (see [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md))
