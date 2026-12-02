# CollieCut AI Agent Integration & 62-Tool MCP Playbook

> **Authoritative integration, 4-Skill scenario matrix, declarative `storyboard.json` compiler, plugin catalog, and CLI reference for AI Agents (Claude Code, Cursor, OpenAI Codex, Antigravity, Windsurf, and custom MCP clients).**  
> Chinese version: [AI_AGENT_GUIDE.zh-CN.md](AI_AGENT_GUIDE.zh-CN.md) · Human manual: [USER_GUIDE.md](USER_GUIDE.md) · Storyboard Example: [examples/declarative_promo.storyboard.json](../examples/declarative_promo.storyboard.json)

---

## 0. One-Command Agent Setup (Recommended)

```bash
colliecut --doctor               # JSON preflight (GPU, ASR, MLX runtime, 16 plugins, skills)
colliecut --install-skills       # Installs all 4 bundled skills into ~/.agents/skills & ~/.claude/skills
colliecut --install-mcp all      # Registers CollieCut MCP in Claude Code, Cursor, Codex & Antigravity
colliecut --setup-tts qwen3      # Optional: one-click Qwen3-TTS 1.7B MLX local runtime on Apple Silicon
```

---

## 1. Connecting Your AI Agent

CollieCut embeds a localhost-only **MCP Streamable HTTP Server** (`127.0.0.1:17865/mcp`) and a **`--mcp` Stdio Bridge** implementing **MCP JSON-RPC 2.0** (`initialize`, `tools/list`, `tools/call`). You can also copy ready-to-paste configs inside **Settings → MCP → AgentConnect**.

### Option A: Streamable HTTP (Recommended — lowest latency + live multi-cursor)

**Claude Code**
```bash
claude mcp add --transport http colliecut http://127.0.0.1:17865/mcp
```

**Cursor / Windsurf / Antigravity (`mcp.json`)**
```json
{
  "mcpServers": {
    "colliecut": {
      "url": "http://127.0.0.1:17865/mcp"
    }
  }
}
```

**OpenAI Codex (`~/.codex/config.toml`)**
```toml
[mcp_servers.colliecut]
url = "http://127.0.0.1:17865/mcp"
```

### Option B: Stdio Bridge (`--mcp`, works headless or bridged to the live GUI)
```json
{
  "mcpServers": {
    "colliecut": {
      "command": "/Applications/CollieCut.app/Contents/MacOS/colliecut",
      "args": ["--mcp", "--project", "/path/to/project.ccut.json"]
    }
  }
}
```

---

## 2. Core Agent Operating Rules

1. **Always use Isolated Draft Sessions for multi-step edits**:
   - Call `begin_draft` → receive `draft_token`.
   - Route subsequent HTTP calls to `http://127.0.0.1:17865/mcp?draft=<draft_token>`.
   - Verify visually (`get_frame` / `visual_critique`), then call `commit_draft` (merges all edits into **1 atomic Undo step** on the live timeline) or `discard_draft`.
2. **Identify yourself for Live `AgentPresence`**:
   - Pass `clientInfo.name` in MCP `initialize` (e.g., `"claude-code"`, `"cursor"`, `"codex"`, `"antigravity"`) so CollieCut renders your branded real-time cursor bubble directly on the user's timeline.
3. **Never edit blind — close the Visual Critique Loop**:
   - Inspect real GPU-rendered frames via `get_frame` (`time` in seconds → Base64 JPEG) and run `visual_critique` (`auto_fix: true`) before committing or exporting.
4. **Respect Track Locks & Strict-LGPL Constraints**:
   - Locked tracks reject mutations cleanly. `export_video` enforces strict LGPL-2.1+ encoders (hardware VideoToolbox / MediaFoundation / NVENC / QSV / AMF or BSD `libopenh264`, never GPL `libx264`/`libx265`).

---

## 3. Complete 62-Tool MCP Catalog

