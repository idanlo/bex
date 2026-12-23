"""C:\\Users\\<user>\\Downloads: known files, one of every type Bex previews or extracts.

Files that must be copied from Windows itself (exe, ttf, lnk) are made by seed-vm.ps1.
"""
import io
import json
import subprocess

from PIL import Image, ImageDraw

from . import archives, images, media, office, pdfs, web
from .common import HEBREW, paragraph, rel, rng, sentence

MANUAL = "Network-Operations-Manual-v7.pdf"
LONG_NAME = ("Minutes of the joint steering committee meeting on warehouse automation, network share migration "
             "and carrier onboarding - final version with comments from all departments - approved for distribution.txt")


def build(seed):
    pdf(seed)
    office_files(seed)
    data_and_text(seed)
    pages(seed)
    pictures(seed)
    archive_files(seed)
    clips(seed)
    misc(seed)


def pdf(seed):
    pdfs.invoice(seed.path("Invoice-INV-20418.pdf", rel(0, "09:12:40"), motw=True), "INV-20418", "Halden Retail Group", "2026-12-20")
    pdfs.numbered(seed.path("Onboarding-Handbook-2026.pdf", rel(1, "16:05:11")), "Onboarding Handbook", 12)
    pdfs.manual(seed.path(MANUAL, rel(47, "11:30:00")), "Network Operations Manual v7", 300)
    pdfs.charts(seed.path("Market-Overview-Q2-charts-and-photos.pdf", rel(9, "13:44:02")), "Market Overview Q2")
    pdfs.floorplan(seed.path("Warehouse-Floorplan-A3-landscape.pdf", rel(33, "08:20:00")), "Warehouse Floorplan")
    pdfs.hebrew(seed.path("הסכם שכירות 2026.pdf", rel(5, "18:01:09")), "הסכם שכירות")
    pdfs.locked(seed.path("Bank-Statement-2026-11-password-bex.pdf", rel(20, "07:55:00")), "Bank Statement November", "bex")
    complete = seed.root / "Onboarding-Handbook-2026.pdf"
    seed.write("Scan_2026-03-14_incomplete.pdf", rel(284, "12:00:00"), complete.read_bytes()[:9000])


def office_files(seed):
    office.board_deck(seed.path("Q3-Board-Deck.pptx", rel(0, "11:38:25")))
    office.small_deck(seed.path("Kickoff-Agenda-4x3.pptx", rel(65, "09:00:00")))
    office.notes_deck(seed.path("Sales-Training-with-notes.pptx", rel(12, "15:21:00")), "Sales Training", 8)
    office.word(seed.path("Statement-of-Work-Automation.docx", rel(1, "10:47:33"), motw=True), "Statement of Work: Warehouse Automation", 6)
    office.word(seed.path("Cover-Letter-Carrier-Tender.docx", rel(150, "17:15:00")), "Carrier Tender Cover Letter", 1, picture=False)
    office.word_hebrew(seed.path("סיכום פגישה.docx", rel(3, "12:12:12")), "סיכום פגישה")
    office.fleet_workbook(seed.path("Fleet-Costs-2025.xlsx", rel(2, "14:09:50")))
    office.small_workbook(seed.path("Expense-Report-November.xlsx", rel(22, "19:40:00")), "Expense Report November", 60)
    office.legacy_workbook(seed.path("Tariffs-2009.xls", rel(700, "10:00:00")))
    seed.text("Return-Policy.rtf", rel(410, "10:30:00"),
              r"{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}{\colortbl;\red31\green95\blue191;}\f0\fs40\cf1\b Return Policy\b0\par"
              r"\cf0\fs22 " + paragraph(rng("rtf"), 5) + r"\par}")


