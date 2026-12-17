<p align="center">
  <img src="assets/colliecut-icon-transparent.png" width="96" alt="CollieCut">
</p>

<h1 align="center">CollieCut</h1>

<p align="center">
  <strong>AI-Agent-Native Programmable Video Editing Engine — <em>Remotion for Real Footage &amp; Multi-Track NLE</em></strong><br>
  Declarative <code>storyboard.json</code> Compiler · 74 MCP Tools · 10× Smart Segment Render · Timeline Voiceover &amp; Voice EQ · Hardware WGSL Compositor · 60fps Live Review GUI
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="CHANGELOG.md">Changelog</a> · <a href="docs/USER_GUIDE.md">User Guide</a> · <a href="docs/AI_AGENT_GUIDE.md">AI Agent MCP Guide (74 Tools)</a> · <a href="examples/declarative_promo.storyboard.json">Storyboard Example</a> · <a href="LICENSE">MIT License</a> · <a href="THIRD_PARTY_LICENSES.md">LGPL-2.1+ Notice</a>
</p>

<p align="center">
  <a href="https://github.com/bxgh-team/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">
    <img src="assets/colliecut-v03-launch-preview.jpg" width="920" alt="CollieCut Launch Demo — 4-Region WGSL GPU Delogo Wipe, Storyboard 2.0, 4 Studio Caption Presets, and Companion Review GUI with Review Pins">
  </a><br>
  <sub><em>Click preview to watch the 49s 1080p60 <a href="https://github.com/bxgh-team/colliecut/releases/download/v0.3.0/CollieCut_v0.3_Launch_Demo.mp4">CollieCut Launch Demo</a> — compiled &amp; mastered end-to-end by CollieCut itself (-14.8 LUFS / -1.4 dBFS True Peak)</em></sub>
</p>

---

## Why CollieCut?

Code-first motion frameworks (like Remotion) excel at programmatic SVG/React graphics, while traditional GUI NLEs (CapCut, Premiere, Resolve) require hundreds of manual clicks. **CollieCut bridges real camera footage, live desktop NLE editing, and AI coding agents (Claude Code, Cursor, Codex, Antigravity)** in a single MIT-licensed Rust + `wgpu` binary:

