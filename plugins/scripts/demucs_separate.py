#!/usr/bin/env python3
"""CollieCut AudioSeparate plugin wrapper using Demucs (htdemucs --two-stems=vocals).

Works for any audio or video file (screen recordings .mov/.mp4, MVs, vlogs, podcasts):
isolates clean speech/vocals into a 48kHz stereo WAV and, when `--accompaniment` or
`COLLIECUT_ACCOMPANIMENT_OUT` is provided, also writes the companion `no_vocals.wav` stem.
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def resolve_demucs_binary() -> str:
    here = Path(__file__).resolve().parent
    candidates = [
        here / "demucs_venv" / "bin" / "demucs",
        here.parent / "demucs_venv" / "bin" / "demucs",
        Path.home() / "Library" / "Application Support" / "CollieCut" / "plugins" / "demucs_venv" / "bin" / "demucs",
    ]
    for cand in candidates:
        if cand.is_file():
            return str(cand)
    return shutil.which("demucs") or "demucs"


def prepare_wav_input(input_path: Path, tmp_dir: Path) -> Path:
    if input_path.suffix.lower() == ".wav":
        return input_path
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        return input_path
    extracted = tmp_dir / "input_extracted.wav"
    res = subprocess.run(
        [
            ffmpeg,
            "-y",
            "-v",
            "error",
            "-i",
            str(input_path),
            "-vn",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-c:a",
            "pcm_s16le",
            str(extracted),
        ],
        capture_output=True,
        text=True,
    )
    if res.returncode == 0 and extracted.is_file():
        return extracted
    return input_path


def main() -> int:
    parser = argparse.ArgumentParser(description="CollieCut Demucs vocal/accompaniment separator")
    parser.add_argument("input_audio", help="Source audio or video file")
    parser.add_argument("output_vocals", help="Output vocals WAV path")
    parser.add_argument(
        "--accompaniment",
        default=os.environ.get("COLLIECUT_ACCOMPANIMENT_OUT", ""),
        help="Optional output accompaniment (no_vocals) WAV path",
    )
    args = parser.parse_args()

    input_path = Path(args.input_audio).resolve()
    output_path = Path(args.output_vocals).resolve()
    accompaniment_path = Path(args.accompaniment).resolve() if args.accompaniment.strip() else None

    if not input_path.is_file():
        print(f"Input file not found: {input_path}", file=sys.stderr)
        return 1

    model = os.environ.get("COLLIECUT_DEMUCS_MODEL", "htdemucs")
    device = os.environ.get("COLLIECUT_DEMUCS_DEVICE", "mps")
    demucs_bin = resolve_demucs_binary()

    with tempfile.TemporaryDirectory(prefix="colliecut_demucs_") as tmp:
        tmp_dir = Path(tmp)
        source_wav = prepare_wav_input(input_path, tmp_dir)
        cmd = [
            demucs_bin,
            "--two-stems=vocals",
            "-n",
            model,
            "-d",
            device,
            "-o",
            str(tmp_dir),
            str(source_wav),
        ]
        res = subprocess.run(cmd, capture_output=True, text=True)
        if res.returncode != 0 and device == "mps":
            cmd[cmd.index("mps")] = "cpu"
            res = subprocess.run(cmd, capture_output=True, text=True)
        if res.returncode != 0:
            print(res.stderr or res.stdout, file=sys.stderr)
            return res.returncode

        vocals_candidates = list(tmp_dir.rglob("vocals.wav"))
        if not vocals_candidates:
            print("demucs finished but vocals.wav was not found", file=sys.stderr)
            return 1

        output_path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(vocals_candidates[0], output_path)

        if accompaniment_path is not None:
            bgm_candidates = list(tmp_dir.rglob("no_vocals.wav"))
            if bgm_candidates:
                accompaniment_path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(bgm_candidates[0], accompaniment_path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