def data_and_text(seed):
    r = rng("csv")
    statuses = ["delivered", "in transit", "delayed", "returned"]
    rows = "".join(f"{i},2026-{i % 12 + 1:02d}-{i % 28 + 1:02d},CUST-{r.randint(1, 4000):05d},{r.choice(statuses)},"
                   f"{r.randint(1, 40)},{r.randint(500, 900000) / 100:.2f}\r\n" for i in range(1, 100_001))
    seed.write("orders-export-2026-12.csv", rel(0, "08:03:17"), ("order_id,date,customer,status,items,total\r\n" + rows).encode())

    seed.text("app-settings.json", rel(6, "20:20:20"), json.dumps({
        "theme": "system", "language": "en-US", "window": {"width": 1280, "height": 800, "maximized": False},
        "recentFolders": ["C:\\Work", "\\\\fileserver\\shared"], "autosaveMinutes": 5, "telemetry": False}, indent=2) + "\n")
    r = rng("telemetry")
    kinds = ["temperature", "door", "gps", "fuel", "speed"]
    with open(seed.path("telemetry-events-full.json", rel(15, "03:00:00")), "w", encoding="utf-8", newline="") as f:
        f.write('{"source":"fleet-gateway","events":[\n')
        written, i = 0, 0
        while written < 40_000_000:
            line = (f'{{"id":{i},"vehicle":"MF-{r.randint(1, 120):03d}","kind":"{r.choice(kinds)}","at":{1766000000 + i * 7},'
                    f'"value":{r.randint(-2000, 9000) / 100},"tags":["fleet","site-{i % 9}"],"ok":true}},\n')
            f.write(line)
            written += len(line)
            i += 1
        f.write(f'{{"id":{i},"kind":"end"}}\n]}}\n')

    r = rng("log")
    levels = ["INFO "] * 12 + ["DEBUG"] * 6 + ["WARN "] * 2 + ["ERROR"]
    messages = [f"{r.choice(['router', 'billing', 'gateway', 'scanner', 'auth'])}: {sentence(r)}" for _ in range(400)]
    with open(seed.path("gateway-service-2026-12-21.log", rel(2, "23:59:58")), "w", encoding="utf-8", newline="") as f:
        written, line_number = 0, 0
        while written < 150_000_000:
            chunk = []
            for _ in range(5000):
                line_number += 1
                ms = line_number * 57
                chunk.append(f"2026-12-21 {ms // 3600000 % 24:02d}:{ms // 60000 % 60:02d}:{ms // 1000 % 60:02d}.{ms % 1000:03d} "
                             f"{r.choice(levels)} [worker-{r.randint(1, 16):02d}] #{line_number:07d} {r.choice(messages)}\r\n")
            block = "".join(chunk)
            f.write(block)
            written += len(block)

    seed.text("README-migration.md", rel(4, "09:30:00"), web.markdown(rng("md"), 1))
    seed.text("meeting-notes-utf8.txt", rel(0, "10:15:00"), "Meeting notes (UTF-8)\n\n" + "\n".join(
        f"- {sentence(rng('txt', i))}" for i in range(30)) + "\nשלום, café, naïve, 日本語, 🚚\n")
    seed.text("contacts-export-utf16.txt", rel(88, "10:00:00"), web.hebrew_text("אנשי קשר - UTF-16 LE with BOM"), encoding="utf-16")
    seed.text("רשימת ציוד windows-1255.txt", rel(380, "10:00:00"), web.hebrew_text("רשימת ציוד (Windows-1255)"), encoding="cp1255")
    seed.text(LONG_NAME, rel(77, "10:10:00"), "This file has a very long name.\n\n" + paragraph(rng("long"), 10) + "\n")

    code = [("route_planner.rs", 1, web.rust), ("import_orders.py", 8, web.python), ("ordersClient.ts", 8, web.typescript),
            ("Cargo.toml", 19, web.toml), ("theme-dark.css", 40, web.css), ("add-invoices-table.sql", 52, web.sql),
            ("Reset-Printer.ps1", 120, web.powershell), ("nightly-backup.bat", 340, web.batch)]
    long_files = {"route_planner.rs": 60, "import_orders.py": 12}  # modules joined, for scrolling and highlighting tests
    for name, age, make in code:
        r = rng("code", name)
        text = "\n\n".join(make(r, i) for i in range(1, long_files.get(name, 1) + 1))
        seed.text(name, rel(age, "15:45:00"), text, newline="\r\n" if name.endswith(".bat") else "\n")


def pages(seed):
    seed.text("Release Notes 4.2.html", rel(1, "12:30:00"), web.release_notes(rng("notes42")))
    seed.text("order-status-script-test.html", rel(10, "12:00:00"), web.SCRIPT_PAGE)
    seed.text("weekly-newsletter-remote-test.html", rel(17, "06:00:00"), web.REMOTE_PAGE)
    seed.text("Travel Itinerary/index.html", rel(140, "21:00:00"), web.ITINERARY)
    seed.text("Travel Itinerary/assets/style.css", rel(140, "21:00:00"), web.ITINERARY_CSS)
    seed.write("Travel Itinerary/assets/itinerary-photo.jpg", rel(140, "21:00:00"),
               images.encoded(images.photo(1280, 720, "itinerary-photo.jpg"), "JPEG", quality=85))


