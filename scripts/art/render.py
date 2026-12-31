"""Rebuild the two offline WebP assets. Only asset authors need g++ and Pillow."""
from pathlib import Path
import os
import subprocess
import tempfile

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
WIDTH, HEIGHT = 504, 210
GRID = 8
SIZE = WIDTH * HEIGHT * 4


def check(atlas):
    if atlas.size != (WIDTH * GRID, HEIGHT * GRID):
        raise ValueError(f"Expected an 8×8 sheet, got {atlas.size}")
    for i in range(GRID**2):
        x, y = i % GRID * WIDTH, i // GRID * HEIGHT
        frame = atlas.crop((x, y, x + WIDTH, y + HEIGHT))
        # Ignore the diffuse floor shadow. No object can touch a tile boundary.
        mask = frame.getchannel("A").point(lambda a: 255 if a > 80 else 0)
        left, top, right, bottom = mask.getbbox()
        if min(left, top, WIDTH - right, HEIGHT - bottom) < 3:
            raise ValueError(f"Clipped frame {i}: {mask.getbbox()}")
        if i in (0, 18, 34, 63):
            print(f"frame {i}: {mask.getbbox()}")
        if i == 63:
            # At rest there must be three distinct silhouettes.
            occupied = mask.getprojection()[0]
            if sum(a < b for a, b in zip(occupied, occupied[1:])) != 3:
                raise ValueError("Pods and closed case must be spaced apart")
    return frame


def render():
    with tempfile.TemporaryDirectory() as work:
        binary = Path(work) / "studio.exe"
        raw = Path(work) / "frames.rgba"
        subprocess.run(["g++", "-std=c++17", "-O3", "-ffast-math", "-fopenmp",
                        "-Wall", "-Werror", str(Path(__file__).with_name("studio.cpp")),
                        "-o", binary], check=True)
        subprocess.run([binary, str(WIDTH), "4", "1", raw], check=True,
                       env={**os.environ, "OMP_NUM_THREADS": str(min(12, os.cpu_count() or 1))})
        atlas = Image.new("RGBA", (GRID * WIDTH, GRID * HEIGHT))
        with raw.open("rb") as stream:
            for i in range(GRID**2):
                frame = Image.frombytes("RGBA", (WIDTH, HEIGHT), stream.read(SIZE))
                atlas.paste(frame, (i % GRID * WIDTH, i // GRID * HEIGHT))
        still = check(atlas)
        for asset, name in [(atlas, "motion"), (still, "devices")]:
            path = ROOT / "assets" / (name + ".webp")
            asset.save(path, quality=92, method=6)
            print(f"{name}: {path.stat().st_size:,} bytes")


if __name__ == "__main__":
    render()
