"""Trains the model that counts the copies under a card, on made pictures.

    python train_counter.py <cards folder> <out.pt> <steps> [start.pt]
"""
import os, sys, time
import numpy as np
import torch
import torch.nn.functional as F
from cards import Cards
from counter import Counter
from fans import DEVICE, Fans
from train_reader import Known

BATCH = 256
EVERY = 200


def loss_of(out, target, amount, unsure):
    out = out.float()
    each = F.binary_cross_entropy_with_logits(out, target, reduction="none").sum(1)
    off = F.smooth_l1_loss(out.sigmoid().sum(1), amount.float(), reduction="none")
    weight = torch.where(unsure, 0.0, 1.0)
    return ((each + 0.5 * off) * weight).sum() / weight.sum()


def test(model, fans, which, batches=12):
    """How often the number of copies is right: for none, 1, 2 or 3, and more."""
    right, count = torch.zeros(4), torch.zeros(4)
    state = torch.random.get_rng_state(), torch.cuda.get_rng_state()
    torch.manual_seed(5)
    model.eval()
    for _ in range(batches):
        x, _, amount, unsure = fans.make(which[torch.randint(len(which), (BATCH,), device=DEVICE)])
        with torch.no_grad(), torch.autocast("cuda", dtype=torch.float16):
            said = model(x).float().sigmoid().sum(1).round()
        for i, (low, high) in enumerate(((0, 0), (1, 1), (2, 3), (4, 99))):
            here = (amount >= low) & (amount <= high) & ~unsure
            count[i] += here.sum().item()
            right[i] += (here & (said == amount)).sum().item()
    torch.random.set_rng_state(state[0])
    torch.cuda.set_rng_state(state[1])
    model.train()
    return " ".join(f"{100 * r / c:.1f}" for r, c in zip(right, count))


def main():
    folder, out, steps = sys.argv[1], sys.argv[2], int(sys.argv[3])
    torch.backends.cudnn.enabled = False
    cards = Cards(folder)
    fans = Fans(torch.from_numpy(np.array(cards.images[128])).to(DEVICE))
    known = Known(cards)
    every = torch.arange(len(cards.paths), device=DEVICE)
    new, old = every[known.is_new], every if os.environ.get("ALL") else every[~known.is_new]
    model = Counter().to(DEVICE)
    if len(sys.argv) > 4:
        model.load_state_dict(torch.load(sys.argv[4])["model"])
    best = torch.optim.swa_utils.AveragedModel(
        model, avg_fn=lambda old, new, n: old + (new - old) * max(0.001, 9 / (10 + n)), use_buffers=True
    )
    optimizer = torch.optim.AdamW(model.parameters(), 4e-3, weight_decay=0.01)
    schedule = torch.optim.lr_scheduler.OneCycleLR(optimizer, 4e-3, steps, pct_start=0.05)
    scaler = torch.amp.GradScaler()
    start, sums = time.time(), 0
    for step in range(1, steps + 1):
        x, target, amount, unsure = fans.make(old[torch.randint(len(old), (BATCH,), device=DEVICE)])
        with torch.autocast("cuda", dtype=torch.float16):
            y = model(x)
        loss = loss_of(y, target, amount, unsure)
        optimizer.zero_grad()
        scaler.scale(loss).backward()
        scaler.unscale_(optimizer)
        torch.nn.utils.clip_grad_norm_(model.parameters(), 5)
        scaler.step(optimizer)
        scaler.update()
        schedule.step()
        best.update_parameters(model)
        right = (y.detach().float().sigmoid().sum(1).round() == amount)[~unsure]
        sums = sums + torch.stack([loss.detach(), right.float().mean(), right[amount[~unsure] > 0].float().mean()])
        if step % EVERY == 0:
            print(step, "loss %.3f right %.3f (%.3f with copies)" % tuple((sums / EVERY).tolist()), f"{time.time() - start:.0f}s", flush=True)
            sums = 0
        if step % 1000 == 0 or step == steps:
            print("  known:", test(best.module, fans, old), " new:", test(best.module, fans, new), flush=True)
            torch.save({"model": best.module.state_dict(), "shape": model.shape}, out)


if __name__ == "__main__":
    main()
