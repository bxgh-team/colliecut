# Third-Party Licenses & LGPL Compliance Notice

CollieCut itself is licensed under the **MIT License** (see [`LICENSE`](LICENSE)).
CollieCut distributes or dynamically links third-party components under their own open-source licenses, summarized below.

---

## 1. FFmpeg Dynamic Libraries — LGPL-2.1-or-later

CollieCut links **dynamically** (shared libraries only) against FFmpeg (`libavcodec`, `libavformat`, `libavutil`, `libavfilter`, `libavdevice`, `libswscale`, `libswresample`) under the **GNU Lesser General Public License, version 2.1 or later (LGPL-2.1+)**.

### Build Configuration & Zero-GPL Boundary

Official CollieCut release distributions bundle FFmpeg compiled strictly under LGPL-2.1+ with:

```text
--disable-gpl --disable-nonfree --enable-shared
```

- **No GPL encoders or filters**: Official binaries are built and verified without `--enable-gpl`, `--enable-nonfree`, `libx264`, `libx264rgb`, or `libx265`.
- **Runtime enforcement**: `crates/media-engine/src/exporter.rs` enforces a runtime blocklist (`FORBIDDEN_GPL_ENCODERS`) so `libx264`, `libx264rgb`, and `libx265` are never selected even if a developer runs against a system FFmpeg build.
- **Automated verification**: Both source code and release packages are checked by `scripts/verify-lgpl.sh` (macOS/Linux) and `scripts/verify-lgpl.ps1` (Windows), which inspect runtime sources, `ffmpeg -hide_banner -buildconf`, and dynamic linker tables (`otool -L`, `ldd`, bundled DLLs).
- **Hardware & LGPL codecs**: Export uses platform hardware encoders (Apple VideoToolbox, Windows MediaFoundation/NVENC/QSV/AMF, Linux VAAPI/NVENC) for H.264/HEVC, with **OpenH264 (`libopenh264`, BSD-2-Clause)** as the software H.264 fallback. HEVC export is hardware-only.

### User Relinking Rights (LGPL-2.1 §4(d) / §6)

In accordance with the GNU Lesser General Public License v2.1 (including §4(d) / §6 for dynamic linking), you are permitted to replace the bundled FFmpeg shared libraries with your own ABI-compatible modified or unmodified LGPL FFmpeg shared libraries:

- **macOS (`CollieCut.app`)**: Replace `libav*.dylib` / `libsw*.dylib` inside `CollieCut.app/Contents/Frameworks/` (preserving install names via `install_name_tool` and re-signing locally with `codesign --force --deep --sign -`).
- **Windows (Portable ZIP / Installer)**: Replace `avcodec-*.dll`, `avformat-*.dll`, `avutil-*.dll`, `avfilter-*.dll`, `avdevice-*.dll`, `swscale-*.dll`, and `swresample-*.dll` in the CollieCut application directory.
- **Linux (`.tar.gz`)**: Replace `libav*.so*` / `libsw*.so*` inside the `lib/` directory alongside the `colliecut` launcher script.

### Corresponding Source Code

FFmpeg is copyright © the FFmpeg developers (<https://ffmpeg.org/>) and licensed under LGPL-2.1-or-later (<https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html>).

- Upstream FFmpeg source code: <https://git.ffmpeg.org/ffmpeg.git> (and release tarballs at <https://ffmpeg.org/download.html>).
- Windows LGPL-shared builds are sourced from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds) (`win64-lgpl-shared`, built from unmodified upstream FFmpeg sources with `--disable-gpl --disable-nonfree --enable-shared`).
- To inspect the exact FFmpeg version and build flags used by a bundled FFmpeg binary, run `ffmpeg -hide_banner -buildconf`.
- If you require the exact corresponding source archive for the FFmpeg shared libraries shipped with a specific CollieCut release, please open an issue or contact the CollieCut maintainers referencing the release tag, and we will provide the exact upstream source tarball and build script used for that release.

