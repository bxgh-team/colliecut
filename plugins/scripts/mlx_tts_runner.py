#!/usr/bin/env python3
"""
CollieCut Local Apple Silicon MLX Open-Source TTS Plugin Runner.
Supports:
  - Qwen3-TTS (1.7B / 0.6B CustomVoice with natural-language `instruct` emotion control)
  - Kokoro-82M (ultra-fast 82M multi-lingual neural voices)
  - Chatterbox Multilingual / Turbo (expressive speech & zero-shot cloning)

Automatically re-executes inside CollieCut's isolated mlx-audio virtualenv when available.
"""
import argparse
import os
import sys
from pathlib import Path


def ensure_mlx_venv() -> None:
    if os.environ.get("COLLIECUT_MLX_REEXEC") == "1":
        return
    try:
        import mlx_audio  # noqa: F401
        return
    except ImportError:
        pass

    home = Path.home()
    candidates = [
        home / "Library/Application Support/CollieCut/runtimes/mlx-audio-venv/bin/python",
        home / ".local/share/colliecut/runtimes/mlx-audio-venv/bin/python",
    ]
    for py in candidates:
        if py.is_file():
            env = os.environ.copy()
            env["COLLIECUT_MLX_REEXEC"] = "1"
            os.execve(str(py), [str(py), __file__, *sys.argv[1:]], env)

    sys.stderr.write(
        "mlx-audio runtime not installed. Install once with:\n"
        "  uv venv --python 3.12 \"$HOME/Library/Application Support/CollieCut/runtimes/mlx-audio-venv\" && "
        "uv pip install --python \"$HOME/Library/Application Support/CollieCut/runtimes/mlx-audio-venv/bin/python\" mlx-audio soundfile 'misaki[zh]' jieba pypinyin\n"
    )
    sys.exit(2)


def extract_audio_and_sr(model, results):
    import numpy as np

    chunks = []
    sr = getattr(model, "sample_rate", 24000)
    for item in results:
        audio = getattr(item, "audio", None)
        if audio is None and isinstance(item, tuple):
            audio = item[0]
        if audio is None:
            audio = item
        if hasattr(item, "sample_rate") and item.sample_rate:
            sr = int(item.sample_rate)
        arr = np.asarray(audio, dtype=np.float32).squeeze()
        if arr.ndim > 1:
            arr = arr.reshape(-1)
        if arr.size > 0:
            chunks.append(arr)
    if not chunks:
        raise RuntimeError("mlx-audio returned zero audio frames")
    return np.concatenate(chunks, axis=0), int(sr)


def main() -> None:
    ensure_mlx_venv()

    parser = argparse.ArgumentParser()
    parser.add_argument("--engine", required=True, choices=["qwen3", "kokoro", "chatterbox"])
    parser.add_argument("--model", required=True)
    parser.add_argument("--text", required=True)
    parser.add_argument("--voice", default="")
    parser.add_argument("--instruct", default="")
    parser.add_argument("--lang", default="Chinese")
    parser.add_argument("--lang-code", default="z")
    parser.add_argument("--speed", type=float, default=1.0)
    parser.add_argument("--ref-audio", default="")
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    import soundfile as sf
    from mlx_audio.tts.utils import load_model

    model = load_model(args.model)

    if args.engine == "qwen3":
        voice = args.voice.strip() or ("Uncle_Fu" if args.lang == "Chinese" else "Ryan")
        if voice.lower() == "auto":
            voice = "Uncle_Fu" if args.lang == "Chinese" else "Ryan"
        instruct = args.instruct.strip()
        if hasattr(model, "generate_custom_voice"):
            kwargs = {
                "text": args.text,
                "speaker": voice,
                "language": args.lang,
            }
            if instruct:
                kwargs["instruct"] = instruct
            results = model.generate_custom_voice(**kwargs)
        else:
            kwargs = {
                "text": args.text,
                "voice": voice,
                "lang_code": args.lang,
                "speed": args.speed,
            }
            if instruct:
                kwargs["instruct"] = instruct
            results = model.generate(**kwargs)
        wav, sr = extract_audio_and_sr(model, results)
    elif args.engine == "kokoro":
        voice = args.voice.strip() or ("zm_yunjian" if args.lang_code == "z" else "af_heart")
        if voice.lower() == "auto":
            voice = "zm_yunjian" if args.lang_code == "z" else "af_heart"
        results = model.generate(
            text=args.text,
            voice=voice,
            speed=args.speed,
            lang_code=args.lang_code,
        )
        wav, sr = extract_audio_and_sr(model, results)
    else:
        kwargs = {"text": args.text}
        if args.ref_audio and Path(args.ref_audio).is_file():
            kwargs["ref_audio"] = args.ref_audio
        results = model.generate(**kwargs)
        wav, sr = extract_audio_and_sr(model, results)

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(out_path), wav, sr, subtype="PCM_16")


if __name__ == "__main__":
    main()
