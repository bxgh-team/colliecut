---
name: colliecut-talking-head
description: Use when editing talking-head videos, podcasts, interviews, lectures, or developer tutorials in CollieCut — cutting dead-air silences and verbal fillers, adding word-highlighted karaoke captions, inserting B-roll cutaways, or repurposing 16:9 videos into 9:16 vertical shorts with subject-tracking auto-reframe.
---

# CollieCut Talking-Head, Podcast & Vertical Shorts Workflow

## Overview

Turn raw talking-head footage into crisp, broadcast-loudness horizontal videos or viral 9:16 vertical shorts without manually hunting waveforms. CollieCut combines local ASR transcription, PCM VAD silence/filler cutting, subject-tracking saliency Auto-Reframe, word-synced karaoke captions, and `-14 LUFS` mastering.

## Step 1: Preflight & Transcript Discovery

1. Check environment via `colliecut --doctor` (verify `asr.ready` — WhisperKit on macOS, Whisper.cpp, or existing `.srt` sidecar next to the video).
2. Inspect the source footage via `colliecut --contact-sheet <source.mp4> --count 4 --grid --out /tmp/th_grid.jpg` (or MCP `look_at_media(grid=true)`):
   - Note speaker position (left / center / right) for 9:16 framing sanity check.
   - Check if any studio watermark or screen overlay needs GPU Delogo.

## Step 2: Confirm Repurposing Goals (If Ambiguous)

Ask in one quick round if unspecified:
- **Output format:** Keep 16:9 horizontal, convert to 9:16 vertical shorts, or deliver BOTH?
- **Cut aggressiveness:** Natural breath pacing (`min_silence_s: 0.45`, `pad_s: 0.08`) vs tight rapid-fire shorts (`min_silence_s: 0.30`, `pad_s: 0.05`)?
- **Optional B-roll & BGM:** Keep pure talking head, or layer B-roll cutaways on `V2` + subtle `-18 dB` background music?

## Step 3: Automated Talking-Head Pipeline (MCP or Headless CLI)

### Via MCP (Recommended for Transcript-Driven & B-Roll Edits)

Wrap the session in `begin_draft` -> `commit_draft`:

1. `import_media(paths=["/abs/path/to/interview.mp4"])`
2. `add_clip(asset_id="<id>", start=0.0)`
3. `get_transcript(asset_id="<id>", language="zh", include_vad=true)` — retrieves word-level timestamps (or auto-discovers sidecar `.srt`).
4. `cut_silences`:
   ```json
   {
     "remove_silences": true,
     "remove_fillers": true,
     "min_silence_s": 0.45,
     "pad_s": 0.08,
     "enable_captions": true
   }
   ```
   *(Optional highlight clip extraction: pass `"keep_phrase": "<keyword>"` to isolate specific talking points.)*
5. **If converting to 9:16 Shorts/Reels/Douyin:**
   - For single-speaker talking heads: call `auto_reframe(aspect="9:16", track_subject=true)` — automatically computes smooth Bezier X/Y pan keyframes keeping the speaker centered and adjusts caption safe-zone (`y: 0.76`).
   - For 16:9 / 4:3 footage containing burned-in subtitles, wide stage shots, or full-frame UI that **must not be cropped**: use GPU-native `fit_mode: "contain_blurred_bg"` (via `storyboard.json`, `patch_clip(clip_id=..., fit_mode="contain_blurred_bg")`, or Inspector → Frame Fit → Blurred BG) instead of cropping!
6. **Style Karaoke Captions & Export Subtitles:**
   ```json
   {
     "enabled": true,
     "size": 62,
     "y": 0.76,
     "highlight": true,
     "highlight_color": "#FFD640",
     "outline": true,
     "export_srt_path": "/abs/path/out.srt",
     "export_ass_path": "/abs/path/out.ass"
   }
   ```
   Fix any ASR typos cleanly via `set_captions(fix={...})`.
7. **Optional B-Roll Cutaways on `V2`:**
   Overlay supporting clips on `V2` (`add_clip(track="V2", start=<t>, duration=3.0)`) while keeping speaker audio untouched on `A1`!
8. **Broadcast Audio Mastering:**
   Call `normalize_loudness(target_lufs=-14.0, duck_bgm_db=-12.0)`.

### Fast Headless CLI Alternative (9:16 Repurposing of Existing Project)

```bash
colliecut --project episode.ccut.json \
  --reframe 9:16 \
  --critique-fix \
  --save-out episode_9x16.ccut.json \
  --render episode_9x16.mp4
```

## Step 4: Mandatory Visual & Caption QC

1. Run `visual_critique(auto_fix=true)` and verify score `>= 95`.
2. Inspect rendered frames via `get_frame` or `colliecut --contact-sheet out.mp4 --count 6 --out /tmp/th_qc.jpg`:
   - Confirm the speaker's face stays comfortably framed (never sliced at the edge during 9:16 pan).
   - Confirm karaoke captions sit cleanly in the safe zone (`y: 0.76` on 9:16, `y: 0.84` on 16:9) without covering the speaker's chin or colliding with platform UI icons.
   - Verify `.srt` / `.ass` files contain clean, accurate wording.
