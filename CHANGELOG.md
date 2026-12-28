# Changelog

All notable changes to **CollieCut** are documented in this file.

## [0.11.0] - 2026-12-28

### Added
- **Native Single-Clip Dual-Line Styled Subtitles (`project-model`, `gpu-compositor`, `app-egui`, `mcp-server`, `schemas/`)**:
  - Extended `TextStyle` with backward-compatible optional fields (`letter_spacing`, controllable `shadow_opacity` defaulting to `0.55` with `0.0` flat-print mode, `stroke_color` / `stroke_width`, `TextLayoutMode::SplitColumns`, `column_separator`, `column_gap`, atomic secondary line `TextSubLine` with `manual_override` lock, `TextBgBand` supporting `FullWidth` / `fixed_y_range` / `Pill`, and `style_preset`) plus 4 built-in cross-platform presets (`default`, `retro_poster_1964`, `bilingual_cinema`, `editorial_minimal`) and full `UserPresetPayload::Text` parity.
  - Added pure-Rust offline Hanzi-to-Pinyin engine (`project_model::pinyin`) powered by the MIT `pinyin` crate with a built-in longest-prefix Mandarin polyphone phrase dictionary, custom overrides, `upper`/`lower`/`tone_mark` output modes, and clause-splitting `|` support.
  - Upgraded `gpu-compositor::font::TextRasterizer` with comma-separated cross-platform font fallback chains, dual-font resolution, zero-shadow flat-print fast path, tracking, circular outline stroke, `< 1px` phrase-centered `SplitColumns` alignment with 90% safe-width scaling and graceful fallback, pixel-exact `bg_band` rendering, and complete `TextCacheKey` invalidation.
  - Added Subtitle Panel batch **Generate Pinyin**, inline secondary-line editor with manual lock & single-cue regeneration, dual-line `.srt` import/export toggles, and Inspector controls for presets, tracking, shadow opacity, stroke, split columns, secondary line typography, background bands, and track/selection batch style sync.
  - Extended `StoryboardSubtitles` (`preset`, `shadow_opacity`, `letter_spacing`, `stroke_*`, `layout`, `sub_line`, `auto_pinyin`, `long_line_scale`, `bg_band`, `split_dual_srt`, beat/range `zones`, and `base_dir`-relative font path resolution) and `patch_clip` / CLI `--patch` for live subtitle text, sub-line, style, preset, and band updates.
- **Transparent Matte & Gradient Scrim for `story_card` (`cinema_scrim`) (`media-engine`, `mcp-server`)**:
  - Added `transparent_matte`, `scrim_gradient`, and `text_stroke` parameters to the built-in `story_card` `cinema_scrim` SVG template, auto-defaulting `transparent_matte: true` in `storyboard.json` whenever top-level `brand_frame` is active so warm-cream or dark brand frames stay 100% visible above and below the 16:9 window.

### Fixed
- **Subtitle Panel `link_id` Timing Sync (`app-egui`)**:
  - Updated `nudge_subtitle_timing`, `set_subtitle_start_to_playhead`, and `set_subtitle_end_to_playhead` to sync all unlocked linked partner clips via `unlocked_clip_ids(linked_clip_ids(...))`, eliminating timing desync on linked text clips while respecting locked tracks.

## [0.10.4] - 2026-12-25

### Added
- **Interactive Speed Ramp & Segment Speed Editor (`project-model`, `app-egui`)**:
  - Added 6 curated studio speed-curve presets (`SpeedRampPreset`: Hero Slow-Mo, Bullet Time, Fast Middle, Ramp Up, Ramp Down, Flash In) and `SpeedRamp::segment_window` / `Project::apply_speed_ramp_to_timeline_range` with linked A/V sync and exact duration recalculation.
  - Added a complete Speed Ramp card in the Inspector Speed section with one-click preset chips, a live log-scaled speed curve visualization graph (with `1x` reference line, active segment highlight, and live playhead cursor), fine-tune sliders for Start/Middle/End speeds (`0.25x–8.0x`), segment start/end window (`%`), and smooth ease duration (`0.05s–2.0s`), plus one-click I/O range segment speed buttons (`0.35x`, `0.5x`, `2x`, `4x`).

## [0.10.3] - 2026-12-25

### Added
- **Horizontal & Vertical Subtitle/Caption Orientation (`project-model`, `gpu-compositor`, `app-egui`, `mcp-server`)**:
  - Added `TextOrientation` (`horizontal` / `vertical`) to both manual/SRT subtitle clips (`TextStyle`) and transcript-derived dynamic captions (`CaptionStyle`), with backward-compatible JSON serialization.
  - Implemented vertical top-to-bottom, right-to-left column layout in `TextRasterizer` with automatic Unicode CJK vertical punctuation substitution, safe-height auto-scaling, and independent vertical-mode horizontal positioning (`CaptionStyle.x`, default `0.88`).
  - Added **Direction (`横排 / 竖排`)** switches to single/batch Text Inspector and Dynamic Captions Inspector, synced across track/all subtitle style sync and Paste Attributes, and exposed `orientation` (and `x` for `set_captions`) in MCP tools (`add_title`, `set_captions`, `get_project`).
- **Cross-Project User Presets ("★ 我的预设 / My Presets") (`project-model`, `app-egui`)**:
  - Added `UserPreset` / `UserPresetPayload` persisted to `~/.colliecut/presets.json` for saving and reusing tuned visual clip looks (color grade, WGSL effects, transform, fades, transition), subtitle/text typography styles (preserving target clip text), and dynamic caption styles across projects.
  - Added an inline **★ My Presets** save/apply/delete section at the top of the Effects (`特效 / FX`) panel with single-step Undo.
