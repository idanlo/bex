"""Archive generators. Entry timestamps are fixed, so output is reproducible."""
import gzip
import io
import lzma
import subprocess
import tarfile
import tempfile
import zipfile
from pathlib import Path
from unittest import mock

import py7zr
import pyzipper
import zstandard

from . import images, web
from .common import paragraph, rng

STAMP = (2026, 11, 3, 14, 20, 0)
EPOCH = 1793704800  # 2026-11-03, for tar members
PASSWORD = b"bex"


def entry(name, method=zipfile.ZIP_DEFLATED):
    info = zipfile.ZipInfo(name, STAMP)
    info.compress_type = method
    info.create_system = 0
    info.external_attr = 0x10 if name.endswith("/") else 0x20
    return info


def make_zip(target, files, folders=()):
    """`files` maps entry name to bytes. `folders` are written as explicit directory entries."""
    with zipfile.ZipFile(target, "w") as z:
        for folder in folders:
            z.writestr(entry(folder), b"")
        for name, data in files.items():
            z.writestr(entry(name), data)


def source_tree(count, root, *key):
    """`count` small source-like files in nested folders under `root` (which may be '')."""
    r = rng("tree", root, count, *key)
    areas = ["src", "src/api", "src/ui/components", "src/ui/hooks", "src/db/migrations", "tests/unit",
             "tests/integration/fixtures", "docs/guides", "scripts", "config/environments/prod"]
    kinds = [("ts", web.typescript), ("py", web.python), ("rs", web.rust), ("json", web.json_text),
             ("md", web.markdown), ("sql", web.sql), ("css", web.css), ("html", web.html_small)]
    files = {}
    for i in range(count):
        extension, make = kinds[i % len(kinds)]
        area = f"{areas[i % len(areas)]}/module-{i // 25 % 40:02d}"
        files[f"{root}{area}/{r.choice(['order', 'route', 'invoice', 'driver', 'depot', 'label'])}_{i:04d}.{extension}"] = \
            make(r, i).encode()
    return files


def database_backup(target, sql_mb, csv_mb):
    """Large compressible text, streamed: about 300 MB compressed."""
    r = rng("backup")
    with zipfile.ZipFile(target, "w") as z:
        with z.open(entry("db-backup/meridian_prod_2026-12-01.sql"), "w", force_zip64=True) as f:
            f.write(b"-- meridian_prod dump, 2026-12-01\nBEGIN;\n")
            written, row = 0, 0
            while written < sql_mb * 1_000_000:
                blob = r.randbytes(60 * 4000).hex()
                chunk = "".join(
                    f"INSERT INTO shipments (id, status, region, token, weight_kg) VALUES ({row + i}, "
                    f"'delivered', 'haifa', '{blob[i * 120:i * 120 + 120]}', {(row + i) % 940});\n"
                    for i in range(4000)).encode()
                f.write(chunk)
                written += len(chunk)
                row += 4000
            f.write(b"COMMIT;\n")
        with z.open(entry("db-backup/audit_log.csv"), "w", force_zip64=True) as f:
            f.write(b"id,when,actor,action,checksum\r\n")
            written, row = 0, 0
            while written < csv_mb * 1_000_000:
                blob = r.randbytes(20 * 5000).hex()
                chunk = "".join(f"{row + i},2026-11-{(row + i) % 30 + 1:02d}T08:00:00Z,user{(row + i) % 377},UPDATE,"
                                f"{blob[i * 40:i * 40 + 40]}\r\n" for i in range(5000)).encode()
                f.write(chunk)
                written += len(chunk)
                row += 5000
        z.writestr(entry("db-backup/RESTORE.txt"), "Restore with: psql -f meridian_prod_2026-12-01.sql\r\n")


def zipcrypto(target, files):
    """Classic ZipCrypto, the only scheme File Explorer opens (macOS's own zip writes it)."""
    with tempfile.TemporaryDirectory() as tmp:
        for name, data in files.items():
            path = Path(tmp, name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        Path(target).unlink(missing_ok=True)
        subprocess.run(["/usr/bin/zip", "-q", "-X", "-r", "-P", PASSWORD.decode(), str(target), *sorted(files)],
                       cwd=tmp, check=True)


def aes(target, files):
    with pyzipper.AESZipFile(target, "w", compression=pyzipper.ZIP_DEFLATED, encryption=pyzipper.WZ_AES) as z:
        z.setpassword(PASSWORD)
        for name, data in files.items():
            z.writestr(name, data)


def cp862(target, files):
    """Hebrew names in the legacy OEM code page and without the UTF-8 flag, as old Windows tools wrote."""
    raw = io.BytesIO()
    placeholders = {f"{i:03d}".ljust(len(name.encode("cp862")), "_"): name for i, name in enumerate(files)}
    make_zip(raw, {p: files[name] for p, name in placeholders.items()})
    data = raw.getvalue()
    for placeholder, name in placeholders.items():
        assert data.count(placeholder.encode()) == 2  # local header and central directory
        data = data.replace(placeholder.encode(), name.encode("cp862"))
    Path(target).write_bytes(data)


def broken_crc(target, files):
    """A stored zip with one byte of the first file flipped: lists fine, fails its CRC check."""
    with zipfile.ZipFile(target, "w") as z:
        for name, data in files.items():
            z.writestr(entry(name, zipfile.ZIP_STORED), data)
    data = bytearray(Path(target).read_bytes())
    data[data.index(next(iter(files.values()))[:40]) + 10] ^= 0xFF
    Path(target).write_bytes(data)


def seven_zip(target, files):
    with mock.patch("py7zr.helpers._time.time", return_value=EPOCH), py7zr.SevenZipFile(target, "w") as z:
        for name, data in files.items():
            z.writestr(data, name)


def tar_bytes(files):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w", format=tarfile.PAX_FORMAT) as t:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size, info.mtime, info.mode = len(data), EPOCH, 0o644
            t.addfile(info, io.BytesIO(data))
    return out.getvalue()


def tars(files):
    """The same tar in three compressions: {suffix: bytes}."""
    tar = tar_bytes(files)
    return {"tar.gz": gzip.compress(tar, 6, mtime=0),
            "tar.xz": lzma.compress(tar, preset=6),
            "tar.zst": zstandard.ZstdCompressor(level=9).compress(tar)}


def pictures(count, w, h, prefix, start=1):
    return {f"{prefix}{start + i:02d}.jpg": images.encoded(images.photo(w, h, f"{prefix}{start + i:02d}".split("/")[-1]),
                                                             "JPEG", quality=80) for i in range(count)}


def notes(count, prefix):
    r = rng("notes", prefix)
    return {f"{prefix}{i:02d}.txt": paragraph(r, 8).encode() for i in range(1, count + 1)}
