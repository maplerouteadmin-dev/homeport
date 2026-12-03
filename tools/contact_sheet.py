"""Tiles the frames swrc saved with SWRC_SHOT_EVERY into one labelled image.

Usage: python tools/contact_sheet.py <shots dir> <out.png> [columns]
"""
import glob
import os
import sys

from PIL import Image, ImageDraw

shots, out = sys.argv[1], sys.argv[2]
cols = int(sys.argv[3]) if len(sys.argv) > 3 else 5
files = sorted(glob.glob(os.path.join(shots, "frame_*.bmp")))
if not files:
    sys.exit("no frames")
w, h = 384, 216
rows = (len(files) + cols - 1) // cols
sheet = Image.new("RGB", (cols * w, rows * (h + 18)), "black")
draw = ImageDraw.Draw(sheet)
for i, f in enumerate(files):
    x, y = (i % cols) * w, (i // cols) * (h + 18)
    sheet.paste(Image.open(f).convert("RGB").resize((w, h)), (x, y + 18))
    draw.text((x + 4, y + 3), "frame " + os.path.basename(f)[6:11].lstrip("0"), fill="white")
sheet.save(out)
print(f"{len(files)} frames -> {out}")
