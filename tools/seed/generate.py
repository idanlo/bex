#!/usr/bin/env python3
"""Generates the Mac side of the Bex test corpus (see docs/testing/seed-corpus.md).

    uv venv <venv> && uv pip install --python <venv>/bin/python -r tools/seed/requirements.txt
    <venv>/bin/python tools/seed/generate.py [--out DIR] [--only Downloads Pictures ...]

Output is reproducible: random data is seeded and embedded timestamps are fixed. Each section is
rebuilt from scratch and gets manifest/<section>.tsv, which seed-vm.ps1 uses to set times and verify.
"""
import argparse
import shutil
import time
from pathlib import Path

from seedlib import downloads, library
from seedlib.common import Seed

SECTIONS = {"Downloads": downloads.build, "Documents": library.documents, "Pictures": library.pictures,
            "Desktop": library.desktop, "Videos": library.videos, "Music": library.music, "ops": library.ops}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=Path.home() / ".cache/bex/seed")
    parser.add_argument("--only", nargs="+", choices=SECTIONS, default=list(SECTIONS))
    args = parser.parse_args()
    for name in args.only:
        start = time.monotonic()
        folder = args.out / name
        shutil.rmtree(folder, ignore_errors=True)
        seed = Seed(folder)
        SECTIONS[name](seed)
        count, size = seed.write_manifest(name)
        print(f"{name}: {count} files, {size:,} bytes, {time.monotonic() - start:.1f}s", flush=True)


if __name__ == "__main__":
    main()
