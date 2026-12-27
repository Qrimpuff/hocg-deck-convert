"""The model that counts the copies fanned out from under a card, on one of its sides.

It looks at what is next to the side, laid flat with the side upright on the left: 64 rows along the
side, and 256 columns from a bit inside of the card to more than a card away. It is also given the
part of the card itself along this side: a copy has the same along its own, so what is seen at each
place is compared with it, as if the side of a copy was at each of the columns. For each other
column, it tells if the side of a copy is there: the copies are the sum.
"""
import torch
from torch import nn
import torch.nn.functional as F
from model import Block, conv

ROWS, COLUMNS = 64, 256
# from this far inside of the card, to this far outside, in card widths
INSIDE, OUTSIDE = 0.25, 1.35
# what is seen past the ends of the side (in side lengths)
ENDS = 0.04
# the parts of the card along its side whose colors are given (in card widths)
BANDS = ((0.02, 0.06), (0.06, 0.12), (0.12, 0.25))
STEP = 2
# the columns of the part of the card
OWN = round(INSIDE * COLUMNS / (INSIDE + OUTSIDE))
# to compare: the numbers for each place, how much a copy can be moved along the side (in rows of the
# pictures, two at a time), the columns at its side that tell how much it is, and how many rows are
# taken together
LOOKS, MOVED, AT_SIDE, TOGETHER = 16, 6, 10, 4


class Counter(nn.Module):
    def __init__(self, c=(16, 32, 48, 128), n=(1, 2), kernels=(5, 5, 5), far=(1, 2, 4, 8, 1, 2, 4, 8)):
        super().__init__()
        self.shape = dict(c=c, n=n, kernels=kernels, far=far)
        self.look = nn.Sequential(*conv(3, 16, 3, 2), nn.ReLU(), Block(16, 24, 3), nn.Conv2d(24, LOOKS, 1))
        self.stem = nn.Sequential(*conv(3 + 3 * len(BANDS), c[0], 3, 2), nn.ReLU())
        self.down = nn.ModuleList(
            nn.Sequential(Block(c[i], c[i + 1], kernels[i], (2, 1)), *[Block(c[i + 1], c[i + 1], kernels[i]) for _ in range(n[i])])
            for i in range(2)
        )
        self.rows = ROWS // 8
        self.flat = nn.Sequential(*conv((c[2] + OWN // 2) * self.rows, c[3], 1), nn.ReLU())
        self.along = nn.Sequential(*[Along(c[3], kernels[2], step) for step in far])
        self.out = nn.Conv2d(c[3], 1, 1)
        nn.init.constant_(self.out.bias, -3.0)

    def looks(self, x):
        x = self.look(x)
        return x / (1 + x.square().sum(1, keepdim=True)).sqrt()

    def alike(self, image, own):
        """How much each place looks like the card would with its side at each column, moved along
        the side as it fits best: by rows together, for each column of the part of the card."""
        a, b = self.looks(image).permute(0, 2, 3, 1), self.looks(own).permute(0, 2, 1, 3)
        n, rows, columns, _ = a.shape
        wide = b.shape[3]
        a = F.pad(a, (0, 0, wide - 1, 0, MOVED, MOVED))
        at = torch.arange(columns, device=a.device)[:, None] + torch.arange(wide, device=a.device)[None]
        at = at * wide + torch.arange(wide, device=a.device)[None]
        moved = []
        for i in range(2 * MOVED + 1):
            each = a[:, i : i + rows].flatten(0, 1) @ b.flatten(0, 1)  # (all the columns with all the ones of the card)
            moved.append(each.flatten(1)[:, at.view(-1)].view(n, rows, columns, wide))
        moved = torch.stack(moved, 1)
        best = moved.detach()[..., -AT_SIDE:].mean((2, 4)).argmax(1)
        best = moved.gather(1, best[:, None, None, :, None].expand(-1, -1, rows, -1, wide))[:, 0]
        return best.view(n, rows // TOGETHER, TOGETHER, columns, wide).mean(2)

    def forward(self, x):
        image, own = x[..., :COLUMNS], x[..., COLUMNS:]
        bands = []
        for low, high in BANDS:
            first, last = (round((INSIDE - v) * COLUMNS / (INSIDE + OUTSIDE)) for v in (high, low))
            bands.append(own[..., first:last].mean(3, keepdim=True).expand_as(image))
        alike = self.alike(image, own)
        x = self.stem(torch.cat([image, *bands], 1))
        for down in self.down:
            x = down(x)
        # (all the rows of a column together, row by row)
        b, c, h, w = x.shape
        x = torch.cat([x, alike.permute(0, 3, 1, 2)], 1).permute(0, 2, 1, 3).reshape(b, -1, 1, w)
        return self.out(self.along(self.flat(x)))[:, 0, 0]


class Along(nn.Module):
    """Around each column, up to further away (a channel at a time), then across the channels."""

    def __init__(self, c, k, step):
        super().__init__()
        self.around = nn.Sequential(
            nn.Conv2d(c, c, (1, k), 1, (0, k // 2 * step), (1, step), c, bias=False), nn.BatchNorm2d(c)
        )
        self.across = nn.Sequential(*conv(c, c, 1), nn.ReLU())

    def forward(self, x):
        return x + self.across(self.around(x))


if __name__ == "__main__":
    total = 0

    def count(layer, _, out):
        global total
        total += out.numel() * layer.kernel_size[0] * layer.kernel_size[1] * layer.in_channels // layer.groups

    model = Counter().eval()
    for m in model.modules():
        if isinstance(m, nn.Conv2d):
            m.register_forward_hook(count)
    print(model(torch.zeros(1, 3, ROWS, COLUMNS + OWN)).shape)
    print(f"{total / 1e6:.0f} M multiplications, {sum(p.numel() for p in model.parameters()) / 1e6:.2f} M weights")
