<p align="center">
  <img src="assets/colliecut-icon-transparent.png" width="96" alt="CollieCut">
</p>

<h1 align="center">CollieCut</h1>

<p align="center">
  <strong>Minimalist, cross-platform Rust AI video editor with native DeepSeek V4.1 multimodal &amp; MCP</strong>
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md">简体中文</a> · <a href="docs/USER_GUIDE.md">User Guide</a> · <a href="docs/AI_AGENT_GUIDE.md">AI Agent MCP Guide (57 Tools)</a> · <a href="LICENSE">MIT License</a> · <a href="THIRD_PARTY_LICENSES.md">LGPL-2.1+ FFmpeg Notice</a>
</p>

<p align="center">
  <sub>App icon badge preview: <a href="assets/colliecut-icon.png"><code>assets/colliecut-icon.png</code></a></sub>
</p>

---

## Features

- **Zero-Proxy 4K Hardware Decode & Export**: Native hardware acceleration across macOS (VideoToolbox), Windows (MediaFoundation / NVENC / QSV / AMF), and Linux (VAAPI / NVENC), with `libopenh264` (BSD-2-Clause) software H.264 fallback and hardware-only HEVC.
- **8 Built-In 3D Film LUTs**: Real-time `wgpu` GPU color grading with 8 film looks (`Warm film`, `Golden hour`, `Film print`, `Teal and orange`, `Pastel`, `Bleach bypass`, `Mono`, `Cool night`), plus exposure, contrast, saturation, temperature, vignette, and text overlays.
- **Magnetic Timeline Craft**: Non-destructive `.ccut.json` projects, magnetic snapping guides, blade/split editing, ripple delete, live playhead scrub timecode pill, video filmstrips, and mirrored audio waveforms.
- **Native DeepSeek V4.1 & OpenAI-Compatible Magic AI (`✦ Magic`)**: Multimodal editing assistant with isolated **Draft session** previews, SQLite FTS5 visual media note indexing, `@` clip mentions, and **1-click Apply / Undo**.
- **Offline FFT Beat-Synced Auto-Cut**: Local beat detection and energy analysis (`media-analyzer` + `auto-planner`) to cut footage cleanly onto music beats with zero cloud upload required.
- **Built-In MCP Server (`Streamable HTTP` + `--mcp` Stdio Bridge)**: Exposes CollieCut's atomic timeline tools over local HTTP (`http://127.0.0.1:17865/mcp`) and via `colliecut --mcp` for Claude Desktop, Cursor, and external AI agents.
- **Clean Open-Source Licensing**: MIT-licensed Rust application dynamically linked against **LGPL-2.1+ FFmpeg** shared libraries—zero GPL (`libx264` / `libx265`) dependencies in runtime code or release binaries.

---

## Quickstart

### Prerequisites

- Rust toolchain (Edition 2024 / Rust 1.85+)
- FFmpeg 8.x development libraries (dynamically linked, LGPL build recommended for distribution)

### macOS (Apple Silicon / Intel)

```bash
# 1. Install FFmpeg (for local development; release builds should use a strict LGPL FFmpeg)
brew install ffmpeg pkg-config

# 2. Build and launch CollieCut
cargo run --release -p app-egui --bin colliecut
```

To open a project directly:

```bash
./target/release/colliecut --project /path/to/project.ccut.json
```

### Windows (x64)

```powershell
# 1. Download and verify strict-LGPL FFmpeg 8.x shared libraries into vendor\ffmpeg-win64-lgpl
.\scripts\setup-windows-ffmpeg-lgpl.ps1

# 2. Set environment variables for building & running
$env:FFMPEG_DIR = "$PWD\vendor\ffmpeg-win64-lgpl"
$env:PATH = "$PWD\vendor\ffmpeg-win64-lgpl\bin;$env:PATH"

# 3. Build and run CollieCut
cargo run --release -p app-egui --bin colliecut
```

### Linux (x64)

```bash
# 1. Install FFmpeg shared dev libraries & pkg-config (Debian/Ubuntu example)
sudo apt-get update && sudo apt-get install -y \
  pkg-config libavcodec-dev libavformat-dev libavutil-dev \
  libavfilter-dev libavdevice-dev libswscale-dev libswresample-dev \
  libasound2-dev libxkbcommon-dev libwayland-dev

# 2. Build and run CollieCut
cargo run --release -p app-egui --bin colliecut
```

---

## DeepSeek V4.1 & MCP Configuration

### Magic AI (`✦ Magic`) Setup

Open **Settings** (`⌘,` on macOS / `Ctrl+,` on Windows & Linux) or set `DEEPSEEK_API_KEY` in your environment:

- **Provider Preset**: `DeepSeek V4.1` (or any OpenAI-compatible endpoint)
- **Base URL**: `https://api.deepseek.com/v1`
- **Default Model**: `deepseek-flash`
- **API Key Env Var**: `DEEPSEEK_API_KEY`