- **Prominent AI Annotation Entry & Monitor Quick-Note Popover (`app-egui`)**:
  - Added a high-contrast **`📌 标给AI / 📌 Note AI`** pill button (with open-pin badge count) right next to **Magic** in the top bar, and renamed the review tab to **`AI批注 / AI Notes`**.
  - Added a floating quick AI-note composer anchored directly above the monitor transport bar (`Shift+M` or clicking `📌 标给AI`) for frame-accurate note entry without leaving the current left dock tab, plus one-click **`发给AI(N)`** Markdown export.

## [0.10.2] - 2026-12-21

### Added
- Press **F** or use the monitor's expand button to give portrait videos more room. The preview keeps the original aspect ratio and provides playback controls, frame stepping, and a seek bar. Press **Esc** or **F** to return to the editing layout.

### Changed
- Choose **中文** or **EN** next to the CollieCut icon in the top-left corner. The active language is highlighted and saved between sessions. The duplicate language control has been removed from Settings.
- The macOS installer opens with CollieCut on the left and Applications on the right. The mounted volume includes the version number.

## [0.10.1] - 2026-12-20

### Fixed
- New now asks before clearing redo history after an import is undone.
- On macOS, Open distinguishes cancellation from picker errors. If opening with a starting folder fails, it retries once without that folder and reports any remaining error.
- Fixed playback crashes with overlapping hardware-decoded layers and oversized images. Restored the persistent Chinese/English switch in the top bar.
- Fixed Windows shader compilation in the delogo and bloom sampling loops. Updated the Windows FFmpeg download fallback and test fixtures.
- The macOS bundle now reports the same version as the executable.

## [0.10.0] - 2026-12-17

### Added
- **First-Class Frame-by-Frame Review Panel & MCP `get_review_pins` Tool (`app-egui`, `mcp-server`)**:
  - Promoted Frame-by-Frame Review Pins out of the buried Inspector `FX` footer into a dedicated 4th Left Dock tab (**`审片 / Review`** with live open-pin badge count, `ui/review_panel.rs`). Supports playhead `HH:MM:SS:FF` + `#frame` pinning, Red/Yellow/Green status tints, `All / Open / Resolved` filters, click-to-seek, Undoable resolve / inline-edit (with auto-focus and consumed `Escape`) / delete, 1-click **`Copy for Agent / 复制给 AI`** Markdown export with auto-rendered frame snapshots, and `.review.json` export.
  - Added a custom vector-painted quick-pin button beside `M` on the Monitor transport bar (`monitor.rs`) and global **`Shift+M`** shortcut (`ShortcutEvent::QuickReviewPin`) with Help modal & bilingual `ZhCn`/`En` support; replaced the old Inspector `FX` form with a compact jump button.
  - Added read-only MCP tool **`get_review_pins(include_resolved?, render_snapshots?)`** (raising total MCP tools from `73 -> 74`) returning chronologically sorted pins with SMPTE timecode, frame index, active clips, resolved flag, and strict exact-timestamp JPEG frame snapshots (never leaking unrelated clips on black gaps or portrait media).
- **Pure-Rust WSOLA Pitch-Preserving Time Stretch (`project-model`, `audio-engine::time_stretch`, `timeline-engine`, `app-egui`)**:
  - Added `Clip.preserve_pitch` (defaults to `true`, skipped in JSON when default for backward compatibility) and a zero-dependency pure-Rust stereo WSOLA time-stretcher (`WIN=1920`, `HS=960`, two-stage normalized cross-correlation, slow-mo tail clamping) wired into live preview, MP4 export, Smart Render v2 segment cache hashing (`b"wsola_stretch_v1"`), and the Inspector **`保音高 / Preserve Pitch`** toggle (with locked-track protection).
- **4-Surface AI Parity (`AudioEnhance`, `BlendMode`, `preserve_pitch`) & 74-Tool Documentation Sync (`mcp-server`, `schemas/`, `docs/`, `README*.md`, `skills/`)**:
  - Exposed `blend_mode`, `audio_enhance` (preset shorthand string or custom object with sequential `tts -> beat -> voiceover` layering), and `preserve_pitch` across `schemas/storyboard.schema.json`, `compile_storyboard`, `patch_clip` (with target track-lock enforcement & atomic pre-validation), and MCP `set_clip_effects` / `set_clip_audio` / `set_clip_speed` (with bidirectional linked A/V sync without clobbering `A1` edits), locked by `schema_parity_tests.rs`.
  - Synced `README.md`, `README.zh-CN.md`, `docs/AI_AGENT_GUIDE*.md`, `docs/USER_GUIDE*.md`, and `skills/colliecut-video-editor/SKILL.md` to exact **74 MCP tools** and `v0.9–v0.10` capabilities.