def pictures(seed):
    def save(name, when, img, fmt, **options):
        img.save(seed.path(name, when), fmt, **options)

    icon = Image.new("RGB", (16, 16), "#1F5FBF")
    ImageDraw.Draw(icon).rectangle((4, 4, 11, 11), fill="#F28C28")
    save("status-icon-16x16.png", rel(210), icon, "PNG")
    logo = images.label(Image.new("RGB", (64, 64), "#8E44AD"), "logo", "64")
    save("logo-64x64.png", rel(210, "10:00:05"), logo, "PNG")
    icon_big = images.label(Image.new("RGBA", (256, 256), "#2E9E6B"), "icon", "256")
    save("favicon.ico", rel(211), icon_big, "ICO", sizes=[(16, 16), (32, 32), (48, 48), (256, 256)])

    save("photo-0042 8000x6000.jpg", rel(0, "07:44:31"), images.photo(8000, 6000, "photo-0042"), "JPEG", quality=88,
         exif=images.exif("2026-12-22T17:20:00"))
    # Stored sideways: raw pixels are 3000x2000, viewers that honour EXIF show an upright 2000x3000.
    upright = images.photo(2000, 3000, "IMG_3107 upright")
    save("IMG_3107-exif-orientation-6.jpg", rel(6, "18:18:18"), upright.transpose(Image.Transpose.ROTATE_90), "JPEG", quality=88,
         exif=images.exif("2026-12-17T18:18:18", orientation=6))
    clear = Image.new("RGBA", (1200, 600), (0, 0, 0, 0))
    ImageDraw.Draw(clear).ellipse((60, 60, 1140, 540), fill=(31, 95, 191, 130))
    save("logo-transparent-1200x600.png", rel(28), images.label(clear, "transparent PNG", "1200x600"), "PNG")
    save("Screenshot full page 1200x14000.png", rel(1, "09:09:09"), images.screenshot(1200, 14000, "Full page capture"), "PNG", optimize=True)
    save("Screenshot 2026-12-22 101502.png", rel(1, "10:15:02"), images.screenshot(1440, 900, "Screenshot 2026-12-22 101502"), "PNG")
    media.animated_gif(seed.path("loading-demo-24-frames.gif", rel(73)), "loading-demo.gif")
    save("product-shot-1600x1200.webp", rel(36), images.photo(1600, 1200, "product-shot.webp"), "WEBP", quality=82)
    save("label-scan-1024x768.bmp", rel(520), images.photo(1024, 768, "label-scan.bmp"), "BMP")
    fax = [images.photo(1240, 1754, f"fax page {n} of 3") for n in (1, 2, 3)]
    save("fax-3-pages.tiff", rel(610), fax[0], "TIFF", save_all=True, append_images=fax[1:], compression="tiff_lzw")
    save("brochure-cmyk-1800x1200.jpg", rel(95), images.photo(1800, 1200, "brochure CMYK").convert("CMYK"), "JPEG", quality=85)
    save("courtyard-1920x1080.avif", rel(58), images.photo(1920, 1080, "courtyard.avif"), "AVIF", quality=70)
    seed.text("org-chart.svg", rel(44), web.ORG_CHART, newline="\n")
    heic = seed.path("IMG_4821.heic", rel(13, "16:16:16"))
    source = heic.with_suffix(".tmp.jpg")
    images.photo(2016, 1512, "IMG_4821.heic").save(source, "JPEG", quality=92)
    subprocess.run(["/usr/bin/sips", "-s", "format", "heic", str(source), "--out", str(heic)], check=True, stdout=subprocess.DEVNULL)
    source.unlink()