### MCP Client Setup (Claude Desktop / Cursor)

When CollieCut is running, its local Streamable HTTP MCP server listens on `http://127.0.0.1:17865/mcp`.
For stdio MCP clients such as **Claude Desktop** or **Cursor**, configure `colliecut --mcp` (which automatically bridges to the running CollieCut window, or opens a `--project` file standalone):

```json
{
  "mcpServers": {
    "colliecut": {
      "command": "/path/to/colliecut",
      "args": ["--mcp"]
    }
  }
}
```

Optional flags for `--mcp`:
- `--project /path/to/edit.ccut.json` — operate headlessly on a project file without the GUI running
- `--mcp-endpoint http://127.0.0.1:17865/mcp` — override the local HTTP bridge URL

---

## Keyboard Shortcuts

Press `?`, `F1`, or `⌘/` (`Ctrl+/`) inside CollieCut at any time to open the interactive cheatsheet.

| Category | Shortcut (macOS / Win & Linux) | Action |
| --- | --- | --- |
| **Playback** | `Space` | Play / Pause |
| | `J` / `K` / `L` | Shuttle Reverse / Pause / Forward |
| | `←` / `→` | Step Backward / Forward 1 Frame |
| | `↑` / `↓` | Jump to Previous / Next Edit Point |
| | `Home` / `End` | Jump to Timeline Start / End |
| **Editing** | `V` / `B` | Select Tool / Blade Tool |
| | `S` / `N` | Split at Playhead / Toggle Magnetic Snap |
| | `Del` / `⇧Del` (`Shift+Del`) | Delete / Ripple Delete |
| | `⌘D` (`Ctrl+D`) | Duplicate Selected Clip |
| | `I` / `O` / `⌥X` (`Alt+X`) | Set In / Set Out / Clear Range |
| | `M` | Add Timeline Marker |
| **Zoom** | `⌘+` / `⌘-` (`Ctrl+=` / `Ctrl+-`) | Zoom In / Zoom Out |
| | `⌘0` (`Ctrl+0`) | Zoom to Fit Timeline |
| | `⌘ + Scroll` (`Ctrl + Scroll`) | Smooth Timeline Zoom |
| **Project & AI** | `⌘N` / `⌘O` / `⌘I` (`Ctrl+N/O/I`) | New Project / Open / Import Media |
| | `⌘S` / `⌘⇧S` / `⌘E` (`Ctrl+S/Shift+S/E`) | Save / Save As / Export |
| | `⌘Z` / `⌘⇧Z` (`Ctrl+Z/Shift+Z`) | Undo / Redo |
| | `⌘K` (`Ctrl+K`) | Toggle `✦ Magic` AI Panel |
| | `⌘,` (`Ctrl+,`) | Open Settings |
| | `?` / `F1` / `⌘/` (`Ctrl+/`) | Toggle Keyboard Shortcuts Help |

---

## LGPL Compliance & Cross-Platform Packaging

CollieCut is engineered for strict **MIT + LGPL-2.1+ FFmpeg** compliance (see [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)).

### Verify LGPL Compliance

```bash
# macOS / Linux: verify runtime Rust sources contain zero GPL encoder candidates
./scripts/verify-lgpl.sh --source-only

# Verify a built binary/bundle and FFmpeg binary
./scripts/verify-lgpl.sh --binary target/dist/CollieCut.app --ffmpeg "$(which ffmpeg)"
```

```powershell
# Windows: verify runtime sources, FFmpeg -buildconf, and staged DLLs
.\scripts\verify-lgpl.ps1 -FfmpegExe vendor\ffmpeg-win64-lgpl\bin\ffmpeg.exe -DistDir target\dist\CollieCut-win64-portable
```

### Build Distributable Packages

```bash
# macOS: self-contained CollieCut.app (bundled Frameworks + install_name_tool + ad-hoc codesign) + .dmg
./scripts/package-macos.sh                 # produces target/dist/CollieCut.app & CollieCut-macos-arm64.dmg
./scripts/package-macos.sh --no-dmg        # .app bundle only
./scripts/package-macos.sh --strict-lgpl   # fail if any GPL dylib (libx264/libx265) is linked
```

```powershell
# Windows: portable ZIP + optional Inno Setup installer (requires strict-LGPL FFmpeg)
.\scripts\package-windows.ps1
.\scripts\package-windows.ps1 -BuildInstaller
```

```bash
# Linux: self-contained tarball with launcher script, bundled LGPL .so libs, icon & .desktop entry
./scripts/package-linux.sh
./scripts/package-linux.sh --strict-lgpl
```

---

## License

- **CollieCut**: [MIT License](LICENSE) © 2026 CollieCut Contributors
- **Bundled FFmpeg Shared Libraries**: LGPL-2.1-or-later (see [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md))
