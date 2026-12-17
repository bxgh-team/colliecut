# CollieCut AI Agent Integration & 74-Tool MCP Playbook

> **Authoritative integration, 4-Skill scenario matrix, declarative `storyboard.json` compiler, 74-tool MCP catalog, frame-by-frame Review Pin rework loop, plugin catalog, and CLI reference for AI Agents (Claude Code, Cursor, OpenAI Codex, Antigravity, Windsurf, and custom MCP clients).**  
> Chinese version: [AI_AGENT_GUIDE.zh-CN.md](AI_AGENT_GUIDE.zh-CN.md) · Human manual: [USER_GUIDE.md](USER_GUIDE.md) · Storyboard Schema: [schemas/storyboard.schema.json](../schemas/storyboard.schema.json) · Storyboard Example: [examples/declarative_promo.storyboard.json](../examples/declarative_promo.storyboard.json)

---

## 0. One-Command Agent Setup (Recommended)

```bash
colliecut --doctor               # JSON preflight (GPU, ASR, MLX runtime, plugins, skills)
colliecut --install-skills       # Installs bundled skills into ~/.agents/skills & ~/.claude/skills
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
3. **Never edit blind — close the Visual Critique & Review Pin Loops**:
   - Inspect real GPU-rendered frames via `get_frame` (`time` in seconds → Base64 JPEG) and run `visual_critique` (`auto_fix: true`) before committing or exporting.
   - When the user leaves frame-accurate review notes in the Left Dock **Review** panel (`Shift+M` or Monitor `📌`), call `get_review_pins(include_resolved=false, render_snapshots=true)` to pull exact timecodes, frame indices, overlapping `active_clips`, and rendered frame snapshots, apply targeted fixes with `patch_clip`, and verify visually.
4. **Full 4-Surface Control Plane Parity**:
   - **GPU Blend Modes (`blend_mode`)**: `normal`, `multiply`, `screen`, `add` — supported identically across Inspector, `storyboard.json` (shots, overlays, titles, `title_cards`, `brand_frame`, `subtitles`), `patch_clip`, and `set_effects`.
   - **Pure-Rust Audio Cleanup & 3-Band EQ (`audio_enhance`)**: accepts either a preset string (`off`, `clear_voice`, `warm_podcast`, `background_music`) or an object `{ enabled?, preset?, highpass_hz?, noise_gate_db?, low_db?, mid_db?, high_db? }` — supported across Inspector, `storyboard.json` (shots, `bgm`, `sfx`, `tts`, beat/voiceover), `patch_clip`, and `set_audio`.
   - **Pure-Rust WSOLA Pitch-Preserving Time Stretch (`preserve_pitch`)**: defaults to `true` (preserves natural pitch when `speed != 1.0` in preview and export; set `false` for classic tape/chipmunk varispeed) — supported across Inspector, `storyboard.json`, `patch_clip`, `set_speed`, and `set_audio`.
5. **Respect Track Locks & Strict-LGPL Constraints**:
   - Locked tracks reject mutations cleanly. `export_video` enforces strict LGPL-2.1+ encoders (hardware VideoToolbox / MediaFoundation / NVENC / QSV / AMF or BSD `libopenh264`, never GPL `libx264`/`libx265`).

---

## 3. Complete 74-Tool MCP Catalog

### A. Project Inspection, Review Pins, Plugin Discovery & Multimodal Understanding (10)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `get_project` | — | Full timeline snapshot (tracks, clips with `preserve_pitch`, `audio_enhance`, `effects.blend_mode`, grades, transform, captions, markers, I/O) |
| `list_media` | — | List media library assets with metadata and saved SQLite visual notes |
| `search_media` | `query`, `limit?` | Search filenames + SQLite FTS5 visual notes + spoken transcripts |
| `analyze_media` | `asset_id`, `moment_length?` | Detect audio BPM/beat timestamps or video motion/energy scores |
| `look_at_media` | `asset_id`, `frames?`, `times?`, `grid?` | Return multi-frame contact sheet JPEG (with optional `0.1` UV coordinate grid for Delogo/title placement) |
| `note_media` | `asset_id`, `notes` | Persist searchable visual/editorial notes into SQLite FTS5 |
| `get_frame` | `time?` | Render an actual offscreen GPU preview frame JPEG at timeline `time` (sec) |
| `list_looks` | — | List all 8 built-in 3D film LUT looks |
| `list_plugins` | `category?` (`tts`/`delogo`/`media_search`/`audio_separate`/`motion_render`/`publish`) | List built-in & user-imported plugins, availability, voices, and plugins directory |
| `get_review_pins` | `include_resolved?`, `render_snapshots?` | Return chronologically sorted frame-by-frame review pins with SMPTE `timecode`, `frame_index`, `resolved` flag, `active_clips`, and optional rendered JPEG `snapshot_path` |

### B. Media Import, Proxies & Core Timeline Editing (14)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `import_media` | `paths[]`, `folder?` | Import local files/folders, optionally assigning to a Media Folder |
| `download_media` | `url`, `filename?`, `folder?`, `output_dir?` | Download media from HTTP/HTTPS or `file://`, index into library, and import |
| `generate_proxies` | `asset_ids?[]` | Generate 720p H.264 editing proxies for 4K/HD video assets |
| `add_clip` | `asset_id`, `track?`, `start?`, `source_start?`, `duration?`, `inherit_delogo?` | Place asset on timeline (auto-links audio and inherits remembered library Delogo regions) |
| `add_title` | `text`, `start?`, `duration?`, `track?`, `size?`, `bold?`, `x?`, `y?` | Insert text overlay clip |
| `set_title_style` | `clip_id`, `text?`, `font_name?`, `size?`, `bold?`, `color?`, `x?`, `y?`, `animation?` | Style title text, font, weight, color, placement, and GPU entrance animation (`fade_up`/`pop_bounce`/`slide_left`/`blur_reveal`/`zoom_in`) |
| `add_solid` | `start?`, `duration?`, `track?`, `r?`, `g?`, `b?`, `a?` | Insert solid color matte clip |
| `set_solid_color` | `clip_id`, `color` | Update solid clip hex color (`#RRGGBB` / `#RRGGBBAA`) |
| `move_clip` | `clip_id`, `start`, `track?` | Move clip (and linked partner) in time or across compatible tracks |
| `trim_clip` | `clip_id`, `start?`, `end?` | Trim clip start/end edges on the timeline (shifts `source_start` on head trim) |
| `split_clip` | `clip_id`, `at` | Split clip (and linked partner) at timeline timestamp |
| `duplicate_clip` | `clip_id?`, `clip_ids?[]` | Duplicate clip(s) immediately after their span, preserving linked audio |
| `delete_clips` | `clip_ids[]`, `ripple?` | Delete clip(s), optionally closing gaps (`ripple: true`) |
| `detach_audio` | `clip_id` | Unlink and separate audio from video |

