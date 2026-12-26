"""The model that finds the cards of a photo: small, and with few kinds of layers, to be run by the app.

For each square of 4 pixels, it tells if a card is seen there, where the four corners of this card
are (clockwise from its top left when it is turned the way that is the closest to upright, even the
ones that are hidden or out of the picture), how far off they can be, how much of the card is seen,
and if the next places to the right and below are of the same card.
"""
import torch
from torch import nn
import torch.nn.functional as F

STRIDE = 4
CORNER = 64.0  # the corners are in this many pixels
OUT = 1 + 8 + 1 + 1 + 2


class Conv(nn.Conv2d):
    """The same as a usual one, but much faster on a graphics card without a library for them (it
    does the ones across the channels a picture at a time)."""

    def forward(self, x):
        if self.groups > 1 or not x.is_cuda or self.padding[0] != self.kernel_size[0] // 2:
            return super().forward(x)
        k, step = self.kernel_size[0], self.stride[0]
        if k > 1:
            h, w = x.shape[2:]
            x = F.pad(x, (k // 2,) * 4)
            x = torch.cat([x[:, :, i : i + h : step, j : j + w : step] for i in range(k) for j in range(k)], 1)
        elif step > 1:
            x = x[:, :, ::step, ::step]
        return F.linear(x.movedim(1, 3), self.weight.permute(0, 2, 3, 1).flatten(1), self.bias).movedim(3, 1)


def conv(a, b, k, stride=1, groups=1):
    return [Conv(a, b, k, stride, k // 2, groups=groups, bias=False), nn.BatchNorm2d(b)]


class Block(nn.Module):
    """Around each place (a channel at a time), then across the channels."""

    def __init__(self, a, b, k=3, stride=1):
        super().__init__()
        self.around = nn.Sequential(*conv(a, a, k, stride, a))
        self.across = nn.Sequential(*conv(a, b, 1), nn.ReLU())
        self.same = a == b and stride == 1

    def forward(self, x):
        y = self.across(self.around(x))
        return x + y if self.same else y


def conv_of(sequence):
    """The convolution of a sequence, and the normalization after it."""
    return [m for m in sequence if isinstance(m, (nn.Conv2d, nn.BatchNorm2d))]


class Detector(nn.Module):
    def __init__(self, c=(24, 48, 96, 192, 320), n=(1, 2, 5, 6), kernels=(3, 3, 5, 5), up=(160, 112, 56), back=(5, 5, 3), more=2):
        super().__init__()
        self.shape = dict(c=c, n=n, kernels=kernels, up=up, back=back, more=more)
        self.stem = nn.Sequential(*conv(3, c[0], 3, 2), nn.ReLU())
        self.down = nn.ModuleList(
            nn.Sequential(Block(c[i], c[i + 1], kernels[i], 2), *[Block(c[i + 1], c[i + 1], kernels[i]) for _ in range(n[i])])
            for i in range(4)
        )
        # (back to the finest one: from the coarser places, with the finer ones added)
        self.first = nn.Sequential(*conv(c[4], up[0], 1), nn.ReLU())
        self.side = nn.ModuleList(nn.Sequential(*conv(c[3 - i], up[i], 1)) for i in range(3))
        self.up = nn.ModuleList(nn.Sequential(*[Block(up[i], up[i], back[i]) for _ in range(more)]) for i in range(3))
        self.next = nn.ModuleList(nn.Sequential(*conv(up[i], up[i + 1], 1), nn.ReLU()) for i in range(2))
        # (a place of a coarser level is four of the finer one, that are not at the same distance of
        # the corners: what each of the four adds)
        self.place = nn.ParameterList(nn.Parameter(torch.zeros(1, up[i], 2, 2)) for i in range(3))
        self.out = nn.Conv2d(up[2], OUT, 1)
        # to train the coarser levels sooner, not in the app
        self.early = nn.ModuleList(nn.Conv2d(b, OUT, 1) for b in (up[0], up[0], up[1]))

    def larger(self, x, i):
        h, w = x.shape[2:]
        return F.interpolate(x, scale_factor=2, mode="nearest") + self.place[i].repeat(1, 1, h, w)

    def forward(self, x, early=False):
        x = self.stem(x)
        levels = []
        for down in self.down:
            x = down(x)
            levels.append(x)
        x = self.first(x)
        coarse = [self.early[0](x)] if early else []
        for i in range(3):
            x = self.larger(x, i) + self.side[i](levels[2 - i])
            x = self.up[i](x)
            if i < 2:
                if early:
                    coarse.append(self.early[i + 1](x))
                x = self.next[i](x)
        return (self.out(x), coarse) if early else self.out(x)


def cost(model, h=768, w=1024):
    """Its multiplications for a picture, and its weights."""
    total = 0

    def count(layer, _, out):
        nonlocal total
        k = layer.kernel_size
        total += out.numel() * k[0] * k[1] * layer.in_channels // layer.groups

    hooks = [m.register_forward_hook(count) for m in model.modules() if isinstance(m, nn.Conv2d)]
    with torch.no_grad():
        model.eval()(torch.zeros(1, 3, h, w))
    for hook in hooks:
        hook.remove()
    return total, sum(p.numel() for p in model.parameters())


if __name__ == "__main__":
    macs, weights = cost(Detector())
    print(f"{macs / 1e9:.2f} G multiplications, {weights / 1e6:.2f} M weights")
