---
name: colliecut-video-editor
description: Use when editing, assembling, cutting, color grading, adding voiceover/captions, removing watermarks, or producing promo/story/social videos using CollieCut (via MCP tools or CLI), from raw footage and creative brief to verified final render.
---

# CollieCut Film Editor Workflow

## Overview

Think and work like a senior commercial film editor, not a blind script runner. Never drop raw footage straight onto a timeline without seeing every frame, never guess creative forks the user cares about, and never deliver a render without visually auditing the output frames.

**Core principle:** Visual Audit -> Ask User on Ambiguous Creative Forks -> Voiceover-First Pacing -> Draft-Isolated Assembly -> Visual & Audio QC -> Delivery.

## When to Use

- Turning raw clips, photos, or screen recordings into a promo, documentary, tutorial, vlog, or social reel in CollieCut.
- Re-cutting, re-pacing, dubbing (TTS voiceover), removing watermarks (Delogo), or reframing (16:9 / 9:16 / 1:1) an existing `.ccut.json` project.
- Driving CollieCut via its 58 MCP tools (`colliecut --mcp` or Streamable HTTP `http://127.0.0.1:<port>/mcp`).

## Phase 1: Visual & Technical Footage Audit (Mandatory Before Planning)

Never pick timestamps from filenames or duration alone.

1. Call `get_project`, `list_media`, and `list_plugins` first so you know the active sequence, imported assets, and which TTS / Delogo plugins are available on this machine.
2. Import missing footage with `import_media`.
3. Inspect **every candidate video and image** with `look_at_media` (requesting contact sheets) and `analyze_media` (motion peaks, scene cuts, BGM BPM beats).
4. Record concise visual notes via `note_media` for each asset:
   - Best hero timestamp windows (`start`–`end`) and camera motion.
   - Technical defects: **burned-in subtitles**, **floating creator watermarks** (exact normalized `[x, y, w, h]` location), **letterbox bars**, **shaky frames**, or **duplicate files**.
   - Audio usability: clean dialogue vs noisy wind/background chatter (mark noisy source audio to mute).

## Phase 2: Interactive Decision Gates (Ask Before Deciding)

Whenever a creative, aesthetic, or provider choice cannot be inferred unambiguously from the user's request, **stop and ask the user** (using structured multiple-choice options with a clear recommendation) before editing.

**Mandatory Decision Gates:**

