"""Trains the model that tells which card is seen, on made pictures.

    python train_reader.py <cards folder> <out.pt> <steps> [start.pt]

It goes on from where it was when it is run again (`<out.pt>.state`), and stops by itself after `HOURS`.

The cards of the newest sets are kept out of it, to know how it does with cards it never saw: `ALL=1`
trains it with them too.
"""
import json, os, re, sys, time
import numpy as np
import torch
import torch.nn.functional as F
from cards import Cards
from crops import DEVICE, Crops, backs, chance, people, pick
from reader import HEIGHT, WIDTH, Reader

BATCH = 256
RATE = float(os.environ.get("RATE", "3e-3"))
EVERY = int(os.environ.get("EVERY", "200"))
# the cards that each one is the most like are compared with it too: how many of them are known, and
# every how many steps they are looked for
CLOSE = 24
LOOK_FOR = 250
NEW = ("hBP10", "hSD20", "hSD21")
# how many times more often the cheers are seen, and the ones without an artwork of their own
CHEERS, BASIC_CHEERS = 2.0, 8.0
# how many of a batch are not cards: parts of the pictures and cloth, and what can be taken for a card
PARTS_OF, FAKES = 12, 20
# how much of a card is seen, to tell how it does with each
PARTS = (0.03, 0.12, 0.3, 0.6, 2)


def numbers(paths):
    return [re.search(r"(h[A-Z]+\d*-\w?\d+|h\w+-\d+)", os.path.basename(p)) for p in paths]


class Known:
    """Which cards are the same, for the loss."""

    def __init__(self, cards):
        found = numbers(cards.paths)
        names = [m[1] if m else os.path.basename(p) for m, p in zip(found, cards.paths)]
        self.names = names
        ids = {name: i for i, name in enumerate(sorted(set(names)))}
        self.card = torch.tensor([ids[n] for n in names], device=DEVICE)
        # the ones with the same artwork among the prints of a card
        small = torch.from_numpy(np.array(cards.images[64])).to(DEVICE).float().mean(-1)
        small = F.avg_pool2d(small[:, None, 6:-6, 4:-4], 4).flatten(1)
        small = F.normalize(small - small.mean(1, keepdim=True), dim=1)
        self.art = small
        self.is_new = torch.tensor([n.startswith(NEW) for n in names], device=DEVICE)

    def basic_cheers(self):
        """The cheers without an artwork."""
        which = [i for i, n in enumerate(self.names) if n.startswith("hY") and n.endswith("-001")]
        which = torch.tensor(which, device=DEVICE)
        # (some prints of them have an artwork: they are not like the others)
        art = self.art[which]
        return which[(art @ art.T > 0.5).sum(1) * 2 > len(which)]

    def pairs(self, which, others=None):
        """For each card: the ones that are it, and the ones that are another print of it."""
        card, art = (self.card, self.art) if others is None else (self.card[others], self.art[others])
        same = self.card[which][:, None] == card[None]
        alike = same & (self.art[which] @ art.T > 0.9)
        return alike, same & ~alike


def codes_of(model, crops, n):
    model.eval()
    with torch.no_grad(), torch.autocast("cuda", dtype=torch.float16):
        out = torch.cat([model.codes(crops.clean(torch.arange(i, min(i + 512, n), device=DEVICE))).float() for i in range(0, n, 512)])
    model.train()
    return out


def closest(model, crops, known, allowed):
    """The cards that each one is the most like, by their codes."""
    codes = codes_of(model, crops, len(known.card))
    out = []
    for some in torch.arange(len(codes), device=DEVICE).split(512):
        like = codes[some] @ codes.T
        like[known.card[some][:, None] == known.card[None]] = -1e4
        like[:, ~allowed] = -1e4
        out.append(like.topk(CLOSE, 1).indices)
    return torch.cat(out)