### C. Speed, Motion, 6-Channel Keyframes, Color & FX (10)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `set_speed` | `clip_id?`, `clip_ids?[]`, `speed?`, `group_factor?`, `preserve_pitch?` | Constant clip speed (`0.25–4.0`) or group segment speed with pure-Rust WSOLA `preserve_pitch` (default `true`) |
| `set_speed_ramp` | `clip_id`, `preset?`, `start_speed?`, `mid_speed?`, `end_speed?` | Apply log-eased speed ramp (`hero_slowmo`, `ramp_in`, or `none`) |
| `reverse_clip` | `clip_id` | Toggle reverse playback on clip and linked partner |
| `freeze_frame` | `clip_id`, `at`, `duration?` | Split and insert a frozen-frame hold clip at timestamp |
| `set_transform` | `clip_id`, `scale?`, `x?`, `y?`, `zoom_mode?`, `zoom_smooth?`, `reset?` | Scale, pan, and animated zoom moves (`in`/`out`/`in_out`/`none`) |
| `set_keyframes` | `clip_id`, `channel?`, `points?[]`, `clear?` | Animate `scale`/`x`/`y`/`rotation_deg`/`opacity`/`volume_db` with `linear`/`hold`/`ease_in`/`ease_out`/`ease_in_out` |
| `set_grade` | `clip_ids[]`, `look?`, `exposure?`, `contrast?`, `saturation?`, `reset?` | Grade exposure, contrast, saturation, and 8 built-in 3D film looks |
| `set_lut` | `clip_id`, `log_profile?`, `custom_lut_path?`, `lut_intensity?`, `clear?` | Camera Log IDT (`apple_log`/`sony_slog3`/`dji_dlog_m`) and `.cube` 3D LUT |
| `set_effects` | `clip_id`, `blend_mode?`, `rotation_deg?`, `vignette?`, `film_grain?`, `bloom?`, `chromatic_aberration?`, `glitch?`, `light_leak?`, `camera_shake?`, `vhs?`, `blur_radius?`, `corner_radius?`, `chroma_key_*`, `delogo?`, `delogos?`, `clear?` | **GPU Blend Modes (`normal`/`multiply`/`screen`/`add`)**, atmosphere shaders, chroma keying, and up to 4 simultaneous **60fps GPU Delogo** regions (`edge_inpaint`/`soft_blur`/`mosaic`) |
| `set_transition` | `clip_id`, `kind`, `duration?` | Incoming GPU transition: `dissolve`, `whip_pan`, `zoom_blur`, `flash_white`, `dip_to_black`, `slide_left`, `slide_up`, `glitch_cut`, `light_leak`, `circle_reveal`, or `none` |