- **Content-Hash One-Click Relink Missing Media & Double-Click Track Renaming (`project-model`, `app-egui`, `mcp-server`)**:
  - Added an amber missing-media banner in Media Bin (`media_bin.rs`) with **`一键重连 / Auto-Relink`** (via `AssetLibraryStore` content hash) and **`选目录找回 / Locate Folder…`** (hash-first with strict no-cross-hash guard, folder-first & deduplicated filename+duration fallback for unhashed legacy projects), committing all updates in 1 atomic Undo step and evicting/reloading audio PCM, waveforms, scrub caches, thumbnails, and preview across Relink, Undo, and Redo.
  - Added `Track.name: Option<String>` (exposed in `.ccut.json` and MCP `get_project`) and double-click inline track header renaming (`toolbar_and_ruler.rs`) with `Enter` atomic Undo commit, consumed `Escape` cancellation, and voiceover recording lockout.

---

## [0.9.0] - 2026-12-17

### Added
- **Non-Modal Timeline Voiceover Recording (`audio-engine`, `timeline-engine`, `app-egui`, `scripts/package-macos.sh`)**:
  - Added lock-free cross-platform microphone capture (`audio-engine::recorder`, `cpal 0.15` + `ringbuf 0.4`, zero new crates) with streaming 16-bit PCM WAV output, device enumeration/hot-refresh, `Mix / Ch1 / Ch2` multi-channel routing for USB audio interfaces, 40ms live waveform peaks, and silent-input permission hints.
  - Added a non-modal floating **Voiceover Bar** (`● 录音 / ● Record` in Timeline toolbar & Media Bin dock) with 16-segment dBFS input meter, visual 3-2-1 Monitor countdown badge, **Mute Timeline** (silencing speakers while keeping 60fps `MasterClock` sync + Bluetooth HFP stream-error recovery), **Auto-Duck BGM** via windowed `volume_db` keyframe automation (`apply_windowed_ducking_for_clips`: `-10 dB`, 250ms fade-in / 400ms fade-out, merging multiple takes cleanly without crushing the whole song), **Clear Voice** auto-enhance toggle, live growing crimson timeline waveform clip, `Space`/`Escape` recording shortcuts, destructive edit lockout while active, and `NSMicrophoneUsageDescription` in macOS `Info.plist`.
- **Built-In Pure-Rust Voice Cleanup, Noise Gate & 3-Band Biquad EQ (`project-model`, `audio-engine::dsp`, `timeline-engine`, `app-egui`)**:
  - Added `AudioEnhance` & `AudioEqPreset` (`Off`, `ClearVoice`, `WarmPodcast`, `BackgroundMusic`) powered by `f64` RBJ Biquad filters (20–400 Hz Butterworth high-pass, 120 Hz low-shelf, 2.5 kHz presence peaking, 8 kHz high-shelf) + smooth stereo-linked RMS noise gate with 8ms look-ahead seed and 4 dB hysteresis for seamless Smart Render segment boundaries.
  - Wired identically into live preview, MP4 export, and Smart Segment Render cache hashing, with Inspector preset chips and coalesced-Undo sliders.
- **`Q` / `W` Ripple Trim & Hardware-Exact WGSL Blend Modes (`project-model`, `gpu-compositor`, `timeline-engine`, `app-egui`)**:
  - Added `Q` (Ripple Trim Start to Playhead) and `W` (Ripple Trim End from Playhead) atomic timeline operations with selected-track scoping, downstream linked A/V sync, and Help modal entries.
  - Added hardware premultiplied `wgpu` Blend Mode pipelines (`Normal`, `Multiply`, `Screen`, `Add`) with zero extra render targets, Inspector selector for all visual clips, Smart Render cache invalidation, and real GPU pixel readback tests.

### Fixed
- **Subtitle Editing & Persistence (`app-egui`)**:
  - Fixed IME same-frame commit/Enter handling, row-switch edit preservation, `Cmd/Ctrl+S` save-while-typing, and dirty SVG template subtitle draft flushing on project save.

### Changed
- **Modularization & Documentation (`app-egui`, `README.md`, `README.zh-CN.md`)**:
  - Extracted `app_voiceover.rs`, `state_voiceover.rs`, and `state_library.rs` cleanly from `main.rs` (-688 lines) and `state.rs` (-924 lines) with zero breaking public API changes.
  - Synced `README.md` and `README.zh-CN.md` to current shipped capabilities (73 MCP tools, 15 CLI subcommands, 5 skills, 20 plugins).

---

## [0.8.2] - 2026-12-15

### Fixed
- **Windows Light-Mode Black Blocks & Theme Flip (`app-egui`)**:
  - Locked `egui::Theme::Dark` explicitly in `theme::configure_fonts_and_style`, registered CollieCut's Editroom dark `Style` onto both `Theme::Dark` and `Theme::Light` slots, and sent `ViewportCommand::SetTheme(SystemTheme::Dark)` for matching native window chrome. Prevents Windows' default Light OS theme (`RawInput::system_theme = Some(Theme::Light)` on Frame 1) from overriding the app into `Visuals::light()` and rendering dark-filled buttons as unreadable black-on-black blocks.
  - Added explicit `theme::TEXT_PRIMARY` foreground color on dark-filled MCP copy, AgentConnect pill, and language toggle buttons in **Settings**, plus regression test `configure_fonts_and_style_stays_dark_under_windows_light_system_theme`.

---

## [0.8.1] - 2026-12-14

