"""Writes the weights of a trained model in a file for the app (see `picture/src/net.rs`).

    python export.py <model.pt> <out.bin>
"""
import sys
import numpy as np
import torch
from model import Detector, conv_of


def halves(values):
    return values.detach().cpu().numpy().astype("<f2").tobytes()


def fused(layer, norm):
    """A convolution with the normalization after it: its weights and what it adds."""
    scale = norm.weight / (norm.running_var + norm.eps).sqrt()
    return layer.weight * scale[:, None, None, None], norm.bias - norm.running_mean * scale


def main():
    saved = torch.load(sys.argv[1], map_location="cpu")
    model = Detector(**saved.get("shape", {})).eval()
    model.load_state_dict(saved["model"])
    shape = model.shape
    sizes = [*shape["c"], *shape["n"], *shape["kernels"], *shape["up"], *shape["back"], shape["more"], model.out.out_channels]
    out = [b"HCD1", np.array(sizes, "<u2").tobytes()]

    def across(sequence):
        weight, bias = fused(*conv_of(sequence))
        out.extend([halves(weight), halves(bias)])

    def block(b):
        weight, added = fused(*conv_of(b.around))
        across_weight, bias = fused(*conv_of(b.across))
        # (what the first one adds goes through the second one)
        out.extend([halves(weight), halves(across_weight), halves(bias + across_weight[:, :, 0, 0] @ added)])

    # (each output: the places of the kernel, then the colors)
    weight, bias = fused(*conv_of(model.stem))
    out.extend([halves(weight.permute(0, 2, 3, 1)), halves(bias)])
    for down in model.down:
        for b in down:
            block(b)
    for i in range(3):
        across(model.first if i == 0 else model.next[i - 1])
        across(model.side[i])
        out.append(halves(model.place[i][0].permute(1, 2, 0)))
        for b in model.up[i]:
            block(b)
    out.extend([halves(model.out.weight), halves(model.out.bias)])
    data = b"".join(out)
    open(sys.argv[2], "wb").write(data)
    print(len(data), "bytes")


if __name__ == "__main__":
    main()