- **Declarative Storyboard 2.0 Compiler (`colliecut build`, MCP `apply_storyboard` & [`storyboard.schema.json`](schemas/storyboard.schema.json))**: Describe voiceover scripts with emotion prompts (backed by a **128-bit content-addressed TTS cache** for `0ms` reuse), per-shot `duration: "auto" | <seconds>` with `speed_guard`, `source_end` boundary guards, **up to 4 simultaneous WGSL GPU Delogo regions**, **GPU `contain_blurred_bg`** (17-tap radial bokeh fill + 100% uncropped foreground), `V2`/`V3` PiP & Chroma-Key overlays, native pure-Rust **inline/external SVG (`resvg`)**, **10 real-time WGSL transitions**, **6 atmosphere FX** (`bloom`, `light_leak`, `chromatic_aberration`, `glitch`, `camera_shake`, `vhs`), **6 GPU text animations**, pure-Rust procedural `sfx`, 4 studio caption presets, `-14 LUFS` + **`-1.5 dBFS` 4× True-Peak Limiter** mastering, and automatic GPU-graded covers in one Git-versionable JSON.
- **Non-Destructive 4-Edge GPU Crop, 8-Handle Gizmo & Hardware WGSL Blend Modes**: Crop any visual clip directly on the live 60fps monitor via the **8-handle canvas gizmo** (4 edge bars to crop, 4 corners to scale, drag body with magnetic center snap guides) or Inspector aspect presets (`16:9`, `3:4`, `1:1`, `9:16`), and composite multi-track layers with hardware-accelerated WGSL **Blend Modes** (`Normal`, `Multiply`, `Screen`, `Add`) with 1:1 preview and export parity.
- **Timeline Voiceover Recording & Pure-Rust Voice Cleanup / 3-Band EQ**: Record 48 kHz voiceovers straight onto the timeline using the floating **Voiceover Bar** (live 16-segment VU meter, countdown, real-time timeline waveform overlay, windowed BGM auto-ducking, and one-click **`Clear Voice`** auto-enhance). Polish any vocal or BGM clip non-destructively with CollieCut's zero-dependency 48 kHz **Voice Cleanup** (Butterworth high-pass rumble filter + smooth RMS noise gate) and **3-Band RBJ Biquad EQ** (`120 Hz` / `2.5 kHz` / `8 kHz`) with presets (`Off`, `Clear Voice`, `Warm Podcast`, `Background Music`).
- **Fast NLE Ergonomics, `Q`/`W` Ripple Trim & Dedicated `T1..Tn` Subtitle Tracks**: Cut faster with **`Q`/`W` Ripple Trim** (with linked A/V sync), timeline marquee selection, copy/paste & paste FX attributes, draggable transition handles and keyframe diamonds, multi-clip segment group speed, **one-click AI Vocal / BGM separation (`demucs_vocals`)**, and first-class **`T1..Tn` Subtitle Tracks** with searchable CJK font discovery, track-scoped style sync, and a live chronological Subtitle Editor.
- **Surgical Timestamp Editing & 10× Smart Segment Render**: When you say *"fix 28s"*, AI agents don't rebuild from scratch. Run `colliecut inspect` (or MCP `inspect_at`), apply an in-place `colliecut patch` (or MCP `patch_clip`), verify a short slice with `--preview-range`, run one-stop `colliecut audit` or batch `colliecut ingest --strip-audio --qc-grid`, and finish with **`--smart-render`** — using UUID-free semantic segment hashing (`colliecut_smart_seg_v2`), a shared GPU/decoder/PCM session, and lossless LGPL `libavformat` remuxing for **up to 10× faster incremental renders**.
- **Parametric SVG Brand Frame Templates & Global Asset Library**: Ship consistent series aesthetics with built-in parametric SVG templates (`cinema_frame` 9:16, `cinema_frame_horizontal` 16:9 dark/cream/minimal, `story_card`, plus custom project templates via `colliecut templates` / `render-template`). Index reusable footage across projects with the SQLite-backed **Global Asset Library** (`colliecut library`), path-independent `fast_content_hash` memory, `library://` URIs, and automatic Delogo inheritance.
- **Multi-Platform Draft Publisher & Automatic Update Checker**: Derive matched `9:16` / `3:4` / `16:9` covers, lint platform compliance redlines into [`publish.schema.json`](schemas/publish.schema.json) (`colliecut publish-kit`), and dispatch drafts directly to Douyin / Xiaohongshu / WeChat Channels / Bilibili via `colliecut publish` or the GUI **Publish Drafts** button — plus a non-blocking GitHub Release **Auto-Update Checker** (`↑ vX.Y.Z` top-bar pill & Settings panel).
- **60fps Live Companion Review GUI (`--gui-mode review|live`, `--watch`)**: Keep `colliecut --project edit.ccut.json --watch` open (or auto-launch via `--gui-mode review`). Whenever an AI agent compiles or patches a clip, the monitor **automatically seeks to the edited frame**. Review inside a decluttered tabbed Inspector (`Basic / Crop`, `Color`, `Audio`, `FX`), live stereo VU meter, and export timestamped **Review Pins** (with auto-saved JPEG frame snapshots in `review_pins/`) straight back to your AI Agent.
- **74 Atomic MCP Tools + 5-Skill Scenario Matrix + Open Plugin Ecosystem**: Connect Claude Code / Cursor / Codex / Antigravity in one command (`--install-mcp`, `--install-skills`) with **20 built-in & bundled plugins** spanning local SOTA open-source TTS (**Qwen3-TTS 1.7B MLX**, **Kokoro-82M MLX**, **Chatterbox Turbo**, **CosyVoice**, **IndexTTS2**, **Fish Speech**), **Edge Neural**, **Aliyun Bailian**, **4-region WGSL GPU / LaMa Delogo**, **Demucs Vocal Separation**, **Mixkit / Pexels** stock search, **Motion Render**, and **Chrome Draft Publisher**.
- **Zero-Proxy 4K Hardware Pipeline & Strict MIT + LGPL-2.1+**: VideoToolbox / MediaFoundation / NVENC / VAAPI hardware decode & encode, dynamic LGPL FFmpeg 8.x (zero GPL `libx264`/`libx265`), and FCPXML v1.10 / CMX 3600 EDL / SRT / ASS interchange.

---

## 30-Second Agent & Developer Quickstart

### One-Line Install (macOS Apple Silicon & Linux x64)

