"""The model that tells where a card is exactly, and if it is upside down, from the picture of its
place: the finder only knows it roughly, most of all when a part of the card is hidden.

It reads the same picture as the reader, with more around the card. For each of its 8 x 11 parts it
tells how far the four corners are from where they should be, and how much this part knows about each
of these numbers.
"""
import torch
from torch import nn
from model import Block, Conv, conv
from reader import evened

# what is seen around the card, in card widths
MARGIN = 0.12
# (the corners are told in this part of a card width)
SCALE = 8
OUT = 18


class Placer(nn.Module):
    def __init__(self, c=(16, 32, 64, 128), n=(2, 3, 3), kernels=(3, 5, 5)):
        super().__init__()
        self.shape = dict(c=c, n=n, kernels=kernels)
        self.stem = nn.Sequential(*conv(4, c[0], 3, 2), nn.ReLU())
        self.down = nn.ModuleList(
            nn.Sequential(Block(c[i], c[i + 1], kernels[i], 2), *[Block(c[i + 1], c[i + 1], kernels[i]) for _ in range(n[i])])
            for i in range(3)
        )
        self.out = Conv(c[3], OUT, 1)
        with torch.no_grad():
            self.out.weight.mul_(0.1)

    def forward(self, x):
        """How far the corners are from the ones of the picture (in card widths, clockwise from its
        top left), and how surely it is upside down."""
        x = self.stem(evened(x))
        for down in self.down:
            x = down(x)
        x = self.out(x).flatten(2).float()
        off = (x[:, :8] * x[:, 8:16].softmax(2)).sum(2)
        up = (x[:, 16] * x[:, 17].softmax(1)).sum(1)
        return off.view(-1, 4, 2) / SCALE, up


if __name__ == "__main__":
    total = 0

    def count(layer, _, out):
        global total
        total += out.numel() * layer.kernel_size[0] ** 2 * layer.in_channels // layer.groups

    model = Placer().eval()
    for m in model.modules():
        if isinstance(m, nn.Conv2d):
            m.register_forward_hook(count)
    model(torch.zeros(1, 4, 176, 128))
    print(f"{total / 1e6:.0f} M multiplications, {sum(p.numel() for p in model.parameters()) / 1e6:.2f} M weights")