### A. Project Inspection, Plugin Discovery & Multimodal Understanding (9)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `get_project` | — | Full timeline snapshot (tracks, clips, grades, FX, keyframes, captions, markers, I/O) |
| `list_media` | `folder?` | List media library assets with metadata, folders, and notes |
| `search_media` | `query` | Search filenames + SQLite FTS5 visual notes + spoken transcripts |
| `analyze_media` | `asset_id` | Detect audio BPM/beat timestamps or video motion/energy scores |
| `look_at_media` | `asset_id`, `count?` | Return multi-frame contact sheet JPEG for visual inspection |
| `note_media` | `asset_id`, `notes` | Persist searchable visual/editorial notes into SQLite FTS5 |
| `get_frame` | `time`, `max_side?` | Render an actual offscreen GPU preview frame JPEG at timeline `time` (sec) |
| `list_looks` | — | List all 8 built-in 3D film LUT looks |
| `list_plugins` | `category?` (`tts`/`delogo`) | List built-in & user-imported TTS and Delogo plugins, availability, voices, and plugins directory |

### B. Media Import, Proxies & Core Timeline Editing (14)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `import_media` | `paths[]`, `folder?` | Import local files/folders, optionally assigning to a Media Folder |
| `download_media` | `url`, `filename?`, `folder?` | Download media from HTTP/HTTPS and import into library |
| `generate_proxies` | `asset_ids?[]` | Generate 720p H.264 editing proxies for 4K/HD video assets |
| `add_clip` | `asset_id`, `track?`, `start?`, `source_start?`, `duration?` | Place asset on timeline (auto-links audio for A/V clips) |
| `add_title` | `text`, `start?`, `duration?`, `track?` | Insert text overlay clip |
| `set_title_style` | `clip_id`, `text?`, `size?`, `bold?`, `color?`, `x?`, `y?` | Style title text, font size, weight, hex color, and placement |
| `add_solid` | `color?`, `start?`, `duration?`, `track?` | Insert solid color clip |
| `set_solid_color` | `clip_id`, `color` | Update solid clip hex color (`#RRGGBB`) |
| `move_clip` | `clip_id`, `start`, `track?` | Move clip in time or across compatible tracks |
| `trim_clip` | `clip_id`, `start?`, `duration?`, `source_start?` | Trim clip in/out timing and source offset |
| `split_clip` | `clip_id`, `time` | Split clip (and linked partner) at timeline timestamp |
| `duplicate_clip` | `clip_id`, `start?` | Duplicate clip adjacent or at explicit timestamp |
| `delete_clips` | `clip_ids[]`, `ripple?` | Delete clip(s), optionally closing gaps (`ripple: true`) |
| `detach_audio` | `clip_id` | Unlink and separate audio from video |

### C. Speed, Motion, 6-Channel Keyframes, Color & FX (10)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `set_speed` | `clip_id`, `speed` | Constant clip speed (`0.1–8.0`) |
| `set_speed_ramp` | `clip_id`, `preset?`, `mid_speed?`, `points?` | Apply smooth speed ramp curve (`hero_slowmo` or custom source-time points) |
| `reverse_clip` | `clip_id`, `reversed?` | Toggle reverse playback |
| `freeze_frame` | `clip_id`, `time`, `duration?` | Insert frozen frame hold at timestamp |
| `set_transform` | `clip_id`, `scale?`, `x?`, `y?`, `zoom?` | Scale, pan, and smooth zoom moves (`in`/`out`/`in_out`/`none`) |
| `set_keyframes` | `clip_id`, `channel`, `points[]` | Animate `scale`/`x`/`y`/`rotation_deg`/`opacity`/`volume_db` with `linear`/`hold`/`ease_in`/`ease_out`/`ease_in_out`/`cubic_bezier` |
| `set_grade` | `clip_id`, `look?`, `exposure?`, `contrast?`, `saturation?`, `temperature?` | Grade exposure, contrast, saturation, warmth, and 8 built-in film looks |
| `set_lut` | `clip_id`, `log_profile?`, `lut_path?`, `intensity?` | Apply camera Log IDT (`apple_log`/`slog3`/`dlog_m`) and `.cube` 3D LUT |
| `set_effects` | `clip_id`, `rotation_deg?`, `vignette?`, `film_grain?`, `corner_radius?`, `chroma_key_*`, `delogo?` | Creative GPU shader FX, chroma keying, and **60fps GPU Watermark Removal / Delogo** (`edge_inpaint` / `soft_blur` / `mosaic`) |
| `set_transition` | `clip_id`, `kind`, `duration?` | Incoming transition: `dissolve`, `whip_pan`, `zoom_blur`, or `none` |

