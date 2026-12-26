"""Writes the weights of the model that counts the copies under a card in a file for the app (see
`picture/src/counter.rs`).

    python export_counter.py <model.pt> <out.bin>
"""
import sys
import numpy as np
import torch
from counter import Counter
from export import fused, halves
from model import conv_of

if __name__ == "__main__":
    saved = torch.load(sys.argv[1], map_location="cpu")
    model = Counter(**saved["shape"]).eval()
    model.load_state_dict(saved["model"])
    shape = model.shape
    out = [b"HCC3", np.array([*shape["c"], *shape["n"], *shape["kernels"], *shape["far"]], "<u2").tobytes()]

    def across(sequence):
        weight, bias = fused(*conv_of(sequence))
        out.extend([halves(weight), halves(bias)])

    def block(b):
        weight, added = fused(*conv_of(b.around))
        across_weight, bias = fused(*conv_of(b.across))
        out.extend([halves(weight), halves(across_weight), halves(bias + across_weight[:, :, 0, 0] @ added)])

    def first(sequence):
        weight, bias = fused(*conv_of(sequence))
        out.extend([halves(weight.permute(0, 2, 3, 1)), halves(bias)])

    first(model.look[:2])
    block(model.look[3])
    out.extend([halves(model.look[4].weight), halves(model.look[4].bias)])
    first(model.stem)
    for down in model.down:
        for b in down:
            block(b)
    across(model.flat)
    for b in model.along:
        block(b)
    out.extend([halves(model.out.weight), halves(model.out.bias)])
    data = b"".join(out)
    open(sys.argv[2], "wb").write(data)
    print(len(data), "bytes")