### D. Audio Cleanup EQ, Pluggable TTS Voiceover, ASR & Talking-Head Cutter (6)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `set_audio` | `clip_id`, `gain_db?`, `fade_in?`, `fade_out?`, `audio_enhance?`, `preserve_pitch?` | Gain, fades, **Pure-Rust Voice Cleanup & 3-Band EQ** (`"off"`/`"clear_voice"`/`"warm_podcast"`/`"background_music"` or `{ enabled?, preset?, highpass_hz?, noise_gate_db?, low_db?, mid_db?, high_db? }`), and WSOLA `preserve_pitch` (mirrors onto linked audio) |
| `normalize_loudness` | `target_lufs?`, `duck_bgm_db?` | ITU-R BS.1770 `-14 LUFS` normalization + dialogue BGM auto-ducking |
| `generate_tts` | `text`, `voice?`, `speed?`, `provider?`, `plugin_id?`, `instruct?`, `reference_audio?`, `start?`, `track?`, `enable_captions?`, `duck_bgm?`, `base_url?`, `api_key?`, `model?` | Synthesize 48 kHz WAV voiceover via SOTA open-source plugins (`qwen3_tts_mlx`, `kokoro_tts_mlx`, `chatterbox_mlx`, `cosyvoice_local`, `indextts2_local`, `fish_speech_local`) or built-in providers; auto-align karaoke captions & duck BGM |
| `get_transcript` | `asset_id`, `language?`, `srt_text?`, `include_vad?` | Run local ASR / import SRT and return word timestamps + VAD silence spans |
| `set_captions` | `enabled?`, `hidden?`, `preset?`, `size?`, `y?`, `highlight?`, `outline?`, `text_color?`, `highlight_color?`, `outline_color?`, `clip_ids?[]`, `fix?`, `export_srt_path?`, `export_ass_path?` | Enable/style karaoke captions (`cinema_minimal`, `viral_pop`, `clean_box`, `editorial_gold`), apply `CaptionFix` word overrides, and export `.srt`/`.ass` |
| `cut_silences` | `remove_silences?`, `remove_fillers?`, `min_silence_s?`, `pad_s?`, `enable_captions?`, `keep_phrase?` | Remove dead air and filler words with locked A/V & captions |

### E. Tracks, Sequence, Markers, Playback & History (9)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `add_track` | `kind` (`video`/`audio`/`text`) | Append a new video, audio, or text/subtitle track |
| `set_track` | `track_id?`, `track?`, `hidden?`, `muted?`, `solo?`, `locked?`, `gain_db?` | Toggle track flags or adjust track gain |
| `set_sequence` | `aspect?`, `width?`, `height?`, `fps?` | Change canvas aspect (`16:9`/`9:16`/`1:1`/`4:5`), dimensions, or FPS |
| `set_marker` | `action` (`add`/`remove`), `time?`, `name?`, `tint?`, `marker_id?` | Add or remove color-coded timeline markers / review pins (to resolve an existing pin, `remove` by `marker_id` and `add` at the same `time` with `tint="green"`) |
| `delete_markers` | `marker_ids?[]`, `start_s?`, `end_s?`, `all?` | Delete markers by IDs, time range, or all |
| `set_in_out` | `in?`, `out?`, `clear?` | Set or clear In/Out work area |
| `playback` | `action` (`play`/`pause`/`seek`), `time?` | Control live GUI playback and playhead position |
| `history` | `action` (`undo`/`redo`) | Trigger Undo or Redo on active timeline or draft |
| `save_project` | `path?` | Save `.ccut.json` project file |

