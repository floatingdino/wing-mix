#!/usr/bin/env python3
"""Sources hash of the wingmix_stems package (M085). Must agree with crates/mix-stems/src/srchash_algo.rs.

FNV-1a 64 over, for each *.py / cascades.json under DIR (recursive, __pycache__ skipped) sorted by relative path
(forward slashes, byte order): relpath bytes, NUL, file bytes, NUL. Prints 16 lowercase hex digits.
usage: srchash.py DIR
"""
import os
import sys


def sources_hash(root):
    files = []
    for dp, dns, fns in os.walk(root):
        dns[:] = [d for d in dns if d != "__pycache__"]
        for f in fns:
            if f.endswith(".py") or f == "cascades.json":
                p = os.path.join(dp, f)
                files.append((os.path.relpath(p, root).replace(os.sep, "/").encode(), p))
    files.sort()
    h = 0xCBF29CE484222325
    for rel, p in files:
        with open(p, "rb") as fh:
            data = rel + b"\0" + fh.read() + b"\0"
        for b in data:
            h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return "%016x" % h


if __name__ == "__main__":
    print(sources_hash(sys.argv[1]))
