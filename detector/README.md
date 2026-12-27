# Networks to read photos of cards

Four small networks read the photos in the app (`picture/src/photo.rs`):

| | what it does | |
|---|---|---|
| finder | finds what can be seen of each card, and about where its corners are | `model.py`, `train.py`, `scenes.py` |
| placer | tells where the corners are exactly | `placer.py`, `train_placer.py`, `crops.py` |
| reader | tells which card it is, from any part of it that can be seen | `reader.py`, `train_reader.py`, `crops.py`, `people.py` |
| counter | counts the copies fanned out from under a card | `counter.py`, `train_counter.py`, `fans.py` |

They are trained on made pictures only, from the images of the cards. No photo is used to train them.

The scripts need Python with PyTorch, NumPy and OpenCV, and a graphics card to train. Each one tells how to
run it at its top. The trained weights are in `weights/`.

## New cards

The reader compares a card with a code of each known one (352 bytes for an illustration). A new card
only needs its code, the networks are not trained again. The assets CLI (hocg-fan-sim-assets) makes the
codes with the images of the cards, and the app loads the published ones. A card without a code is not
recognized in photos.

## After a training

```sh
python export.py weights/finder.pt finder.bin
python export_placer.py weights/placer.pt placer.bin
python export_reader.py weights/reader.pt reader.bin
python export_counter.py weights/counter.pt counter.bin
python pack.py finder.bin placer.bin reader.bin counter.bin ../public/assets/networks.bin
```

The codes only go with the reader they were made with. The assets CLI needs the weights of a new reader,
and a new version of its file, that the app then loads (`card_codes::FILE_NAME`, and in `sw.js`):

```sh
python export_coder.py weights/reader.pt <hocg-fan-sim-assets>/cli/src/card_code.bin
```

To test a reader before that, make its codes here:

```sh
# once, and after the images change: the images of the cards in one file
python cards.py <images folder>... <cards folder>
python export_reader.py weights/reader.pt reader.bin <hocg_cards.json> <cards folder> codes.bin
```

The training of the reader also needs to know what is in front on each artwork, once: `python people.py
<cards folder>`. A larger reader learns much faster from a smaller one than from nothing: `widen.py` makes
the weights to start from.
