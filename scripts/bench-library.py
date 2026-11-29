#!/usr/bin/env python3
"""Write a synthetic music library for docs/benchmarks.md.

ROOT gets ARTISTS artist folders, each holding ALBUMS album folders of TRACKS
FLAC files and a cover.jpg, named from the system word list with a fixed seed.
The files are sparse, with sizes typical of FLAC tracks and covers, so the
library takes almost no disk; they carry no audio, so nothing can read their
tags or headers. Prints a few "artist album" queries that name one album each.

    scripts/bench-library.py ROOT ARTISTS ALBUMS TRACKS
"""

import os
import random
import sys

root, artists, albums, tracks = sys.argv[1], *map(int, sys.argv[2:5])
rng = random.Random(1)
words = [w for w in (line.strip() for line in open("/usr/share/dict/words")) if w.isalpha() and 4 <= len(w) <= 9]


def title(n):
    return " ".join(rng.choice(words).capitalize() for _ in range(n))


def sparse(path, size):
    with open(path, "wb"):
        pass
    os.truncate(path, size)


queries = []
for _ in range(artists):
    artist = title(2)
    for _ in range(albums):
        album = title(rng.randint(1, 3))
        folder = os.path.join(root, artist, f"{1970 + rng.randint(0, 55)} - {album}")
        os.makedirs(folder, exist_ok=True)
        for t in range(1, tracks + 1):
            sparse(os.path.join(folder, f"{t:02d} - {title(rng.randint(1, 4))}.flac"), rng.randint(15, 60) << 20)
        sparse(os.path.join(folder, "cover.jpg"), rng.randint(200, 900) << 10)
        if rng.random() < 0.0005:
            queries.append(f"{artist.split()[0]} {album.split()[0]}")
print("\n".join(queries))
