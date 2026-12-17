# CollieCut Complete User Guide

> Minimalist, cross-platform Rust AI Video Editor (macOS / Windows / Linux) · MIT License + strict LGPL-2.1+ FFmpeg  
> See also: [中文使用手册](USER_GUIDE.zh-CN.md) · [AI Agent Integration & 74-Tool MCP Guide](AI_AGENT_GUIDE.md) · [Film Editor Skill](../skills/colliecut-video-editor/SKILL.md)

---

## 1. Installation & First Launch

### macOS (Apple Silicon `arm64`)
1. Open `CollieCut-macos-arm64.dmg` and drag `CollieCut.app` into `/Applications`.
2. Because local release builds are ad-hoc signed, if Gatekeeper warns on first launch, open **System Settings → Privacy & Security → Open Anyway**, or run:
   ```bash
   xattr -cr /Applications/CollieCut.app
   open /Applications/CollieCut.app
   ```
3. All strict-LGPL FFmpeg shared libraries are bundled inside `Contents/Frameworks/` — zero external runtime dependencies required.

### Windows (`x64`)
- **Installer**: Run `CollieCut-Setup-x64.exe` (bilingual English / Simplified Chinese wizard, per-user no-UAC install, Start Menu + Desktop shortcuts, `.ccut.json` project association, uninstaller).
- **Portable**: Extract `CollieCut-win64-portable.zip` and double-click `colliecut.exe` (zero VC++ Redistributable required).

---

## 2. Workspace Overview

- **Top Bar**: Project New / Open / Save, Undo / Redo, Canvas Aspect Presets (`16:9 1080p`, `16:9 4K`, `9:16 Vertical`, `1:1 Square`, `4:5 Portrait`), Language Toggle (`ZH` / `EN`), Telemetry HUD, **`Voice` (Pluggable TTS)**, **`Delogo` (One-Click GPU Watermark Removal)**, **`Plugins (N)` (Visual Plugin Center)**, `✦ Magic` Drawer, Shortcut Help (`?`), Settings (`⚙`), and `Export`.
- **Left Dock (4 Tabs)**:
  - **`Media`**: Switches between **Project** media bin (`+ Import`, **`720p Proxy`** batch generator, quick-create **`Aa Text`** / **`■ Solid`** / **`♪ Voice` TTS**, full-text search across filenames + manual notes + transcripts, **`/`** URL/path bar, Media Folders, hover Source Preview, and **Missing Media One-Click Relink** via **`Auto-Relink`** / **`Locate Folder…`**) and **Library** (zero-copy cross-project Global Asset Library with content-hash memory for mood tags, notes, Delogo regions, and favorite subclip ranges).
  - **`FX`**: Visual effects, GPU transitions, atmosphere shaders, text animations, and parametric SVG templates (`cinema_frame`, `story_card`).
  - **`Sub`**: Chronological subtitle list & inline editor for `T1..Tn` text/subtitle tracks with search, track filter, timing shift, and CJK font controls.
  - **`Review`**: Dedicated **Frame-by-Frame Review Panel** with live open-pin badge counter, `All` / `Open` / `Resolved` filters, click-to-seek, inline note editing, resolve toggle, **`Copy for Agent`** (Markdown with frame snapshots), and **`Export JSON`** (`.review.json`).