### D. Audio, Pluggable TTS Voiceover, ASR & Talking-Head Cutter (6)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `set_audio` | `clip_id`, `gain_db?`, `muted?`, `fade_in?`, `fade_out?` | Gain, mute, and audio fades |
| `normalize_loudness` | `target_lufs?`, `duck_bgm_db?` | ITU-R BS.1770 `-14 LUFS` normalization + dialogue BGM auto-ducking |
| `generate_tts` | `text`, `voice?`, `speed?`, `provider?`, `plugin_id?`, `instruct?`, `reference_audio?`, `start?`, `track?`, `enable_captions?`, `duck_bgm?`, `base_url?`, `api_key?`, `model?` | Synthesize 48 kHz WAV voiceover via pre-bundled SOTA open-source plugins (`provider: "custom_plugin"`, `plugin_id`: `qwen3_tts_mlx` / `kokoro_tts_mlx` / `chatterbox_mlx` / `cosyvoice_local` / `indextts2_local` / `fish_speech_local`) with emotion `instruct` & `reference_audio` cloning, or built-in `edge_neural` / `aliyun_dashscope` / `local_neural` / `openai_compat` / `local_system`; auto-align karaoke captions & duck BGM |
| `get_transcript` | `asset_id`, `language?`, `srt_text?`, `include_vad?` | Run local ASR / import SRT and return word timestamps + VAD silence spans |
| `set_captions` | `enabled?`, `size?`, `y?`, `highlight?`, `outline?`, `fixes?`, `export_srt_path?`, `export_ass_path?` | Enable/style karaoke captions, apply `CaptionFix` typo overrides, and export `.srt`/`.ass` |
| `cut_silences` | `min_silence_s?`, `padding_s?`, `remove_fillers?`, `keep_phrase?` | Remove dead air and filler words with locked A/V & captions |

### E. Tracks, Sequence, Markers, Playback & History (9)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `add_track` | `kind` (`video`/`audio`) | Append a new video or audio track |
| `set_track` | `track`, `muted?`, `solo?`, `locked?`, `hidden?`, `gain_db?`, `delete?` | Toggle track flags, adjust gain, or remove empty track |
| `set_sequence` | `aspect?`, `width?`, `height?`, `fps?` | Change canvas aspect (`16:9`/`9:16`/`1:1`/`4:5`), dimensions, or FPS |
| `set_marker` | `time`, `name?`, `tint?` | Add labeled color-coded timeline marker |
| `delete_markers` | `marker_ids?[]`, `all?` | Delete specific or all markers |
| `set_in_out` | `in_point?`, `out_point?`, `clear?` | Set or clear In/Out range |
| `playback` | `action` (`play`/`pause`/`seek`), `time?` | Control live GUI playback and playhead position |
| `history` | `action` (`status`/`undo`/`redo`) | Query undo stack or trigger Undo/Redo |
| `save_project` | `path?` | Save `.ccut.json` project file |

### F. AI-Native Workflows, Storyboard Compiler, Surgical Editing, Interchange & Drafts (14)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `apply_storyboard` | `storyboard?`, `storyboard_path?` | Compile a declarative `storyboard.json` into a full multi-track timeline (zero voiceover overlap, 128-bit TTS cache, GPU Delogo, `contain_blurred_bg`, LUT, transitions, titles, BGM ducking, captions, `-14 LUFS`) in 1 atomic Undo step |
| `inspect_at` | `time`, `include_frame?`, `max_side?` | Inspect exact active video/audio/title clips, properties, markers, and caption text at `time` (sec), optionally returning a live GPU-rendered Base64 JPEG frame |
| `patch_clip` | `clip_id`, `start?`, `duration?`, `source_start?`, `scale?`, `x?`, `y?`, `zoom?`, `fit_mode?`, `blur_radius?`, `look?`, `exposure?`, `contrast?`, `saturation?`, `temperature?`, `title_text?`, `title_size?`, `title_color?`, `title_x?`, `title_y?`, `gain_db?`, `muted?`, `transition?`, `speed?`, `delogos?` | Apply an in-place surgical patch to a specific clip and auto-seek the live Companion GUI playhead directly to that clip |
| `preview_range` | `start`, `end`, `output_path`, `quality?` | Render only a targeted timeline sub-range `[start, end]` to MP4 in ~1–2s for fast surgical review |
| `auto_edit` | `request`, `music_pref?` | High-level talking-head cut or music beat-cut montage |
| `auto_reframe` | `aspect`, `track_subject?` | Subject-tracking reframe (`9:16`/`1:1`/`4:5`/`16:9`) with smooth keyframes |
| `visual_critique` | `sample_count?`, `auto_fix?` | GPU offscreen visual & loudness audit (0–100 score) + automatic self-repair |
| `multi_agent_studio` | `brief?`, `aspect?`, `auto_fix?` | Run all 5 specialist agents (Director → Colorist → Captionist → Mixer → Critic) |
| `export_video` | `output_path`, `codec?`, `quality?`, `use_in_out?` | Export strict-LGPL H.264 / HW HEVC MP4 or 48 kHz WAV |
| `export_status` | — | Poll export job status & progress |
| `export_interchange` | `format` (`fcpxml`/`edl`), `output_path` | Export FCPXML v1.10 or CMX 3600 EDL |
| `begin_draft` | `token?` | Start isolated draft timeline |
| `commit_draft` | `token?`, `label?` | Atomically commit draft as 1 Undo step |
| `discard_draft` | `token?` | Discard draft timeline |