### Added
- **Automatic GitHub Release Update Checker & Notification (`app-egui`)**:
  - Added a dedicated non-blocking background update checker (`update_check.rs`) querying `https://api.github.com/repos/bxgh-team/colliecut/releases/latest` on startup with a 6-hour cooldown, short HTTP timeouts (5s connect / 8s read), numerical SemVer comparison, draft/prerelease filtering, and automatic platform installer asset selection (`.dmg` on macOS, `.exe`/`.msi` on Windows, `.AppImage`/`.deb`/`.tar.gz` on Linux).
  - Added a non-intrusive emerald **Top Bar update pill** (`↑ vX.Y.Z`) shown only when a newer non-skipped GitHub Release is available, opening a dedicated **Update Available Modal** with version diff, release notes preview, direct platform download link, GitHub Release page link, and **"Skip This Version"** persistence (`update_state.json`).
  - Added a **Software Updates / 软件更新** section in **Settings** displaying the installed version, startup auto-check toggle, manual **"Check Now / 立即检查更新"** button, and live check status.
  - Enabled `colliecut --version` on the CLI.

---

## [0.8.0] - 2026-12-13

### Added
- **Non-Destructive 4-Edge GPU Crop & 8-Handle Canvas Gizmo (`project-model`, `gpu-compositor`, `timeline-engine`, `mcp-server`, `app-egui`)**:
  - Added `crop_left`, `crop_right`, `crop_top`, and `crop_bottom` (`[0.0..0.95]`) to `ClipEffects`, WGSL `composite.wgsl` (`crop_rect` 16-byte aligned uniform with cropped rounded-corner SDF parity), and `storyboard.json` + schema.
  - Added an interactive **8-Handle Monitor Canvas Gizmo** for selected Video & Image clips: drag the 4 white edge bars to crop directly on the live 60fps canvas, drag the 4 corner squares for proportional scaling, and drag the body to reposition with **magnetic center alignment snap guides**.
  - Added Inspector **Crop** sliders and one-click symmetric aspect crop presets (`16:9`, `3:4`, `1:1`, `9:16`, `Reset`).
- **AI Production Workflow Upgrades (`mcp-server`, `timeline-engine`, `app-egui`)**:
  - Added per-shot `duration: "auto" | <seconds>` and top-level `speed_guard: [min, max]` in `storyboard.json` & schema, eliminating manual `fraction` arithmetic and preventing accidental slow-motion/speed-up drift.
  - Added `title_cards[].locked` (`TextStyle.locked`) so `--critique-fix` never shrinks intentional oversized hero titles or impact stamps.
  - Added `colliecut ingest <DIR> --strip-audio --qc-grid <JPG> --out-manifest <JSON>` CLI command to natural-sort, probe, losslessly strip hallucinated AI video audio, and generate labeled `N×3` visual QC contact sheets + `assets_manifest.json` in one shot.
  - Upgraded **Review Pins ("Copy for Agent")** to include readable track/filename labels and auto-saved JPEG frame snapshots in `<project_dir>/review_pins/`.

### Changed
- **UI Declutter & Tabbed Right Inspector (`app-egui`)**:
  - Streamlined the overcrowded Top Bar by removing redundant/low-frequency controls (`去水印`, `配音`, `HUD`, `中/EN`) — moving Language and Telemetry HUD cleanly into **Settings** while keeping Voiceover in the Left Media dock and Delogo in Inspector FX / Plugin Center.
  - Replaced the single-column Inspector waterfall for visual clips with a clean 4-tab bar (**Basic / Crop**, **Color**, **Audio**, **FX**).

### Performance
- **Smart Render 10× Incremental Speedup (`timeline-engine`)**:
  - Replaced raw UUID serialization in `segment_content_hash` (`colliecut_smart_seg_v2`) with deterministic UUID-free semantic track/asset/clip projections so untouched segments achieve **100% cache hits** across `--build` rebuilds instead of full cache invalidation.
  - Shared a single lazily initialized `GpuCompositor`, `TimelineDecoderPool`, and decoded `audio_pcm_by_path` session across all cache-miss segments in `smart_export_project`, eliminating redundant per-segment Metal pipeline initialization and full-song PCM decoding.

---

## [0.7.3] - 2026-12-13

### Added
- **Built-in 16:9 Horizontal Dual-Theme Cover Template (`media-engine`, `mcp-server`, `app-egui`)**:
  - Added built-in Rust parametric SVG template `cinema_frame_horizontal` (`1920×1080`, presets `dark` / `cream` / `minimal`) matching portrait `cinema_frame` typography: full-bleed theatrical obsidian gradient poster (`dark`) and warm cream-paper framed picture-book card (`cream`), complete with OpenType-measured CJK title, optional 2×2 red stamp seal, hairline divider, and subtitle.
  - Upgraded `publish-kit` (`derive_publish_covers_with_brand`) to style `publish/covers/cover_16x9.jpg` automatically with `cinema_frame_horizontal` whenever a project uses `cinema_frame`, and to honor `storyboard.cover.at` as the default hero timestamp.
  - Added `cover.horizontal_out` to `storyboard.json` & schema, and auto-emitted matched `<cover_stem>_horizontal.jpg` (`1920×1080`) alongside portrait covers during `--build` when a `cinema_frame` brand frame is active.
- **Direct Browser Draft Publish Entry in GUI (`app-egui`)**:
  - Added a direct **Publish Drafts / 立即发布草稿** button on the Publish plugin card in **Plugin Center → Publish** (and in the **Export** modal whenever an already-rendered `.mp4` exists in the project folder), enabling one-click multi-platform draft publishing without re-exporting.

---

## [0.7.2] - 2026-12-12