def test(model, crops, known, which, batches=10):
    """How many are told right, by how much of them is seen."""
    codes = codes_of(model, crops, len(known.card))
    model.eval()
    right, sure, wrong, count = (torch.zeros(len(PARTS) - 1) for _ in range(4))
    state = torch.random.get_rng_state(), torch.cuda.get_rng_state()
    torch.manual_seed(5)
    for _ in range(batches):
        some = which[torch.randint(len(which), (BATCH,), device=DEVICE)]
        x, part, corners = crops.make(some)
        with torch.no_grad(), torch.autocast("cuda", dtype=torch.float16):
            looks = model.looks_like(x)
        # (each card by its best print)
        scores = looks.float() @ codes.T
        by_card = torch.full((BATCH, int(known.card.max()) + 1), -1e4, device=DEVICE)
        by_card.scatter_reduce_(1, known.card[None].expand(BATCH, -1), scores, "amax")
        chances = torch.cat([by_card, model.none.float().expand(BATCH, 1)], 1).softmax(1)
        p, best = chances[:, :-1].max(1)
        ok = best == known.card[some]
        for i in range(len(PARTS) - 1):
            here = (part >= PARTS[i]) & (part < PARTS[i + 1])
            count[i] += here.sum().item()
            right[i] += (here & ok).sum().item()
            sure[i] += (here & ok & (p > 0.9)).sum().item()
            wrong[i] += (here & ~ok & (p > 0.9)).sum().item()
    torch.random.set_rng_state(state[0])
    torch.cuda.set_rng_state(state[1])
    model.train()
    return "  ".join(f"{100 * r / c:.1f} ({100 * s / c:.1f}, -{100 * w / c:.2f})" for r, s, w, c in zip(right, sure, wrong, count))


