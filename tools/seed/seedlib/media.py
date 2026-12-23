"""Tiny audio and video clips. Every video frame says its file name and frame number."""
import subprocess

from PIL import Image, ImageDraw

from . import images

FFMPEG = "/opt/homebrew/bin/ffmpeg"
FPS = 25


def run(*args, stdin=None):
    command = [FFMPEG, "-y", "-loglevel", "error", "-threads", "1", *map(str, args)]
    subprocess.run(command, input=stdin, check=True)


def video(path, name, seconds=5, w=640, h=360, tone=440):
    base = images.landscape(w, h, "video", name)
    frames = bytearray()
    total = seconds * FPS
    for i in range(total):
        frame = base.copy()
        d = ImageDraw.Draw(frame)
        d.text((w / 2, h * 0.3), name, font=images.font(34), fill="white", anchor="mm", stroke_width=3, stroke_fill="black")
        d.text((w / 2, h * 0.55), f"frame {i + 1}/{total}", font=images.font(52), fill="#FFD166", anchor="mm",
               stroke_width=3, stroke_fill="black")
        d.rectangle((0, h - 14, w * (i + 1) / total, h), fill="#D7263D")
        frames += frame.tobytes()
    codec = (["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "36", "-c:a", "libopus"] if path.suffix == ".webm" else
             ["-c:v", "libx264", "-preset", "medium", "-crf", "26", "-pix_fmt", "yuv420p", "-c:a", "aac", "-movflags", "+faststart"])
    run("-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{w}x{h}", "-r", FPS, "-i", "-",
        "-f", "lavfi", "-i", f"sine=frequency={tone}:duration={seconds}", *codec, "-shortest",
        "-map_metadata", "-1", "-fflags", "+bitexact", path, stdin=bytes(frames))


def audio(path, seconds=5, tone=440, title=None, artist="Test Tones", album="Bex Seed"):
    codec = {".mp3": ["-c:a", "libmp3lame", "-b:a", "128k"], ".flac": ["-c:a", "flac"], ".wav": ["-c:a", "pcm_s16le"]}
    tags = ["-metadata", f"title={title}", "-metadata", f"artist={artist}", "-metadata", f"album={album}"] if title else []
    run("-f", "lavfi", "-i", f"sine=frequency={tone}:duration={seconds}", "-af", "volume=0.3",
        *codec[path.suffix], *tags, "-fflags", "+bitexact", path)


def animated_gif(path, name, w=480, h=270, count=24):
    base = images.landscape(w, h, "gif", name)
    frames = []
    for i in range(count):
        frame = base.copy()
        d = ImageDraw.Draw(frame)
        d.text((w / 2, h * 0.3), name, font=images.font(28), fill="white", anchor="mm", stroke_width=3, stroke_fill="black")
        d.text((w / 2, h * 0.6), f"frame {i + 1}/{count}", font=images.font(48), fill="#FFD166", anchor="mm",
               stroke_width=3, stroke_fill="black")
        frames.append(frame.convert("P", palette=Image.Palette.ADAPTIVE, colors=128))
    frames[0].save(path, save_all=True, append_images=frames[1:], duration=100, loop=0)
