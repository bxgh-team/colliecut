# CollieCut v2.0 Complete User Guide

> Minimalist, cross-platform Rust AI Video Editor (macOS / Windows / Linux) · MIT License + strict LGPL-2.1+ FFmpeg  
> See also: [中文使用手册](USER_GUIDE.zh-CN.md) · [AI Agent Integration & 58-Tool MCP Guide](AI_AGENT_GUIDE.md) · [Film Editor Skill](../skills/colliecut-video-editor/SKILL.md)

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
- **Media Bin (Left)**: `+ Import`, **`720p Proxy`** batch generator, quick-create buttons (**`Aa Text`** / **`■ Solid`** / **`♪ Voice` TTS**), full-text search (filenames + visual tags/manual notes + spoken transcripts), **`/`** paste bar for local paths or `http(s)://` URL downloads, Media Folders, and hover Source Preview.
- **Monitor (Center)**: Real-time `wgpu` GPU preview (Metal / DirectX 12 / Vulkan), transport controls (`J/K/L`, frame step, In/Out `I/O`, Marker `M`), preview scale (`Auto` / `Half` / `Full`), live **Stereo L/R VU Meters**, and Telemetry HUD.
- **Inspector (Right)**: Auto-opens for the selected clip — Playback (Speed, Hero Speed Ramp, Reverse, 2s Freeze Frame), Audio (`-14 LUFS` Normalize, Auto-Duck BGM), Transform (Scale, Pan, Zoom Move, **Opacity**, **6-Channel Bezier Keyframes** with easing curve selector), Color (8 built-in 3D Film LUTs, **Apple Log / S-Log3 / D-Log M IDT**, custom `.cube` 3D LUTs), Creative FX (Rotation, Vignette, Film Grain, Rounded PiP, Chroma Key), Transitions (`Dissolve`, `Whip Pan`, `Zoom Blur`), and Captions (ASR Transcribe, Import SRT, Whisper Model Download, CaptionFix Typo Editor, Export SRT / ASS).
- **Magnetic Timeline (Bottom)**: Multi-track Video (`V1..Vn`) & Audio (`A1..An`), Select (`V`) / Blade (`B`), magnetic snapping, ripple delete, Detach Audio, Caption Track toggle, **`♪ Beat Marks`** (BPM auto-markers), Marker Editor & Clear Marks, track controls (Mute / Solo / Lock / Hide / Gain dB / Remove Empty Track), and golden **`◆`** keyframe diamonds on animated clips.

---

## 3. Importing, URL Download, 720p Proxies & Manual Notes

1. **Local Media**: Click **`+ Import`** or drag-and-drop video, audio, images, or folders onto the window.
2. **Download Media from URL**: Click **`/`** beside the search bar, paste any `http://` or `https://` media URL, and press Enter — CollieCut downloads it in the background and adds it to your library.
3. **720p Editing Proxies**: Click **`720p Proxy`** in the Media Bin header to generate smooth 720p proxies for 4K/HD clips in the background (marked with a green **`PXY`** badge; final exports always render from original full-res media).
4. **Manual Searchable Notes**: Click **`✎`** on any media card to add or edit custom notes stored in SQLite FTS5 — immediately searchable in the Media Bin and readable by Magic AI / external MCP agents.

---

## 4. Plugin Center, Open-Source TTS Voiceover & 60fps GPU Delogo

