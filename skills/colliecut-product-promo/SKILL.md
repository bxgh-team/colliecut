---
name: colliecut-product-promo
description: Use when creating a commercial product launch trailer, SaaS/app promo video, GitHub repo demo trailer, or feature showcase in CollieCut combining screen recordings, real footage, energetic voiceover, GPU effects, and a clean brand endcard.
---

# CollieCut Product Promo & Launch Trailer Workflow

## Overview

A high-converting 30–50 second product trailer obeys strict commercial pacing: hook the pain point in 3 seconds, prove the product visually on real UI/footage in Act II, and land a crisp brand endcard in Act III. Never pad with slow static screens or overlapping narration.

## Step 1: Preflight & Asset Inventory

1. Run `colliecut --doctor` to pick the highest-quality local or cloud TTS engine (prefer `qwen3_tts_mlx` with energetic commercial `instruct`, or `aliyun_dashscope` / `edge_neural`).
2. Inspect every candidate screen recording, B-roll clip, and brand visual with:
   ```bash
   colliecut --contact-sheet <clip.mp4> --count 6 --grid --out /tmp/audit.jpg
   ```
   Identify:
   - Exact timestamps where UI actions happen (clicks, animations, transitions) — trim dead mouse-idle lead-ins!
   - Any unwanted browser bars, badges, or watermarks to erase via `delogo` `[x, y, w, h]`.
   - Whether a dedicated UI recording is missing (if the user wants to show the product in action, ask before falling back to pure B-roll).

## Step 2: Confirm Creative Forks (Single Round)

Ask the user only what isn't already specified:
- **Target format:** 16:9 1080p60 (GitHub/YouTube/Bilibili/Launch Page) vs 9:16 (Douyin/Reels/Shorts).
- **Voice persona:** Crisp commercial male (`Uncle_Fu`), warm energetic female (`Vivian`), or bilingual English (`Ryan`/`Aiden`).
- **CTA Endcard text:** Product name + tagline + URL/handle.

## Step 3: 3-Act Commercial Storyboard Blueprint

Author `promo.storyboard.json` with tight 3-act grammar:

| Act | Target Share | Visual Grammar | Transition & Grade |
|---|---|---|---|
| **Act I · Hook (1–2 beats, 5–8s)** | 15% | High-contrast hero visual or pain-point screen + bold top/center kinetic title (`size: 68..84`) | Sharp opening fade-in, `zoom: "in"` (`scale: 1.06..1.12`) |
| **Act II · Product Proof (3–5 beats, 20–32s)** | 65% | Fast-paced feature beats: 1–2 crisp shots per beat, zero idle UI dead-time, subtle `zoom: "in"` on key UI regions, clean lower-third callout titles (`y: 0.14`, never colliding with `y: 0.86` captions) | `whip_pan` (`0.28–0.35s`) on Act entry; crisp cuts or `dissolve` (`0.25s`) inside Act II |
| **Act III · Brand Payoff & CTA (1–2 beats, 5–8s)** | 20% | Clean hero shot or brand endcard with memorable final voiceover line + tagline title | `zoom_blur` (`0.35s`) into Act III, smooth BGM `fade_out: 1.5` + `tail_pad: 0.6` |

**Audio & Mastering Rules:**
- Always set `"normalize_lufs": -14.0` and `"duck_bgm_db": -10.0`.
- Keep `"bgm": { "gain_db": -12.0, "fade_in": 0.35, "fade_out": 1.5, "tail_pad": 0.6 }`.
- Write punchy copy: **10–18 Chinese chars** or **7–13 English words** per beat; set `lead_pad: 0.15`, `tail_breath: 0.30` so momentum never drags.
- For `qwen3_tts_mlx`, pass explicit `instruct` per beat or globally (e.g. `"节奏明快、充满自信的科技产品发布会解说声，吐字干脆有力"`).

## Step 4: Compile, Critique & Visually Verify

```bash
colliecut --build promo.storyboard.json \
  --critique-fix \
  --save-out promo.ccut.json \
  --srt promo.srt \
  --render promo_1080p60.mp4 --quality high
```

Then extract and inspect a 6–8 frame contact sheet of `promo_1080p60.mp4`:
```bash
colliecut --contact-sheet promo_1080p60.mp4 --count 8 --out /tmp/promo_qc.jpg
```
Verify:
- Every Act boundary looks deliberate and clean.
- Product UI details are legible (never overly cropped or obscured by captions).
- Any Delogo region blends seamlessly.
- `critique_score >= 95` and audio duration matches total video duration cleanly.
