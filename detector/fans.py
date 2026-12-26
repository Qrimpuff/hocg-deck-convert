"""Makes pictures of what is next to a card, with the copies fanned out from under it, on the graphics
card (see `counter.py`).

Nothing in them comes from a real photo.
"""
import math
import numpy as np
import torch
import torch.nn.functional as F
import crops
from counter import COLUMNS, ENDS, INSIDE, OUTSIDE, OWN, ROWS, STEP
from crops import DEVICE, H, Crops, blur, chance, homography, noise, pick, rand

SCALE = COLUMNS / (INSIDE + OUTSIDE)
# (the part inside of the card is on its own: the window can be further away)
WIDE = COLUMNS + OWN
MOST = 14


class Fans(Crops):
    def __init__(self, images, foils=192):
        super().__init__(images, foils)

    def places_at(self, side, shift):
        """The places of the picture, in card widths from the top left of the card."""
        n = len(side)
        a = (torch.arange(COLUMNS, device=DEVICE) + 0.5) / SCALE - INSIDE
        own = (torch.arange(OWN, device=DEVICE) + 0.5) / SCALE - INSIDE
        out = torch.cat([a[None] + shift[:, None], own[None].expand(n, -1)], 1)[:, None].expand(-1, ROWS, -1)
        along = ((torch.arange(ROWS, device=DEVICE) + 0.5) / ROWS * (1 + 2 * ENDS) - ENDS)[None, :, None].expand(n, -1, WIDE)
        side = side.view(-1, 1, 1)
        x = torch.where(side == 0, -out, torch.where(side == 2, 1 + out, along))
        y = torch.where(side == 1, -out, torch.where(side == 3, H + out, along * H))
        return torch.stack([x, y, torch.ones_like(x)], 1).view(n, 3, -1)

    def sample(self, image, at):
        grid = torch.stack([at[:, 0] * 2 - 1, at[:, 1] / H * 2 - 1], -1).view(len(at), ROWS, WIDE, 2)
        # (the rows are further apart than the columns: a blur along them would need more points)
        return F.grid_sample(image, grid, mode="bilinear", padding_mode="border", align_corners=False)

    @staticmethod
    def inside(at, margin, round_=0.04):
        side, top = margin[:, 0, None], margin[:, 1, None]
        x = (at[:, 0] - 0.5).abs() - (0.5 + side - round_)
        y = (at[:, 1] - H / 2).abs() - (H / 2 + top - round_)
        out = torch.hypot(x.clamp(min=0), y.clamp(min=0)) + torch.maximum(x, y).clamp(max=0)
        return ((round_ - out) * SCALE + 0.5).clamp(0, 1).view(-1, 1, ROWS, WIDE)

    def turned(self, at, shift, turn):
        """The places on a card moved by this much (in card widths) and turned."""
        c, s = torch.cos(turn), torch.sin(turn)
        middle = torch.tensor([0.5, H / 2], device=DEVICE)[None, :, None]
        by = torch.stack([torch.stack([c, s], 1), torch.stack([-s, c], 1)], 1)
        return by @ (at - middle - shift[..., None]) + middle

    def layer(self, image, card, at, sleeve, line, dark, light):
        """One more card over the others, in its sleeve, with a shadow and its own light."""
        n = len(image)
        outer, clear, shines, is_double = self.outer
        shadow = blur(self.inside(at, sleeve[0]), dark[0]) * dark[1].view(-1, 1, 1, 1)
        image = image * (1 - shadow)
        # (a clear sleeve over the first one, larger, where the other can slide)
        slid = torch.cat([at[:, :1] + rand(n, -0.012, 0.012)[:, None, None], at[:, 1:] + rand(n, -0.012, 0.012)[:, None, None]], 1)
        margin = sleeve[0] + outer
        larger = self.inside(slid, margin)
        rim = (larger - self.inside(slid, margin - 0.008) * larger).clamp(0, 1)
        double = image + (0.95 - image) * (larger * clear + (1 - clear) * rim * shines).clamp(0, 1)
        image = pick(double, is_double, image)
        after, on, around = self.sleeved(image, card, at, sleeve)
        # (the edge of a sleeve shines)
        edge = (around - self.inside(at, sleeve[0] - 0.008) * around).clamp(0, 1)
        after = after + (1 - after) * edge * line.view(-1, 1, 1, 1)
        cover = torch.maximum(on, around * (around > 0.5))
        after = after * (1 + light.view(-1, 1, 1, 1) * torch.maximum(on, around))
        return after.clamp(0, 1), on, cover

    def make(self, which):
        """Pictures of a side of these cards, and where the copies are (the sum of a row: how many)."""
        n = len(which)
        total = len(self.images)
        others = lambda k=n: torch.randint(total, (k,), device=DEVICE)
        side = torch.randint(4, (n,), device=DEVICE)
        # the way out of the card, and along its side
        way = torch.tensor([(-1.0, 0.0), (0.0, -1.0), (1.0, 0.0), (0.0, 1.0)], device=DEVICE)[side]
        along = torch.tensor([(0.0, 1.0), (1.0, 0.0), (0.0, 1.0), (1.0, 0.0)], device=DEVICE)[side]
        length = torch.where(side % 2 == 0, 1.0, H)  # (of a card, along the way out)
        shift = torch.where(chance(n, 0.15), rand(n, 0.4, 2.5), torch.zeros(n, device=DEVICE))
        places = self.places_at(side, shift)
        # the card is not quite where it was found
        unit = torch.tensor([(0, 0), (1, 0), (1, H), (0, H)], device=DEVICE).float()[None].expand(n, -1, -1)
        off = torch.where(chance(n, 0.75), rand(n, 0.002, 0.012), rand(n, 0.01, 0.04))
        corners = unit + (torch.randn(n, 1, 2, device=DEVICE) * 0.7 + torch.randn(n, 4, 2, device=DEVICE) * 0.7) * off.view(-1, 1, 1)
        at = homography(corners, unit) @ places
        at = at[:, :2] / at[:, 2:]

        # the table
        scale, turn = torch.exp(rand(n, -1.5, 1)), rand(n, 0, 2 * math.pi)
        c, s = torch.cos(turn) * scale, torch.sin(turn) * scale
        far = torch.stack([torch.stack([c, -s], 1), torch.stack([s, c], 1)], 1) @ places[:, :2] + rand(n, 0, 1, (2, 1))
        table = self.sample(self.card(others()), (far % 2 - 1).abs())
        plain = rand(n, 0, 1, (3, 1, 1)) * (0.8 + 0.4 * noise(n, 12, 1, ROWS, WIDE))
        image = pick(plain, chance(n, 0.5), table)

        card = self.card(which)
        foiled = rand(n) ** 1.5 * 0.9 * chance(n, 0.5)
        card = self.shone(card, foiled)
        sleeve = self.sleeve(n)
        line = rand(n, 0, 1.0) ** 2 * chance(n, 0.7)
        outer = rand(n, 0.008, 0.05)
        self.outer = (
            torch.stack([outer, outer * rand(n, 1, 2)], 1),
            rand(n, 0, 0.35, (1, 1, 1)),
            rand(n, 0, 0.9, (1, 1, 1)),
            chance(n, 0.4),
        )
        dark = lambda: (dark_size, (dark_most * rand(n, 0.5, 1)))
        dark_size, dark_most = rand(n, 0.7, 6), rand(n, 0, 0.8)
        lights = rand(n, 0, 0.25)
        light = lambda: torch.randn(n, device=DEVICE) * lights

        # the copies: how far each one is from the one over it
        many = chance(n, 0.12)
        amount = torch.where(many, torch.randint(4, MOST + 1, (n,), device=DEVICE), torch.randint(1, 4, (n,), device=DEVICE))
        amount = torch.where(chance(n, 0.42), 0, amount)
        step = torch.exp(rand(n, math.log(0.03), math.log(0.5)))
        step = torch.where(many, step.clamp(max=0.25), step)
        steps = step[:, None] * (1 + torch.randn(n, MOST, device=DEVICE) * rand(n, 0, 0.35, (1,))).clamp(0.35, 2.2)
        out = steps.cumsum(1)
        slope = torch.where(chance(n, 0.7), torch.randn(n, device=DEVICE) * 0.05, torch.randn(n, device=DEVICE) * 0.6)
        wave = torch.randn(n, MOST, device=DEVICE) * rand(n, 0, 0.03, (1,))
        moves = way[:, None] * out[..., None] + along[:, None] * (out * slope[:, None] + wave)[..., None]
        turns = torch.randn(n, MOST, device=DEVICE) * torch.where(chance(n, 0.7), 0.008, 0.035)[:, None]
        # (some fans go on with other cards, by copies too: these don't count, but when they are too
        # close to tell, they are about always copies)
        mixed = chance(n, 0.25) & (chance(n, 0.1) | (step > 0.07))
        kind = (rand(n, 0, 1, (MOST,)) < rand(n, 0.2, 0.8, (1,))).cumsum(1) * mixed[:, None]
        is_other = kind > 0
        other_cards = [self.card(others()) for _ in range(3)]

        # another stack next to it, before or after: its card, and its fan towards this one or not
        beside = chance(n, 0.75)
        last = torch.where(amount > 0, out.gather(1, (amount - 1).clamp(min=0)[:, None])[:, 0], 0.0)
        # (the copies can be laid next to each other: they are found on their own)
        in_row = chance(n, 0.35)
        gap = torch.where(chance(n, 0.6) | in_row, rand(n, -0.06, 0.12), rand(n, -0.6, 0.5))
        their_step = torch.exp(rand(n, math.log(0.022), math.log(0.4)))
        their_amount = torch.randint(0, 4, (n,), device=DEVICE)
        towards = chance(n, 0.6)
        their_first = last + length + gap + torch.where(towards, their_step * their_amount, 0.0)
        their_card = torch.where(in_row & chance(n, 0.8), which, others())
        their_slide = torch.randn(n, device=DEVICE) * torch.where(chance(n, 0.6) | in_row, 0.03, 0.6)
        theirs = self.shone(self.card(their_card), torch.where(chance(n, 0.6), foiled, rand(n) * 0.8 * chance(n, 0.5)))
        same = chance(n, 0.75)
        their_sleeve = [torch.where(same.view(-1, *[1] * (a.dim() - 1)), a, b) for a, b in zip(sleeve, self.sleeve(n))]
        before = chance(n, 0.5)

        def stack(image, there):
            hidden = torch.zeros(n, 1, ROWS, WIDE, device=DEVICE)
            for k in range(3, -1, -1):
                here = there & (k <= their_amount)
                far = their_first + torch.where(towards, -1.0, 1.0) * their_step * k
                shift = way * far[:, None] + along * (their_slide + torch.randn(n, device=DEVICE) * 0.01)[:, None]
                over = self.turned(at, shift, torch.randn(n, device=DEVICE) * 0.012)
                after, _, cover = self.layer(image, theirs, over, their_sleeve, line, dark(), light())
                image = pick(after, here, image)
                hidden = torch.maximum(hidden, cover * here.view(-1, 1, 1, 1))
            return image, hidden

        image, _ = stack(image, beside & before)
        seen = torch.zeros(n, MOST, ROWS, WIDE, device=DEVICE)
        for k in range(int(amount.max()) - 1, -1, -1):
            here = k < amount
            other = is_other[:, k]
            one = card
            for i, another in enumerate(other_cards):
                one = pick(another, other & (kind[:, k] % 3 == i), one)
            over = self.turned(at, moves[:, k], turns[:, k])
            after, on, cover = self.layer(image, one, over, sleeve, line, dark(), light())
            image = pick(after, here, image)
            hides = 1 - cover * here.view(-1, 1, 1, 1)
            seen = seen * hides
            seen[:, k] = (on * (here & ~other).view(-1, 1, 1, 1))[:, 0]
        after, _, cover = self.layer(image, card, at, sleeve, line, dark(), light())
        image, seen = after, seen * (1 - cover)
        image, hidden = stack(image, beside & ~before)
        seen = seen * (1 - hidden)
        # the cards of another row, over the ends of these
        for sign in (-1.0, 1.0):
            there = chance(n, 0.13)
            across = torch.where(side % 2 == 0, H, 1.0)
            up = along * (sign * across * rand(n, 0.45, 1.05))[:, None] + way * rand(n, -0.6, 1.0, (1,))
            over = self.turned(at, up, torch.randn(n, device=DEVICE) * 0.03)
            after, _, cover = self.layer(image, self.card(others()), over, their_sleeve, line, dark(), light())
            image = pick(after, there, image)
            seen = seen * (1 - cover * there.view(-1, 1, 1, 1))
        for _ in range(2):  # the lights that the sleeves reflect
            shine = blur(self.shape_on(at, 1.6), rand(n, 1, 6)) * rand(n, 0.1, 1.0, (1, 1, 1)) ** 1.3
            image = pick(image + (1 - image) * shine, chance(n, 0.25), image)
        image = self.photo(image.clamp(0, 1))

        # where the side of each copy is seen, by column
        seen = seen[..., :COLUMNS] > 0.5
        rows = seen.any(3)
        column = torch.arange(COLUMNS, device=DEVICE).float() + 1
        ends = (seen * column).amax(3)
        count = rows.sum(2)
        side_at = (ends * rows).sum(2) / count.clamp(min=1)
        width = seen.sum((2, 3)) / count.clamp(min=1)
        # (enough of it, and its side is in the window)
        told = (count >= 0.3 * ROWS) & (width >= 1.7) & (side_at < COLUMNS - 1) & (side_at > 1)
        target = torch.zeros(n, COLUMNS // STEP + 1, device=DEVICE)
        spot = (side_at / STEP - 0.5).clamp(0, COLUMNS / STEP - 1.01)
        low = spot.floor()
        target.scatter_add_(1, low.long(), told * (1 - (spot - low)))
        target.scatter_add_(1, low.long() + 1, told * (spot - low))
        # (the ones that are barely seen don't count either way)
        unsure = ((count > 0) & ~told).any(1)
        return self.given(image), target[:, :-1].clamp(max=1), told.sum(1), unsure

    def shape_on(self, at, size):
        n = len(at)
        turn = rand(n, 0, math.pi)
        c, s = torch.cos(turn), torch.sin(turn)
        x, y = at[:, 0], at[:, 1]
        px, py = x - x.mean(1, keepdim=True) - rand(n, -0.9, 0.9, (1,)), y - y.mean(1, keepdim=True) - rand(n, -0.7, 0.7, (1,))
        u = (px * c[:, None] + py * s[:, None]).abs() / (rand(n, 0.03, 0.3, (1,)) * size)
        v = (py * c[:, None] - px * s[:, None]).abs() / (rand(n, 0.03, 0.6, (1,)) * size)
        far = torch.where(chance(n, 0.5)[:, None], torch.maximum(u, v), torch.hypot(u, v))
        return ((1 - far) * 8 + 0.5).clamp(0, 1).view(n, 1, ROWS, WIDE)

    @staticmethod
    def given(image):
        """What the model is given: the picture, and the part of the card along its side."""
        # (with the same light for all the pictures)
        light = image[..., :COLUMNS].mean(1, keepdim=True)
        spread, middle = torch.std_mean(light, (2, 3), keepdim=True, correction=0)
        return ((image - middle) / spread.clamp(min=0.03) / 2).clamp(-2, 2)


# (the light, the blur and the noise of the crops, for this size)
crops.HEIGHT, crops.WIDTH = ROWS, WIDE


if __name__ == "__main__":
    import sys, time, cv2
    from cards import Cards

    cards = Cards(sys.argv[1])
    fans = Fans(torch.from_numpy(np.array(cards.images[128])).to(DEVICE))
    torch.manual_seed(int(sys.argv[3]) if len(sys.argv) > 3 else 0)
    which = torch.randint(len(cards.paths), (60,), device=DEVICE)
    x, target, amount, _ = fans.make(which)
    torch.cuda.synchronize()
    start = time.time()
    for _ in range(3):
        fans.make(torch.randint(len(cards.paths), (256,), device=DEVICE))
    torch.cuda.synchronize()
    print((time.time() - start) / 3, "s for 256")
    tiles = []
    for i in range(60):
        a = ((x[i, :3].permute(1, 2, 0) + 1) * 127.5).clamp(0, 255).byte().cpu().numpy()
        a = np.hstack([a[:, COLUMNS:], a[:, :COLUMNS]])
        a = cv2.resize(a, None, fx=1.5, fy=3, interpolation=cv2.INTER_NEAREST)
        for c in np.nonzero(target[i].cpu().numpy() > 0.3)[0]:
            cv2.line(a, (int((OWN + 2 * c + 1) * 1.5), 180), (int((OWN + 2 * c + 1) * 1.5), 191), (255, 0, 0), 2)
        cv2.putText(a, str(int(amount[i])), (2, 14), 0, 0.5, (255, 255, 0), 1)
        tiles.append(cv2.copyMakeBorder(a, 2, 2, 2, 2, cv2.BORDER_CONSTANT))
    cv2.imwrite(sys.argv[2], np.vstack([np.hstack(tiles[i : i + 5]) for i in range(0, 60, 5)])[..., ::-1])
