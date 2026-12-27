"""Makes a larger model that tells the same as a smaller one, to go on training from it.

    python widen.py <small.pt> <large.pt> '<shape, in json>'
"""
import json, sys
import torch
from reader import Reader

NEW = 0.04  # how much the new places count at first in what was there


def grown(new, old, where):
    """The weights of a larger layer, with the ones of the smaller one in their place."""
    out = new.clone()
    if new.dim() == 4 and old.shape[1] != new.shape[1]:
        out[: old.shape[0], old.shape[1] :] *= NEW * (where != "code")
    out[tuple(slice(0, s) for s in old.shape)] = old
    return out


if __name__ == "__main__":
    small = torch.load(sys.argv[1], map_location="cpu")
    shape = json.loads(sys.argv[3])
    torch.manual_seed(1)
    model = Reader(**(small["shape"] | shape))
    was, now = small["model"], model.state_dict()
    for name, weights in now.items():
        if name in was:
            now[name] = grown(weights, was[name], name.split(".")[0]) if weights.dim() else was[name]
        elif name.endswith("across.1.weight"):
            now[name] = weights * NEW  # (a block more changes little at first)
    model.load_state_dict(now)
    torch.save({"model": model.state_dict(), "shape": model.shape}, sys.argv[2])
    # how far it is from the smaller one
    old = Reader(**small["shape"]).eval()
    old.load_state_dict(was)
    x = torch.rand(8, 4, 176, 128) * 2 - 1
    a, b = old.looks_like(x), model.eval().looks_like(x)
    print("alike", torch.nn.functional.cosine_similarity(a, b).mean().item())
