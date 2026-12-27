"""Makes pictures of cards laid on a table, with where each card is.

    python scenes.py <cards folder> <out folder> <shards> <first seed> [workers]

Nothing in them comes from a real photo. The places are in card widths on the table, then a camera
shows them: the four corners of a card (from its top left, clockwise as it is read) are known even
when it is under others.
"""
import math, os, pickle, sys
from concurrent.futures import ProcessPoolExecutor
import cv2
import numpy as np
from cards import Cards

cv2.setNumThreads(1)
H = 88 / 63  # the height of a card, in card widths
STRIDE = 4  # of the map of which card is seen where
IGNORE = 255  # in this map: not a card that can be told, nor the table
SHARD = 64

FOILS = 48


def noise(rng, h, w, cells, channels=1):
    """Smooth noise from 0 to 1."""
    small = rng.random((max(2, round(h / max(h, w) * cells)), max(2, round(w / max(h, w) * cells)), channels))
    image = cv2.resize(small.astype(np.float32), (w, h), interpolation=cv2.INTER_CUBIC)
    return image.reshape(h, w, channels).clip(0, 1)


def hsv(h, s, v):
    image = np.stack([h % 1 * 180, np.full_like(h, s * 255), np.full_like(h, v * 255)], -1)
    return cv2.cvtColor(image.astype(np.uint8), cv2.COLOR_HSV2RGB)


def foil(rng):
    """The colors that shine on a foil, in a card of 128 pixels."""
    w, h = 128, 179
    y, x = np.mgrid[0:h, 0:w].astype(np.float32) / w
    kind = rng.integers(4)
    a = rng.uniform(0, math.pi)
    along = x * math.cos(a) + y * math.sin(a)
    if kind == 0:  # bands
        hue = along * rng.uniform(0.5, 3) + noise(rng, h, w, 4)[..., 0] * rng.uniform(0, 0.6)
        light = np.ones((h, w), np.float32)
    elif kind == 1:  # broken glass
        n = rng.integers(20, 160)
        points = rng.random((n, 2)) * (1, 1.4)
        far = np.stack([(x - px) ** 2 + (y - py) ** 2 for px, py in points])
        cell = far.argmin(0)
        hue = rng.random(n)[cell] * 0.8 + along * 0.5
        light = rng.uniform(0.1, 1, n)[cell]
    elif kind == 2:  # glitter
        hue = noise(rng, h, w, 12)[..., 0] * 2
        light = (rng.random((h, w)) < rng.uniform(0.02, 0.15)).astype(np.float32)
        light = cv2.GaussianBlur(light, (0, 0), 0.7) * 2.5
    else:  # a cloud
        hue = noise(rng, h, w, 5)[..., 0] * 2 + along * 0.3
        light = noise(rng, h, w, 6)[..., 0]
    light = light * (0.35 + 0.65 * noise(rng, h, w, 3)[..., 0])
    return (hsv(hue.astype(np.float32), rng.uniform(0.2, 0.9), 1.0) * light.clip(0, 1)[..., None]).astype(np.uint8)


class Bank:
    """What all the scenes of a process share."""

    def __init__(self, folder):
        self.cards = Cards(folder)
        rng = np.random.default_rng(5)
        self.foils = [foil(rng) for _ in range(FOILS)]
        shadow = np.zeros((130, 100), np.float32)
        shadow[20:110, 18:82] = 1
        self.shadows = [cv2.GaussianBlur(shadow, (0, 0), s) for s in (1.5, 4, 8)]


# ---- the table ----


