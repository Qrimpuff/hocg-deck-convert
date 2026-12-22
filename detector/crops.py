"""Makes pictures of single cards as the finder cuts them out of a photo, on the graphics card: about
in place, often partly under others, in sleeves, with foils, glares and bad light.

Nothing in them comes from a real photo.
"""
import math, os
import numpy as np
import torch
import torch.nn.functional as F
from reader import HEIGHT, MARGIN, WIDTH
from scenes import foil

H = 88 / 63
DEVICE = "cuda"
# how many of the pictures are hard to read: a foil that shines more than its ink, a glare over all of
# it, things on it
HARD = 0.35


def rand(n, low=0.0, high=1.0, shape=()):
    return torch.rand(n, *shape, device=DEVICE) * (high - low) + low


def chance(n, p):
    return torch.rand(n, device=DEVICE) < p


def pick(x, on, other):
    """One or the other, for each of a batch."""
    return torch.where(on.view(-1, *[1] * (x.dim() - 1)), x, other)


def homography(source, to):
    """From four points to four others, for each of a batch."""
    x, y = source.unbind(-1)
    u, v = to.unbind(-1)
    o, z = torch.ones_like(x), torch.zeros_like(x)
    rows = torch.cat([torch.stack([x, y, o, z, z, z, -u * x, -u * y], -1), torch.stack([z, z, z, x, y, o, -v * x, -v * y], -1)], 1)
    h = torch.linalg.solve(rows, torch.cat([u, v], 1)[..., None])[..., 0]
    return torch.cat([h, torch.ones_like(h[:, :1])], 1).view(-1, 3, 3)


def noise(n, cells, channels, h=None, w=None):
    """Smooth, from 0 to 1."""
    h, w = h or HEIGHT, w or WIDTH
    small = torch.rand(n, channels, max(2, round(cells * 1.4)), cells, device=DEVICE)
    return F.interpolate(small, (h, w), mode="bicubic", align_corners=False).clamp(0, 1)


def blur(x, sigma):
    """By a different size for each of a batch (in pixels)."""
    r = 6
    at = torch.arange(-r, r + 1, device=DEVICE).float()
    k = torch.exp(-(at**2) / (2 * sigma.clamp(min=0.05)[:, None] ** 2))
    k = k / k.sum(1, keepdim=True)
    b, c, h, w = x.shape
    k = k.repeat_interleave(c, 0)
    x = F.conv2d(F.pad(x, (r, r, 0, 0), "replicate").view(1, b * c, h, w + 2 * r), k[:, None, None], groups=b * c)
    x = F.conv2d(F.pad(x.view(b, c, h, w), (0, 0, r, r), "replicate").view(1, b * c, h + 2 * r, w), k[:, None, :, None], groups=b * c)
    return x.view(b, c, h, w)


def jpeg_basis():
    k = torch.arange(8.0)
    a = torch.cos((2 * k[None] + 1) * k[:, None] * math.pi / 16) * 0.5
    a[0] /= math.sqrt(2)
    return a.to(DEVICE)


# (how much each frequency of a block is rounded, for a middle quality)
ROUNDED = torch.tensor(
    [[16, 11, 10, 16, 24, 40, 51, 61], [12, 12, 14, 19, 26, 58, 60, 55], [14, 13, 16, 24, 40, 57, 69, 56], [14, 17, 22, 29, 51, 87, 80, 62],
     [18, 22, 37, 56, 68, 109, 103, 77], [24, 35, 55, 64, 81, 104, 113, 92], [49, 64, 78, 87, 103, 121, 120, 101], [72, 92, 95, 98, 112, 100, 103, 99]]
).float()


def printed(images):
    """What is not of metal on the cheers without an artwork: the border, the ball, the hand, and the
    lights at the bottom and on the sides."""
    x = images.permute(0, 3, 1, 2).float() / 255
    n, _, h, w = x.shape
    v, u = torch.meshgrid((torch.arange(h, device=x.device) + 0.5) / w, (torch.arange(w, device=x.device) + 0.5) / w, indexing="ij")
    border = (torch.minimum(torch.minimum(u, 1 - u), torch.minimum(v, H - v)) < 0.035)[None]
    ball = (torch.hypot(u - 0.47, v - 0.475) < 0.235)[None]
    tag = ((u < 0.22) & (v < 0.12))[None] | ((v > H - 0.13) & (torch.hypot(u - 0.5, v - 1.3) < 0.09))[None]
    light = x.mean(1)
    colorless = (x.amax(1) - x.amin(1)) < 0.45 * light + 0.05
    bright = (light > 0.62) & colorless
    lights = bright & (((u < 0.33) & (v > 0.78)) | ((u > 0.6) & (v < 0.13)) | (u < 0.09) | (u > 0.92) | (v > 1.18))[None]
    hand = x[:, :, int(1.03 * w), int(0.8 * w)][..., None, None]
    hand = ((x - hand).abs().amax(1) < 0.09) & ((u > 0.48) & (v > 0.72))[None]
    # (it is about the same for all of them: the text is not always there)
    out = (border | ball | tag | lights | hand).float().mean(0, keepdim=True)[:, None]
    out = (out > 0.4).float().expand(n, -1, -1, -1)
    # (without the small holes)
    out = -F.max_pool2d(-F.max_pool2d(out, 3, 1, 1), 3, 1, 1)
    return F.avg_pool2d(out, 3, 1, 1)