```bash
curl -fsSL https://raw.githubusercontent.com/bxgh-team/colliecut/main/scripts/install.sh | sh
```
*(Windows x64: download `CollieCut-Setup-x64.exe` or `CollieCut-win64-portable.zip` from [GitHub Releases](https://github.com/bxgh-team/colliecut/releases/latest). Homebrew Cask formula is also provided at [`packaging/homebrew/colliecut.rb`](packaging/homebrew/colliecut.rb).)*

### Connect Your AI Agent & Compile Your First Video

```bash
# 1. Inspect GPU, ASR, MLX runtime, plugins & skills as JSON
colliecut doctor

# 2. Install all 5 bundled AI editor skills into ~/.agents/skills/ (and ~/.claude/skills/)
colliecut --install-skills

# 3. Register CollieCut's 74-tool MCP server in Claude Code / Cursor / Codex / Antigravity
colliecut --install-mcp all

# (Optional) One-click local SOTA TTS or Chrome Draft Publisher plugin setup
colliecut --setup-tts qwen3
colliecut --setup-publish

# 4. Batch-ingest raw clips (strip AI audio, generate labeled N×3 QC grid & assets_manifest.json)
colliecut ingest raw_clips/ --strip-audio --qc-grid qc_grid.jpg --out-manifest assets_manifest.json

# 5. Or inspect a single clip with a 0.1 normalized UV coordinate grid (read exact Delogo [x,y,w,h])
colliecut --contact-sheet raw_clip.mp4 --count 6 --grid --out audit_grid.jpg

# 6. Compile storyboard.json -> 10× Smart Segment Render + auto-open 60fps Live Review GUI
colliecut build examples/declarative_promo.storyboard.json \
  --critique-fix \
  --save-out promo.ccut.json \
  --smart-render \
  --render promo.mp4 \
  --gui-mode review

# 7. Surgical 1-second edit at 28s, QC audit, and incremental Smart Segment Render
colliecut inspect promo.ccut.json 28.0 --out check_28s.jpg
colliecut patch promo.ccut.json '{"clip_id":"clip_3","fit_mode":"contain_blurred_bg","title_text":"Updated Hook"}'
colliecut --project promo.ccut.json --preview-range 26.5:30.0 --render preview_28s.mp4
colliecut --project promo.ccut.json --smart-render --render promo.mp4
colliecut audit promo.mp4 --grid --out final_qc.jpg
```

### Core CLI Subcommands

CollieCut provides 15 ergonomic subcommands (while maintaining full compatibility with legacy `--flag` invocations and `colliecut --version`):

| Subcommand | Purpose |
| --- | --- |
| `build` / `patch` / `inspect` | Compile `storyboard.json`, surgically patch clips, and inspect exact frames/clips at any timestamp |
| `ingest` / `audit` / `search-media` | Batch-ingest & mute AI clips into manifests/QC grids, run audio+visual QC audits, or fetch stock footage |
| `align-lyrics` / `motion` | Force-align lyrics to audio (with optional Demucs vocal isolation) or invoke `motion_render` plugins (e.g. Remotion) |
| `render-svg` / `templates` / `render-template` | Rasterize cross-platform SVGs and list or render parametric templates (`cinema_frame`, `cinema_frame_horizontal`, `story_card`) |
| `library` (`config`/`add`/`remove`/`roots`/`scan`/`search`/`remember`) | Manage the zero-copy Global Asset Library & path-independent `fast_content_hash` Delogo/tag memory |
| `publish-kit` / `publish` | Generate 9:16/3:4/16:9 covers + compliance-checked `publish.json` and dispatch to publish plugins |
| `doctor` | Emit structured JSON diagnostics for GPU, ASR, MLX runtime, plugins, and installed skills |

---

## 5-Skill Scenario Matrix (`skills/`)

| Skill | Use Case | Core Capabilities |
| --- | --- | --- |
| [`colliecut-video-editor`](skills/colliecut-video-editor/SKILL.md) | General commercial editing, promos, docs, social reels | `doctor` preflight, `--contact-sheet --grid` UV audit, native SVG & brand frames, declarative `storyboard.json` compilation, `audit` QC |
| [`colliecut-product-promo`](skills/colliecut-product-promo/SKILL.md) | SaaS, app & developer tool launch trailers (30–50s) | 3-Act Hook/Proof/CTA grammar, screen-demo pacing, Qwen3-TTS `instruct` direction, `-14 LUFS` + BGM ducking |
| [`colliecut-talking-head`](skills/colliecut-talking-head/SKILL.md) | Podcasts, interviews, tutorials & 9:16 vertical shorts | WhisperKit/Whisper ASR, `cut_silences` filler removal, saliency `auto_reframe(9:16)`, word-highlighted karaoke captions |
| [`colliecut-remotion-bridge`](skills/colliecut-remotion-bridge/SKILL.md) | Hybrid Remotion/HTML motion graphics + real footage | Interleaved motion cards + `V2` rounded PiP / WGSL Chroma Key overlays with per-shot LUT isolation |
| [`colliecut-publisher`](skills/colliecut-publisher/SKILL.md) | Multi-platform release (Douyin, Xiaohongshu, WeChat Channels, Bilibili) | Multi-aspect `9:16`/`3:4`/`16:9` cover derivation, platform-differentiated copy, compliance redline gating, Chrome Draft Publisher dispatch |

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
| | `←` / `→` · `↑` / `↓` · `Home` / `End` | Step 1 Frame · Jump Prev/Next Edit Point · Start/End |
| **Editing** | `V` / `B` / `S` / `N` | Select · Blade · Split at Playhead · Magnetic Snap |
| | `Q` / `W` | Ripple Trim Start / Ripple Trim End to Playhead |
| | `Del` / `⇧Del` · `⌘D` · `A` | Delete / Ripple Delete · Duplicate · Select Forward |
| | `⌘C` / `⌘V` / `⌘⇧V` · `⌘A` | Copy · Paste · Paste FX & Grade Attributes · Select All |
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
