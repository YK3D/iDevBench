"""The showreel's sound: the voiceover over a music bed, put into the video itself.

    python3 website/scripts/showreel/mix.py PLAN MASTER MUSIC OUT

PLAN is the plan.json edit.cjs writes (when each voiceover line starts; the subtitles are timed to
the same moments, so lines are placed exactly there); MASTER the silent master video (edit.cjs with
KEEP_MASTER=file); MUSIC the music track. The music starts where its intro has built up, dips under the
voice and fades out over the name. OUT ending in .mp4 makes one shareable video; a directory adds the
sound to the site's showreel-*.webm and .mp4 there (the silent ones edit.cjs wrote). Needs ffmpeg and
numpy.
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import numpy as np

SR = 48000
HERE = Path(__file__).resolve().parent


def load(path: Path) -> np.ndarray:
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-ac", "1", "-ar", str(SR), "-f", "f32le", "-"],
                         check=True, capture_output=True).stdout
    return np.frombuffer(raw, dtype=np.float32).copy()


def trimmed(clip: np.ndarray, floor: float = 0.004) -> np.ndarray:
    """A voiceover line without the silence after it. The start stays: its word timings count from it."""
    loud = np.flatnonzero(np.abs(clip) > floor)
    return clip if not len(loud) else clip[: loud[-1] + 2400]


def rms(x: np.ndarray, win: int) -> np.ndarray:
    n = len(x) // win
    return np.sqrt(np.mean(x[: n * win].reshape(n, win) ** 2, axis=1))


def main() -> None:
    plan_path, master, music_path, out = (Path(a) for a in sys.argv[1:5])
    plan = json.loads(plan_path.read_text())
    n = int(plan["total"] / 1000 * SR)

    # ---- voiceover: each line where the edit put it (edit.cjs makes sure they don't overlap)
    voice = np.zeros(n, np.float32)
    for line in plan["vo"]:
        clip = trimmed(load(HERE / "vo" / f"{line['key']}.mp3"))
        clip *= 0.5 / max(1e-6, np.percentile(np.abs(clip), 99.5))  # even level from line to line
        i = int(line["t"] / 1000 * SR)
        k = min(len(clip), n - i)
        if k > 0:
            voice[i:i + k] += clip[:k]

    # ---- music: from where its intro has built up, looped if short, faded in and out
    music = load(music_path)
    level = rms(music, SR // 10)
    start = int(np.argmax(level > 0.6 * np.median(level))) * (SR // 10)
    music = music[start:]
    if len(music) < n:
        music = np.tile(music, n // len(music) + 1)
    music = music[:n] * (0.085 / max(1e-6, np.sqrt(np.mean(music[:n] ** 2))))
    music[: SR // 3] *= np.linspace(0, 1, SR // 3)
    # out over the last 6.5 s (from the last line before the name), silent for the last 0.6 s
    fade, tail = int(6.5 * SR), int(0.6 * SR)
    music[-fade:] *= 0.5 + 0.5 * np.cos(np.pi * np.clip(np.arange(fade) / (fade - tail), 0, 1))

    # dip the music while the voice speaks: a 0.4 s moving average of 20 ms blocks, so it eases down
    # just before each line and back up just after it
    blk = SR // 50
    speaking = (rms(voice, blk) > 0.01).astype(np.float32)
    env = np.convolve(speaking, np.ones(20) / 20, mode="same")
    env = np.interp(np.arange(n), np.arange(len(env)) * blk + blk / 2, env)
    mix = voice + music * (1 - 0.62 * np.clip(env * 2, 0, 1))

    # to -16 LUFS with one fixed gain (a loudness filter that adjusts as it goes would lift the fade-out
    # back up), then a soft limit just under -1.5 dBFS
    measured = subprocess.run(["ffmpeg", "-hide_banner", "-f", "f32le", "-ar", str(SR), "-ac", "1", "-i", "-",
                               "-af", "loudnorm=print_format=json", "-f", "null", "-"],
                              input=mix.astype(np.float32).tobytes(), capture_output=True, check=True).stderr.decode()
    lufs = float(json.loads(measured[measured.rindex("{"):])["input_i"])
    mix *= 10 ** ((-16 - lufs) / 20)
    ceil = 10 ** (-1.6 / 20)
    mix = np.tanh(mix / ceil) * ceil

    wav = out.with_suffix(".wav") if out.suffix == ".mp4" else out / "showreel-sound.wav"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(SR), "-ac", "1", "-i", "-",
                    "-ar", str(SR), "-ac", "2", str(wav)],
                   input=mix.astype(np.float32).tobytes(), check=True)
    ff = lambda *args: subprocess.run(["ffmpeg", "-v", "error", "-y", *args], check=True)  # noqa: E731
    if out.suffix == ".mp4":
        ff("-i", str(master), "-i", str(wav), "-map", "0:v", "-map", "1:a", "-shortest", "-vf", "scale=1600:-2:flags=lanczos",
           "-c:v", "libx264", "-preset", "slow", "-crf", "23", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k",
           "-movflags", "+faststart", str(out))
        print(f"{out}: {out.stat().st_size / 1e6:.1f} MB")
    else:
        # the site's videos already hold the picture: add the sound without encoding it again
        videos = sorted(out.glob("showreel-*.webm")) + sorted(out.glob("showreel-*.mp4"))
        for src in videos:
            codec = ["-c:a", "libopus", "-b:a", "112k"] if src.suffix == ".webm" else ["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"]
            tmp = src.with_name("with-sound-" + src.name)
            ff("-i", str(src), "-i", str(wav), "-map", "0:v", "-map", "1:a", "-shortest", "-c:v", "copy", *codec, str(tmp))
            tmp.replace(src)
            print(f"{src}: {src.stat().st_size / 1e6:.1f} MB")
    wav.unlink()


if __name__ == "__main__":
    main()
