"""Writes the weights of the model that tells where a card is exactly in a file for the app (see
`picture/src/placer.rs`).

    python export_placer.py <model.pt> <out.bin>
"""
import sys
import numpy as np
import torch
from export import fused, halves
from model import conv_of
from placer import OUT, Placer

saved = torch.load(sys.argv[1], map_location="cpu")
model = Placer(**saved["shape"]).eval()
model.load_state_dict(saved["model"])
shape = model.shape
out = [b"HCR1", np.array([*shape["c"], *shape["n"], *shape["kernels"], OUT], "<u2").tobytes()]
weight, bias = fused(*conv_of(model.stem))
out.extend([halves(weight.permute(0, 2, 3, 1)), halves(bias)])
for down in model.down:
    for b in down:
        weight, added = fused(*conv_of(b.around))
        across, bias = fused(*conv_of(b.across))
        out.extend([halves(weight), halves(across), halves(bias + across[:, :, 0, 0] @ added)])
out.extend([halves(model.out.weight), halves(model.out.bias), halves(torch.zeros(1))])
data = b"".join(out)
open(sys.argv[2], "wb").write(data)
print(len(data), "bytes")