def archive_files(seed):
    r = rng("small-zip")
    november = {"summary.csv": b"invoice\r\nINV-20111\r\nINV-20112\r\nINV-20113\r\nINV-20114\r\nINV-20115\r\n"}
    for i in range(1, 6):
        page = io.BytesIO()
        pdfs.invoice(page, f"INV-2011{i}", "Brightwater Foods", f"2026-11-{i * 5:02d}")
        november[f"INV-2011{i}.pdf"] = page.getvalue()
    archives.make_zip(seed.path("invoices-november.zip", rel(3, "08:30:00"), motw=True), november)
    archives.make_zip(seed.path("portal-frontend-5000-files.zip", rel(7, "13:13:13"), motw=True),
                      archives.source_tree(5000, "portal-frontend/", "5k"))
    archives.make_zip(seed.path("offsite-photos-single-folder.zip", rel(24)),
                      archives.pictures(12, 1280, 960, "Offsite Photos/offsite-"), folders=["Offsite Photos/"])
    archives.make_zip(seed.path("scanned-receipts-loose-files.zip", rel(26)),
                      {**archives.pictures(8, 900, 1200, "receipt-"), "index.txt": b"8 receipts\r\n"})
    archives.database_backup(seed.path("db-backup-2026-12-01.zip", rel(16, "02:15:00")), 620, 230)
    archives.make_zip(seed.path("מסמכים ותמונות 📸.zip", rel(11)), {
        "מסמכים/חוזה.txt": HEBREW[0].encode(), "מסמכים/דוח רבעוני.txt": HEBREW[1].encode(),
        "תמונות 📸/חוף הים 🌊.jpg": images.encoded(images.photo(800, 600, "beach in zip"), "JPEG", quality=80),
        "🚚 משלוחים/רשימה.csv": "מספר,סטטוס\r\n1,נמסר\r\n".encode("utf-8-sig"), "קרא אותי.txt": HEBREW[4].encode()})
    archives.cp862(seed.path("legacy-hebrew-names-cp862.zip", rel(640)), {
        "חשבונית.txt": b"invoice\r\n", "הזמנות.txt": b"orders\r\n", "מלאי.txt": b"stock\r\n"})
    secret = {"payroll/salaries-2025.csv": b"employee,salary\r\nE-001,1000\r\nE-002,1200\r\n", "payroll/README.txt": b"Password was bex.\r\n"}
    archives.zipcrypto(seed.path("payroll-2025-password-bex.zip", rel(30)), secret)
    archives.aes(seed.path("contracts-aes256-password-bex.zip", rel(31)), secret)
    archives.make_zip(seed.path("suspicious-attachment-path-traversal.zip", rel(29), motw=True), {
        "readme.txt": b"The other entries try to escape the extraction folder.\r\n", "../evil.txt": b"EVIL parent\r\n",
        "docs/../../evil-nested.txt": b"EVIL nested\r\n", "..\\evil-backslash.txt": b"EVIL backslash\r\n",
        "/evil-absolute.txt": b"EVIL absolute\r\n", "C:/evil-drive.txt": b"EVIL drive\r\n"})
    archives.broken_crc(seed.path("export-damaged-crc.zip", rel(90)), archives.notes(3, "export-"))
    inner = seed.root / "invoices-november.zip"
    archives.make_zip(seed.path("archive-of-archives.zip", rel(55)), {
        "2026/invoices-november.zip": inner.read_bytes(), "2026/notes.txt": b"One zip inside another.\r\n"})
    tree = archives.source_tree(600, "route-engine-2.1/", "medium")
    for i in range(1, 21):  # 600 small files plus 20 half-megabyte tables
        table = "".join(f"{n},{r.randint(1, 999999)},{r.randint(1, 940)}\n" for n in range(34_000))
        tree[f"route-engine-2.1/data/distances-{i:02d}.csv"] = f"from,to,km\n{table}".encode()
    archives.seven_zip(seed.path("route-engine-2.1.7z", rel(48)), tree)
    for suffix, data in archives.tars(tree).items():
        seed.write(f"route-engine-2.1.{suffix}", rel(48, "10:05:00"), data)
    seed.write("SetupTools-5.1.zip.crdownload", rel(0, "09:58:00"),
               (seed.root / "offsite-photos-single-folder.zip").read_bytes()[:700_000])


def clips(seed):
    media.video(seed.path("warehouse-tour.mp4", rel(18)), "warehouse-tour.mp4")
    media.video(seed.path("feature-demo.webm", rel(27)), "feature-demo.webm", tone=523)
    media.audio(seed.path("voicemail-0312.mp3", rel(100)), title="Voicemail 0312")
    media.audio(seed.path("alert-tone.wav", rel(450)), tone=880)


def misc(seed):
    seed.write("firmware-rt2200-3.1.4.bin", rel(260), rng("bin").randbytes(1_048_576))
    seed.write("OfficeToolsAddin-1.0.msi", rel(300), bytes.fromhex("D0CF11E0A1B11AE1") + bytes(4088))  # header only
    seed.text("Shipping Dashboard.url", rel(130), "[InternetShortcut]\nURL=https://example.com/dashboard\n")
    seed.text("LICENSE", rel(500), "Permission is granted to use these sample files for testing.\n")
    seed.text("Makefile", rel(501), "all:\n\tcargo build --release\n", newline="\n")
