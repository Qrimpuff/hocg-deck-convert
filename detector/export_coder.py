"""Writes the weights of the part of the reader that makes the codes of the cards, in a file for the
assets CLI (`cli/src/card_code.bin` in hocg-fan-sim-assets), which makes the code of each card image.

    python export_coder.py <reader.pt> <out.bin>
"""
import sys
import numpy as np
import torch
from export import fused, halves
from model import conv_of
from reader import Reader


def main():
    saved = torch.load(sys.argv[1], map_location="cpu")
    model = Reader(**saved["shape"]).eval()
    model.load_state_dict(saved["model"])
    shape = model.shape
    out = [b"HCC1", np.array([*shape["c"], *shape["n"], *shape["kernels"], shape["dims"]], "<u2").tobytes()]
    # (each output: the places of the kernel, then the colors)
    weight, bias = fused(*conv_of(model.stem))
    out.extend([halves(weight.permute(0, 2, 3, 1)), halves(bias)])
    for down in model.down:
        for b in down:
            weight, added = fused(*conv_of(b.around))
            across, bias = fused(*conv_of(b.across))
            out.extend([halves(weight), halves(across), halves(bias + across[:, :, 0, 0] @ added)])
    # (only the signs are kept: a bit is set above the average)
    out.extend([halves(model.code.weight), halves(-model.even.running_mean)])
    data = b"".join(out)
    open(sys.argv[2], "wb").write(data)
    print(len(data), "bytes")


if __name__ == "__main__":
    main()
