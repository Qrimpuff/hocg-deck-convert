"""Trains the model on made pictures.

    python train.py <train folder> <val folder> <out.pt> <steps> [start.pt]
"""
import glob, pickle, random, sys, time
import cv2
import numpy as np
import torch
from torch.utils.data import DataLoader, IterableDataset, get_worker_info
from model import CORNER, OUT, STRIDE, Detector
from scenes import IGNORE

SIZE = 768
BATCH = 16
MOST = 240
EVERY = 200
# how much what the coarser levels tell counts
EARLY = 0.3
PARTS = "card %.4f corners %.4f part %.3f right %.4f close %.3f sides %.3f cut %.3f"


class Scenes(IterableDataset):
    def __init__(self, folder, val=False):
        self.folder, self.val = folder, val

    def __iter__(self):
        info = get_worker_info()
        cv2.setNumThreads(1)
        paths = sorted(glob.glob(f"{self.folder}/*.pkl"))
        if self.val:
            for path in paths[info.id :: info.num_workers] if info else paths:
                for one in pickle.load(open(path, "rb")):
                    yield self.crop(one, random.Random(0), 1.0)
            return
        rng = random.Random(info.id * 1000 + int(time.time()))
        kept = []
        while True:
            # (more can be made while it trains)
            paths = glob.glob(f"{self.folder}/*.pkl")
            for path in rng.sample(paths, min(len(paths), 4)):
                kept += pickle.load(open(path, "rb"))
            rng.shuffle(kept)
            while len(kept) > 64:
                yield self.crop(kept.pop(), rng, rng.choice([1.0, 1.0, rng.uniform(0.6, 1.3)]))

    def crop(self, scene, rng, scale):
        """A square part of a picture, with the card at each place."""
        jpeg, png, quads = scene[:3]
        image = cv2.imdecode(np.frombuffer(jpeg, np.uint8), cv2.IMREAD_COLOR)[..., ::-1]
        ids = cv2.imdecode(np.frombuffer(png, np.uint8), cv2.IMREAD_UNCHANGED)
        if scale != 1.0:
            h, w = (max(32, round(v * scale / 32) * 32) for v in image.shape[:2])
            how = cv2.INTER_AREA if scale < 1 else cv2.INTER_LINEAR
            quads = quads * np.float32([w / image.shape[1], h / image.shape[0]])
            image = cv2.resize(image, (w, h), interpolation=how)
            ids = cv2.resize(ids, (w // STRIDE, h // STRIDE), interpolation=cv2.INTER_NEAREST)
        h, w = image.shape[:2]
        x = rng.randint(0, max(0, w - SIZE) // STRIDE) * STRIDE
        y = rng.randint(0, max(0, h - SIZE) // STRIDE) * STRIDE
        image, ids = image[y : y + SIZE, x : x + SIZE], ids[y // STRIDE : (y + SIZE) // STRIDE, x // STRIDE : (x + SIZE) // STRIDE]
        big = np.zeros((SIZE, SIZE, 3), np.uint8)
        big[: image.shape[0], : image.shape[1]] = image
        at = np.full((SIZE // STRIDE, SIZE // STRIDE), IGNORE, np.uint8)
        at[: ids.shape[0], : ids.shape[1]] = ids
        all_quads = np.zeros((MOST + 1, 4, 2), np.float32)
        n = min(len(quads), MOST)
        all_quads[1 : n + 1] = quads[:n] - np.float32([x, y])
        return torch.from_numpy(big), torch.from_numpy(at), torch.from_numpy(all_quads)


def prepare(image, train):
    x = image.permute(0, 3, 1, 2).float() / 255
    if train:
        n = len(x)
        r = lambda *s: torch.rand(n, *s, 1, 1, device=x.device)
        x = x * (0.7 + 0.6 * r(1)) * (0.92 + 0.16 * r(3)) + 0.15 * (r(1) - 0.5)
        gray = x.mean(1, keepdim=True)
        x = gray + (x - gray) * (0.5 + 0.9 * r(1))
        x = (x + torch.randn_like(x) * 0.02 * r(1)).clamp(0, 1)
    return x * 2 - 1


def upright(quads):
    """The quads from the corner that is at the top left when the card is turned the way that is the
    closest to upright: which way up it is read is told by its artwork."""
    down = quads[..., 2:, 1].sum(-1) < quads[..., :2, 1].sum(-1)
    return torch.where(down[..., None, None], quads.roll(2, -2), quads)


def targets(ids, quads, stride):
    b, h, w = ids.shape
    at = ids.long()
    known = at != IGNORE
    is_card = known & (at > 0)
    at = at * is_card
    flat = at.view(b, -1)
    corners = quads.view(b, -1, 8).gather(1, flat[..., None].expand(-1, -1, 8)).view(b, h, w, 8)
    y, x = torch.meshgrid(torch.arange(h, device=ids.device), torch.arange(w, device=ids.device), indexing="ij")
    here = (torch.stack([x, y], -1) * stride + stride / 2).repeat(1, 1, 4)
    seen = torch.zeros(b, quads.shape[1], device=ids.device).scatter_add_(1, flat, is_card.view(b, -1).float())
    X, Y = quads[..., 0], quads[..., 1]
    area = ((X * Y.roll(-1, -1) - Y * X.roll(-1, -1)).sum(-1).abs() / 2).clamp(min=1)
    of = lambda v: v.gather(1, flat).view(b, h, w)
    return known, is_card, corners - here, of(area).sqrt(), of(seen), of((seen * stride**2 / area).clamp(max=1))


def loss_of(out, ids, quads, stride=STRIDE):
    """The loss, and what it is made of, for the places of this many pixels."""
    if stride != STRIDE:
        step = stride // STRIDE
        ids = ids[:, step // 2 :: step, step // 2 :: step]
    known, is_card, corners, size, seen, part = targets(ids, quads, stride)
    out = out.float().permute(0, 2, 3, 1)
    card = torch.nn.functional.binary_cross_entropy_with_logits(out[..., 0], is_card.float(), reduction="none")
    card = (card * known).sum() / known.sum()
    # (a card that is barely seen counts for more than its few places)
    weight = is_card / seen.clamp(min=4).sqrt()
    total = weight.sum().clamp(min=1)
    said = out[..., 1:9] * CORNER
    # (a card on its side is upright either way)
    far = torch.minimum((said - corners).abs().mean(-1), (said - corners.roll(4, -1)).abs().mean(-1)) / size
    log_b = out[..., 9].clamp(-6, 2)
    place = ((far / log_b.exp() + log_b) * weight).sum() / total
    direct = (far.clamp(max=2) * weight).sum() / total
    seen_part = ((out[..., 10].sigmoid() - part).abs() * weight).sum() / total
    # (the sides of the cards are few of the places)
    sides, cut = 0, 0
    for dim, said in ((2, out[:, :, :-1, 11]), (1, out[:, :-1, :, 12])):
        a, b = (ids.narrow(dim, i, ids.shape[dim] - 1) for i in (0, 1))
        asked = (a != IGNORE) & (b != IGNORE) & ((a > 0) | (b > 0))
        w = asked * (1 + 3 * (a != b))
        loss = torch.nn.functional.binary_cross_entropy_with_logits(said, (a == b).float(), reduction="none")
        sides = sides + (loss * w).sum() / w.sum().clamp(min=1)
        apart = asked & (a != b) & (a > 0) & (b > 0)
        cut = cut + ((said < 0) & apart).sum() / apart.sum().clamp(min=1) / 2
    with torch.no_grad():
        right = ((out[..., 0] > 0) == is_card)[known].float().mean()
        close = ((far < 0.05) * weight).sum() / total
    total = card * 3 + place * 0.5 + direct * 5 + seen_part * 0.3 + sides * 2
    return total, torch.stack([card, direct, seen_part, right, close, sides, cut]).detach()


def main():
    train, val, out, steps = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
    # (on an AMD card, the convolutions a channel at a time take half as long without MIOpen)
    torch.backends.cudnn.enabled = False
    model = Detector().cuda()
    if len(sys.argv) > 5:
        model.load_state_dict(torch.load(sys.argv[5])["model"])
    best = torch.optim.swa_utils.AveragedModel(
        model, multi_avg_fn=torch.optim.swa_utils.get_ema_multi_avg_fn(0.999), use_buffers=True
    )
    optimizer = torch.optim.AdamW(model.parameters(), 3e-3, weight_decay=0.01)
    schedule = torch.optim.lr_scheduler.OneCycleLR(optimizer, 3e-3, steps, pct_start=0.05)
    scaler = torch.amp.GradScaler()
    loader = DataLoader(Scenes(train), BATCH, num_workers=6, pin_memory=True, persistent_workers=True, prefetch_factor=4)
    start, sums, norms = time.time(), 0, 0
    for step, batch in enumerate(loader, 1):
        image, ids, quads = (t.cuda(non_blocking=True) for t in batch)
        with torch.autocast("cuda", dtype=torch.float16):
            y, coarse = model(prepare(image, True), True)
        quads = upright(quads)
        loss, parts = loss_of(y, ids, quads)
        for i, y in enumerate(coarse):
            loss = loss + EARLY * loss_of(y, ids, quads, 32 >> i)[0]
        optimizer.zero_grad()
        scaler.scale(loss).backward()
        scaler.unscale_(optimizer)
        norms += torch.nn.utils.clip_grad_norm_(model.parameters(), 20).nan_to_num(0, 0, 0)
        scaler.step(optimizer)
        scaler.update()
        schedule.step()
        best.update_parameters(model)
        sums = sums + parts
        if step % EVERY == 0:
            print(step, PARTS % tuple((sums / EVERY).tolist()), f"norm {norms / EVERY:.1f} {time.time() - start:.0f}s", flush=True)
            sums, norms = 0, 0
        if step % 2000 == 0 or step == steps:
            best.eval()
            total, n = 0, 0
            with torch.no_grad():
                for batch in DataLoader(Scenes(val, True), BATCH, num_workers=2):
                    image, ids, quads = (t.cuda() for t in batch)
                    total, n = total + loss_of(best(prepare(image, False)), ids, upright(quads))[1], n + 1
            print("  val:", PARTS % tuple((total / n).tolist()), flush=True)
            torch.save({"model": best.module.state_dict(), "shape": model.shape}, out)
        if step == steps:
            break


if __name__ == "__main__":
    main()
