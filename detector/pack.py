"""Puts the weights of the networks in one file for the app (see `Networks` in
`picture/src/photo.rs`).

    python pack.py <finder.bin> <placer.bin> <reader.bin> <counter.bin> <out.bin>
"""
import struct, sys

files = [open(path, "rb").read() for path in sys.argv[1:5]]
data = b"HCN1" + b"".join(struct.pack("<I", len(file)) + file for file in files)
open(sys.argv[5], "wb").write(data)
print(len(data), "bytes")
