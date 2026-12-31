"""Export the actual WebView2 captures from check_ui --frames. Requires Pillow."""
from pathlib import Path
from shutil import copyfile

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
shots = ROOT / "target/ui-check"
frames = []
for i in range(65):
    with Image.open(shots / f"frame-{i:02}.png") as frame:
        frames.append(frame.convert("RGBA"))
preview = shots / "popup.webp"
frames[0].save(preview, save_all=True, append_images=frames[1:],
               duration=[22, 23] * 32 + [1650], quality=93, method=3, loop=0)
with Image.open(preview) as result:
    if result.n_frames < 60 or result.size != frames[0].size:
        raise ValueError("Missing animation frames")
    print(f"{preview.name}: {result.n_frames} frames, {preview.stat().st_size:,} bytes")
copyfile(shots / "dashboard-light.png", ROOT / "docs/preview-dashboard.png")
copyfile(shots / "frame-64.png", ROOT / "docs/preview-popup.png")
for i in range(65):
    (shots / f"frame-{i:02}.png").unlink()