---

## 4. Reference Agent Playbooks

### Playbook 1: Automated 9:16 Vertical Promo with TTS Voiceover & Karaoke Captions
```text
1. begin_draft() -> draft_token
2. import_media(paths=["/path/to/shots"])
3. look_at_media(asset_id) + note_media(asset_id, notes)
4. add_clip(...) in narrative order + set_transition(kind="whip_pan")
5. auto_reframe(aspect="9:16", track_subject=true)
6. generate_tts(text="...", voice="auto", enable_captions=true, duck_bgm=true)
7. set_grade(look="Film print") + visual_critique(auto_fix=true)
8. get_frame(time=1.0) & get_frame(time=4.0) to visually inspect
9. commit_draft(label="9:16 Promo with Voiceover") -> export_video(...)
```

### Playbook 2: Talking-Head Polish & Caption Typo Repair
```text
1. begin_draft() -> import_media -> add_clip
2. get_transcript(asset_id) -> inspect words & VAD silence spans
3. cut_silences(min_silence_s=0.45, padding_s=0.08, remove_fillers=true)
4. set_captions(enabled=true, fixes=[...], export_ass_path="/path/out.ass")
5. normalize_loudness(target_lufs=-14.0) -> visual_critique(auto_fix=true) -> commit_draft()
```

### Playbook 3: Surgical Timestamp Edit + Smart Segment Re-Render (`v0.4.0`)
```text
1. User: "Fix the shot at 28s — uncrop it with blurred background and tighten the title."
2. inspect_at(time=28.0, include_frame=true) -> read exact clip_id(s) + inspect current frame
3. patch_clip(clip_id="clip_v1_4", fit_mode="contain_blurred_bg")
   patch_clip(clip_id="clip_v2_4", title_text="Updated Title", title_y=0.14)
   (Live GUI playhead automatically seeks to 28.0s via focus sidecar / PlaybackCommand::Seek)
4. preview_range(start=26.5, end=30.0, output_path="/tmp/fix_28s.mp4") -> verify 3.5s clip in ~1.5s
5. CLI final delivery: colliecut --project edit.ccut.json --smart-render --render final.mp4
   (Only the dirty segment re-encodes; unchanged segments concat losslessly in ~70ms!)
```

---

## 5. Film Editor Skill & Plugin Manifests

- **Official Film Editor Skill**: [skills/colliecut-video-editor/SKILL.md](../skills/colliecut-video-editor/SKILL.md) codifies a 6-phase senior editor workflow (Visual Audit → Interactive Decision Gates asking the user on ambiguous creative/provider choices → Voiceover-First Pacing → Draft-Isolated Assembly → Visual & Audio QC → Delivery).
- **Custom Plugin Directory**: Drop `.json` manifests (see templates in [skills/colliecut-video-editor/examples/](../skills/colliecut-video-editor/examples/)) into `~/Library/Application Support/CollieCut/plugins/` (macOS), `%LOCALAPPDATA%\CollieCut\plugins\` (Windows), or `~/.config/colliecut/plugins/`, or import via **`+ Import Plugin (.json)`** in the GUI.