- **Monitor (Center)**: Real-time `wgpu` GPU preview (Metal / DirectX 12 / Vulkan), transport controls (`J/K/L`, frame step, In/Out `I/O`, Marker `M`, **Quick Review Pin `📌` / `Shift+M`**), preview scale (`Auto` / `Half` / `Full`), live **Stereo L/R VU Meters**, and Telemetry HUD.
- **Inspector (Right)**: Auto-opens for the selected clip — Playback (Speed, **Preserve Pitch (WSOLA)**, Hero Speed Ramp, Reverse, 2s Freeze Frame), Audio (**Voice Cleanup & 3-Band EQ** presets/sliders, `-14 LUFS` Normalize, Auto-Duck BGM), Transform (Scale, Pan, Zoom Move, Opacity, **6-Channel Bezier Keyframes**), Color (8 built-in 3D Film LUTs, **Apple Log / S-Log3 / D-Log M IDT**, custom `.cube` 3D LUTs), Creative FX (**GPU Blend Modes `Normal`/`Multiply`/`Screen`/`Add`**, Rotation, Vignette, Film Grain, Atmosphere Shaders, Rounded PiP, Chroma Key, Multi-Region Delogo), Transitions (10 GPU shaders), and Captions (ASR Transcribe, Import SRT, CaptionFix, Export SRT / ASS).
- **Magnetic Timeline (Bottom)**: Multi-track Text (`T1..Tn`), Video (`V1..Vn`) & Audio (`A1..An`) with **double-click inline track renaming**, Select (`V`) / Blade (`B`), **`Q`/`W` Ripple Trim**, **Timeline Voiceover Recording (Mic)** with BGM auto-ducking, magnetic snapping, ripple delete, Detach Audio, Caption Track toggle, **`♪ Beat Marks`**, Marker Editor & Clear Marks, track controls (Mute / Solo / Lock / Hide / Gain dB / Remove Empty Track), and golden **`◆`** keyframe diamonds.

---

## 3. Importing, URL Download, Proxies, Notes & Missing Media Relink

1. **Local Media**: Click **`+ Import`** or drag-and-drop video, audio, images, or folders onto the window.
2. **Download Media from URL**: Click **`/`** beside the search bar, paste any `http://` or `https://` media URL, and press Enter — CollieCut downloads it in the background and adds it to your library.
3. **720p Editing Proxies**: Click **`720p Proxy`** in the Media Bin header to generate smooth 720p proxies for 4K/HD clips in the background (marked with a green **`PXY`** badge; final exports always render from original full-res media).
4. **Manual Searchable Notes**: Click **`✎`** on any media card to add or edit custom notes stored in SQLite FTS5 — immediately searchable in the Media Bin and readable by Magic AI / external MCP agents.
5. **Missing Media One-Click Relink (`Auto-Relink` & `Locate Folder…`)**:
   - When project media files are moved or renamed on disk, CollieCut automatically highlights offline assets with a warning banner inside the **`Media`** tab.
   - Click **`Auto-Relink`** to match missing files automatically against your **Global Asset Library** (prioritizing exact `fast_content_hash` matches even across file renames, followed by unambiguous filename + media-kind + duration matching).
   - Click **`Locate Folder…`** to choose a drive or directory where the moved media lives; CollieCut scans it recursively, prioritizes matches inside your selected folder, reloads waveforms/thumbnails, and commits every relinked path in **1 atomic Undo step**.

---

## 4. Frame-by-Frame Review Panel & Agent-Assisted Rework

1. **Drop a Review Pin at Any Frame**: Press **`Shift+M`** or click the **`📌`** quick-pin button beside `M` on the Monitor transport bar. CollieCut opens the Left Dock **Review** tab and focuses the note field at the exact playhead frame.
2. **Triage & Navigate**:
   - Filter pins by **All**, **Open**, or **Resolved**; the tab badge shows the live count of open pins.
   - Click any pin to jump the playhead directly to that exact frame.
   - Toggle a pin's checkmark to mark it **Resolved** (turns its timeline marker green).
3. **Hand Off to an AI Agent**:
   - Click **`Copy for Agent`** to copy a structured Markdown list of pins (SMPTE timecode, frame index, active clips, note, and exported JPEG snapshot paths for saved projects) into any AI coding chat, or click **`Export JSON`** to save a structured `.review.json` sidecar file.
   - Or connect an MCP Agent directly: the Agent calls **`get_review_pins(include_resolved=false, render_snapshots=true)`**, applies surgical fixes via `patch_clip`, and verifies each frame with `get_frame`.

---

## 5. Plugin Center, Open-Source TTS Voiceover & 60fps GPU Delogo

