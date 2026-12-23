#!/usr/bin/env python3
"""Opens the generated documents with independent readers and asserts the facts in seed-corpus.md.

    <venv>/bin/python tools/seed/check_documents.py [--seed DIR]
"""
import argparse
import csv
import json
import tarfile
import zipfile
from pathlib import Path

import openpyxl
import py7zr
import pypdf
import pyzipper
from docx import Document
from PIL import Image
from pptx import Presentation

from seedlib.office import BOARD_TOPICS

Image.MAX_IMAGE_PIXELS = None
PDFS = {"Invoice-INV-20418.pdf": (1, 0, "INV-20418"), "Onboarding-Handbook-2026.pdf": (12, 6, "Page 7 of 12"),
        "Network-Operations-Manual-v7.pdf": (300, 146, "MANUAL-PAGE-0147"),
        "Market-Overview-Q2-charts-and-photos.pdf": (6, 0, "Bar chart"),
        "Warehouse-Floorplan-A3-landscape.pdf": (2, 1, "sheet 2 of 2"), "הסכם שכירות 2026.pdf": (3, 1, "2"),
        "Bank-Statement-2026-11-password-bex.pdf": (2, 1, "Unlocked page 2 of 2")}
IMAGES = {"photo-0042 8000x6000.jpg": (8000, 6000, 1), "IMG_3107-exif-orientation-6.jpg": (3000, 2000, 1),
          "logo-transparent-1200x600.png": (1200, 600, 1), "Screenshot full page 1200x14000.png": (1200, 14000, 1),
          "Screenshot 2026-12-22 101502.png": (1440, 900, 1), "loading-demo-24-frames.gif": (480, 270, 24),
          "product-shot-1600x1200.webp": (1600, 1200, 1), "label-scan-1024x768.bmp": (1024, 768, 1),
          "fax-3-pages.tiff": (1240, 1754, 3), "brochure-cmyk-1800x1200.jpg": (1800, 1200, 1),
          "courtyard-1920x1080.avif": (1920, 1080, 1), "status-icon-16x16.png": (16, 16, 1), "favicon.ico": (256, 256, 1)}
DECKS = {"Q3-Board-Deck.pptx": 30, "Kickoff-Agenda-4x3.pptx": 3, "Sales-Training-with-notes.pptx": 8}
ZIPS = {"invoices-november.zip": 6, "portal-frontend-5000-files.zip": 5000, "offsite-photos-single-folder.zip": 13,
        "scanned-receipts-loose-files.zip": 9, "db-backup-2026-12-01.zip": 3, "מסמכים ותמונות 📸.zip": 5,
        "legacy-hebrew-names-cp862.zip": 3, "suspicious-attachment-path-traversal.zip": 6, "archive-of-archives.zip": 2}


def check_downloads(d):
    for name, (pages, index, marker) in PDFS.items():
        reader = pypdf.PdfReader(d / name)
        if reader.is_encrypted:
            assert reader.decrypt("bex"), name
        assert len(reader.pages) == pages and marker in reader.pages[index].extract_text(), name
        print(f"{name}: {pages} pages, page {index + 1} says {marker!r}")
    for name, slides in DECKS.items():
        deck = Presentation(d / name)
        titles = [s.shapes.title.text for s in deck.slides]
        assert len(titles) == slides and all(t.startswith(f"Slide {i} - ") for i, t in enumerate(titles, 1)), name
        print(f"{name}: {slides} slides, {deck.slide_width / 914400:.2f}x{deck.slide_height / 914400:.2f} in, last {titles[-1]!r}")
    deck = Presentation(d / "Q3-Board-Deck.pptx")
    assert [s.shapes.title.text for s in deck.slides] == [f"Slide {i} - {t}" for i, t in enumerate(BOARD_TOPICS, 1)]
    print("  charts on", [i for i, s in enumerate(deck.slides, 1) if any(x.has_chart for x in s.shapes)],
          "tables on", [i for i, s in enumerate(deck.slides, 1) if any(x.has_table for x in s.shapes)],
          "pictures on", [i for i, s in enumerate(deck.slides, 1) if any(x.shape_type == 13 for x in s.shapes)])
    notes = [s.notes_slide.notes_text_frame.text for s in Presentation(d / "Sales-Training-with-notes.pptx").slides]
    assert all(n.startswith(f"NOTE {i}:") for i, n in enumerate(notes, 1))

    doc = Document(d / "Statement-of-Work-Automation.docx")
    heads = [p.text for p in doc.paragraphs if p.style.name == "Heading 1"]
    assert len(heads) == 6 and len(doc.tables) == 1 and len(doc.inline_shapes) == 1
    print(f"Statement-of-Work-Automation.docx: {len(heads)} sections, 1 table, 1 picture")
    book = openpyxl.load_workbook(d / "Fleet-Costs-2025.xlsx", data_only=True)
    print(f"Fleet-Costs-2025.xlsx: {[(s.title, s.max_row, s.max_column) for s in book]}, Summary!B8 = {book['Summary']['B8'].value:,.2f}")

    with open(d / "orders-export-2026-12.csv", newline="") as f:
        assert sum(1 for _ in csv.reader(f)) == 100_001
    events = json.loads((d / "telemetry-events-full.json").read_text("utf-8"))["events"]
    with open(d / "gateway-service-2026-12-21.log", "rb") as f:
        lines = sum(1 for _ in f)
    print(f"orders-export: 100,000 rows; telemetry: {len(events):,} events; log: {lines:,} lines")

    for name, (w, h, frames) in IMAGES.items():
        with Image.open(d / name) as img:
            img.load()
            assert img.size == (w, h) and getattr(img, "n_frames", 1) == frames, (name, img.size)
    assert Image.open(d / "IMG_3107-exif-orientation-6.jpg").getexif()[0x0112] == 6
    print(f"{len(IMAGES)} images decode at their stated sizes")