def main():
    folder, out, steps = sys.argv[1], sys.argv[2], int(sys.argv[3])
    torch.backends.cudnn.enabled = False
    cards = Cards(folder)
    known = Known(cards)
    basic = known.basic_cheers()
    crops = Crops(torch.from_numpy(np.array(cards.images[128])).to(DEVICE), cheers=basic, backs=backs(), people=people(folder))
    total = len(cards.paths)
    seen = torch.arange(total, device=DEVICE)
    new = seen[known.is_new]
    old = seen[~known.is_new]
    if os.environ.get("ALL"):
        old = seen
    print(total, "pictures of", len(set(known.names)), "cards,", len(new), "kept out" if not os.environ.get("ALL") else "new", flush=True)
    shape = json.loads(os.environ.get("SHAPE", "{}"))
    model = Reader(**shape).to(DEVICE)
    if len(sys.argv) > 4:
        model.load_state_dict(torch.load(sys.argv[4])["model"], strict=False)
    # (an average of the last steps, of only a few of them at first)
    best = torch.optim.swa_utils.AveragedModel(
        model, avg_fn=lambda old, new, n: old + (new - old) * max(0.001, 9 / (10 + n)), use_buffers=True
    )
    optimizer = torch.optim.AdamW(model.parameters(), RATE, weight_decay=0.01)
    schedule = torch.optim.lr_scheduler.OneCycleLR(optimizer, RATE, steps, pct_start=0.05)
    scaler = torch.amp.GradScaler()
    allowed = torch.zeros(total, dtype=torch.bool, device=DEVICE)
    allowed[old] = True
    parts = dict(model=model, best=best, optimizer=optimizer, schedule=schedule, scaler=scaler)
    first, state = 1, out + ".state"
    if os.path.exists(state):
        saved = torch.load(state)
        for name, part in parts.items():
            part.load_state_dict(saved[name])
        first = saved["step"] + 1
        torch.manual_seed(first)
        print("from step", first, flush=True)
    hours = float(os.environ.get("HOURS", "1000"))
    near = closest(best.module, crops, known, allowed)
    start, sums = time.time(), 0
    # (the cheers are in all the decks, and are made of metal)
    often = torch.tensor([CHEERS if n.startswith("hY") else 1.0 for n in known.names], device=DEVICE)
    often[basic] = BASIC_CHEERS
    for step in range(first, steps + 1):
        which = old[torch.multinomial(often[old], BATCH, replacement=True)]
        x, part, corners = crops.make(which, FAKES)
        # some are not of a card: a part of one, much larger (like a playmat)
        others = PARTS_OF
        top, left = np.random.randint(0, HEIGHT // 2), np.random.randint(0, WIDTH // 2)
        tall = np.random.randint(HEIGHT // 4, HEIGHT // 2)
        zoomed = F.interpolate(x[FAKES : FAKES + others, :3, top : top + tall, left : left + tall * 8 // 11], (HEIGHT, WIDTH), mode="bilinear")
        zoomed[: others // 2] = crops.texture(others // 2)
        x = torch.cat([x[:FAKES], torch.cat([zoomed, x[-others:, 3:]], 1), x[FAKES + others :]])
        others += FAKES
        # some are upside down: they are read again the other way up, not like this
        turned = chance(BATCH, 0.1)
        turned[:others] = False
        x = pick(x.flip(2, 3), turned, x)
        with torch.autocast("cuda", dtype=torch.float16):
            # (all the codes are made with the same weights, and normalized together: older ones could
            # be told from the right one by that alone)
            others_of = near[which, torch.randint(CLOSE, (BATCH,), device=DEVICE)]
            listed = torch.cat([which, others_of])
            looks, codes = model.both(x, crops.clean(listed))
        scores = looks.float() @ codes.float().T
        same, print_ = known.pairs(which, listed)
        is_none = chance(BATCH, 0.06)
        is_none[:others] = True
        is_none |= turned
        # (unless it is in the list, a card is none of them)
        out_of_it = print_ | (is_none[:, None] & same)
        scores = scores.masked_fill(out_of_it, -1e4)
        right = torch.where(is_none[:, None], False, same)
        all_ = torch.cat([scores, model.none.expand(BATCH, 1)], 1)
        wanted = torch.cat([all_[:, :-1].masked_fill(~right, -1e4), all_[:, -1:].masked_fill(~is_none[:, None], -1e4)], 1)
        loss = torch.logsumexp(all_, 1) - torch.logsumexp(wanted, 1)
        # (nothing can be told from almost nothing)
        weight = torch.where(is_none, 1.0, ((part - 0.015) / 0.1).clamp(0, 1))
        loss = (loss * weight).sum() / weight.sum()
        optimizer.zero_grad()
        scaler.scale(loss).backward()
        scaler.unscale_(optimizer)
        torch.nn.utils.clip_grad_norm_(model.parameters(), 5)
        scaler.step(optimizer)
        scaler.update()
        schedule.step()
        best.update_parameters(model)
        ok = (all_.argmax(1) == wanted.argmax(1)).float()
        sums = sums + torch.stack([loss.detach(), ok[~is_none].mean(), ok[is_none].mean(), model.none.detach()])
        if step % EVERY == 0:
            print(step, "loss %.3f right %.3f none %.3f (%.1f)" % tuple((sums / EVERY).tolist()), f"{time.time() - start:.0f}s", flush=True)
            sums = 0
        if step % LOOK_FOR == 0:
            near = closest(best.module, crops, known, allowed)
        if step % 2000 == 0 or step in (500, 1000, steps):
            print("  known:", test(best.module, crops, known, old), flush=True)
            print("  new:  ", test(best.module, crops, known, new), flush=True)
            torch.save({"model": best.module.state_dict(), "shape": model.shape}, out)
            if step % 6000 == 0:
                torch.save({"model": best.module.state_dict(), "shape": model.shape}, out.replace(".pt", f"_{step}.pt"))
        stop = time.time() - start > hours * 3600
        if stop or step % 1000 == 0:
            torch.save({name: part.state_dict() for name, part in parts.items()} | {"step": step}, state + "_")
            os.replace(state + "_", state)
        if stop:
            print("stopped at step", step, flush=True)
            return


if __name__ == "__main__":
    main()