### Fixed
- **Prevent Unintended Multi-Track Split (`app-egui`)**:
  - Fixed `split_at_playhead` silently falling back to splitting every track in the entire project when a clip was selected but the playhead sat elsewhere on the same track (e.g., making a second cut after a prior split). When a selection exists, splitting is now strictly scoped to the selected track(s) (plus linked partners), never slicing unrelated video/audio/subtitle tracks.
- **Flush Touching Clip Rendering & Close Gaps Polish (`app-egui`)**:
  - Adjacent flush clips on the same track (such as after **Close Gaps / 消除间隙**) now render with `0px` square flush corners and a single subtle `1px` cut hairline instead of `4px` rounded capsule notches and double borders, making closed vs gapped edits immediately unmistakable.
  - Included dedicated `Text` tracks (`T1..Tn`) in `close_gaps_for_selected_or_all` and added clear status-bar feedback.

---

## [0.7.1] - 2026-12-12

### Added
- **One-Click AI Vocal & Accompaniment Separation in GUI (`speech-engine`, `app-egui`, `plugins/`)**:
  - Added **Separate Vocals / BGM (`分离人声 / 伴奏`)** button directly inside the right Inspector audio section and the timeline right-click context menu for any selected Video (with audio) or Audio clip.
  - Automatically slices the exact trimmed clip range into a clean 48kHz stereo WAV (so QuickTime `.mov` screen recordings and trimmed voice-sampling clips separate rapidly without codec issues), runs the installed `AudioSeparate` plugin (`demucs_vocals`) on a background thread, saves `<name>_vocals.wav` + `<name>_accompaniment.wav` into `stems/`, imports both into the Media Bin, places them aligned on independent Audio tracks, and digitally silences (`-60 dB`) the original clip cleanly in one atomic Undo step.
  - Bundled `plugins/demucs_vocals.json` and dual-stem `plugins/scripts/demucs_separate.py` supporting `COLLIECUT_ACCOMPANIMENT_OUT` / `--accompaniment` and automatic `.mov`/`.mp4` audio extraction.

---

## [0.7.0] - 2026-12-12

### Added
- **Dedicated Text / Subtitle Tracks (`T1..Tn`) & Unified Font Selector (`project-model`, `gpu-compositor`, `mcp-server`, `app-egui`)**:
  - Added first-class `TrackKind::Text` (`T1..Tn`) tracks composited strictly above all video tracks with `+字幕轨` / `+T` timeline toolbar button, warm gold track headers, and full backward compatibility with legacy `Video`-track text clips.
  - Added searchable **Inspector Font Selector** with macOS 15+ MobileAsset CJK font discovery (`WeibeiSC-Bold`, `Xingkai`, `Kaiti`, `Baoli`, `Songti SC`, `PingFang SC`, etc.), user font directories (`~/Library/Fonts`, `CollieCut/fonts`), and native **Browse…** `.ttf`/`.otf`/`.ttc` file picker.
  - Consolidated all text & subtitle visual styling (font, size, bold, color, position, GPU animations) into the right Inspector as the single source of truth, preserving per-clip independence while adding **track-scoped style sync** (`Apply Style to All on T?`) and **multi-selection batch text styling**.
  - Streamlined the left Subtitle panel into a track-filtered text & timing editor (with compact `Import SRT` / `Export` utilities creating dedicated subtitle tracks) and renamed toolbar `CC Captions` to **AI Captions / AI 语音字幕** to eliminate confusion.
  - Added optional `title_cards[].track` grouping and `animation` in `storyboard.json` & schema so opening titles, prologues, and lyrics land cleanly on separate `T1/T2/T3` tracks.
- **Global Asset Library & Content-Hash Delogo Memory (`media-analyzer`, `mcp-server`, `app-egui`)**:
  - Added SQLite-backed global asset library with path-independent `fast_content_hash`, customizable default library directory, Media Bin **Library** tab, `colliecut library` CLI subcommands, and 5 MCP library tools.
  - Added `library://` URI resolution in `storyboard.json`, automatic content-hash delogo inheritance, and one-click **Save Delogo to Library** in the GUI Inspector.
- **Parameterized SVG Brand Frame & Story Card Templates (`media-engine`, `mcp-server`, `app-egui`)**:
  - Added dual-track SVG template engine (`cinema_frame`, `story_card`, and external templates) with `usvg` CJK glyph width measurement, top-level `brand_frame` auto-duration & track reservation, `colliecut templates` / `render-template` CLI, MCP template tools, surgical template patching, and an in-place Inspector template editor.
- **Multi-Platform Publish Plugin & Chrome Draft Publisher (`mcp-server`, `app-egui`, `plugins/`)**:
  - Added `PluginCategory::Publish`, multi-aspect (`9:16` / `3:4` / `16:9`) cover derivation, compliance linter, `colliecut publish-kit` / `publish` / `setup-publish` CLI & MCP tools, detached loopback bridge, and native MV3 Chrome draft publisher extension (Douyin / Xiaohongshu adapters + fallback HUD).

### Fixed
- Prevented transport bar stereo VU meter and playback controls from overlapping at narrow window widths (`app-egui`).

---

## [0.6.4] - 2026-12-10

### Fixed
- **Export Output Path on macOS `.app` & Windows `Program Files` Launches (`app-egui`)**:
  - Fixed `media encode failed: avio_open failed: Read-only file system` when launching `CollieCut.app` from Finder / `/Applications` (where `cwd` is read-only `/`) and clicking Export without manually browsing.
  - All default, empty, and relative export paths (MP4/WAV/FCPXML/EDL) now resolve to a guaranteed-writable absolute directory (`<project_dir>` → `~/Movies/CollieCut` / `Videos\CollieCut` → `~/Desktop` → `$HOME` → temp dir), auto-creating parent folders and opening the native Browse dialog in that same directory.

