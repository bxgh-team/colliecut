# Changelog

All notable changes to **CollieCut** are documented in this file.

## [0.3.0] - 2026-12-01

### Added
- **Storyboard 2.0 Declarative Compiler & Formal JSON Schema (`schemas/storyboard.schema.json`)**:
  - **4-Region Simultaneous WGSL GPU Delogo (`delogos: [...]`)**: Erase up to 4 independent watermarks/logos per shot in a single GPU shader pass, with screen-border-aware Coons-patch gradient extrapolation so corner watermarks touching `x=0` / `y=0` leave zero edge bleed. Also exposed via MCP `set_effects(delogos=[...])`.
  - **`source_end` Hard Boundary Guard**: Prevents compiled shots from spilling past their intended source window by auto-adjusting playback speed (`0.25x..1.0x`) and emitting structured compile warnings.
  - **Declarative Visual Overlays (`overlays: [...]`)**: Place PNG badges, PiP videos, or `#00B140` Chroma-Key motion graphics (Remotion/HTML) directly inside beats on `V2`/`V3` with automatic track spillover around titles, rounded corners, opacity, and rotation.
  - **Built-In Procedural SFX (`sfx`)**: Beat-level and shot-level sound effects on `A4`/`A5+` (with overlap-free track spillover), supporting both external audio files and pure-Rust 48 kHz stereo presets (`"whoosh"`, `"riser"`, `"pop"`, `"chime"`).
- **Master Export Audio Bus `-1.5 dBFS` True-Peak Limiter**:
  - Zero-latency streaming 4× oversampled Catmull-Rom lookahead (`4.0 ms`) stereo-linked brickwall limiter in `audio-engine`, wired across both lossless WAV and MP4/AAC exports so `-14 LUFS` mixes with stacked voiceover, BGM, and SFX never clip.
- **4 Studio Caption Style Presets (`captions.preset`)**:
  - `cinema_minimal` (sleek tracking + soft drop shadow, no heavy border), `viral_pop` (bold karaoke + `1.12x` active-word scale pop + outline/shadow), `clean_box` (frosted rounded capsule pill + sky-cyan highlight), and `editorial_gold` (warm champagne ivory + burnished gold ribbon).
  - Supported across Storyboard 2.0, MCP `set_captions`, CPU/GPU caption rasterizer, `.ass` export, and Companion GUI Inspector.
- **Companion Review GUI Upgrades**:
  - Interactive Monitor Canvas Gizmo now renders and lets you independently move/resize all **4 Delogo regions** (`#1`–`#4`) with click-to-focus slot switching and Inspector slot management (`+ Region` / `Remove`).
  - One-click **Caption Style Preset** switcher in Inspector.
  - **Review Pins (Human-in-the-Loop Agent Feedback)**: Add timestamped review notes in the GUI, jump directly to any pin, and 1-click **Copy for Agent (Markdown)** or **Export Review JSON** (`.review.json`) with timecodes, seconds, and active clip IDs.
- **Zero-Friction Distribution & Local SOTA TTS**:
  - `colliecut --setup-tts <qwen3|kokoro|chatterbox|edge|all>` one-command TTS runtime installer.
  - Universal installer script (`scripts/install.sh`) and Homebrew Cask formula (`packaging/homebrew/colliecut.rb`).

### Fixed
- Eliminated edge-pixel leakage in WGSL `EdgeInpaint` Delogo when a watermark region starts at screen edge `x = 0` or `y = 0`.
- Full 3-platform CI stabilization across macOS (arm64, `ffmpeg@8`), Windows (x64, strict-LGPL FFmpeg), and Linux (x64, Vulkan lavapipe).

---

## [0.2.0] - 2026-11-30

### Added
- **AI-Agent-Native Repositioning**: Declarative `storyboard.json` compiler (`--build` & MCP Tool #59 `apply_storyboard`), `0.1` normalized UV grid contact sheets (`--contact-sheet --grid` & `look_at_media(grid=true)`), and Agent-Native CLI (`--doctor`, `--install-skills`, `--install-mcp`).
- **4-Skill Scenario Matrix (`skills/`)**: `colliecut-video-editor`, `colliecut-product-promo`, `colliecut-talking-head`, and `colliecut-remotion-bridge`.
- **Companion Review GUI**: `--watch` live project hot-reload + interactive Monitor Canvas Gizmo for Delogo & Title placement.
- **16-Plugin Open TTS & Delogo Ecosystem**: Qwen3-TTS 1.7B MLX (`instruct` emotion prompts), Kokoro-82M MLX, Chatterbox Turbo, Edge Neural, Aliyun DashScope, CosyVoice, IndexTTS2, Fish Speech, and 60fps WGSL GPU Delogo.
