"""The model that tells which card is seen, from the picture of its place: what each part of it looks
like, to be compared with the same part of all the cards.

It reads a card laid flat and upright in 128 x 176 pixels, with a fourth channel that tells what is
seen of it. For each of its 8 x 11 parts it gives two lists of numbers: what it looks like in a photo,
and the code of a card (only the signs are kept). A photo is of the card with the largest sum of what
it looks like, each number with the sign of the code. A new card only needs its code: the model does
not have to be trained again.
"""
import torch
from torch import nn
from model import Block, Conv, conv

WIDTH, HEIGHT = 128, 176
COLUMNS, ROWS = WIDTH // 16, HEIGHT // 16
# what is seen around the card, in card widths
MARGIN = 0.03
DIMS = 32


class Sign(torch.autograd.Function):
    @staticmethod
    def forward(ctx, x):
        ctx.save_for_backward(x)
        return torch.where(x >= 0, 1.0, -1.0).to(x.dtype)

    @staticmethod
    def backward(ctx, grad):
        (x,) = ctx.saved_tensors
        return grad * (x.abs() < 1.5)


def by_part(x):
    """All the numbers of a part together."""
    return x.permute(0, 2, 3, 1).flatten(1)


def evened(x):
    """The same light for all the pictures: only from what is seen of the cards."""
    colors, seen = x[:, :3].float(), (x[:, 3:].float() + 1) / 2
    total = seen.sum((2, 3), keepdim=True).clamp(min=1)
    light = colors.mean(1, keepdim=True)
    middle = (light * seen).sum((2, 3), keepdim=True) / total
    spread = (((light - middle) ** 2 * seen).sum((2, 3), keepdim=True) / total).sqrt()
    return torch.cat([((colors - middle) / spread.clamp(min=0.06) / 2).clamp(-2, 2), x[:, 3:]], 1)


class Reader(nn.Module):
    def __init__(self, c=(32, 64, 128, 256), n=(2, 4, 6), kernels=(3, 5, 5), dims=DIMS):
        super().__init__()
        self.shape = dict(c=c, n=n, kernels=kernels, dims=dims)
        self.stem = nn.Sequential(*conv(4, c[0], 3, 2), nn.ReLU())
        self.down = nn.ModuleList(
            nn.Sequential(Block(c[i], c[i + 1], kernels[i], 2), *[Block(c[i + 1], c[i + 1], kernels[i]) for _ in range(n[i])])
            for i in range(3)
        )
        self.looks = Conv(c[3], dims, 1)
        self.code = Conv(c[3], dims, 1, bias=False)
        self.even = nn.BatchNorm2d(dims, affine=False)
        # how much a card must look like one to be one
        self.none = nn.Parameter(torch.tensor(8.0))
        with torch.no_grad():  # (many numbers are added together)
            self.looks.weight.mul_(0.1)

    def forward(self, x):
        """What it looks like, for a picture and what is seen of it (from -1 to 1)."""
        x = self.stem(evened(x))
        for down in self.down:
            x = down(x)
        return x

    def looks_like(self, x, y=None):
        y = self.looks(self(x) if y is None else y)
        # (nothing is told by what is hidden)
        seen = nn.functional.avg_pool2d((x[:, 3:] + 1) / 2, 16)
        return by_part(y * (seen * 4).clamp(max=1))

    def codes(self, x, y=None):
        return by_part(Sign.apply(self.even(self.code(self(x) if y is None else y))))

    def both(self, photos, cards):
        """What some photos look like, and the codes of some cards."""
        y = self(torch.cat([photos, cards]))
        n = len(photos)
        return self.looks_like(photos, y[:n]), self.codes(cards, y[n:])


if __name__ == "__main__":
    total = 0

    def count(layer, _, out):
        global total
        total += out.numel() * layer.kernel_size[0] ** 2 * layer.in_channels // layer.groups

    reader = Reader().eval()
    for m in reader.modules():
        if isinstance(m, nn.Conv2d):
            m.register_forward_hook(count)
    reader.looks_like(torch.zeros(1, 4, HEIGHT, WIDTH))
    print(f"{total / 1e6:.0f} M multiplications, {sum(p.numel() for p in reader.parameters()) / 1e6:.2f} M weights")
