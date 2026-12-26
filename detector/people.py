"""Finds what is in front on the artwork of each card (the character): on a foil, what is behind is
often of metal, and what is in front is not.

    python people.py <cards folder> [<sheet.png>]
"""
import os, sys
from concurrent.futures import ProcessPoolExecutor
import cv2
import numpy as np

W, H = 128, 179


def front(image):
    y, x = np.mgrid[0:H, 0:W].astype(np.float32)
    x, y = (x + 0.5) / W, (y + 0.5) / W
    mask = np.full((H, W), cv2.GC_PR_BGD, np.uint8)
    # (it is about in the middle, and larger at the bottom)
    likely = ((x - 0.5) / 0.32) ** 2 + ((y - 0.78) / 0.6) ** 2 < 1
    mask[likely] = cv2.GC_PR_FGD
    mask[((x - 0.5) / 0.12) ** 2 + ((y - 0.62) / 0.3) ** 2 < 1] = cv2.GC_FGD
    edge = (x < 0.05) | (x > 0.95) | (y < 0.05) | ((y < 0.2) & ((x < 0.2) | (x > 0.8)))
    mask[edge] = cv2.GC_BGD
    cv2.setRNGSeed(1)
    try:
        cv2.grabCut(image[..., ::-1].copy(), mask, None, np.zeros((1, 65)), np.zeros((1, 65)), 4, cv2.GC_INIT_WITH_MASK)
    except cv2.error:
        return likely.astype(np.uint8) * 255
    out = ((mask == cv2.GC_FGD) | (mask == cv2.GC_PR_FGD)).astype(np.uint8)
    out = cv2.morphologyEx(cv2.morphologyEx(out, cv2.MORPH_OPEN, np.ones((3, 3))), cv2.MORPH_CLOSE, np.ones((5, 5)))
    # (only the largest one)
    n, labels, stats, _ = cv2.connectedComponentsWithStats(out)
    if n > 1:
        out = (labels == 1 + stats[1:, 4].argmax()).astype(np.uint8)
    return cv2.GaussianBlur(out * 255, (0, 0), 0.6)


def some(job):
    folder, start, end = job
    cv2.setNumThreads(1)
    images = np.memmap(os.path.join(folder, "128.bin"), np.uint8, "r").reshape(-1, H, W, 3)
    return np.stack([front(np.array(i)) for i in images[start:end]])


if __name__ == "__main__":
    folder = sys.argv[1]
    n = os.path.getsize(os.path.join(folder, "128.bin")) // (H * W * 3)
    out = os.environ.get("PEOPLE", os.path.join(folder, "people.bin"))
    with ProcessPoolExecutor(10) as pool:
        people = np.concatenate(list(pool.map(some, [(folder, i, min(i + 100, n)) for i in range(0, n, 100)])))
    people.tofile(out)
    if len(sys.argv) > 2:
        images = np.memmap(os.path.join(folder, "128.bin"), np.uint8, "r").reshape(-1, H, W, 3)
        which = np.random.default_rng(4).integers(0, n, 60)
        cells = [np.hstack([images[i], (images[i] * (people[i][..., None] / 255) + (0, 90, 0) * (1 - people[i][..., None] / 255)).astype(np.uint8)]) for i in which]
        cv2.imwrite(sys.argv[2], np.vstack([np.hstack(cells[i : i + 10]) for i in range(0, 60, 10)])[..., ::-1])