def check_archives(d):
    for name, entries in ZIPS.items():
        with zipfile.ZipFile(d / name) as z:
            assert len(z.namelist()) == entries, (name, len(z.namelist()))
            assert z.testzip() is None, name
            print(f"{name}: {entries} entries, {sum(i.file_size for i in z.infolist()):,} bytes unpacked")
    for name in ("payroll-2025-password-bex.zip", "contracts-aes256-password-bex.zip"):
        with pyzipper.AESZipFile(d / name) as z:
            files = [n for n in z.namelist() if not n.endswith("/")]
            assert all(z.read(n, pwd=b"bex") for n in files)
            print(f"{name}: opens with 'bex', {files}")
    with zipfile.ZipFile(d / "export-damaged-crc.zip") as z:
        assert z.testzip() == "export-01.txt"
    trees = []
    for suffix in ("tar.gz", "tar.xz", "tar.zst"):
        data = (d / f"route-engine-2.1.{suffix}")
        if suffix == "tar.zst":
            import io
            import zstandard
            data = io.BytesIO(zstandard.ZstdDecompressor().stream_reader(data.read_bytes()).read())
            tar = tarfile.open(fileobj=data)
        else:
            tar = tarfile.open(data)
        trees.append({m.name: m.size for m in tar if m.isfile()})
    with py7zr.SevenZipFile(d / "route-engine-2.1.7z") as z:
        trees.append({f.filename: f.uncompressed for f in z.list() if not f.is_directory})
    assert all(t == trees[0] for t in trees)
    print(f"route-engine-2.1.*: {len(trees[0])} files, {sum(trees[0].values()):,} bytes unpacked, same in all four")


def check_pictures(d):
    files = [p for p in d.rglob("*") if p.is_file()]
    for p in files:
        with Image.open(p) as img:
            assert 0.9e6 < img.width * img.height < 4.2e6, (p, img.size)
    print(f"Pictures: {len(files)} images, all 1-4 MP")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=Path, default=Path.home() / ".cache/bex/seed")
    seed = parser.parse_args().seed
    check_downloads(seed / "Downloads")
    check_archives(seed / "Downloads")
    check_pictures(seed / "Pictures")
    documents = list((seed / "Documents").rglob("*"))
    for path in documents:
        if path.suffix == ".pdf":
            assert pypdf.PdfReader(path).pages, path
        elif path.suffix == ".pptx":
            assert Presentation(path).slides, path
        elif path.suffix == ".docx":
            assert Document(path).paragraphs, path
    depth = max(len(p.relative_to(seed / "Documents").parts) for p in documents if p.is_file())
    print(f"Documents: {sum(p.is_file() for p in documents)} files, deepest file at level {depth}, all PDF/PPTX/DOCX open")


if __name__ == "__main__":
    main()
