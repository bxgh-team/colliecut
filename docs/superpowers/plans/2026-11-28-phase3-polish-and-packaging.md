# Phase 3 Implementation Plan: UI Polish, Complete Shortcuts & Cross-Platform Packaging

**Goal:** Bring `CollieCut` to shippable V1 (`0.1.0`) quality by polishing the `egui` desktop UI against Editroom's `polish-mock.png` and `first-launch-mock.png`, completing NLE keyboard shortcuts + interactive cheatsheet, hardening cross-platform (`Windows` / `macOS` / `Linux`) `cfg` code paths, producing LGPL-compliant packaging scripts (including a verified self-contained `CollieCut.app` on macOS, Windows portable ZIP + Inno Setup installer with LGPL FFmpeg DLLs, and Linux tarball), and adding GitHub Actions CI & Release workflows.

**Branch:** `phase3/polish-and-packaging` (branched from `main`, merged fast-forward after all reviews & full verification pass).

**Constraints:**
- 100% `--offline` Cargo builds (zero new unvendored crates).
- Strictly MIT (`CollieCut`) + LGPL-2.1+ FFmpeg shared-library boundary (`libopenh264` SW H.264 fallback, HW-only HEVC, zero `libx264`/`libx265` in runtime code).
- `/Users/weiwu/workdir/Editroom` Swift reference sources remain completely untouched.
- Strict TDD (`RED -> GREEN`) and subagent-driven reviews (`flash` for focused reviews, `inherit` for complex integration/packaging audits).

---

## Task 1: Editroom Visual & First-Launch Polish (`crates/app-egui`)
- **Theme & Brand (`crates/app-egui/src/theme.rs`, `ui/top_bar.rs`)**:
  - Add `MAGIC_ACCENT` (`#9B5DF7`) harmonized with the Border Collie icon's purple cut tail for `✦ Magic` active/accent chrome while keeping coral-orange `ACCENT` (`#F25C3B`) for playhead/selection.
  - Render the embedded Border Collie mini brand icon (`20×20` `egui::TextureHandle` cached once) at the far left of the top bar next to the project actions/title, with a subtle 1px top panel highlight.
- **First-Launch Empty Canvas Hero (`crates/app-egui/src/ui/monitor.rs`)**:
  - When the project has no assets and no clips at the playhead, paint an Editroom-style dashed rounded drop well centered in the monitor with a vector filmstrip-import icon (`egui::Painter`), bilingual headline (`拖入视频、音频或图片到任意位置` / `Drop video, audio or images anywhere`), subtitle (`或按 ⌘I / Ctrl+I 导入 · MP4, MOV, MKV, WebM, WAV, MP3, JPG, PNG`), and clickable well triggering `actions.import_media_dialog = true`.
- **Timeline Craft Polish (`crates/app-egui/src/ui/timeline.rs`)**:
  - Playhead flag at ruler top + live coral-orange timecode pill (`HH:MM:SS:FF`) beside the flag while scrubbing/dragging playhead.
  - Magnetic snap guide upgraded to crisp white vertical hairline with circular end dots (matching `polish-mock.png`).
  - Smooth mirrored audio waveform silhouette with subtle center spine and crisp clip edge highlights; 1pt subtle tile separation on video filmstrips and quieter ruler ticks so clips stay visually prominent.
- **Verification (TDD)**:
  - Unit tests in `crates/app-egui` verifying empty-canvas hero predicate, live scrub pill text/rect helper, `MAGIC_ACCENT`, and cached brand icon loading.

## Task 2: Complete NLE Shortcuts & Interactive Shortcuts Help Modal (`crates/app-egui`)
- **Shortcuts (`crates/app-egui/src/shortcuts.rs`, `main.rs`, `state.rs`, `i18n.rs`)**:
  - Add `ShortcutEvent` variants: `ImportMedia` (`Cmd/Ctrl+I`), `NewProject` (`Cmd/Ctrl+N`), `ToggleMagic` (`Cmd/Ctrl+K`), `OpenSettings` (`Cmd/Ctrl+,`), `ZoomIn` (`Cmd/Ctrl+=` or `+`), `ZoomOut` (`Cmd/Ctrl+-`), `ZoomFit` (`Cmd/Ctrl+0`), `JumpStart` (`Home`), `JumpEnd` (`End`), `ShuttleBack` (`J`), `ShuttlePause` (`K`), `ShuttleForward` (`L`), `ToggleHelpModal` (`F1` / `Cmd/Ctrl+/` / `?`).
  - Implement `compute_zoom_fit_px_per_sec(duration_us, viewport_width_px)` so `Cmd/Ctrl+0` fits the whole timeline cleanly into the visible lane width with breathing room.
  - Wire a clean `?` button in `top_bar.rs` and a bilingual modal `crates/app-egui/src/ui/help_modal.rs` grouping shortcuts by Playback, Editing, Timeline/Zoom, Project, and Magic AI, plus `Escape` dismissal and background shortcut gating when Help modal is open.