### 5.1 Visual Plugin Center
- Click **`Plugins`** in the Top Bar to open the **Plugin Center**, categorized by plugin type (`TTS`, `Delogo`, `Publish`, etc.).
- Each card shows live availability (**`● Ready`** / **`○ Setup`**), capability pills (`Local GPU (MLX)`, `Emotion Instruct`, `Voice Clone`, `Cloud API`), and one-click actions.
- Use **`+ Import Plugin (.json)`**, **`Open Folder`**, or **`Refresh`** to manage custom CLI/HTTP plugins in `~/Library/Application Support/CollieCut/plugins/` (macOS) or `%LOCALAPPDATA%\CollieCut\plugins\` (Windows).

### 5.2 Pluggable Open-Source & Cloud TTS + Direct Timeline Mic Recording
1. **TTS Modal**: Click **`Voice`** in the Top Bar (or **`♪ Voice`** in the Media Bin) to synthesize 48 kHz WAV voiceovers with **Qwen3-TTS 1.7B MLX**, **Kokoro-82M**, **Chatterbox Turbo**, **CosyVoice 2/3**, **IndexTTS2**, **Fish Speech 1.5**, **Edge Neural**, **Aliyun Bailian**, **OpenAI-Compatible API**, or offline system voices — with karaoke caption alignment and `-9 dB` BGM ducking in 1 atomic Undo step.
2. **Direct Timeline Voiceover Recording**: Click the microphone **`Rec`** button on the timeline toolbar to record live commentary straight onto an audio track at the playhead with automatic BGM ducking during playback and clean 48 kHz WAV capture.

### 5.3 60fps GPU Watermark Removal (Delogo)
- Click **`Delogo`** in the Top Bar (or open **Inspector → Effects → Watermark Removal (Delogo)**) to erase up to **4 simultaneous watermark regions** in real time using **`GPU Edge Inpaint`** (Coons-patch), **`GPU Soft Blur`**, or **`GPU Mosaic`**, with 4-corner presets and `X / Y / W / H / Feather` sliders.

---

## 6. Editing, Color, Blend Modes, Audio Cleanup & Pitch-True Speed

### 6.1 Pitch-Preserving Time Stretch (Pure-Rust WSOLA), `Q`/`W` Ripple Trim & Track Renaming
- **Preserve Pitch (WSOLA)**: In **Inspector → Playback / Speed**, **`Preserve Pitch`** is enabled by default so sped-up (`1.25×`–`4.0×`) or slowed-down (`0.25×`–`0.75×`) dialogue and music keep their natural pitch in both live playback and export. Uncheck it for classic varispeed pitch shift.
- **`Q` / `W` Ripple Trim**: Position the playhead inside a clip and press **`Q`** to ripple-trim the clip start to the playhead (closing the upstream gap automatically), or **`W`** to ripple-trim the clip end to the playhead (pulling trailing clips cleanly forward).
- **Double-Click Timeline Track Renaming**: Double-click any track label (`V1`, `A1`, `T1`, etc.) in the timeline header to assign an inline custom name (e.g. `V1 Main Cam`, `A2 Voiceover`, `T1 Lyrics`). Press `Enter` (or click away) to commit in 1 atomic Undo step, press `Esc` to cancel, or submit an empty name to revert to the default track code. Custom track names persist in `.ccut.json` and are visible to MCP Agents via `get_project`.
- **Speed Ramp, Reverse & Freeze Frame**: Apply smooth log-eased speed ramps (`hero_slowmo`, `ramp_in`), reverse playback, or 2-second freeze-frame holds.

### 6.2 Pure-Rust Audio Cleanup & 3-Band EQ (`audio_enhance`)
- In **Inspector → Audio**, apply one-click presets (**`Off`**, **`Clear Voice`**, **`Warm Podcast`**, **`Background Music`**) or fine-tune every stage non-destructively at 48 kHz:
  - **High-Pass Rumble Filter** (`20–400 Hz`, `0` = off) to remove desk thumps and AC hum.
  - **Smooth RMS Noise Gate** (`-60` to `-20 dBFS`, `-80` = off) to silence room hiss between spoken phrases.
  - **3-Band EQ** (`Low` 120 Hz / `Mid` 2500 Hz / `High` 8000 Hz, `±12 dB`).
- Pair with **`-14 LUFS` Normalize** and **Auto-Duck BGM** for broadcast-ready mixes.

### 6.3 Hardware GPU Blend Modes, Color, Keyframes & Transitions
- **GPU Blend Modes (`blend_mode`)**: In **Inspector → Effects**, choose **`Normal`**, **`Multiply`** (ideal for paper textures and ink stamps), **`Screen`** (light leaks, flares, glowing titles), or **`Add`** (additive particles and highlights) — rendered at 60fps in preview and export.
- **6-Channel Bezier Keyframes**: Keyframe Scale, X, Y, Rotation, Opacity, and Volume dB with easing curves; golden **`◆`** diamonds render directly on clips.
- **Color & Log IDT**: 8 built-in 3D film LUTs, Apple Log / Sony S-Log3 / DJI D-Log M conversion, and custom `.cube` 3D LUTs.
- **10 GPU Transitions**: `Cross Dissolve`, `Whip Pan`, `Zoom Blur`, `Flash White`, `Dip to Black`, `Slide Left`, `Slide Up`, `Glitch Cut`, `Light Leak`, and `Circle Reveal`.

---

## 7. Speech-to-Text (ASR), CaptionFix & SRT/ASS Export

Select any video or audio clip and open **Captions** in the Inspector:
- **`Transcribe`**: Loads cached/sidecar `.srt` or runs local `whisper-cli` / macOS `whisperkit-cli` off the UI thread.
- **`Import SRT`**: Bind any external `.srt` file so timeline cuts stay synced.
- **`Fix Word` (`CaptionFix`)**: Replace or delete misheard words without shifting timing.
- **`Export SRT` / `Export ASS`**: Export plain SubRip `.srt` or styled karaoke `.ass`.

---

## 8. Magic AI Studio, Cut Silences & Headless Batch CLI

Inside the **`✦ Magic`** drawer:
- **Aspect Selector (`9:16` / `1:1` / `4:5` / `16:9`) + `Auto-Reframe`**: Smart subject-tracking reframe with smooth pan keyframes.
- **`✂ Cut Silences`**: Local VAD silence & filler-word remover (`um`, `uh`, `嗯`, `呃`, etc.) with locked V/A & captions.
- **`Visual Self-Critique`**: GPU offscreen audit + automatic repair (gaps, black frames, exposure, title overflow, caption safe zone, `-14 LUFS`).
- **`✦ Multi-Agent Studio`**: 5 specialist roles (**Director → Colorist → Captionist → Mixer → Critic**) with visual scoring.

### Headless Batch CLI
```bash
colliecut \
  --auto-cut /path/to/media_dir \
  --prompt "cinematic 9:16 with captions" \
  --studio --reframe 9:16 --critique-fix \
  --codec h264 --quality high \
  --render /path/to/out_9x16.mp4 \
  --fcpxml /path/to/out.fcpxml \
  --edl /path/to/out.edl \
  --save-out /path/to/project.ccut.json
```

---

## 9. Essential Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Space` / `K` | Play / Pause |
| `J` / `L` | Shuttle Reverse / Forward |
| `←` / `→` | Step 1 frame (`Shift` = 10 frames) |
| `↑` / `↓` | Jump Previous / Next Edit Point |
| `V` / `B` | Select Tool / Blade Tool |
| `Q` / `W` | Ripple Trim Clip Start / End to Playhead |
| `Cmd/Ctrl + K` | Split at Playhead |
| `Delete` / `Shift + Delete` | Delete / Ripple Delete |
| `Cmd/Ctrl + D` | Duplicate Selected |
| `I` / `O` / `Alt + X` | Set In / Out / Clear In-Out Range |
| `M` | Add Marker (double-click flag to rename/recolor) |
| `Shift + M` | Quick Frame-by-Frame Review Pin (opens Review Panel & focuses note) |
| `Cmd/Ctrl + Z` / `Cmd/Ctrl + Shift + Z` | Undo / Redo |
| `Cmd/Ctrl + S` / `Cmd/Ctrl + E` | Save / Export |
| `?` | Keyboard Shortcuts Help |