---

## 2. OpenH264 (`libopenh264`) — BSD-2-Clause

Software H.264 encoding fallback is provided via **Cisco OpenH264** (`libopenh264`), licensed under the **BSD 2-Clause License**.

- Project & source: <https://github.com/cisco/openh264>
- License: BSD-2-Clause (`Copyright (c) 2013, Cisco Systems, All rights reserved.`)
- Note: Where applicable, official Cisco OpenH264 binary releases are covered under Cisco's AVC/H.264 patent license terms (<https://www.openh264.org/BINARY_LICENSE.txt>).

---

## 3. Core Rust Crates & Embedded Libraries

CollieCut is built in Rust using the following primary open-source crates (plus their transitive dependencies recorded in `Cargo.lock`), all under permissive licenses compatible with MIT:

| Component | Purpose | License | Repository |
| --- | --- | --- | --- |
| `wgpu` | Cross-platform GPU compositor & LUT shaders (Metal / DX12 / Vulkan) | MIT OR Apache-2.0 | <https://github.com/gfx-rs/wgpu> |
| `eframe` / `egui` / `egui-wgpu` | Immediate-mode desktop GUI & wgpu integration | MIT OR Apache-2.0 | <https://github.com/emilk/egui> |
| `cpal` | Cross-platform real-time audio output | Apache-2.0 | <https://github.com/RustAudio/cpal> |
| `rusqlite` | Rust SQLite bindings for FTS5 media notes store | MIT | <https://github.com/rusqlite/rusqlite> |
| SQLite (bundled via `libsqlite3-sys`) | Embedded SQL & FTS5 search engine | Public Domain | <https://www.sqlite.org/copyright.html> |
| `ureq` | Synchronous HTTP/TLS client for Magic AI LLM APIs | MIT OR Apache-2.0 | <https://github.com/algesten/ureq> |
| `tiny_http` | Localhost Streamable HTTP MCP server | MIT OR Apache-2.0 | <https://github.com/tiny-http/tiny-http> |
| `ab_glyph` | TrueType/OpenType text overlay glyph rasterization | Apache-2.0 | <https://github.com/alexheretic/ab-glyph> |
| `pinyin` | Offline pure-Rust Hanzi-to-Pinyin conversion for dual-line subtitles | MIT | <https://github.com/mozillazg/rust-pinyin> |
| `image` | PNG/JPEG decoding & frame encoding | MIT OR Apache-2.0 | <https://github.com/image-rs/image> |
| `ffmpeg-next` | Safe Rust FFI bindings to FFmpeg C libraries | WTFPL (permissive) | <https://github.com/zmwangx/rust-ffmpeg> |
| `clap` | Command-line argument parsing (`--project`, `--mcp`) | MIT OR Apache-2.0 | <https://github.com/clap-rs/clap> |
| `serde` / `serde_json` | `.ccut.json` project & MCP JSON-RPC serialization | MIT OR Apache-2.0 | <https://github.com/serde-rs/serde> |
| `ringbuf` | Lock-free audio ring buffer | MIT OR Apache-2.0 | <https://github.com/agerasev/ringbuf> |
| `bytemuck` | Safe GPU uniform buffer casting | Zlib OR Apache-2.0 OR MIT | <https://github.com/Lokathor/bytemuck> |
| `pollster` | Lightweight blocking executor for `wgpu` initialization | Apache-2.0 OR MIT | <https://github.com/zesterer/pollster> |
| `anyhow` / `thiserror` | Structured error handling | MIT OR Apache-2.0 | <https://github.com/dtolnay/anyhow> |
| `tracing` / `tracing-subscriber` | Structured diagnostics & logging | MIT | <https://github.com/tokio-rs/tracing> |

Full license texts for individual crates are also available in their upstream repositories and inside `vendor/` when building from a vendored source archive.