- **Verification (TDD)**:
  - Unit tests covering every new key binding, `ZoomFit` math across empty/short/long timelines, `wants_keyboard_input` & Help modal gating, and bilingual i18n completeness.

## Task 3: Cross-Platform Packaging, Self-Contained macOS `.app` & LGPL Docs
- **Open-Source Legal & Docs**:
  - `LICENSE` (MIT), `THIRD_PARTY_LICENSES.md` (LGPL-2.1+ FFmpeg dynamic linking compliance + `libopenh264` BSD-2-Clause + crate notices), `README.md` & `README.zh-CN.md` (with `assets/colliecut-icon-transparent.png`, Quickstart, DeepSeek V4.1 & MCP setup, shortcuts table, and build/packaging guide).
- **LGPL Compliance Verifier**:
  - `scripts/verify-lgpl.sh` (macOS/Linux) & `scripts/verify-lgpl.ps1` (Windows): checks runtime crates for zero `libx264`/`libx265`/`--enable-gpl`/`--enable-nonfree` references and validates FFmpeg binary/library linkage.
- **macOS `.app` + `.dmg` Packager (`scripts/package-macos.sh`)**:
  - Builds release `colliecut`, creates `target/dist/CollieCut.app` (`Info.plist`, `assets/colliecut.icns`, `.ccut.json` UTI), recursively bundles non-system `.dylib` dependencies into `Contents/Frameworks/`, rewrites install names to `@executable_path/../Frameworks/...` via `install_name_tool`, ad-hoc codesigns with `codesign --force --deep --sign -`, validates zero external `/opt/homebrew` or `/usr/local` dylib links via `otool -L`, and optionally creates `CollieCut-macos-arm64.dmg`.
- **Windows Portable ZIP + Inno Setup (`scripts/package-windows.ps1`, `packaging/windows/colliecut.iss`, updated `scripts/setup-windows-ffmpeg-lgpl.ps1`)**:
  - Enforces strict LGPL FFmpeg DLL check, bundles `colliecut.exe` + LGPL `*.dll` + `assets/colliecut.ico` + `LICENSE` + `THIRD_PARTY_LICENSES.md` into `CollieCut-win64-portable.zip` and drives Inno Setup `CollieCut-Setup-x64.exe` with `.ccut.json` file association.
- **Linux Tarball + Desktop Entry (`scripts/package-linux.sh`, `packaging/linux/colliecut.desktop`)**:
  - Packages `colliecut`, bundled LGPL `.so` libs with launcher/rpath, icon, `.desktop`, and licenses into `CollieCut-linux-x64.tar.gz`.

## Task 4: Cross-Platform `cfg` Audit & GitHub Actions CI / Release Pipelines
- Audit all `#[cfg(target_os = "windows")]`, `#[cfg(target_os = "linux")]`, and `#[cfg(target_os = "macos")]` branches across all 11 workspace crates (`media-engine`, `gpu-compositor`, `app-egui`, `magic-agent`, `mcp-server`, `project-model`) for dead code, unused imports, or platform-specific API mismatches; fix any issues found with unit tests.
- Add `.github/workflows/ci.yml` (Windows + macOS + Linux fmt/clippy/unit tests + LGPL check) and `.github/workflows/release.yml` (tagged releases building strict-LGPL packages for Windows, macOS Apple Silicon, and Linux with SHA-256 checksums).

## Task 5: Full Phase 3 Verification, macOS `.app` Smoke Test & Merge to `main`
- Run `cargo clippy --offline --workspace --all-targets -- -D warnings`.
- Run `cargo test --offline --workspace` (unsandboxed for Metal/VideoToolbox/loopback).
- Run `scripts/verify-lgpl.sh --source-only`.
- Run `scripts/package-macos.sh --no-dmg` to produce a verified self-contained `target/dist/CollieCut.app`, verify `otool -L` (zero `/opt/homebrew` dependencies remaining), `codesign --verify --deep --strict`, and smoke-test `target/dist/CollieCut.app/Contents/MacOS/colliecut --help`.
- Fast-forward merge `phase3/polish-and-packaging` into `main` and clean up branch.