def background(rng, bank, w, h):
    kind = rng.random()
    if kind < 0.5:  # a playmat with an artwork
        card = bank.cards.image(rng.integers(len(bank.cards.paths)), 1000 if rng.random() < 0.4 else 256)
        ch, cw = card.shape[:2]
        part = rng.uniform(0.3, 1.0)
        pw = int(cw * part)
        ph = min(int(pw * h / w), ch)
        x, y = rng.integers(0, cw - pw + 1), rng.integers(0, ch - ph + 1)
        image = cv2.resize(card[y : y + ph, x : x + pw], (w, h), interpolation=cv2.INTER_CUBIC)
        if rng.random() < 0.5:
            image = image[:, ::-1]
        if rng.random() < 0.25:
            image = np.rot90(cv2.resize(image, (h, w)), rng.choice([1, 3]))
        image = cv2.GaussianBlur(np.ascontiguousarray(image), (0, 0), rng.uniform(0.5, 6)).astype(np.float32)
        gray = image.mean((0, 1))
        return (image - gray) * rng.uniform(0.3, 1.1) + gray * rng.uniform(0.4, 1.2)
    color = hsv(rng.random((1, 1)).astype(np.float32), rng.uniform(0, 0.6) ** 1.5, rng.uniform(0.05, 1))[0, 0]
    image = np.full((h, w, 3), color, np.float32)
    if kind < 0.7:  # wood
        a = 0 if rng.random() < 0.5 else 1
        grain = rng.random((h, max(2, w // 60)) if a == 0 else (max(2, h // 60), w)).astype(np.float32)
        grain = cv2.resize(cv2.GaussianBlur(grain, (0, 0), 1), (w, h), interpolation=cv2.INTER_CUBIC)[..., None]
        image *= 1 + (grain - 0.5) * rng.uniform(0.1, 0.8)
        if rng.random() < 0.5:  # planks
            step = rng.integers(60, 300)
            image[:: step] *= 0.5
    elif kind < 0.85:  # a fabric, or a plain table
        image *= 1 + (noise(rng, h, w, rng.integers(3, 40)) - 0.5) * rng.uniform(0, 0.4)
        image += rng.normal(0, rng.uniform(0, 14), (h, w, 1))
    else:  # a few shapes and colors
        for _ in range(rng.integers(2, 14)):
            shape(rng, image, rng.uniform(0.1, 0.6) * w)
        image = cv2.GaussianBlur(image, (0, 0), rng.uniform(0.5, 4))
    return image


def shape(rng, image, size, alpha=1.0):
    """Something of a plain color, returns where it is."""
    h, w = image.shape[:2]
    color = tuple(float(v) for v in rng.uniform(0, 255, 3))
    if rng.random() < 0.4:
        gray = float(rng.uniform(0, 255))
        color = (gray, gray, gray)
    mask = np.zeros((h, w), np.uint8)
    x, y = int(rng.integers(0, w)), int(rng.integers(0, h))
    if rng.random() < 0.4:
        axes = (max(2, int(size * rng.uniform(0.2, 0.5))), max(2, int(size * rng.uniform(0.2, 0.5))))
        cv2.ellipse(mask, (x, y), axes, float(rng.uniform(0, 180)), 0, 360, 255, -1)
    else:
        box = cv2.boxPoints(((x, y), (size * rng.uniform(0.2, 1), size * rng.uniform(0.2, 1)), rng.uniform(0, 90)))
        cv2.fillConvexPoly(mask, box.astype(np.int32), 255)
    on = mask > 0
    image[on] = image[on] * (1 - alpha) + np.float32(color) * alpha
    return on


def zones(rng, image, camera, box):
    """The lines of the places for the cards on a playmat, that look like empty cards."""
    x0, y0, x1, y1 = box
    color = np.float32(rng.uniform(0, 255, 3) if rng.random() < 0.4 else [255] * 3)
    lines = np.zeros(image.shape[:2], np.uint8)
    size = rng.uniform(0.95, 1.4)
    thick = int(rng.integers(1, 4))
    for _ in range(rng.integers(1, 14)):
        x, y = rng.uniform(x0, x1), rng.uniform(y0, y1)
        w, h = size, size * H
        if rng.random() < 0.3:
            w = rng.uniform(1.5, 6)
        points = project(camera, [(x, y), (x + w, y), (x + w, y + h), (x, y + h)])
        cv2.polylines(lines, [points.round().clip(-9999, 9999).astype(np.int32)], True, 255, thick, cv2.LINE_AA)
        if rng.random() < 0.3:
            lines_in = np.zeros_like(lines)
            cv2.fillConvexPoly(lines_in, points.round().clip(-9999, 9999).astype(np.int32), int(rng.integers(20, 90)))
            lines = np.maximum(lines, lines_in)
    alpha = lines[..., None] / 255.0 * rng.uniform(0.3, 1)
    image += (color - image) * alpha


def paper(rng, bank, image, quad):
    """Something with sides like a card that is not one: a sheet, a box, a photo, the back of a card."""
    w = int(max(8, np.linalg.norm(quad[1] - quad[0])))
    h = int(max(8, np.linalg.norm(quad[3] - quad[0])))
    w, h = min(w, 900), min(h, 900)
    kind = rng.random()
    light = np.float32(hsv(rng.random((1, 1)).astype(np.float32), rng.uniform(0, 0.5) ** 2, rng.uniform(0.5, 1))[0, 0])
    if kind < 0.25:  # the back of a sleeve
        light = np.float32(hsv(rng.random((1, 1)).astype(np.float32), rng.uniform(0, 1), rng.uniform(0.05, 1))[0, 0])
    one = np.full((h, w, 3), light, np.float32)
    if kind > 0.7:  # a picture on it, not of a whole card
        card = bank.cards.image(rng.integers(len(bank.cards.paths)), 256)
        ch, cw = card.shape[:2]
        side = int(cw * rng.uniform(0.3, 0.8))
        x, y = rng.integers(0, cw - side + 1), rng.integers(0, ch - side + 1)
        edge = int(min(w, h) * rng.uniform(0, 0.12))
        part = cv2.resize(card[y : y + side, x : x + side], (max(1, w - 2 * edge), max(1, h - 2 * edge)))
        one[edge : edge + part.shape[0], edge : edge + part.shape[1]] = part
    elif kind > 0.25:  # lines of text, in one or more sizes
        ink = light * rng.uniform(0, 0.5)
        y = h * rng.uniform(0.03, 0.2)
        while y < h * 0.95:
            size = max(2.0, h * rng.choice([0.015, 0.03, 0.08]) * rng.uniform(0.7, 1.4))
            x, end = w * rng.uniform(0.04, 0.4), w * rng.uniform(0.5, 0.96)
            while x < end:
                word = size * rng.uniform(0.4, 3)
                cv2.rectangle(one, (int(x), int(y)), (int(min(x + word, end)), int(y + size * 0.6)), ink.tolist(), -1)
                x += word + size * rng.uniform(0.2, 0.6)
            y += size * rng.uniform(1.2, 3)
        if rng.random() < 0.5:
            cv2.rectangle(one, (1, 1), (w - 2, h - 2), ink.tolist(), max(1, int(min(w, h) * rng.uniform(0.005, 0.03))))
    to = cv2.getPerspectiveTransform(np.float32([(0, 0), (w, 0), (w, h), (0, h)]), np.float32(quad))
    size = (image.shape[1], image.shape[0])
    on = cv2.warpPerspective(np.ones((h, w), np.float32), to, size)[..., None]
    image *= 1 - on
    image += cv2.warpPerspective(one, to, size) * on
    return on[..., 0] > 0.5


def finger(rng, image, size):
    """A finger (or a thumb) from a side of the picture, returns where it is."""
    h, w = image.shape[:2]
    skin = np.float32([rng.uniform(150, 245), rng.uniform(100, 200), rng.uniform(70, 170)])
    skin *= rng.uniform(0.5, 1)
    end = np.array([rng.uniform(0.1, 0.9) * w, rng.uniform(0.1, 0.9) * h])
    a = rng.uniform(0, 2 * math.pi)
    start = end + np.array([math.cos(a), math.sin(a)]) * (w + h)
    mask = np.zeros((h, w), np.uint8)
    wide = max(3, int(size * rng.uniform(0.15, 0.4)))
    cv2.line(mask, tuple(int(v) for v in end), tuple(int(v) for v in start), 255, wide, cv2.LINE_AA)
    round_ = cv2.GaussianBlur(mask.astype(np.float32) / 255, (0, 0), wide / 5)[..., None]
    on = mask > 127
    image[on] = (skin * (0.35 + 0.75 * round_))[on]
    return on


# ---- where the cards are ----


class Layout:
    """The cards, from the one at the bottom: (card, x, y, angle), by their centers."""

    def __init__(self, rng, bank):
        self.rng, self.bank, self.cards = rng, bank, []
        n = len(bank.cards.paths)
        # (the cards of a deck are often close to each other in color)
        self.pool = rng.integers(0, n, 40)
        self.jitter = (rng.choice([0.0, 0.01, 0.03]), rng.choice([0.0, 0.5, 1.5, 4.0]))

    def pick(self, cheer=False):
        if cheer:
            return int(self.rng.choice(self.bank.cards.cheers))
        return int(self.rng.choice(self.pool))

    def add(self, card, x, y, a=0.0):
        far, turn = self.jitter
        j = self.rng.normal(0, 1, 3)
        self.cards.append((card, x + j[0] * far, y + j[1] * far, a + j[2] * turn))

    def stacks(self):
        """A deck: the copies of each card are fanned out from under it."""
        rng = self.rng
        direction = [(-1, 0), (1, 0), (0, -1), (0, 1)][rng.choice(4, p=[0.35, 0.25, 0.3, 0.1])]
        step = rng.uniform(0.04, 0.35)
        gap = rng.choice([rng.uniform(-0.25, 0.05), rng.uniform(0.02, 0.5)], p=[0.25, 0.75])
        row_gap = rng.choice([rng.uniform(-0.9, 0), rng.uniform(0.02, 0.4)], p=[0.25, 0.75])
        columns, rows = rng.integers(2, 11), rng.integers(1, 6)
        stacks = []
        y = 0.0
        for _ in range(rows):
            x, tallest = rng.uniform(0, 0.5), 0
            for _ in range(columns):
                cheer = rng.random() < 0.07
                copies = rng.integers(1, 21) if cheer else rng.choice([1, 2, 3, 4, 4, 4])
                step_here = min(step, 2.5 / copies) * rng.uniform(0.8, 1.2)
                card, other = self.pick(cheer), self.pick(cheer)
                long = (copies - 1) * step_here
                if direction[0]:
                    x += max(0, long) if direction[0] < 0 else 0
                stack = []
                for k in reversed(range(copies)):
                    # (some copies are another print)
                    one = other if k and rng.random() < 0.04 else card
                    uneven = rng.uniform(0.85, 1.15)
                    stack.append((one, x + direction[0] * step_here * k * uneven, y + direction[1] * step_here * k * uneven))
                stacks.append(stack)
                x += 1 + gap + (long if direction[0] > 0 else 0)
                tallest = max(tallest, long if direction[1] else 0)
            y += H + row_gap + tallest
        if rng.random() < 0.3:
            stacks.reverse()
        if rng.random() < 0.1:
            rng.shuffle(stacks)
        for stack in stacks:
            for card, x, y in stack:
                self.add(card, x, y)

    def shingles(self):
        """Rows of different cards, each one over the one before."""
        rng = self.rng
        step, row_gap = rng.uniform(0.15, 0.95), rng.uniform(-0.8, 0.3)
        up = rng.random() < 0.15
        rows = []
        for r in range(rng.integers(1, 5)):
            row, x = [], rng.uniform(0, 0.6)
            while len(row) < rng.integers(3, 18):
                card = self.pick(rng.random() < 0.05)
                for _ in range(rng.choice([1, 1, 2, 3, 4])):
                    row.append((card, x, r * (H + row_gap)))
                    x += step * rng.uniform(0.7, 1.3)
            if up:
                row = [(c, y / H, x) for c, x, y in row]
            rows.append(row)
        if rng.random() < 0.5:
            rows = [row[::-1] for row in rows]
        if rng.random() < 0.3:
            rows.reverse()
        for row in rows:
            for card, x, y in row:
                self.add(card, x, y)

    def pile(self):
        rng = self.rng
        wide, n = rng.uniform(1.5, 6), rng.integers(3, 45)
        turn = rng.choice([8, 30, 180])
        for _ in range(n):
            self.add(self.pick(), *rng.uniform(0, wide, 2), rng.uniform(-turn, turn))

    def grid(self):
        """A binder, or cards next to each other."""
        rng = self.rng
        columns, rows = rng.integers(1, 11), rng.integers(1, 6)
        gap = rng.uniform(0.0, 0.25, 2)
        page = rng.integers(2, 5)
        fold = rng.uniform(0, 0.6)
        for r in range(rows):
            for c in range(columns):
                if rng.random() < 0.96:
                    card = self.pick()
                    self.add(card, c * (1 + gap[0]) + c // page * fold, r * (H + gap[1]))

    def few(self):
        rng = self.rng
        n = rng.integers(1, 7)
        x = 0
        for _ in range(n):
            self.add(self.pick(), x, rng.normal(0, 0.15), rng.normal(0, 6))
            x += rng.uniform(0.5, 1.6)

    def fan(self):
        """Cards held in a hand."""
        rng = self.rng
        n, turn, radius = rng.integers(3, 12), rng.uniform(3, 14), rng.uniform(1.2, 4)
        for k in range(n):
            a = (k - n / 2) * turn
            t = math.radians(a)
            self.add(self.pick(), radius * math.sin(t), -radius * math.cos(t), a)

    def make(self):
        rng = self.rng
        kinds = [self.stacks, self.shingles, self.pile, self.grid, self.few, self.fan]
        kinds[rng.choice(6, p=[0.42, 0.16, 0.1, 0.17, 0.1, 0.05])]()
        if not self.cards:
            self.few()
        # (a few others near them)
        if rng.random() < 0.3:
            xs, ys = [c[1] for c in self.cards], [c[2] for c in self.cards]
            for _ in range(rng.integers(1, 5)):
                x, y = rng.uniform(min(xs) - 1, max(xs) + 1), rng.uniform(min(ys) - 1, max(ys) + 1.5)
                self.add(self.pick(), x, y, rng.choice([0, 0, 90, rng.uniform(0, 360)]))
        if rng.random() < 0.15:
            # some are turned
            turned = rng.choice([90, 180, 270])
            self.cards = [(c, x, y, a + (turned if rng.random() < 0.15 else 0)) for c, x, y, a in self.cards]
        return self.cards[:240]


# ---- the camera ----


def project(camera, points):
    points = np.asarray(points, np.float64).reshape(-1, 2)
    p = np.c_[points, np.ones(len(points))] @ camera.T
    return p[:, :2] / p[:, 2:]


def rect(card, grow=0.0):
    _, x, y, a = card
    c, s = math.cos(math.radians(a)), math.sin(math.radians(a))
    w, h = 0.5 + grow, H / 2 + grow
    return [(x + u * c - v * s, y + u * s + v * c) for u, v in ((-w, -h), (w, -h), (w, h), (-w, h))]


def camera_for(rng, cards, w, h, flat):
    points = np.array([p for c in cards for p in rect(c)])
    low, high = points.min(0), points.max(0)
    size = max((high - low).max(), 1.5)
    center = np.eye(3)
    center[:2, 2] = -(low + high) / 2
    scale = np.diag([2 / size, 2 / size, 1.0])
    turn = 0.0
    if not flat:
        turn = rng.normal(0, 5) + rng.choice([0, 90, 180, 270, rng.uniform(0, 360)], p=[0.7, 0.07, 0.07, 0.07, 0.09])
    t = math.radians(turn)
    turned = np.array([[math.cos(t), -math.sin(t), 0], [math.sin(t), math.cos(t), 0], [0, 0, 1.0]])
    tilted = np.eye(3)
    if not flat:
        tilted[2, :2] = rng.normal(0, rng.choice([0.02, 0.08, 0.16]), 2).clip(-0.35, 0.35)
        # (seen from the side, it is also flatter)
        tilted[0, 0] = 1 - abs(tilted[2, 0]) * rng.uniform(0, 1)
        tilted[1, 1] = 1 - abs(tilted[2, 1]) * rng.uniform(0, 1)
    camera = tilted @ turned @ scale @ center
    # fit it in the picture, a bit out of it at times
    seen = project(camera, points)
    low, high = seen.min(0), seen.max(0)
    zoom = min(w / (high[0] - low[0]), h / (high[1] - low[1]))
    zoom *= rng.uniform(0.75, 0.98) if rng.random() < 0.75 else rng.uniform(0.98, 1.6)
    # (cards too large for the picture are for a smaller one)
    width = math.sqrt(area(project(camera, rect(cards[len(cards) // 2]))) / H) * zoom
    zoom *= min(1, 420 / width)
    fit = np.diag([zoom, zoom, 1.0])
    middle = (low + high) / 2 * zoom
    room = np.maximum(0, np.array([w, h]) - (high - low) * zoom) / 2
    fit[:2, 2] = np.array([w, h]) / 2 - middle + rng.uniform(-1, 1, 2) * room * 0.8
    return fit @ camera


def area(quad):
    x, y = np.asarray(quad).T
    return abs(np.dot(x, np.roll(y, -1)) - np.dot(y, np.roll(x, -1))) / 2


# ---- the picture ----


class Sleeve:
    def __init__(self, rng):
        self.margin = rng.uniform(0.012, 0.05)
        self.top = self.margin * rng.uniform(1, 2.2)
        kind = rng.random()
        self.color = None
        if kind > 0.9:  # a thick clear case
            self.margin, self.top = rng.uniform(0.05, 0.14), rng.uniform(0.05, 0.2)
        if kind < 0.45:  # colored
            self.color = hsv(rng.random((1, 1)).astype(np.float32), rng.uniform(0, 1), rng.uniform(0.05, 1))[0, 0]
        elif kind < 0.6:
            self.color = np.uint8([20, 20, 22])
        self.alpha = 1.0 if self.color is not None else rng.uniform(0.05, 0.35)
        self.veil = rng.uniform(0, 0.12)


def patch(rng, bank, card, width, sleeve, shine):
    """The picture of a card in its sleeve, with its alpha and the place of the card in it."""
    image = bank.cards.image(card, width).astype(np.float32)
    h, w = image.shape[:2]
    if shine > 0:
        colors = bank.foils[rng.integers(FOILS)]
        if rng.random() < 0.5:
            colors = colors[::-1, ::-1]
        colors = cv2.resize(np.ascontiguousarray(colors), (w, h)).astype(np.float32)
        image = 255 - (255 - image) * (1 - colors / 255 * shine)
    alpha = np.zeros((h, w), np.float32)
    r = max(1, round(w * rng.uniform(0.03, 0.05)))
    cv2.rectangle(alpha, (r, 0), (w - 1 - r, h - 1), 1, -1)
    cv2.rectangle(alpha, (0, r), (w - 1, h - 1 - r), 1, -1)
    for x, y in ((r, r), (w - 1 - r, r), (r, h - 1 - r), (w - 1 - r, h - 1 - r)):
        cv2.circle(alpha, (x, y), r, 1, -1)
    side, top, pad = 0, 0, 2
    if sleeve:
        side, top = max(1, round(sleeve.margin * w)), max(1, round(sleeve.top * w))
        image = image * (1 - sleeve.veil) + 255 * sleeve.veil
    x0, y0 = side + pad, top + pad
    big = np.zeros((h + top + side + 2 * pad, w + 2 * side + 2 * pad, 4), np.float32)
    if sleeve:
        inner = big[pad:-pad, pad:-pad]
        light = 235.0 if sleeve.color is None else sleeve.color.astype(np.float32)
        inner[..., :3] = light
        inner[..., 3] = sleeve.alpha
        if sleeve.color is None:  # (the edge of a clear one shines)
            inner[0], inner[-1] = (255, 255, 255, 0.6), (255, 255, 255, 0.5)
            inner[:, 0], inner[:, -1] = (255, 255, 255, 0.5), (255, 255, 255, 0.5)
    part = big[y0 : y0 + h, x0 : x0 + w]
    a = alpha[..., None]
    part[..., :3] = part[..., :3] * (1 - a) + image * a
    part[..., 3] = np.maximum(part[..., 3], alpha)
    # (premultiplied, so that its edge has the right color)
    big[..., :3] *= big[..., 3:]
    return big, (x0, y0, w, h)


def paste(image, ids, big, inside, quad, number, dim, glare):
    """Pastes a patch where the card is, returns the part of the picture it is in."""
    x0, y0, w, h = inside
    H_, W_ = image.shape[:2]
    corners = np.float32([(x0, y0), (x0 + w, y0), (x0 + w, y0 + h), (x0, y0 + h)]) - 0.5
    to = cv2.getPerspectiveTransform(corners, np.float32(quad))
    bh, bw = big.shape[:2]
    outer = project(to.astype(np.float64), [(0, 0), (bw, 0), (bw, bh), (0, bh)])
    (left, top), (right, bottom) = np.floor(outer.min(0)).astype(int), np.ceil(outer.max(0)).astype(int) + 1
    left, top, right, bottom = max(left, 0), max(top, 0), min(right, W_), min(bottom, H_)
    if right - left < 2 or bottom - top < 2:
        return None
    shift = np.array([[1, 0, -left], [0, 1, -top], [0, 0, 1.0]])
    seen = cv2.warpPerspective(big, shift @ to, (right - left, bottom - top), flags=cv2.INTER_LINEAR)
    part, a = image[top:bottom, left:right], seen[..., 3:]
    light = seen[..., :3] * dim
    if glare is not None:
        texture, (dx, dy), gain = glare
        shine = np.roll(texture, (dy, dx), (0, 1))[top:bottom, left:right, None] * gain * a
        light = light + (255 * a - light) * shine
    part *= 1 - a
    part += light
    if ids is not None:
        ids[top:bottom, left:right][a[..., 0] > 0.5] = number
        # (where only a clear sleeve is seen, nothing can be told)
        around = ids[top:bottom, left:right]
        thin = (a[..., 0] > 0.04) & (a[..., 0] <= 0.5)
        around[thin & (around == 0)] = IGNORE
    return left, top, right, bottom


def glares(rng, w, h):
    """The lights and windows that the sleeves reflect."""
    texture = np.zeros((h // 4, w // 4), np.float32)
    for _ in range(rng.integers(1, 6)):
        x, y = rng.integers(0, w // 4), rng.integers(0, h // 4)
        a = float(rng.uniform(0, 180))
        size = (float(rng.uniform(0.02, 0.25) * w / 4), float(rng.uniform(0.1, 1.2) * w / 4))
        cv2.fillConvexPoly(texture, cv2.boxPoints(((float(x), float(y)), size, a)).astype(np.int32), float(rng.uniform(0.3, 1)))
    texture = cv2.GaussianBlur(texture, (0, 0), rng.uniform(1, 14))
    return cv2.resize(texture, (w, h)).clip(0, 1)


def scene(rng, bank):
    long = int(rng.integers(560, 1025)) // 32 * 32
    short = int(long * rng.choice([1, 3 / 4, 3 / 4, 2 / 3, 9 / 16])) // 32 * 32
    w, h = (long, short) if rng.random() < 0.55 else (short, long)
    flat = rng.random() < 0.1  # (a screenshot)
    cards = Layout(rng, bank).make()
    if rng.random() < 0.03:
        cards = cards[:1]
    camera = camera_for(rng, cards, w, h, flat)
    points = np.array([p for c in cards for p in rect(c)])
    box = (*points.min(0), *points.max(0))
    image = background(rng, bank, w, h).astype(np.float32).copy()
    if not flat:
        if rng.random() < 0.5:  # the edge of a mat
            other = background(rng, bank, w, h)
            m = rng.uniform(-0.3, 1.5, 4)
            mat = project(camera, [(box[0] - m[0], box[1] - m[1]), (box[2] + m[2], box[1] - m[1]), (box[2] + m[2], box[3] + m[3]), (box[0] - m[0], box[3] + m[3])])
            mask = np.zeros((h, w), np.uint8)
            cv2.fillConvexPoly(mask, mat.clip(-9999, 9999).astype(np.int32), 255)
            image[mask > 0] = other[mask > 0]
        if rng.random() < 0.35:
            zones(rng, image, camera, (box[0] - 1, box[1] - 1, box[2], box[3]))
        for _ in range(rng.integers(0, 5)):
            shape(rng, image, rng.uniform(0.02, 0.2) * w)
        for _ in range(rng.choice([0, 1, 2, 4], p=[0.55, 0.2, 0.15, 0.1])):
            size = rng.uniform(0.6, 1.2) if rng.random() < 0.6 else rng.uniform(1, 5)
            tall = size * rng.choice([H, 1 / H, rng.uniform(0.5, 1.5)], p=[0.6, 0.15, 0.25])
            x, y = rng.uniform(box[0] - 1, box[2] + 1), rng.uniform(box[1] - 1, box[3] + 1)
            t = math.radians(rng.normal(0, 4) if rng.random() < 0.7 else rng.uniform(0, 360))
            c, s = math.cos(t), math.sin(t)
            sides = ((-size, -tall), (size, -tall), (size, tall), (-size, tall))
            quad = project(camera, [(x + (u * c - v * s) / 2, y + (u * s + v * c) / 2) for u, v in sides])
            if np.abs(quad).max() < 9999:
                paper(rng, bank, image, quad)
    image = np.clip(image, 0, 255)
    ids = np.zeros((h, w), np.uint8)

    sleeves = [Sleeve(rng) for _ in range(rng.integers(1, 4))] if not flat and rng.random() < 0.75 else [None]
    if rng.random() < 0.15:
        sleeves.append(None)
    foils = rng.choice([0, 0.15, 0.5, 1.0], p=[0.25, 0.35, 0.25, 0.15])
    strong = rng.uniform(0.1, 0.85)
    glare = glares(rng, w, h) if not flat and rng.random() < 0.6 else None
    shine = rng.uniform(0.15, 1.0)
    shadow = 0 if flat else rng.uniform(0, 0.75)
    fall = rng.normal(0, 0.03, 2)
    soft = bank.shadows[rng.integers(3)]
    corners = np.float32([(18, 20), (82, 20), (82, 110), (18, 110)])
    quads, which = [], []
    known = {}
    for card in cards:
        quad = project(camera, rect(card))
        x, y = quad.T
        if x.max() < 1 or y.max() < 1 or x.min() > w - 1 or y.min() > h - 1:
            continue
        width = math.sqrt(area(quad) / H)
        if width < 9:
            continue
        if shadow:
            at = np.float32(quad) + np.float32(fall * width)
            left, top = np.maximum(np.floor(at.min(0) - 0.3 * width), 0).astype(int)
            right, bottom = np.minimum(np.ceil(at.max(0) + 0.3 * width), (w, h)).astype(int)
            if right > left and bottom > top:
                to = cv2.getPerspectiveTransform(corners, at - np.float32([left, top]))
                dark = cv2.warpPerspective(soft, to, (int(right - left), int(bottom - top)))
                image[top:bottom, left:right] *= 1 - shadow * dark[..., None]
        if card[0] not in known:
            sleeve = sleeves[rng.integers(len(sleeves))]
            power = strong * rng.uniform(0.4, 1.2) if rng.random() < foils else 0
            known[card[0]] = patch(rng, bank, card[0], width, sleeve, min(power, 0.95))
        light = None
        if glare is not None and rng.random() < 0.8:
            move = rng.integers(-40, 41, 2)
            light = (glare, (int(move[0]), int(move[1])), shine * rng.uniform(0.3, 1))
        dim = 1 if flat else rng.uniform(0.9, 1.08)
        quads.append(quad)
        if paste(image, ids, *known[card[0]], quad, len(quads), dim, light) is None:
            quads.pop()
        else:
            which.append(card[0])
    if not flat:
        for _ in range(rng.choice([0, 0, 0, 1, 2, 4])):  # things over the cards
            ids[shape(rng, image, rng.uniform(0.02, 0.18) * w)] = 0
        if rng.random() < 0.12:
            size = math.sqrt(area(quads[-1])) if quads else w * 0.2
            for _ in range(rng.integers(1, 4)):
                ids[finger(rng, image, size)] = 0
        for _ in range(rng.choice([0, 0, 1, 3])):  # empty clear sleeves, and labels
            shape(rng, image, rng.uniform(0.03, 0.15) * w, rng.uniform(0.05, 0.3))
    elif rng.random() < 0.7:  # the number of copies
        for quad in quads:
            x, y = quad[3] * 0.5 + quad[2] * 0.5
            text = f"x{rng.integers(1, 5)}"
            cv2.putText(image, text, (int(x) - 12, int(y) - 2), cv2.FONT_HERSHEY_SIMPLEX, 0.8, (0, 0, 0), 5, cv2.LINE_AA)
            cv2.putText(image, text, (int(x) - 12, int(y) - 2), cv2.FONT_HERSHEY_SIMPLEX, 0.8, (255, 255, 255), 2, cv2.LINE_AA)
    return photo(rng, image, flat), ids, np.float32(quads).reshape(-1, 4, 2), np.int32(which)


def photo(rng, image, flat):
    h, w = image.shape[:2]
    if not flat:
        image = image * (1 + (noise(rng, h, w, 2) - 0.5) * rng.uniform(0, 0.9))
        image = image * np.float32(rng.normal(1, 0.08, 3))
        low = rng.uniform(0, 40)
        image = low + image * (255 - low) / 255 * rng.uniform(0.55, 1.15)
        image = 255 * (np.clip(image, 0, 255) / 255) ** rng.uniform(0.7, 1.4)
        kind = rng.random()
        if kind < 0.45:
            image = cv2.GaussianBlur(image, (0, 0), rng.uniform(0.3, 1.6))
        elif kind < 0.55:  # moved
            n = int(rng.integers(3, 8))
            line = np.zeros((n, n), np.float32)
            t = rng.uniform(0, math.pi)
            c = (n - 1) / 2
            cv2.line(line, (round(c - c * math.cos(t)), round(c - c * math.sin(t))), (round(c + c * math.cos(t)), round(c + c * math.sin(t))), 1)
            image = cv2.filter2D(image, -1, line / line.sum())
        elif kind < 0.7:  # sharpened
            image = image + (image - cv2.GaussianBlur(image, (0, 0), 1.2)) * rng.uniform(0.3, 1.2)
        image = image + rng.normal(0, rng.uniform(0, 7), (h, w, rng.choice([1, 3])))
    return np.clip(image, 0, 255).astype(np.uint8)


def pack(image, ids, quads, which, quality):
    ok, jpeg = cv2.imencode(".jpg", image[..., ::-1], [cv2.IMWRITE_JPEG_QUALITY, quality])
    at = ids[STRIDE // 2 :: STRIDE, STRIDE // 2 :: STRIDE]
    ok, png = cv2.imencode(".png", at)
    return jpeg.tobytes(), png.tobytes(), quads, which


BANK = None


def shard(job):
    global BANK
    folder, out, seed = job
    path = os.path.join(out, f"{seed:06}.pkl")
    if os.path.exists(path):
        return 0
    BANK = BANK or Bank(folder)
    rng = np.random.default_rng(seed)
    scenes = []
    while len(scenes) < SHARD:
        scenes.append(pack(*scene(rng, BANK), int(rng.integers(45, 96))))
    with open(path + ".tmp", "wb") as file:
        pickle.dump(scenes, file)
    os.replace(path + ".tmp", path)
    return len(scenes)


if __name__ == "__main__":
    folder, out, shards, seed = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    workers = int(sys.argv[5]) if len(sys.argv) > 5 else 10
    os.makedirs(out, exist_ok=True)
    jobs = [(folder, out, seed + i) for i in range(shards)]
    with ProcessPoolExecutor(workers) as pool:
        print(sum(pool.map(shard, jobs)), "scenes")