### F. Parametric SVG Templates, Global Asset Library & Publish Kit (11)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `list_templates` | `project_path?` | List built-in (`cinema_frame`, `story_card`) & external parametric SVG templates, presets, and params |
| `render_template` | `template`, `out_path`, `preset?`, `params?`, `width?`, `height?`, `project_path?` | Render a parametric SVG template directly to `.svg` or `.png` |
| `add_template_clip` | `template`, `start`, `duration`, `preset?`, `params?`, `track?`, `fade_in?`, `fade_out?`, `width?`, `height?` | Materialize and insert an editable parametric SVG template clip in 1 Undo step |
| `update_clip_template` | `clip_id`, `preset?`, `params?` | Update preset/params on an existing template clip in place with cache-busting content hash |
| `library_config` | `default_dir?`, `reset_default?` | Inspect or configure the global zero-copy asset library default directory and roots |
| `library_add_root` | `path?`, `label?` | Register a local folder as a zero-copy global asset library root |
| `library_scan` | `path?`, `fast?` | Incrementally scan and index media metadata, tags, and fast content hashes |
| `library_search` | `query?`, `orientation?`, `kind?`, `tag?`, `min_duration?`, `max_duration?`, `has_delogo?`, `limit?` | Search the global SQLite asset library by CJK/English text, mood tag, orientation, or Delogo memory |
| `library_remember` | `path`, `tags?[]`, `notes?`, `delogos?[]`, `ranges?[]`, `replace_*?`, `clear_*?` | Persist content-hash-keyed asset memory (mood tags, notes, up to 4 GPU Delogo regions, favorite ranges) |
| `prepare_publish_kit` | `project_path?`, `video_path?`, `out_dir?`, `platforms?[]`, `overwrite?`, `cover_at_sec?`, `cover_crop_anchor?` | Derive 9:16/3:4/16:9 covers, extract subtitle excerpts, generate `publish.json` + `publish_summary.md`, and run compliance lint |
| `publish_video` | `manifest_path`, `platforms?[]`, `platform_overrides?`, `plugin_id?`, `chrome_profile?`, `skip_check?` | Merge platform copy overrides, lint compliance, and launch the publish plugin |

### G. AI-Native Workflows, Storyboard Compiler, Surgical Editing, Interchange & Drafts (14)
| Tool | Key Arguments | Purpose |
| :--- | :--- | :--- |
| `apply_storyboard` | `storyboard?`, `storyboard_path?` | Compile a declarative `storyboard.json` into a full multi-track timeline (`blend_mode`, `audio_enhance`, `preserve_pitch`, zero voiceover overlap, 128-bit TTS cache, GPU Delogo, `contain_blurred_bg`, LUT, transitions, titles, BGM ducking, captions, `-14 LUFS`) in 1 atomic Undo step |
| `inspect_at` | `time_s`, `render_frame?` | Inspect exact active clips (including `effects.blend_mode`, `preserve_pitch`, `audio_enhance`, `fit_mode`, `svg_template`), markers, and captions at `time_s`, optionally returning a GPU JPEG frame |
| `patch_clip` | `clip_id?`, `time_s?`, `track?`, `blend_mode?`, `audio_enhance?`, `preserve_pitch?`, `scale?`, `x?`, `y?`, `zoom?`, `fit_mode?`, `blur_radius?`, `corner_radius?`, `vignette?`, `film_grain?`, `rotation_deg?`, `source_start_s?`, `start_s?`, `duration_s?`, `speed?`, `gain_db?`, `fade_in_s?`, `fade_out_s?`, `captioned?`, `opacity?`, `transition_in?`, `transition_duration_s?`, `delogos?`, `template_preset?`, `template_params?`, `note?` | Apply an in-place surgical patch to one clip and auto-seek the live Companion GUI playhead directly to that timestamp |
| `preview_range` | `start_s`, `end_s`, `output_path`, `quality?` | Render only a targeted `[start_s, end_s]` slice to MP4 in ~1–2s for fast surgical verification |
| `auto_edit` | `request?` | High-level talking-head cut or music beat-cut montage |
| `auto_reframe` | `aspect`, `track_subject?` | Subject-tracking reframe (`9:16`/`1:1`/`4:5`/`16:9`) with smooth keyframes |
| `visual_critique` | `samples?`, `auto_fix?` | GPU offscreen visual & loudness audit (0–100 score) + automatic self-repair |
| `multi_agent_studio` | `brief?`, `aspect?`, `auto_fix?` | Run all 5 specialist agents (Director → Colorist → Captionist → Mixer → Critic) |
| `export_video` | `output_path`, `codec?`, `quality?`, `use_in_out?` | Export strict-LGPL H.264 / HW HEVC MP4 or 48 kHz WAV |
| `export_status` | — | Poll export job status & progress |
| `export_interchange` | `format` (`fcpxml`/`edl`), `output_path` | Export FCPXML v1.10 or CMX 3600 EDL |
| `begin_draft` | `token?` | Start isolated draft timeline |
| `commit_draft` | `token`, `label?` | Atomically commit draft as 1 Undo step |
| `discard_draft` | `token` | Discard draft timeline |