| Gate | Ask the user when unspecified | Recommended default |
|---|---|---|
| **Narrative & Structure** | Promo vs documentary vs tutorial? Include live editing UI / screen demo or pure footage? Target length? | 3-Act structure (Hook / Body / Brand Endcard), 30–45s |
| **Aspect Ratio & Platform** | 16:9 landscape (YouTube/Bilibili) vs 9:16 vertical (Douyin/Reels/Shorts) vs 1:1? | 16:9 1080p for product promos; 9:16 for vertical feeds |
| **Voiceover Engine & Persona** | Inspect `list_plugins(category="tts")` and offer available options: **`qwen3_tts_mlx`** (local Apache 2.0 Qwen3-TTS 1.7B with natural-language `instruct` emotion control — #1 local SOTA on Apple Silicon), **`kokoro_tts_mlx`** (ultra-fast 82M local neural), **`cosyvoice_local`** / **`indextts2_local`** / **`fish_speech_local`** (local open-source servers), **`chatterbox_mlx`**, `edge_neural`, `aliyun_dashscope` (CosyVoice v2), or `local_system`. | `custom_plugin` (`plugin_id="qwen3_tts_mlx"`, `voice="Uncle_Fu"` or `"Vivian"`, with tailored `instruct` emotion prompt) when installed; otherwise `aliyun_dashscope` or `edge_neural` |
| **Watermark & Subtitle Policy** | If footage has floating watermarks or burned-in bottom captions: apply GPU Delogo (`edge_inpaint` / `soft_blur` / `mosaic`), subtle overscan crop (`scale: 1.15–1.38`), or external AI plugin? | `gpu_delogo` (`edge_inpaint`) for floating logos + clean overscan crop for bottom text |
| **Visual Look & Pacing** | Film Look preset (`kodak2383`, `cinematic`, `warm_golden`, `fuji_velvia`, etc.), caption style (`word_highlight` karaoke vs clean lower-third), and BGM energy? | `kodak2383` or `warm_golden`, karaoke captions, upbeat ducked BGM |

Skip any gate the user already answered explicitly. Combine remaining open gates into **one concise round of questions** rather than interrogating turn by turn.

## Phase 3: Storyboard & Voiceover-First Pacing

1. Draft a beat sheet mapping **Act -> Visual Shot (exact source in/out) -> On-Screen Text / Karaoke Line -> Voiceover Script -> Duration**.
2. **Audio leads picture:** When producing narrated videos, generate all voiceover segments FIRST with `generate_tts` (recording exact `duration` of each WAV), then size and cut visual shots to breathe around the real narration duration!
   - Never let two voiceover clips overlap on `A1`/`A2`. Leave `0.25s–0.50s` of rhythmic breathing room between narrative beats.
   - Keep each voiceover sentence punchy (8–18 Chinese characters or 6–14 English words per shot) so captions stay readable on a single line.

## Phase 4: Draft-Isolated Assembly (58 MCP Tools)

1. Wrap major edits in an isolated draft: `begin_draft` -> pass `?draft=<token>` on every edit -> `commit_draft` (1 atomic Undo step for the user).
2. **Track discipline:**
   - `V1`: Primary visual montage (exact `source_start` / `duration`, zero accidental black gaps).
   - `V2`: Picture-in-Picture, graphic overlays, lower-third title cards, or endcard overlays.
   - `A1`: Original dialogue or muted source audio (`set_track(track="A1", muted=true)` when raw camera audio conflicts with narration).
   - `A2`: Clean voiceover narration (`generate_tts` with `enable_captions: true`, `duck_bgm: true`).
   - `A3`: BGM music bed (aligned to BPM beats via `analyze_media` + `set_marker`, fade in/out via `set_audio`).
3. **Framing & Watermark Cleanup:**
   - Remove floating corner/mid-frame logos with `set_effects`:
     ```json
     {
       "clip_id": "<id>",
       "delogo": { "enabled": true, "x": 0.62, "y": 0.14, "w": 0.16, "h": 0.08, "feather": 0.014, "mode": "edge_inpaint" }
     }
     ```
   - Crop burned-in bottom subtitles cleanly via `set_transform(scale=1.24..1.38, y=0.04..0.05)` while keeping subjects centered.
4. **Transitions, Color & Mastering:**
   - Apply cohesive color look (`set_grade`) across clips so cut-to-cut exposure and warmth match.
   - Use motivated transitions (`cross_dissolve`, `whip_pan`, `zoom_blur`) sparingly on act boundaries — keep intra-act cuts crisp on the beat.
   - Run `normalize_loudness(target_lufs=-14.0, duck_bgm_db=-10.0)` so dialogue sits forward and BGM ducks smoothly.
   - Save project (`save_project`) before exporting.

## Phase 5: Mandatory Visual & Audio QC (Never Skip)

Before claiming the edit is complete:

1. Run `visual_critique(auto_fix=false)` to catch black gaps, clipping audio, overlapping narration, or unreadable caption contrast.
2. Call `get_frame` (or inspect extracted frames from the rendered MP4) at **every act transition and every Delogo-treated shot** to visually verify:
   - Watermarks and burned-in subtitles are genuinely gone (no misaligned delogo boxes or ghosting).
   - Captions are crisp, legible, inside title-safe margins, and never colliding with on-screen titles.
   - Transitions, UI demos, and endcards render cleanly with zero corrupted or blank frames.
3. Verify exported media properties (`duration`, resolution, FPS, video/audio streams, `-14 LUFS` loudness) via `export_status` / probe.

If any frame fails QC, fix the exact clip/coordinate/timing, re-render, and visually re-verify before delivering.

## Phase 6: Delivery

Deliver cleanly with:
- Final `.mp4` path + duration, resolution, FPS, audio mix summary.
- Editable `.ccut.json` project path (and optional `.fcpxml` / `.srt` / `.ass` if requested).
- Brief creative summary noting which TTS & Delogo plugins were used and what was verified in QC.

## Common Mistakes to Avoid

| Mistake | Fix |
|---|---|
| Using robotic OS `say` voice for a commercial promo | Check `list_plugins(category="tts")` and prefer `edge_neural`, `aliyun_dashscope`, or `local_neural` |
| Guessing watermark box `[x, y, w, h]` without checking rendered output | Inspect the rendered frame via `get_frame` and refine `[x, y, w, h]` + `feather` |
| Estimating narration duration before generating TTS | Generate TTS first, read actual `duration`, then lay out video clips |
| Leaving raw camera chatter unmuted under voiceover | Mute source audio track (`set_track`) or set clip gain cleanly |
| Assuming all shots in a folder are unique or subtitle-free | Visually inspect every asset via `look_at_media` first |
