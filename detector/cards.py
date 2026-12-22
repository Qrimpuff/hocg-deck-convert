"""The card images, at a few sizes, in files that all the processes share.

    python cards.py <images folder>... <out folder>
"""
import json, os, sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
import numpy as np
from PIL import Image

WIDTHS = (256, 128, 64)


def height(w):
    return round(w * 88 / 63)


def load(path):
    try:
        image = Image.open(path).convert("RGB")
    except Exception:
        return None
    if not 1.33 < image.height / image.width < 1.46:
        return None
    return [np.asarray(image.resize((w, height(w)), Image.LANCZOS)) for w in WIDTHS]


class Cards:
    """Their images by width: (cards, height, width, 3)."""

    def __init__(self, folder):
        info = json.load(open(os.path.join(folder, "cards.json"), encoding="utf8"))
        self.paths = info["paths"]
        self.cheers = np.array(info["cheers"])
        self.foils = np.array(info["foils"], bool)
        n = len(self.paths)
        self.images = {
            w: np.memmap(os.path.join(folder, f"{w}.bin"), np.uint8, "r", shape=(n, height(w), w, 3))
            for w in WIDTHS
        }

    def image(self, i, width):
        """The image of a card, from the smallest one that is wide enough."""
        w = min((w for w in WIDTHS if w >= width * 0.9), default=WIDTHS[0])
        if width > WIDTHS[0] * 1.1:
            return np.asarray(Image.open(self.paths[i]).convert("RGB"))
        return self.images[w][i]


if __name__ == "__main__":
    *folders, out = sys.argv[1:]
    os.makedirs(out, exist_ok=True)
    paths = sorted(str(p) for folder in folders for p in Path(folder).rglob("*.webp"))
    files = {w: open(os.path.join(out, f"{w}.bin"), "wb") for w in WIDTHS}
    kept = []
    with ProcessPoolExecutor(12) as pool:
        for path, images in zip(paths, pool.map(load, paths, chunksize=32)):
            if images is None:
                continue
            kept.append(path)
            for w, image in zip(WIDTHS, images):
                files[w].write(image.tobytes())
    names = [os.path.basename(p) for p in kept]
    json.dump(
        {
            "paths": kept,
            "cheers": [i for i, n in enumerate(names) if n.startswith("hY")],
            # (the rarities that are foils)
            "foils": [n.split("_")[-1].split(".")[0] not in ("C", "U", "N") for n in names],
        },
        open(os.path.join(out, "cards.json"), "w", encoding="utf8"),
    )
    print(len(kept), "cards of", len(paths))