---

## [0.6.3] - 2026-12-09

### Added
- **Built-In Pure-Rust Cross-Platform SVG Engine (`media-engine`, `mcp-server`, `app-egui`)**:
  - Integrated pure-Rust `resvg 0.51` + `usvg` + `fontdb` + `tiny-skia` (Apache-2.0/MIT, zero external runtime dependencies across macOS, Windows, and Linux).
  - Native `.svg` / `.svgz` asset support throughout the entire CollieCut pipeline: Media Bin import, Windows/macOS/Linux drag-and-drop & file pickers, real-time GPU preview compositing, MP4/MOV export, cover generation, and media analysis — with straight-alpha unpremultiplication so translucent strokes, glows, and shadows composite cleanly without dark halos.
  - **Cross-Platform CJK Font Alias Resolver**: Automatically maps single-platform CJK font names (`Songti SC` / `STSongti-SC-Bold` / `PingFang SC` / `Kaiti SC` ↔ `Source Han` / `Noto CJK` / `Microsoft YaHei` / `SimSun` / `KaiTi`) and loads optional custom fonts from `CollieCut/fonts`.
  - **Inline `svg` Support in `storyboard.json` & Schema**: Both `shots` and `overlays` now accept either `path` or inline `"svg": "<svg ...>...</svg>"` XML (content-hashed into `.svg` assets automatically), removing any need for OS-specific Swift/Python/Playwright overlay scripts.
  - **`colliecut render-svg` Subcommand**: Added `colliecut render-svg <input.svg|-> [--out out.png] [--width W] [--height H]` returning structured JSON for instant cross-platform SVG-to-PNG preview and QC.
- **Updated Bundled AI Skills (`skills/colliecut-video-editor`)**:
  - Documented native `.svg` / inline `svg` / `colliecut render-svg` / `colliecut audit` and explicitly prohibited OS-bound `.swift` / `osascript` / Python drawing scripts for overlays and title cards.

---

## [0.6.2] - 2026-12-08

### Architecture & Refactoring
- **Modularized MCP Tools & Timeline UI (`mcp-server`, `app-egui`)**:
  - Split the 6,292-line `crates/mcp-server/src/tools.rs` monolith into 7 cohesive modules (`mod`, `host`, `schema`, `helpers`, `handlers_media`, `handlers_timeline`, `handlers_pro`).
  - Split the 3,629-line `crates/app-egui/src/ui/timeline.rs` monolith into 5 focused modules (`mod`, `math`, `toolbar_and_ruler`, `lanes`, `render_clip`).
- **4-Surface AI Schema Parity & E2E Coverage (`mcp-server`, `app-egui`, `schemas/`)**:
  - Unified all 10 GPU transitions, 6 atmosphere FX (`bloom`, `light_leak`, `chromatic_aberration`, `glitch`, `camera_shake`, `vhs`), and 6 text animations across `storyboard.rs`, `schemas/storyboard.schema.json`, `surgical.rs`, and MCP tools.
  - Added automated `schema_parity_tests` locking JSON schema/parser parity and achieved 62/62 MCP HTTP E2E tool coverage.

### Added
- **Idiomatic Clap Subcommands & One-Stop `colliecut audit` QC (`app-egui`)**:
  - Added 8 ergonomic subcommands (`build`, `patch`, `inspect`, `align-lyrics`, `motion`, `search-media`, `audit`, `doctor`) while keeping full backward compatibility with legacy `--flag` invocations.
  - Added `colliecut audit <project.ccut.json> [--out-sheet ...]` to run structural checks, missing-asset checks, timeline gap/overlap audits, subtitle collision detection, exact `f64` peak/RMS dBFS audio loudness measurement, and optional contact-sheet generation in one JSON command.
- **Manual Editing Ergonomics Upgrade (`app-egui`, `project-model`)**:
  - **Timeline Box Selection, Clipboard & Context Menu**: Drag empty timeline space for rectangular marquee selection, copy/paste clips (`Cmd+C` / `Cmd+V`), Paste FX & Grade Attributes (`Cmd+Shift+V`), Select All (`Cmd+A`), Select Forward from Playhead (`A`), and right-click clip context menu.
  - **Direct Transition-Duration Drag Handles**: Drag the glowing right edge of any clip's incoming transition directly on the timeline to adjust transition duration with coalesced Undo.
  - **Real-Time Stereo VU Audio Level Meter**: Added a 12-segment green/amber/red stereo audio level meter to the preview monitor transport bar.
  - **Persistent Recent Projects**: Persists up to 10 recently opened/saved `.ccut.json` and `storyboard.json` paths, surfaced in the top-bar **Recent ▾** dropdown and as quick-open pills on the empty-canvas welcome hero.
  - **Draggable Timeline Keyframe Diamonds & Context Actions**: Gold keyframe span rail + directly draggable keyframe diamonds along the bottom of clips (frame-snapped + playhead magnetic snap + live timestamp pill + coalesced Undo), plus right-click **Add Keyframe at Playhead** and **Clear Keyframes**.

### Fixed
- Fixed `ClipEffects::is_identity()` in `project-model` to check all 6 atmosphere FX fields so atmosphere-only effects are never dropped during serialization or GPU compositing.