---

## 4. Reference Agent Playbooks

### Playbook 1: Frame-by-Frame Review Pin Rework Loop (`v0.10.0`)
```text
1. User drops review pins in the Left Dock Review Panel (Shift+M or Monitor 📌) and asks the Agent to fix them.
2. get_review_pins(include_resolved=false, render_snapshots=true)
   -> returns sorted open pins with timecode, frame_index, note, active_clips, and JPEG snapshot_path.
3. begin_draft() -> draft_token
4. For each pin, apply targeted fixes without rebuilding unaffected beats:
   - patch_clip(clip_id="...", blend_mode="screen", audio_enhance="clear_voice", preserve_pitch=true)
   - or set_effects / set_audio / set_speed / update_clip_template
5. get_frame(time=<pin_time_s>) or preview_range(...) to verify each fix visually.
6. Mark addressed pins resolved via set_marker(action="remove", marker_id=...) + set_marker(action="add", time=..., name=..., tint="green") and commit_draft(label="Resolve review pins").
```

### Playbook 2: Declarative Storyboard with Blend Modes, Audio Cleanup & WSOLA
```json
{
  "name": "Product Launch",
  "aspect": "9:16",
  "fps": 30,
  "bgm": {
    "path": "bgm.wav",
    "gain_db": -12.0,
    "audio_enhance": "background_music"
  },
  "title_cards": [
    { "start": 0.0, "end": 2.5, "text": "CollieCut", "blend_mode": "screen" }
  ],
  "beats": [
    {
      "voiceover": {
        "text": "Clean audio, pitch-true speed, and GPU blend modes in one pass.",
        "audio_enhance": { "preset": "clear_voice", "noise_gate_db": -40.0 }
      },
      "overlays": [
        { "path": "flare.png", "blend_mode": "add", "opacity": 0.75 }
      ],
      "shots": [
        {
          "path": "demo.mp4",
          "speed": 1.35,
          "preserve_pitch": true,
          "audio_enhance": "warm_podcast",
          "blend_mode": "normal"
        }
      ]
    }
  ]
}
```

### Playbook 3: Surgical Timestamp Edit + Smart Segment Re-Render
```text
1. User: "Fix the shot at 28s — add voice cleanup, switch overlay to Screen blend, and disable pitch stretch on the sped-up riser."
2. inspect_at(time_s=28.0, render_frame=true) -> inspect clip_ids, blend_mode, audio_enhance, preserve_pitch + live frame.
3. patch_clip(time_s=28.0, track="V1", audio_enhance="clear_voice")
   patch_clip(time_s=28.0, track="V2", blend_mode="screen")
   patch_clip(time_s=28.0, track="A4", speed=1.5, preserve_pitch=false)
4. preview_range(start_s=26.5, end_s=30.0, output_path="/tmp/fix_28s.mp4") -> verify in ~1.5s.
5. CLI final delivery: colliecut --project edit.ccut.json --smart-render --render final.mp4
```

---

## 5. Film Editor Skill & Plugin Manifests

- **Official Film Editor Skill**: [skills/colliecut-video-editor/SKILL.md](../skills/colliecut-video-editor/SKILL.md) codifies a 6-phase senior editor workflow (Visual Audit → Interactive Decision Gates → Voiceover-First Pacing → Draft-Isolated Assembly → Visual & Audio QC → Delivery).
- **Custom Plugin Directory**: Drop `.json` manifests (see templates in [skills/colliecut-video-editor/examples/](../skills/colliecut-video-editor/examples/)) into `~/Library/Application Support/CollieCut/plugins/` (macOS), `%LOCALAPPDATA%\CollieCut\plugins\` (Windows), or `~/.config/colliecut/plugins/`, or import via **`+ Import Plugin (.json)`** in the GUI.
