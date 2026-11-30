"""The showreel's sound: effects at the moments edit.cjs noted, and the two voiceovers.

    python3 website/scripts/showreel/mix.py PLAN MASTER OUT_DIR

PLAN is the plan.json edit.cjs writes; MASTER the silent master video (edit.cjs with KEEP_MASTER=file).
Makes three versions in OUT_DIR, each as a full video and as an audio track the site plays alongside
its silent video:

    showreel-effects  sound effects only
    showreel-voice    effects and the plain voiceover (it reads the titles and subtitles)
    showreel-told     effects and the described voiceover (it also says what is happening)

Voiceover lines are vo/<key>.plain.mp3 and vo/<key>.told.mp3 (a line with no .told reads the same in
both). Sound effects are read from SFX_DIR (default: the HyperFrames media-use skill's bundled set,
Pixabay content licence). Needs ffmpeg and numpy.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import numpy as np

SR = 48000
HERE = Path(__file__).resolve().parent
SFX_DIR = Path(os.environ.get("SFX_DIR", Path.home() / ".agents/skills/media-use/audio/assets/sfx"))

# effect -> (file, gain in dB, pitch spread): quiet, so they sit under the picture rather than on it
SFX = {
    "click": ("click-soft.mp3", -11, 0.03),
    "key": ("key-press.mp3", -19, 0.08),
    "line": ("click-soft.mp3", -27, 0.05),
    "tap": ("click.mp3", -14, 0.03),
    "pop": ("pop.mp3", -14, 0.06),
    "open": ("whoosh-short.mp3", -20, 0.0),
    "close": ("whoosh-short.mp3", -23, 0.0),
    "done": ("chime.mp3", -15, 0.0),
    "jump": ("whoosh.mp3", -13, 0.0),
    "answer": ("ping.mp3", -17, 0.0),
    "card": ("whoosh-short.mp3", -21, 0.0),
    "logo": ("sparkle.mp3", -14, 0.0),
}


def load(path: Path) -> np.ndarray:
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-ac", "1", "-ar", str(SR), "-f", "f32le", "-"],
                         check=True, capture_output=True).stdout
    return np.frombuffer(raw, dtype=np.float32).copy()


def place(track: np.ndarray, clip: np.ndarray, t_ms: float, gain: float = 1.0) -> int:
    """Adds `clip` at t_ms; returns the sample where it ends."""
    i = int(round(t_ms / 1000 * SR))
    if i >= len(track):
        return i
    n = min(len(clip), len(track) - i)
    track[i:i + n] += clip[:n] * gain
    return i + len(clip)


def trimmed(clip: np.ndarray, floor: float = 0.004) -> np.ndarray:
    """The voiceover without the silence ElevenLabs leaves at either end (a few ms kept)."""
    loud = np.flatnonzero(np.abs(clip) > floor)
    if not len(loud):
        return clip
    return clip[max(0, loud[0] - 480): loud[-1] + 2400]


def envelope(x: np.ndarray, attack_ms: float = 40, release_ms: float = 300) -> np.ndarray:
    """0..1 where a voice is speaking, with a quick attack and a slow release (for ducking)."""
    on = (np.abs(x) > 0.01).astype(np.float32)
    out = np.empty_like(on)
    a, r = np.exp(-1 / (attack_ms / 1000 * SR)), np.exp(-1 / (release_ms / 1000 * SR))
    v = 0.0
    for i, s in enumerate(on):  # one pass, ~5 M samples
        c = a if s > v else r
        v = c * v + (1 - c) * s
        out[i] = v
    return out


def main() -> None:
    plan_path, master, out_dir = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    plan = json.loads(plan_path.read_text())
    n = int((plan["total"] / 1000 + 1.5) * SR)
    rng = np.random.default_rng(7)

    # ---- effects
    cache = {name: load(SFX_DIR / f) for name, (f, _, _) in SFX.items()}
    sfx = np.zeros(n, np.float32)
    for e in plan["sfx"]:
        f, db, spread = SFX[e["name"]]
        clip = cache[e["name"]]
        if spread:  # small pitch and level changes, so repeated keys and clicks don't sound looped
            k = 1 + rng.uniform(-spread, spread)
            clip = np.interp(np.arange(0, len(clip), k), np.arange(len(clip)), clip).astype(np.float32)
        place(sfx, clip, e["t"], 10 ** ((db + rng.uniform(-1.5, 1.5)) / 20))

    # ---- voiceovers: each line at its card or subtitle, never over the previous line
    voices = {}
    for kind in ("plain", "told"):
        vo = np.zeros(n, np.float32)
        end = 0
        for line in plan["vo"]:
            f = HERE / "vo" / f"{line['key']}.{kind}.mp3"
            if not f.exists():
                f = HERE / "vo" / f"{line['key']}.plain.mp3"
            clip = trimmed(load(f))
            clip *= 0.5 / max(1e-6, np.percentile(np.abs(clip), 99.5))  # even level from line to line
            start = max(line["t"], end / SR * 1000 + 160)
            if start - line["t"] > 350:
                print(f"{kind}: {line['key']} starts {start - line['t']:.0f} ms late (the line before ran long)")
            end = place(vo, clip, start)
        voices[kind] = vo

    out_dir.mkdir(parents=True, exist_ok=True)
    tracks = {"showreel-effects": sfx}
    for kind, name in (("plain", "showreel-voice"), ("told", "showreel-told")):
        tracks[name] = sfx * (1 - 0.6 * envelope(voices[kind])) + voices[kind]
    for name, mix in tracks.items():
        mix = np.tanh(mix * 1.1) / np.tanh(1.1)  # soft limit
        wav = out_dir / f"{name}.wav"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "f32le", "-ar", str(SR), "-ac", "1", "-i", "-",
                        "-af", "loudnorm=I=-16:TP=-1.5:LRA=11", "-ar", str(SR), "-ac", "2", str(wav)],
                       input=mix.astype(np.float32).tobytes(), check=True)
        # the site plays this alongside its silent video; the full video is for sharing
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(wav), "-c:a", "aac", "-b:a", "112k", str(out_dir / f"{name}.m4a")], check=True)
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(master), "-i", str(wav), "-map", "0:v", "-map", "1:a", "-shortest",
                        "-vf", "scale=1600:-2:flags=lanczos", "-c:v", "libx264", "-preset", "slow", "-crf", "24", "-pix_fmt", "yuv420p",
                        "-c:a", "aac", "-b:a", "160k", "-movflags", "+faststart", str(out_dir / f"{name}.mp4")], check=True)
        wav.unlink()
        print(f"{name}: {(out_dir / f'{name}.mp4').stat().st_size / 1e6:.1f} MB video, {(out_dir / f'{name}.m4a').stat().st_size / 1e6:.2f} MB audio")


if __name__ == "__main__":
    main()