def backs():
    """The backs of the cards, from the assets of the app (`python cards.py` keeps none of them)."""
    from pathlib import Path
    from PIL import Image

    assets = Path(os.environ.get("ASSETS", Path(__file__).parent.parent / "public/assets"))
    images = [Image.open(assets / name).convert("RGB").resize((128, 179), Image.LANCZOS) for name in ("card-back.webp", "cheer-back.webp")]
    return torch.from_numpy(np.stack([np.asarray(i) for i in images])).to(DEVICE)


def people(folder):
    path = os.environ.get("PEOPLE", os.path.join(folder, "people.bin"))
    return torch.from_numpy(np.fromfile(path, np.uint8).reshape(-1, 179, 128)).to(DEVICE)


class Crops:
    def __init__(self, images, foils=192, margin=MARGIN, off=1, cheers=None, backs=None, people=None, hard=HARD):
        """`images`: the cards, in 128 x 179 pixels. `margin`: what is seen around them. `off`: how much
        further than usual they are from where they were found. `cheers`: which ones are the cheers
        without an artwork. `backs`: the backs of the cards, in the same size.
        `people`: what is in front on each artwork (see `people.py`)."""
        self.images = images
        self.backs = backs
        self.people = people
        self.hard = hard
        self.cheers = torch.zeros(len(images), dtype=torch.long, device=images.device)
        self.printed = torch.zeros_like(images[:1, None, :, :, 0], dtype=torch.float)
        if cheers is not None:
            self.cheers[cheers] = torch.arange(1, len(cheers) + 1, device=images.device)
            self.printed = torch.cat([self.printed, printed(images[cheers])])
        self.margin = margin
        self.off = off
        rng = np.random.default_rng(7)
        made = [foil(rng) for _ in range(foils)]
        self.foils = torch.from_numpy(np.stack(made)).permute(0, 3, 1, 2).to(DEVICE)
        self.basis = jpeg_basis()
        self.rounded = ROUNDED.to(DEVICE)
        # the places of the picture, in card widths from the top left of the card
        x = (torch.arange(WIDTH, device=DEVICE) + 0.5) / WIDTH * (1 + 2 * margin) - margin
        y = (torch.arange(HEIGHT, device=DEVICE) + 0.5) / HEIGHT * (H + 2 * margin) - margin
        y, x = torch.meshgrid(y, x, indexing="ij")
        self.places = torch.stack([x, y, torch.ones_like(x)], 0).view(3, -1)

    def card(self, which):
        return self.images[which].permute(0, 3, 1, 2).float() / 255

    def sample(self, image, at):
        """The picture of a card at some places on it (in card widths)."""
        grid = torch.stack([at[:, 0] * 2 - 1, at[:, 1] / H * 2 - 1], -1).view(len(at), HEIGHT, WIDTH, 2)
        return F.grid_sample(image, grid, mode="bilinear", padding_mode="border", align_corners=False)

    @staticmethod
    def inside(at, margin, round_=0.04):
        """If places are on a card with something around it (in card widths)."""
        side, top = margin[:, 0, None], margin[:, 1, None]
        x = (at[:, 0] - 0.5).abs() - (0.5 + side - round_)
        y = (at[:, 1] - H / 2).abs() - (H / 2 + top - round_)
        out = torch.hypot(x.clamp(min=0), y.clamp(min=0)) + torch.maximum(x, y).clamp(max=0)
        return ((round_ - out) * WIDTH + 0.5).clamp(0, 1).view(-1, 1, HEIGHT, WIDTH)

    def clean(self, which):
        """The pictures of the cards themselves."""
        at = self.places[None, :2].expand(len(which), -1, -1)
        image = self.sample(self.card(which), at)
        return torch.cat([image * 2 - 1, torch.ones_like(image[:, :1])], 1)

    def shone(self, image, which_power):
        """With a foil over it."""
        n = len(image)
        colors = self.foils[torch.randint(len(self.foils), (n,), device=DEVICE)].float() / 255
        colors = pick(colors.flip(2), chance(n, 0.5), colors)
        colors = pick(colors.flip(3), chance(n, 0.5), colors)
        colors = F.interpolate(colors, image.shape[2:], mode="bilinear", align_corners=False)
        return 1 - (1 - image) * (1 - colors * which_power.view(-1, 1, 1, 1))

    def metals(self, which, hard=None):
        """How the metal of some cards shows."""
        n = len(which)
        hard = torch.zeros(n, dtype=torch.bool, device=DEVICE) if hard is None else hard
        there = chance(n, 0.35) | (hard & chance(n, 0.6))
        kind = torch.randint(7, (n,), device=DEVICE)
        # (all of it shines, more where there is less ink)
        kind = torch.where(hard & chance(n, 0.4), 7, kind)
        # (what is behind the character)
        if self.people is not None:
            kind = torch.where(chance(n, 0.5), 8, kind)
        cheers = (self.cheers[which] > 0) & chance(n, 0.4)
        there, kind = there | cheers, torch.where(cheers, 4, kind)
        return there, kind, rand(n, 0.45, 0.9), rand(n, 6, 30), torch.where(hard, rand(n, 0.7, 1.0), rand(n, 0.4, 1.0))

    def metal(self, which, metals):
        """Without white under some of the ink, a card is of metal there: it is as dark or as bright as
        what is around it."""
        there, kind, from_, steep, power = (m.view(-1, 1, 1, 1) for m in metals)
        image = self.card(which)
        n, _, h, w = image.shape
        light = image.mean(1, keepdim=True)
        bright = torch.sigmoid((light - from_) * steep)
        dark = torch.sigmoid((0.75 - from_ - light) * steep)
        cloud = torch.sigmoid((noise(n, 3, 1, h, w) - 0.5) * steep)
        # (or only some of the colors: the ones like at a place of it, bright or not, or all the others)
        color = image / (light + 0.15)
        at = torch.randint(h * w, (n, 1, 1), device=DEVICE)
        its = color.flatten(2).gather(2, at.expand(-1, 3, -1))[..., None]
        alike = torch.sigmoid((from_ * 0.5 - (color - its).norm(dim=1, keepdim=True)) * steep)
        its_light = light.flatten(2).gather(2, at)[..., None]
        flat = alike * torch.sigmoid((0.18 - (light - its_light).abs()) * steep * 2)
        by_color = torch.where(kind == 4, alike, 1 - flat)
        by_light = torch.where(kind == 0, bright, torch.where(kind == 1, dark, torch.where(kind == 2, cloud, 1.0)))
        is_cheer = (self.cheers[which] > 0).view(-1, 1, 1, 1)
        by_color = torch.where(is_cheer, 1 - self.printed[self.cheers[which]], by_color)
        on = torch.where(kind == 7, 1.0, torch.where(kind >= 4, by_color, by_light))
        around = torch.exp(rand(n, -1.8, 0.4, (1, 1, 1))) * (1 + (noise(n, 4, 1, h, w) - 0.5) * rand(n, 0, 1.6, (1, 1, 1)))
        around = around * (1 + torch.randn(n, 3, 1, 1, device=DEVICE) * 0.12)
        # (the lines of a dark ink can shine instead)
        ink = torch.where(kind == 1, 1.0, light + (image - light) * rand(n, 0.3, 1.0, (1, 1, 1)))
        # (it is not brighter where there is less ink)
        even = (image + 0.03) / (image.amax(1, keepdim=True) + 0.03)
        ink = torch.where(kind >= 4, ink + (even - ink) * rand(n, 0, 1, (1, 1, 1)), ink)
        # (the light of the metal is the reverse of the one of the ink, with what is left of its colors)
        reverse = rand(n, 0.2, 0.9, (1, 1, 1))
        turned = (image - light) * rand(n, 0.2, 1.0, (1, 1, 1)) + light * (1 - reverse) + (1 - light) * reverse
        ink = torch.where(kind == 7, turned, ink)
        if self.people is not None:
            # what is behind is a mirror: of any color, from very dark to very bright, with streaks
            front = self.people[which][:, None].float() / 255
            front = front * torch.where(chance(n, 0.7), 1.0, rand(n, 0.3, 1.0)).view(-1, 1, 1, 1)
            on = torch.where(kind == 8, 1 - front, on)
            tint = rand(n, 0, 1, (3, 1, 1))
            tint = 1 - (1 - tint / tint.amax(1, keepdim=True)) * rand(n, 0, 0.9, (1, 1, 1)) ** 1.5
            y, x = torch.meshgrid(torch.arange(h, device=DEVICE) / w, torch.arange(w, device=DEVICE) / w, indexing="ij")
            turn = rand(n, 0, math.pi, (1, 1, 1))
            along = x * torch.cos(turn) + y * torch.sin(turn) + (noise(n, 3, 1, h, w) - 0.5) * rand(n, 0, 0.3, (1, 1, 1))
            waves = sum(torch.sin(along * rand(n, 4, 40, (1, 1, 1)) + rand(n, 0, 6.3, (1, 1, 1))) for _ in range(3)) / 3
            streaks = torch.sigmoid((waves - rand(n, 0.0, 0.6, (1, 1, 1))) * rand(n, 4, 30, (1, 1, 1))) * rand(n, 0, 1.5, (1, 1, 1)) * (chance(n, 0.45).view(-1, 1, 1, 1))
            grain = 1 + torch.randn(n, 1, h, w, device=DEVICE) * rand(n, 0, 0.2, (1, 1, 1)) * chance(n, 0.4).view(-1, 1, 1, 1)
            light_of = torch.exp(rand(n, -2.0, 0.3, (1, 1, 1))) * (1 + (noise(n, 3, 1, h, w) - 0.5) * rand(n, 0, 1.8, (1, 1, 1)))
            around = torch.where(kind == 8, (light_of + streaks) * tint * grain, around)
        on = on * power * there
        return image * (1 - on) + (ink * around).clamp(0, 1) * on

    def sleeved(self, below, image, at, sleeve):
        """A card in its sleeve over what is there, and where it is."""
        margin, color, alpha, veil = sleeve
        around = self.inside(at, margin) * alpha.view(-1, 1, 1, 1)
        below = below * (1 - around) + color[..., None, None] * around
        on = self.inside(at, torch.zeros_like(margin))
        veil = veil.view(-1, 1, 1, 1)
        seen = self.sample(image, at) * (1 - veil) + veil
        return below * (1 - on) + seen * on, on, torch.maximum(on, around)

    def sleeve(self, n):
        none = chance(n, 0.3)
        thick = chance(n, 0.07)
        side = torch.where(thick, rand(n, 0.05, 0.14), rand(n, 0.01, 0.05))
        margin = torch.stack([side, side * rand(n, 1, 2)], 1)
        colored = chance(n, 0.55)
        color = rand(n, 0, 1, (3,))
        gray = color.mean(1, keepdim=True)
        color = gray + (color - gray) * rand(n, 0, 1, (1,))
        color = torch.where(colored[:, None], color, torch.full_like(color, 0.95))
        alpha = torch.where(colored, torch.ones(n, device=DEVICE), rand(n, 0.05, 0.5))
        veil = rand(n, 0, 0.15) * ~none
        return margin * ~none[:, None], color, alpha * ~none, veil

    def fakes(self, n):
        """What can be taken for a card: the cards of other games, the backs of the cards, parts of an
        artwork, and pictures where a card is too large, too small, or between two others."""
        h, w = self.images.shape[1:3]
        y, x = torch.meshgrid((torch.arange(h, device=DEVICE) + 0.5) / w, (torch.arange(w, device=DEVICE) + 0.5) / w, indexing="ij")
        at = torch.stack([x, y]).view(1, 2, -1)
        others = lambda: self.card(torch.randint(len(self.images), (n,), device=DEVICE))
        some = lambda image, at: F.grid_sample(
            image, torch.stack([at[:, 0] * 2 - 1, at[:, 1] / H * 2 - 1], -1).view(n, h, w, 2), mode="bilinear", padding_mode="reflection", align_corners=False
        )
        by = lambda low, high, c=1: rand(n, low, high, (c, 1, 1))
        # an artwork of another one, not the same way around, of other colors
        art = others()
        art = pick(art, chance(n, 0.6), art[:, torch.randperm(3)]).flip(3)
        scale = torch.where(chance(n, 0.5), rand(n, 0.35, 0.75), rand(n, 1.3, 2.5))
        turn = torch.where(chance(n, 0.6), torch.randn(n, device=DEVICE) * 0.05, rand(n, 0, 2 * math.pi))
        c, s = torch.cos(turn) * scale, torch.sin(turn) * scale
        middle = torch.tensor([0.5, H * 0.45], device=DEVICE)[None, :, None]
        far = torch.stack([torch.stack([c, -s], 1), torch.stack([s, c], 1)], 1) @ (at - middle)
        part = some(art, far + middle + torch.randn(n, 2, 1, device=DEVICE) * 0.12)
        # a card of another game: a border, a name, an artwork, and a text
        plain = lambda: by(0, 1, 1) + (by(0, 1, 3) - 0.5) * by(0, 1)
        ink = lambda often, much: (blur(torch.rand(n, 1, h, w, device=DEVICE), rand(n, 0.5, 1)) > 0.5).float() * ((y * often) % 1 < much)
        side, top, end = by(0.02, 0.09), by(0.08, 0.24), by(0.6, 1.05)
        frame = (plain() * (0.8 + 0.4 * noise(n, 9, 1, h, w))).clamp(0, 1)
        fitted = some(art, torch.cat([(at[:, :1] - 0.5) * rand(n, 0.7, 1.05, (1, 1)) + 0.5, (at[:, 1:] - top.view(n, 1, 1)) * rand(n, 0.8, 1.1, (1, 1)) + rand(n, 0.1, 0.25, (1, 1))], 1))
        within = ((x > side) & (x < 1 - side)).float()
        lines = ink(by(14, 24), 0.55) * within
        paper, black = plain().clamp(0, 1), plain().clamp(0, 1)
        text = paper * (1 - lines) + black * lines
        game = pick(frame, chance(n, 0.8), part)
        name = within * (y > side) * (y < top - 0.02)
        title = ink(by(5, 9), 0.6) * (x < by(0.4, 0.9))
        game = game * (1 - name) + (paper * (1 - title) + black * title) * name
        shown = within * (y > top) * (y < end)
        game = game * (1 - shown) + fitted * shown
        written = within * (y > end + 0.03) * (y < H - side) * by(0.6, 1.0)
        game = game * (1 - written) + text * written
        # between two others
        way = torch.randint(4, (n,), device=DEVICE)
        aside = torch.tensor([(1.03, 0), (-1.03, 0), (0, H + 0.03), (0, -H - 0.03)], device=DEVICE).float()[way]
        moved = rand(n, 0.35, 0.65).view(-1, 1, 1)
        over = lambda at: ((at[:, 0] > 0) & (at[:, 0] < 1) & (at[:, 1] > 0) & (at[:, 1] < H)).view(n, 1, h, w).float()
        one, other = at + aside[..., None] * moved, at - aside[..., None] * (1 - moved)
        both = plain().clamp(0, 1).expand(-1, -1, h, w)
        for its in (one, other):
            on = over(its)
            both = both * (1 - on) + some(others(), its) * on
        kind = rand(n)
        out = torch.where((kind < 0.35).view(-1, 1, 1, 1), game, part)
        out = pick(both, kind > 0.8, out)
        if self.backs is not None:
            back = self.backs[torch.randint(len(self.backs), (n,), device=DEVICE)].permute(0, 3, 1, 2).float() / 255
            out = pick(back, (kind > 0.7) & (kind <= 0.8), out)
        return out.clamp(0, 1)

    def make(self, which, fakes=0):
        """Pictures of these cards, with what is seen of them, and how much of it (from 0 to 1). The
        first ones (`fakes`) are of something else."""
        n = len(which)
        hard = chance(n, self.hard)
        total = len(self.images)
        others = lambda: torch.randint(total, (n,), device=DEVICE)
        unit = torch.tensor([(0, 0), (1, 0), (1, H), (0, H)], device=DEVICE).float()[None].expand(n, -1, -1)
        # where the card is, not where it was found
        off = torch.where(chance(n, 0.6), rand(n, 0.004, 0.025), rand(n, 0.02, 0.11))
        moved = torch.randn(n, 1, 2, device=DEVICE) * 0.7 + torch.randn(n, 4, 2, device=DEVICE) * 0.7
        # (and not of the same size: it is told from a side of it)
        larger = torch.randn(n, 1, 2, device=DEVICE) * torch.where(chance(n, 0.6), 0.03, 0.08).view(-1, 1, 1) * chance(n, 0.4).view(-1, 1, 1)
        corners = unit + (moved * off.view(-1, 1, 1) + (unit - unit[:, torch.randint(4, (1,))]) * larger) * self.off
        # there can be copies of it under it: on this side, this far from each other
        under = chance(n, 0.4)
        side = torch.randint(4, (n,), device=DEVICE)
        out = torch.tensor([(-1, 0), (0, -1), (1, 0), (0, 1)], device=DEVICE).float()[side]
        step = 0.03 + rand(n) ** 1.5 * 0.4
        # (the first one is taken for a part of the card)
        taken = under & (step < 0.2) & chance(n, 0.35 if self.off > 1 else 0.1)
        on_side = ((unit - unit.mean(1, keepdim=True)) * out[:, None]).sum(2, keepdim=True) > 0
        corners = corners - out[:, None] * (step * taken).view(-1, 1, 1) * on_side
        to_card = homography(corners, unit) @ self.places
        at = to_card[:, :2] / to_card[:, 2:]

        # what is around it: the table, or a part of an artwork, larger or smaller
        scale, turn = torch.exp(rand(n, -1.5, 1)), rand(n, 0, 2 * math.pi)
        c, s = torch.cos(turn) * scale, torch.sin(turn) * scale
        far = torch.stack([torch.stack([c, -s], 1), torch.stack([s, c], 1)], 1) @ self.places[:2] + rand(n, 0, 1, (2, 1))
        table = self.sample(self.card(others()), (far % 2 - 1).abs())
        plain = rand(n, 0, 1, (3, 1, 1)) * (0.8 + 0.4 * noise(n, 12, 1))
        image = pick(plain, chance(n, 0.5), table)

        metals = self.metals(which, hard)
        card = self.metal(which, metals)
        foiled = rand(n) ** 1.5 * 0.9 * chance(n, 0.5)
        foiled = torch.where(hard & chance(n, 0.6), rand(n, 0.3, 0.9), foiled)
        own_sleeve = self.sleeve(n)
        if fakes:
            card = torch.cat([self.fakes(fakes), card[fakes:]])
        # (a dark foil: only its lights are seen well)
        darker = torch.where(hard & chance(n, 0.3), rand(n, 0.35, 0.8), 1.0)
        card = self.shone(card * darker.view(-1, 1, 1, 1), foiled)
        copies = torch.randint(1, 4, (n,), device=DEVICE)
        strip = 0
        for i in (3, 2, 1):
            there = under & (copies >= i)
            at_copy = at - out[..., None] * (step * i * torch.exp(torch.randn(n, device=DEVICE) * 0.06)).view(-1, 1, 1)
            at_copy = at_copy + torch.randn(n, 2, 1, device=DEVICE) * 0.008
            over, on, _ = self.sleeved(image, card, at_copy, own_sleeve)
            image = pick(over, there, image)
            strip = on
        image, on, _ = self.sleeved(image, card, at, own_sleeve)
        seen = pick(torch.maximum(on, strip), taken, on)
        # the cards over it
        fanned = chance(n, 0.6)
        for i in range(3):
            there = [fanned, chance(n, 0.3), chance(n, 0.15)][i]
            along = rand(n, 0.05, 1.0) ** [1.3, 1.0, 1.0][i]
            sign = torch.where(chance(n, 0.5), 1.0, -1.0)
            across = torch.randn(n, device=DEVICE) * torch.where(chance(n, 0.7), 0.02, 0.4)
            sideways = chance(n, 0.5)
            shift = torch.stack([torch.where(sideways, along * sign, across), torch.where(sideways, across, along * sign * H)], 1)
            if i == 2:  # (in a pile)
                shift = rand(n, -1.1, 1.1, (2,)) * torch.tensor([1, H], device=DEVICE)
            turn = torch.randn(n, device=DEVICE) * torch.where(chance(n, 0.8), 0.02, 0.15)
            if i == 2:
                turn = torch.where(chance(n, 0.5), turn, rand(n, -math.pi, math.pi))
            size = torch.exp(torch.randn(n, device=DEVICE) * 0.02)
            c, s = torch.cos(turn) / size, torch.sin(turn) / size
            middle = torch.tensor([0.5, H / 2], device=DEVICE)[None, :, None]
            turned = torch.stack([torch.stack([c, s], 1), torch.stack([-s, c], 1)], 1)
            over = turned @ (at - middle - shift[..., None]) + middle
            copy = chance(n, [0.6, 0.15, 0.05][i])
            above = torch.where(copy, which, others())
            metals_above = [torch.where(copy, a, b) for a, b in zip(metals, self.metals(above))]
            card_above = self.metal(above, metals_above)
            power = torch.where(copy, foiled, rand(n) ** 1.5 * 0.9 * chance(n, 0.5))
            same = chance(n, 0.8)
            sleeve = [torch.where(same.view(-1, *[1] * (a.dim() - 1)), a, b) for a, b in zip(own_sleeve, self.sleeve(n))]
            # (a shadow of the card over it)
            dark = blur(self.inside(over, margin=sleeve[0]), rand(n, 1, 6)) * rand(n, 0, 0.7, (1, 1, 1))
            covered, on, around = self.sleeved(image * (1 - dark), self.shone(card_above, power), over, sleeve)
            image = pick(covered, there, image)
            seen = pick(seen * (1 - around * (around > 0.5)), there, seen)
        # things over it: fingers, dice, labels
        for i in range(2):
            there = chance(n, 0.12) | (hard & chance(n, 0.15))
            shape = self.shape(n)
            color = rand(n, 0, 1, (3, 1, 1))
            alpha = torch.where(chance(n, 0.7), 1.0, 0.4).view(-1, 1, 1, 1)
            # (with something drawn on it, for some)
            color = pick(color + (noise(n, 24, 1) - 0.5) * rand(n, 0, 1.5, (1, 1, 1)), chance(n, 0.5), color).clamp(0, 1)
            image = pick(image * (1 - shape * alpha) + color * shape * alpha, there, image)
            # (they are not always found out)
            seen = pick(seen * (1 - shape), there & chance(n, 0.7), seen)

        # the lights that the sleeves reflect
        for i in range(2):
            shine = blur(self.shape(n, 1.6), rand(n, 1, 6)) * rand(n, 0.1, 1.0, (1, 1, 1)) ** 1.3
            image = pick(image + (1 - image) * shine, chance(n, 0.25), image)
        shine = (noise(n, 3, 1) - rand(n, 0.3, 0.8, (1, 1, 1))).clamp(min=0) * rand(n, 1, 6, (1, 1, 1))
        image = pick(image + (1 - image) * shine.clamp(max=1) * rand(n, 0.3, 1, (1, 1, 1)), chance(n, 0.2) | (hard & chance(n, 0.3)), image)
        # a glare over all of it, brighter on a side
        glare = (rand(n, 0.2, 0.7, (1, 1, 1)) + (noise(n, 2, 1) - 0.5) * rand(n, 0, 0.7, (1, 1, 1))).clamp(0, 0.8)
        tint = 1 - rand(n, 0, 0.35, (3, 1, 1)) * rand(n, 0, 1, (1, 1, 1))
        image = pick(image * (1 - glare) + tint * glare, hard & chance(n, 0.4), image)
        image = self.photo(image)
        return torch.cat([image * 2 - 1, self.found(seen) * 2 - 1], 1), seen.mean((1, 2, 3)), corners

    def texture(self, n):
        """Not cards: carpets, cloth, wood, the sides of a pile of cards."""
        at = self.places[:2].view(1, 2, HEIGHT, WIDTH)
        warp = (torch.cat([noise(n, 4, 1), noise(n, 4, 1)], 1) - 0.5) * rand(n, 0, 0.3, (1, 1, 1))
        waves = []
        turn = rand(n, 0, math.pi)
        for i in range(2):
            c, s = torch.cos(turn + i * math.pi / 2), torch.sin(turn + i * math.pi / 2)
            along = ((at + warp) * torch.stack([c, s], 1)[..., None, None]).sum(1, keepdim=True)
            often = torch.exp(rand(n, math.log(3), math.log(40), (1, 1, 1)))
            waves.append(torch.sin(along * often * 2 * math.pi + rand(n, 0, 6.3, (1, 1, 1))) * 0.5 + 0.5)
        grain = blur(torch.rand(n, 1, HEIGHT, WIDTH, device=DEVICE), rand(n, 0.3, 4))
        grain = ((grain - 0.5) / grain.std((1, 2, 3), keepdim=True) * 0.25 + 0.5).clamp(0, 1)
        kind = torch.randint(4, (n,), device=DEVICE).view(-1, 1, 1, 1)
        cloudy = (noise(n, 5, 1) + noise(n, 11, 1) + noise(n, 23, 1)) / 3
        mix = torch.where(kind == 0, waves[0], torch.where(kind == 1, waves[0] * waves[1], torch.where(kind == 2, cloudy, grain)))
        mix = mix * (1 - 0.4 * grain * rand(n, 0, 1, (1, 1, 1)))
        one, other = rand(n, 0, 1, (3, 1, 1)), rand(n, 0, 1, (3, 1, 1))
        gray = lambda color: color.mean(1, keepdim=True) + (color - color.mean(1, keepdim=True)) * rand(n, 0, 1, (1, 1, 1))
        image = gray(one) * mix + gray(other) * (1 - mix)
        return self.photo(image) * 2 - 1

    def straightened(self, x, off, corners):
        """The pictures cut out again with the corners this far from where they were, and where the
        corners are then."""
        n = len(x)
        unit = torch.tensor([(0, 0), (1, 0), (1, H), (0, H)], device=DEVICE).float()[None].expand(n, -1, -1)
        moved = unit + off.clamp(-0.3, 0.3)
        at = homography(unit, moved) @ self.places
        at = at[:, :2] / at[:, 2:]
        grid = torch.stack([(at[:, 0] + self.margin) / (1 + 2 * self.margin), (at[:, 1] + self.margin) / (H + 2 * self.margin)], -1) * 2 - 1
        grid = grid.view(n, HEIGHT, WIDTH, 2)
        image = F.grid_sample(x[:, :3], grid, mode="bilinear", padding_mode="border", align_corners=False)
        seen = F.grid_sample(x[:, 3:], grid, mode="nearest", padding_mode="zeros", align_corners=False)
        corners = torch.cat([corners, torch.ones_like(corners[..., :1])], 2) @ homography(moved, unit).transpose(1, 2)
        return torch.cat([image, torch.where(seen > 0, 1.0, -1.0)], 1), corners[..., :2] / corners[..., 2:]

    def shape(self, n, size=1.0):
        """Something with straight sides or round, somewhere."""
        turn = rand(n, 0, math.pi)
        c, s = torch.cos(turn), torch.sin(turn)
        p = self.places[None, :2] - (rand(n, -0.1, 1.1, (2, 1)) * torch.tensor([1, H], device=DEVICE).view(1, 2, 1))
        x = (p[:, 0] * c[:, None] + p[:, 1] * s[:, None]).abs() / (rand(n, 0.03, 0.3, (1,)) * size)
        y = (p[:, 1] * c[:, None] - p[:, 0] * s[:, None]).abs() / (rand(n, 0.03, 0.6, (1,)) * size)
        far = torch.where(chance(n, 0.5)[:, None], torch.maximum(x, y), torch.hypot(x, y))
        return ((1 - far) * 8 + 0.5).clamp(0, 1).view(n, 1, HEIGHT, WIDTH)

    def photo(self, x):
        n = len(x)
        r = lambda low, high, c=1: rand(n, low, high, (c, 1, 1))
        # the light: not even, of a color, too dark or too bright
        x = x * (1 + (noise(n, 2, 1) - 0.5) * r(0, 1.0))
        x = x * (1 + torch.randn(n, 3, 1, 1, device=DEVICE) * r(0, 0.16))
        low = torch.where(chance(n, 0.25).view(-1, 1, 1, 1), r(0.1, 0.55), r(0, 0.2))
        x = low + x * (1 - low) * torch.where(chance(n, 0.25).view(-1, 1, 1, 1), r(0.15, 0.6), r(0.5, 1.2))
        x = x.clamp(0, 1) ** r(0.6, 1.6)
        gray = x.mean(1, keepdim=True)
        x = gray + (x - gray) * r(0.35, 1.35)
        # how sharp: from a small one to a large one
        small = torch.where(chance(n, 0.5), rand(n, 0.0, 0.5), rand(n, 0.3, 1.6))
        x = blur(x, small)
        sharp = x + (x - blur(x, torch.full((n,), 1.2, device=DEVICE))) * r(0.3, 1.5)
        x = pick(sharp, chance(n, 0.25), x)
        x = x + torch.randn(n, 3, HEIGHT, WIDTH, device=DEVICE) * r(0, 0.03)
        return self.jpeg(x.clamp(0, 1))

    def jpeg(self, x):
        """The squares and rounded colors of a compressed picture, for all of them at a scale."""
        scale = float(np.random.choice([1.0, 1.0, 0.8, 0.65, 0.5, 0.4]))
        n = len(x)
        h, w = (max(8, round(v * scale / 8)) * 8 for v in (HEIGHT, WIDTH))
        small = F.interpolate(x, (h, w), mode="bilinear", antialias=True) if scale < 1 else x
        weights = torch.tensor([[0.299, 0.587, 0.114], [-0.169, -0.331, 0.5], [0.5, -0.419, -0.081]], device=DEVICE)
        color = torch.einsum("ij,njhw->nihw", weights, small * 255 - 128)
        blocks = color.view(n, 3, h // 8, 8, w // 8, 8).permute(0, 1, 2, 4, 3, 5)
        waves = self.basis @ blocks @ self.basis.T
        worse = torch.exp(rand(n, -2.5, 0.9))[:, None] * torch.tensor([1.0, 1.6, 1.6], device=DEVICE)
        step = (self.rounded * worse[:, :, None, None, None, None]).clamp(min=1)
        waves = (waves / step).round() * step
        color = (self.basis.T @ waves @ self.basis).permute(0, 1, 2, 4, 3, 5).reshape(n, 3, h, w)
        back = torch.einsum("ij,njhw->nihw", torch.linalg.inv(weights), color)
        back = ((back + 128) / 255).clamp(0, 1)
        out = pick(back, chance(n, 0.75), small)
        return F.interpolate(out, (HEIGHT, WIDTH), mode="bilinear", align_corners=False) if scale < 1 else out

    def found(self, seen):
        """What is seen of the card, as the finder tells it: in squares of 4 pixels, not quite right."""
        n = len(seen)
        grid = F.avg_pool2d(seen, 4)
        grid = (grid > rand(n, 0.3, 0.7, (1, 1, 1))).float()
        larger = F.max_pool2d(grid, 3, 1, 1)
        smaller = 1 - F.max_pool2d(1 - grid, 3, 1, 1)
        grid = pick(larger, chance(n, 0.15), grid)
        grid = pick(smaller, chance(n, 0.3), grid)
        moved = torch.roll(grid, (int(np.random.randint(-1, 2)), int(np.random.randint(-1, 2))), (2, 3))
        grid = pick(moved, chance(n, 0.3), grid)
        holes = (noise(n, 6, 1, HEIGHT // 4, WIDTH // 4) > 0.25).float()
        grid = pick(grid * holes, chance(n, 0.12), grid)
        return F.interpolate(grid, scale_factor=4, mode="nearest")


if __name__ == "__main__":
    import sys, time, cv2
    from cards import Cards

    cards = Cards(sys.argv[1])
    crops = Crops(torch.from_numpy(np.array(cards.images[128])).to(DEVICE), backs=backs(), people=people(sys.argv[1]))
    torch.manual_seed(int(sys.argv[3]) if len(sys.argv) > 3 else 0)
    which = torch.randint(len(cards.paths), (96,), device=DEVICE)
    start = time.time()
    x, part, _ = crops.make(which, fakes=24)
    torch.cuda.synchronize()
    print(time.time() - start)
    start = time.time()
    for _ in range(4):
        crops.make(torch.randint(len(cards.paths), (512,), device=DEVICE))
    torch.cuda.synchronize()
    print((time.time() - start) / 4, "s for 512")
    x = ((x + 1) * 127.5).byte().cpu().numpy()
    clean = ((crops.clean(which)[:, :3] + 1) * 127.5).byte().cpu().numpy()
    tiles = [np.hstack([c.transpose(1, 2, 0), a[:3].transpose(1, 2, 0), np.repeat(a[3][..., None], 3, 2)[::2, ::2].repeat(1, 0)[:88].repeat(1, 1)[:, :64].repeat(2, 0)]) for c, a in zip(clean, x)]
    rows = [np.hstack(tiles[i : i + 8]) for i in range(0, 96, 8)]
    cv2.imwrite(sys.argv[2], np.vstack(rows)[..., ::-1])