### 4.1 Visual Plugin Center
- Click **`Plugins (16)`** in the Top Bar to open the **Plugin Center**, categorized into **All**, **Voice (TTS)**, and **Delogo**.
- Each card shows live availability (**`● Ready`** / **`○ Setup`**), capability pills (`Local GPU (MLX)`, `Emotion Instruct`, `Voice Clone`, `Cloud API`), and a one-click **`Use Voice`** or **`Apply Delogo`** action.
- Use **`+ Import Plugin (.json)`**, **`Open Folder`**, or **`Refresh`** to manage custom CLI/HTTP plugins in `~/Library/Application Support/CollieCut/plugins/` (macOS) or `%LOCALAPPDATA%\CollieCut\plugins\` (Windows).

### 4.2 Pluggable Open-Source & Cloud Text-to-Speech (Voiceover / TTS)
1. Click **`Voice`** in the Top Bar (or **`♪ Voice`** in the Media Bin) to open the **Voiceover (TTS)** modal.
2. Choose from **6 pre-bundled open-source SOTA TTS plugins** plus built-in engines:
   - ★ **Qwen3-TTS 1.7B CustomVoice (Apache 2.0 · Local Apple Silicon MLX)**: 9 expressive speakers (`Uncle_Fu`, `Dylan`, `Eric`, `Vivian`, `Serena`, `Ryan`, etc.) + **Style/Tone (`instruct`)** prompt with 4 one-click presets (`Commercial`, `Documentary`, `Upbeat Tech`, `Warm Story`).
   - ★ **Kokoro-82M (Apache 2.0 · Local MLX)** & **Chatterbox Turbo (MIT · Local MLX)**.
   - **CosyVoice 2/3**, **IndexTTS2** (Bilibili video dubbing), and **Fish Speech 1.5** local HTTP server plugins.
   - Built-in **Edge Free Neural**, **Aliyun Bailian CosyVoice**, **OpenAI-Compatible API**, and **System Offline** voices.
3. For voice-cloning plugins (`supports_voice_clone`), click **`Browse Audio...`** to attach a 3–10s reference voice clip.
4. Click **`▶ Preview`** to audition, then **`Generate & Insert`** to emit canonical 48 kHz WAV + speech-aligned karaoke captions + `-9 dB` BGM ducking in 1 atomic Undo step.

### 4.3 60fps GPU Watermark Removal (Delogo)
- Click **`Delogo`** in the Top Bar (or open **Inspector → Effects → Watermark Removal (Delogo)**) to erase watermarks on videos or images in real time using **`GPU Edge Inpaint`** (Coons-patch), **`GPU Soft Blur`**, or **`GPU Mosaic`**, with 4-corner presets and `X / Y / W / H / Feather` sliders.

---

## 5. Speech-to-Text (ASR), CaptionFix & SRT/ASS Export

Select any video or audio clip and open **Captions** in the Inspector:
- **`Transcribe`**: Loads cached/sidecar `.srt` or runs local `whisper-cli` / macOS `whisperkit-cli` off the UI thread. Click **`Get Whisper Model`** if you need the GGML Base model downloaded.
- **`Import SRT`**: Pick any external `.srt` file and bind it to the asset so timeline cuts automatically stay synced.
- **`Fix Word` (`CaptionFix`)**: Pick any misheard word in the dropdown, enter the replacement (leave blank to delete), and click **`Apply`** without disturbing timing.
- **`Export SRT` / `Export ASS`**: Export plain SubRip `.srt` or styled karaoke `.ass` preserving font size, safe zone, and highlight colors.

---

## 6. Keyframes, Color, Audio & Beat Markers

- **6-Channel Keyframes**: Choose an easing curve (`Linear`, `Hold`, `EaseIn`, `EaseOut`, `EaseInOut`, `Bezier`) and click **`◆ Keyframe`** at any playhead position to keyframe Scale, X, Y, Rotation, Opacity, and Volume dB. Golden **`◆`** markers appear directly on timeline clips.
- **Pluggable TTS & 60fps GPU Watermark Removal (Delogo)**: In the **Voiceover (TTS)** modal, switch between **Edge Free Neural (recommended)**, **Aliyun Bailian CosyVoice**, **Local Open-Source Neural (Kokoro/Sherpa/Piper)**, **OpenAI-Compatible API**, **System Offline**, or click **`+ Import Plugin (.json)`** to load custom manifests. In the Inspector **Effects** section, enable **Watermark Removal (Delogo)** (`GPU Edge Inpaint`, `GPU Soft Blur`, `GPU Mosaic` with 4-corner presets and X/Y/W/H/Feather sliders) for both video and images.
- **BPM Beat Markers**: Click **`♪ Beat Marks`** on the timeline toolbar to detect audio BPM and place Purple beat markers along the music clip. Double-click any marker flag on the ruler to rename it or change its 6-color tint; click **`Clear Marks`** to wipe all markers.

---

## 7. Magic AI Studio, Cut Silences & Headless Batch CLI

Inside the **`✦ Magic`** drawer:
- **Aspect Selector (`9:16` / `1:1` / `4:5` / `16:9`) + `Auto-Reframe`**: Smart motion/subject tracking reframe with smooth pan keyframes.
- **`✂ Cut Silences`**: Local VAD silence & filler-word remover (`um`, `uh`, `嗯`, `呃`, etc.) with locked V/A & captions.
- **`Visual Self-Critique`**: GPU offscreen audit + automatic repair (gaps, black frames, exposure, title overflow, caption safe zone, `-14 LUFS`).
- **`✦ Multi-Agent Studio`**: 5 specialist roles (**Director → Colorist → Captionist → Mixer → Critic**) operating sequentially with visual scoring.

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

## 8. Essential Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Space` / `K` | Play / Pause |
| `J` / `L` | Shuttle Reverse / Forward |
| `←` / `→` | Step 1 frame (`Shift` = 10 frames) |
| `↑` / `↓` | Jump Previous / Next Edit Point |
| `V` / `B` | Select Tool / Blade Tool |
| `Cmd/Ctrl + K` | Split at Playhead |
| `Delete` / `Shift + Delete` | Delete / Ripple Delete |
| `Cmd/Ctrl + D` | Duplicate Selected |
| `I` / `O` / `Alt + X` | Set In / Out / Clear In-Out Range |
| `M` | Add Marker (double-click flag to rename/recolor) |
| `Cmd/Ctrl + Z` / `Cmd/Ctrl + Shift + Z` | Undo / Redo |
| `Cmd/Ctrl + S` / `Cmd/Ctrl + E` | Save / Export |
| `?` | Keyboard Shortcuts Help |
