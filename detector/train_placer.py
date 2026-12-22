"""Trains the model that tells where a card is exactly, on made pictures.

    python train_placer.py <cards folder> <out.pt> <steps> [start.pt]
"""
import os, sys, time
import numpy as np
import torch
import torch.nn.functional as F
from cards import Cards
from crops import DEVICE, H, Crops, chance, pick
from placer import MARGIN, Placer
from train_reader import BASIC_CHEERS, Known

BATCH = 256
RATE = float(os.environ.get("RATE", "3e-3"))
EVERY = 200
UNIT = torch.tensor([(0, 0), (1, 0), (1, H), (0, H)], device=DEVICE).float()
# how much of a card is seen, to tell how it does with each
PARTS = (0.03, 0.12, 0.3, 0.6, 2)


def make(crops):
    often = 1 + (BASIC_CHEERS - 1) * (crops.cheers > 0)
    x, part, corners = crops.make(torch.multinomial(often, BATCH, True))
    turned = chance(BATCH, 0.3)
    return pick(x.flip(2, 3), turned, x), part, pick((UNIT[2] - corners).roll(2, 1), turned, corners), turned


def test(model, crops, batches=10):
    """How far the corners are by how much is seen of the cards: as they were found, then told once,
    then once more, and how many are the right way up."""
    model.eval()
    sums = torch.zeros(len(PARTS) - 1, 5)
    state = torch.random.get_rng_state(), torch.cuda.get_rng_state()
    torch.manual_seed(5)
    for _ in range(batches):
        x, part, corners, turned = make(crops)
        with torch.no_grad(), torch.autocast("cuda", dtype=torch.float16):
            off, up = model(x)
            again, once = crops.straightened(x, off.float(), corners)
            _, twice = crops.straightened(again, model(again)[0].float(), once)
        far = [(c - UNIT).norm(dim=2).mean(1) for c in (corners, once, twice)]
        values = torch.stack([*far, ((up > 0) == turned).float(), torch.ones_like(part)], 1)
        for i in range(len(PARTS) - 1):
            sums[i] += values[(part >= PARTS[i]) & (part < PARTS[i + 1])].sum(0).cpu()
    torch.random.set_rng_state(state[0])
    torch.cuda.set_rng_state(state[1])
    model.train()
    return "  ".join("%.4f > %.4f > %.4f %.3f" % tuple((s[:4] / s[4]).tolist()) for s in sums)


def main():
    folder, out, steps = sys.argv[1], sys.argv[2], int(sys.argv[3])
    torch.backends.cudnn.enabled = False
    cards = Cards(folder)
    crops = Crops(torch.from_numpy(np.array(cards.images[128])).to(DEVICE), margin=MARGIN, off=2, cheers=Known(cards).basic_cheers())
    model = Placer().to(DEVICE)
    if len(sys.argv) > 4:
        model.load_state_dict(torch.load(sys.argv[4])["model"])
    best = torch.optim.swa_utils.AveragedModel(
        model, avg_fn=lambda old, new, n: old + (new - old) * max(0.002, 9 / (10 + n)), use_buffers=True
    )
    optimizer = torch.optim.AdamW(model.parameters(), RATE, weight_decay=0.01)
    schedule = torch.optim.lr_scheduler.OneCycleLR(optimizer, RATE, steps, pct_start=0.05)
    scaler = torch.amp.GradScaler()
    start, sums = time.time(), 0
    for step in range(1, steps + 1):
        x, part, corners, turned = make(crops)
        with torch.autocast("cuda", dtype=torch.float16):
            off, up = model(x)
        # (nothing can be told from almost nothing)
        weight = ((part - 0.015) / 0.1).clamp(0, 1)
        far = F.smooth_l1_loss(off, corners - UNIT, beta=0.01, reduction="none").mean((1, 2))
        way = F.binary_cross_entropy_with_logits(up.float(), turned.float(), reduction="none")
        loss = ((far * 50 + way * 0.3) * weight).sum() / weight.sum()
        optimizer.zero_grad()
        scaler.scale(loss).backward()
        scaler.unscale_(optimizer)
        torch.nn.utils.clip_grad_norm_(model.parameters(), 5)
        scaler.step(optimizer)
        scaler.update()
        schedule.step()
        best.update_parameters(model)
        far = ((off.detach() - corners + UNIT).norm(dim=2).mean(1) * weight).sum() / weight.sum()
        was = ((corners - UNIT).norm(dim=2).mean(1) * weight).sum() / weight.sum()
        sums = sums + torch.stack([loss.detach(), was, far, ((up > 0) == turned).float().mean()])
        if step % EVERY == 0:
            print(step, "loss %.3f off %.4f > %.4f way %.3f" % tuple((sums / EVERY).tolist()), f"{time.time() - start:.0f}s", flush=True)
            sums = 0
        if step % 1000 == 0 or step in (500, steps):
            print("  ", test(best.module, crops), flush=True)
            torch.save({"model": best.module.state_dict(), "shape": model.shape}, out)


if __name__ == "__main__":
    main()