---

## [0.6.1] - 2026-12-08

### Added
- **Image Clip Speed Scaling (`project-model`, `app-egui`)**:
  - Still image clips now support `0.25x–4.0x` speed scaling in `set_clips_speed` and the right Inspector (`0.5x / 1x / 1.5x / 2x / 4x` quick chips + slider), proportionally scaling timeline duration and rippling following clips cleanly without drift.
- **Multi-Clip Segment Group Speed (`project-model`, `app-egui`)**:
  - Selecting 2 or more clips now keeps the right Inspector open with a dedicated **Segment Group Speed** panel (`0.5x / 0.75x / 1.25x / 1.5x / 2x / 3x / 4x`, custom factor slider, and 1.0x reset).
  - `Project::scale_clips_group_speed` scales Video, Audio, Image, Solid, and Text clips proportionally along with their relative offsets from the selection origin, preserving internal sync and rippling downstream clips in one atomic Undo step.

---

## [0.6.0] - 2026-12-07

### Added
- **GPU Effects, Transitions & Text Animation Pack (`gpu-compositor`, `timeline-engine`, `app-egui`, `mcp-server`)**:
  - Expanded real-time WGSL GPU transitions from 3 to **10**: `CrossDissolve`, `WhipPan`, `ZoomBlur`, `FlashWhite`, `DipToBlack`, `SlideLeft`, `SlideUp`, `GlitchCut`, `LightLeak`, and `CircleReveal` (unified across GUI, `storyboard.json`, and MCP tools).
  - Added **6 real-time WGSL atmosphere FX** (`bloom`, `light_leak`, `chromatic_aberration`, `glitch`, `camera_shake`, `vhs`) with 8 one-click presets and live intensity sliders.
  - Added **6 native GPU text/subtitle animations** (`None`, `FadeUp`, `PopBounce`, `SlideLeft`, `BlurReveal`, `ZoomIn`).
  - Added a dedicated left-dock **Effects / FX** preset panel (`Media` / `FX` / `Subtitles` 3-tab dock).
- **Manual Subtitle Editor Panel (`app-egui`)**:
  - Chronological subtitle list synced bidirectionally with the timeline and monitor: click any timestamp to seek & select, inline text editing, surgical `±0.1s` nudge and `[` / `]` playhead In/Out snap buttons, batch time-shift (`±ms`), one-click style sync across all subtitles, and lossless `.srt` import/export.
- **Pluggable Motion Graphics (`PluginCategory::MotionRender` & `--render-motion`)**:
  - General-purpose `motion_render` plugin architecture + `colliecut --render-motion <COMPOSITION> --props <PROPS_JSON> --out <OUT.MP4>` CLI for integrating external motion-graphics engines (e.g., Remotion).
- **Upgraded Vocal Isolation & Lyric Alignment (`speech-engine`)**:
  - Added `PluginCategory::AudioSeparate` (e.g., Demucs vocal separation with fingerprinted stem caching), exact-anchor DP lyric alignment with CJK Traditional/digit normalization, and pure-Rust VAD onset/tail duration refinement.

### Fixed
- **Open Project Dialog & Smart Drag-and-Drop (`app-egui`)**:
  - Open Project dialog now defaults to the active project directory or `~/Movies/CollieCut` and filters `.ccut.json` / `.json` files on macOS/Windows/Linux.
  - Drag-and-drop now automatically routes `.ccut.json` projects, `storyboard.json` files, `.srt` subtitle files, project folders (auto-opening contained `.ccut.json` / `storyboard.json`), and media folders (recursively importing supported media).

---

## [0.5.1] - 2026-12-03

### Added
- **Automatic Video Cover / Homepage Poster (`cover` & `--cover`)**:
  - Every `colliecut --build ... --render output.mp4` run now automatically generates a full-resolution GPU-graded cover poster (`<output>.cover.jpg`, returned as `cover_path` in JSON output) unless `"cover": { "enabled": false }`.
  - Samples a non-black hero frame (avoiding `fade_in` black frames), strips timed mid-video subtitles/captions so they never collide with the cover headline, preserves the exact 3D LUT, film grain, vignette, and letterbox matte, and renders crisp Songti/system-font title + subtitle typography.
  - Supports standalone `--cover <FILE.JPG|PNG>` and declarative `storyboard.cover` overrides (`at`, `title`, `subtitle`, `font`, `title_size`, `subtitle_size`, `color`, `subtitle_color`, `darken`, `out`) in `schemas/storyboard.schema.json`.

---

## [0.5.0] - 2026-12-03

### Added
- **Native MV / Documentary Subtitles, Cross-Beat Title Cards & Cinema Framing (`storyboard.json`)**:
  - Top-level `subtitles` loads timed `.srt` or `.lrc` lyric/subtitle files directly onto a dedicated track (completely decoupled from TTS `voiceover`) with custom system `font` (e.g. `"Songti SC"`, `"Kaiti"`), `size`, `y`, `color`, `bold`, and `fade_in` / `fade_out`.
  - Top-level `title_cards` places main + subtitle typography across arbitrary `[start, end]` timeline windows independently of beat cuts.
  - Global film controls: `vignette`, `film_grain`, `fade_in`, `fade_out`, and `letterbox` (`"2.35:1"`, `"2.39:1"`, `"1.85:1"`) rendered automatically above video and below subtitles/titles.
  - Strict `look` enum validation in `schemas/storyboard.schema.json` and `compile_storyboard_into_project` (canonical 9 3D LUT looks synced with `gpu_compositor::LookId`, emitting clear compile warnings on unknown names).
