"""Shared state: output root, manifest, timestamps and deterministic text."""
import hashlib
import random
import zlib
from pathlib import Path

FONT_DIR = "/System/Library/Fonts/Supplemental/"
SANS = FONT_DIR + "Arial.ttf"  # has Hebrew glyphs
SANS_BOLD = FONT_DIR + "Arial Bold.ttf"

PALETTE = ["#1F5FBF", "#C2410C", "#15803D", "#7E22CE", "#B91C1C", "#0F766E",
           "#A16207", "#BE185D", "#4338CA", "#4D7C0F", "#0369A1", "#6D28D9"]


def rng(*key):
    """A Random seeded by a stable hash of `key` (never Python's salted hash())."""
    return random.Random(zlib.crc32("|".join(map(str, key)).encode("utf-8")))


def rel(days_ago, clock="10:00:00"):
    """Timestamp relative to the day the VM side runs, so date groups stay testable."""
    return f"rel:{days_ago}:{clock}"


def at(iso):
    """Fixed local timestamp, e.g. 2024-07-12T10:11:12."""
    return f"abs:{iso}"


class Seed:
    """The output folder plus one manifest row per file (path, size, sha256, when, motw)."""

    def __init__(self, root):
        self.root = Path(root)
        self.rows = {}

    def path(self, name, when, motw=False):
        """Registers `name` (relative, forward slashes) and returns the file to write."""
        target = self.root / name
        target.parent.mkdir(parents=True, exist_ok=True)
        assert name not in self.rows, f"duplicate seed file {name}"
        self.rows[name] = (when, motw)
        return target

    def write(self, name, when, data, motw=False):
        self.path(name, when, motw).write_bytes(data)

    def text(self, name, when, text, motw=False, encoding="utf-8", newline="\r\n"):
        self.write(name, when, text.replace("\n", newline).encode(encoding), motw)

    def write_manifest(self, name):
        """TSV, one per section, read by seed-vm.ps1: path, bytes, sha256, when, motw."""
        lines = []
        for path in sorted(self.rows):
            when, motw = self.rows[path]
            digest = hashlib.sha256()
            size = 0
            with open(self.root / path, "rb") as f:
                while chunk := f.read(1 << 20):
                    digest.update(chunk)
                    size += len(chunk)
            lines.append(f"{path}\t{size}\t{digest.hexdigest()}\t{when}\t{int(motw)}\n")
        out = self.root.parent / "manifest" / f"{name}.tsv"
        out.parent.mkdir(exist_ok=True)
        out.write_text("".join(lines), encoding="utf-8", newline="")
        return len(lines), sum(int(line.split("\t")[1]) for line in lines)


SUBJECTS = ["The routing team", "Warehouse operations", "The Haifa depot", "Our carrier partner",
            "The finance group", "Customer support", "The pilot fleet", "Each regional lead",
            "The integration service", "Procurement", "The night shift", "The planning committee"]
VERBS = ["reviewed", "consolidated", "reduced", "documented", "rescheduled", "approved",
         "measured", "migrated", "audited", "forecast", "renegotiated", "automated"]
OBJECTS = ["the outbound schedule", "last quarter's fuel spend", "the container backlog",
           "the customs paperwork", "the driver onboarding plan", "the billing exceptions",
           "the loading dock layout", "the temperature logs", "the service-level targets",
           "the spare parts inventory", "the returns process", "the network share permissions"]
TAILS = ["ahead of the winter peak", "without adding headcount", "after two failed audits",
         "to keep delivery times under 48 hours", "using the figures from the May review",
         "so that every site reports the same numbers", "while the old system was still running",
         "and shared the results with the board", "at roughly half the expected cost",
         "before the contract renewal in October"]


def sentence(r):
    return f"{r.choice(SUBJECTS)} {r.choice(VERBS)} {r.choice(OBJECTS)} {r.choice(TAILS)}."


def paragraph(r, n=5):
    return " ".join(sentence(r) for _ in range(n))


HEBREW = ["צוות התפעול עדכן את לוח המשלוחים לשבוע הבא.",
          "הדוח הרבעוני נשלח להנהלה ביום ראשון בבוקר.",
          "יש לאשר את החשבונית לפני סוף החודש.",
          "המחסן בחיפה יהיה סגור בערב החג.",
          "נא לשמור עותק חתום של ההסכם בתיקייה המשותפת.",
          "הפגישה עם הספק נדחתה לשעה 14:30."]
