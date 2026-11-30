---
name: colliecut-remotion-bridge
description: Use when combining programmatic motion graphics (Remotion, HTML/Canvas/Playwright recordings, SVG data visualizations, or kinetic typography cards) with real camera footage, voiceover, GPU color grading, and broadcast audio mastering inside CollieCut.
---

# CollieCut × Remotion / Motion Graphics Hybrid Pipeline

## Overview

Code-first motion graphic tools (Remotion, HTML/CSS animations, Manim, SVG charts) excel at precision UI callouts, animated data charts, and kinetic title cards — while **CollieCut** excels at real camera footage, GPU 3D LUT color grading, WGSL Delogo, multi-track voiceover/BGM ducking, karaoke captions, and hardware-accelerated 60fps MP4 mastering.

Use this bridge skill whenever a video needs **BOTH** programmatic motion graphics and real footage.

## Architecture: Clean Division of Responsibility

| Layer | Best Tool | Output Artifact |
|---|---|---|
| Animated charts, terminal demos, kinetic title cards, UI diagrams | **Remotion** / **HTML + Playwright** / **Manim** / **SVG->PNG** | 1080p60 `.mp4` (or chroma-key `#00B140` green-screen `.mp4` / high-res `.png` cards) |
| Real footage cuts, pacing, GPU color grading, Delogo, transitions, TTS voiceover, BGM ducking, captions, `-14 LUFS` master | **CollieCut** (`storyboard.json` + MCP) | Final mastered `.mp4` + editable `.ccut.json` + `.fcpxml` + `.srt` |

## Pattern A: Interleaved Full-Screen Motion Cards (Declarative `storyboard.json`)

Render intro/callout/outro motion cards first (e.g., via `npx remotion render ... out/intro_card.mp4`), then reference them directly alongside real camera footage inside a single `storyboard.json`:

```json
{
  "name": "Hybrid Motion + Footage Film",
  "aspect": "16:9",
  "fps": 60,
  "tts": {
    "provider": "custom_plugin",
    "plugin_id": "qwen3_tts_mlx",
    "voice": "Vivian",
    "instruct": "清晰现代的科技解说风格"
  },
  "bgm": { "path": "./bgm.mp3", "gain_db": -12.0 },
  "normalize_lufs": -14.0,
  "beats": [
    {
      "marker": "Remotion Intro Card",
      "voiceover": "数据会说话，但真实画面更能打动人心。",
      "shots": [
        { "path": "./motion/intro_kinetic.mp4", "source_start": 0.0 }
      ]
    },
    {
      "marker": "Real Footage + Color Grade",
      "voiceover": "把动效卡片和实拍镜头放进同一份分镜，一键完成调色、去水印和混音。",
      "shots": [
        {
          "path": "./footage/camera_a.mp4",
          "source_start": 4.2,
          "look": "golden_hour",
          "delogo": { "x": 0.80, "y": 0.02, "w": 0.19, "h": 0.10, "mode": "edge_inpaint" },
          "transition": { "kind": "whip_pan", "duration": 0.30 }
        }
      ]
    },
    {
      "marker": "Remotion Chart + CTA",
      "voiceover": "一条命令，从代码直达母带级成片。",
      "shots": [
        {
          "path": "./motion/benchmark_chart.mp4",
          "source_start": 0.0,
          "transition": { "kind": "zoom_blur", "duration": 0.32 }
        }
      ]
    }
  ]
}
```

**Important Color Rule:** Do NOT set a global film `look` at the top level if your Remotion brand cards must preserve exact brand hex colors — instead set `"look": "golden_hour"` only on the real-footage shots!

## Pattern B: Picture-in-Picture / Chroma-Key Overlay on `V2` (MCP)

When overlaying animated widgets, lower-thirds, or badges **on top of** real camera footage:

1. Compile the base edit first via `apply_storyboard` (or `colliecut --build`).
2. Import the rendered motion overlay (`.png` or green-screen `#00B140` `.mp4`) via `import_media`.
3. Place it on `V2` (`add_clip(track="V2", start=<t>, duration=<d>)`).
4. Position and blend it cleanly with CollieCut's WGSL GPU shader:
   - **Rounded PiP card:** `set_transform(clip_id="<v2_id>", scale=0.38, x=0.28, y=-0.24)` + `set_effects(clip_id="<v2_id>", corner_radius=0.06)`.
   - **Transparent motion graphics via Chroma Key:** Render the Remotion composition over solid `#00B140`, then call:
     ```json
     {
       "clip_id": "<v2_id>",
       "chroma_key_enabled": true,
       "chroma_key_color": "#00B140",
       "chroma_key_tolerance": 0.28,
       "chroma_key_softness": 0.08
     }
     ```

## Step 3: Verify Frame-Rate Match & Visual QC

1. Render Remotion/motion clips at the **same FPS and resolution** as the CollieCut sequence (`1920x1080 @ 60fps` or `30fps`) to eliminate judder.
2. Compile with `--critique-fix` and inspect a contact sheet (`colliecut --contact-sheet final.mp4 --count 6 --out /tmp/hybrid_qc.jpg`) to verify:
   - Exact brand colors on motion cards (not accidentally shifted by camera LUTs).
   - Clean chroma-key edges with zero green spill on `V2` overlays.
   - Seamless audio loudness across motion cards and real-footage segments.