- **Forced Lyric Alignment (`--align-lyrics`)**:
  - New `colliecut --align-lyrics <AUDIO> --lyrics <LYRICS.TXT> [--lang zh] [--out lyrics.srt|lrc]` command backed by CollieCut's local ASR (WhisperKit / whisper.cpp) and global character-level DP alignment (`speech-engine::lyrics`), tolerating singing ASR errors while outputting monotonic `.srt`/`.lrc` files.
- **Pluggable Stock & External Media Search (`--search-media` + `PluginCategory::MediaSearch`)**:
  - New `colliecut --search-media <QUERY> [--provider mixkit|pexels|<plugin_id>] [--orientation landscape|portrait|any] [--limit N] [--download-dir DIR] [--out candidates.jpg]` CLI with automatic orientation validation and candidate Contact Sheet generation.
  - Extends `ColliePluginManifest` (`PluginCategory::MediaSearch`), `--doctor`, GUI Plugins Modal, and MCP `list_plugins` so external `local_cli` media search plugins (e.g. `yt-dlp` YouTube / Bilibili) can be installed in the user plugins directory without coupling to core.

### Fixed
- **macOS CJK Font Family Matching (`gpu-compositor`)**: `find_system_font_bytes` now matches family names like `"Songti SC"` and `"Kaiti SC"` against `Songti.ttc` / `Kaiti.ttc` system font files.
- **Repository Transfer**: Updated canonical GitHub URLs (`bxgh-team/colliecut`) across README, installer script, Homebrew formula, and JSON Schema.

---

## [0.4.0] - 2026-12-02

### Added
- **Surgical Timestamp Editing (CLI + 3 New MCP Tools — 62 Total)**:
  - **CLI**: `--inspect-at <SEC> [--out frame.jpg]` (renders exact frame + JSON snapshot of all active video/audio/title clips and captions at `SEC`), `--patch <JSON_OR_FILE>` (in-place clip edits: `trim`, `move`, `scale`, `x`, `y`, `zoom`, `fit_mode`, `blur_radius`, `look`, `exposure`, `contrast`, `saturation`, `temperature`, `title_text`, `title_size`, `title_color`, `title_x`, `title_y`, `gain_db`, `muted`, `transition`, `speed`, `delogos`), and `--preview-range <START:END>` (renders only a targeted sub-range MP4 in ~1–2 seconds without touching the rest of the timeline).
  - **MCP Tools (#60–#62)**: `inspect_at`, `patch_clip` (also auto-seeks the live Companion GUI playhead to the edited clip), and `preview_range`.
- **Configurable Live Visual Review & Auto-Seek (`--gui-mode`)**:
  - `--gui-mode <headless|review|live>` + `--seek <SEC>`: seamlessly pop open the 60fps Companion Review GUI right after `--build` / `--patch` (`review`) or watch live assembly (`live`), while keeping CI/batch pipelines silent (`headless`, default).
  - Upgraded `--watch` hot-reload with `<project>.focus.json` sidecar + automatic clip-diff playhead seeking and bilingual status toast so users immediately see the exact frame the AI just modified.
- **Content-Addressed TTS Cache & Beat/GOP-Aligned Smart Segment Render (`--smart-render`)**:
  - **128-bit FNV-1a TTS Cache** (`tts_<hash>.wav` + `.transcript.json`, default `<temp>/colliecut_tts_cache`): unchanged voiceover lines reuse cached speech in `0ms` with `tts_cache_hits` / `tts_cache_misses` telemetry in `--build` JSON output.
  - **Pure Strict-LGPL Zero-Reencode MP4 Concatenation (`concat_mp4_segments`)**: Native `libavformat` packet-copy remuxer (`+faststart`, monotonic DTS/PTS, zero external `ffmpeg` binary dependency).
  - **`--smart-render [--cache-dir <DIR>]`**: Splits timelines at frame-aligned, transition-safe boundaries, hashes each segment's clips/effects/captions/audio + source asset `mtime/size`, re-renders only dirty segments, and losslessly concatenates cached + fresh MP4 segments (measured **5.3× faster** on a 6-beat 50s vertical timeline — `21.33s` → `4.03s`, with `69ms` remux — scaling to **10–15×** on longer timelines).
- **GPU-Native `contain_blurred_bg` Fit Mode & 17-Tap Radial Bokeh Shader**:
  - New `FitMode::{Fit, Fill, ContainBlurredBg}` and `blur_radius` in `project-model`, `schemas/storyboard.schema.json`, `gpu-compositor` (`composite.wgsl` 17-tap dual-ring radial Gaussian bokeh), `timeline-engine` (single-pass zero-duplicate-decode darkened bokeh background + 100% uncropped foreground), and Companion GUI Inspector UI.
  - Eliminates manual Python/FFmpeg letterboxing scripts when adapting 16:9/4:3 footage with burned-in lyrics or subtitles onto 9:16 vertical canvases.

### Fixed
- **Audio Loudness & Dialogue Ducking (`audio-engine`)**: `normalize_project_loudness` now skips muted tracks, and `apply_dialogue_ducking` prioritizes unmuted captioned audio clips (e.g., `A2` TTS voiceover) over muted `A1` source camera audio so dialogue ducking works accurately when original clip audio is muted.

---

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
