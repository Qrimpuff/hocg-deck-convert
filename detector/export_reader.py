"""Writes the weights of the model that tells which card is seen, and the codes of the cards, in files
for the app (see `picture/src/reader.rs`).

    python export_reader.py <model.pt> <out.bin> [<hocg_cards.json> <images folder> <codes.bin>]
"""
import json, os, re, sys
import numpy as np
import torch
from export import fused, halves
from model import conv_of
from reader import HEIGHT, WIDTH, MARGIN, Reader


def export(model, out_path):
    shape = model.shape
    out = [b"HCR1", np.array([*shape["c"], *shape["n"], *shape["kernels"], shape["dims"]], "<u2").tobytes()]
    weight, bias = fused(*conv_of(model.stem))
    out.extend([halves(weight.permute(0, 2, 3, 1)), halves(bias)])
    for down in model.down:
        for b in down:
            weight, added = fused(*conv_of(b.around))
            across, bias = fused(*conv_of(b.across))
            out.extend([halves(weight), halves(across), halves(bias + across[:, :, 0, 0] @ added)])
    out.extend([halves(model.looks.weight), halves(model.looks.bias)])
    out.append(halves(model.none[None]))
    data = b"".join(out)
    open(out_path, "wb").write(data)
    print(len(data), "bytes")


def key(img_hash):
    """The same as the keys of the recognition file."""
    h = 0xCBF29CE484222325
    for b in img_hash.encode():
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def main():
    saved = torch.load(sys.argv[1], map_location="cpu")
    model = Reader(**saved["shape"]).eval()
    model.load_state_dict(saved["model"])
    export(model, sys.argv[2])
    if len(sys.argv) < 6:
        return
    from cards import Cards
    from crops import DEVICE, Crops

    cards = Cards(sys.argv[4])
    at = {}
    for i, path in enumerate(cards.paths):
        found = re.search(r"/(img|img_en)/(.*)", path.replace("\\", "/"))
        at[("en" if found[1] == "img_en" else "jp", found[2])] = i
    db = json.load(open(sys.argv[3], encoding="utf8"))
    keys, which, missing = [], [], 0
    for card in db.values():
        for one in card["illustrations"]:
            # (its image hash is of the first one of them there is)
            of = [at[k] for k in (("jp", one["img_path"].get("jp")), ("en", one["img_path"].get("en"))) if k in at]
            missing += not of
            if of:
                keys.append(key(one["img_hash"]))
                which.append(of[0])
    crops = Crops(torch.from_numpy(np.array(cards.images[128])).to(DEVICE), 4)
    model = model.to(DEVICE)
    which = torch.tensor(which, device=DEVICE)
    with torch.no_grad():
        codes = torch.cat([model.codes(crops.clean(which[i : i + 256])) for i in range(0, len(which), 256)])
    bits = np.packbits((codes > 0).cpu().numpy(), 1, "little")
    order = sorted({k: i for i, k in enumerate(keys)}.items())
    open(sys.argv[5], "wb").write(b"".join(k.to_bytes(8, "little") + bits[i].tobytes() for k, i in order))
    print(len(order), "codes,", missing, "without a picture")


if __name__ == "__main__":
    main()
