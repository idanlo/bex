"""Documents, Pictures, Desktop, Videos, Music and the small tree for C:\\BexTest\\ops."""
from concurrent.futures import ProcessPoolExecutor

from . import archives, images, media, office, pdfs, web
from .common import at, paragraph, rel, rng, sentence

DOCUMENTS_TOTAL = 1500
CLIENTS = ["Halden Retail Group", "Brightwater Foods", "Tamar Medical", "Orchard Logistics"]
PROJECTS = [("route-engine", "rs", web.rust), ("portal-frontend", "ts", web.typescript), ("order-import", "py", web.python),
            ("billing-db", "sql", web.sql), ("label-printer", "rs", web.rust), ("status-page", "html", web.html_small)]


def documents(seed):
    r = rng("documents")

    def when(year, month=None):
        return at(f"{year}-{month or r.randint(1, 11):02d}-{r.randint(1, 28):02d}T{r.randint(8, 18):02d}:{r.randint(0, 59):02d}:{r.randint(0, 59):02d}")

    for year in (2023, 2024, 2025, 2026):
        for q in range(1, 5):
            folder, month = f"Work/Reports/{year}/Q{q}", q * 3 - r.randint(0, 2)
            if (year, month) > (2026, 11):
                month = 11
            title = f"Quarterly Report {year} Q{q}"
            pdfs.report(seed.path(f"{folder}/{title}.pdf", when(year, month)), title, 3)
            office.small_workbook(seed.path(f"{folder}/Figures {year} Q{q}.xlsx", when(year, month)), f"Figures {year} Q{q}", 80)
            office.word(seed.path(f"{folder}/Commentary {year} Q{q}.docx", when(year, month)), f"Commentary {year} Q{q}", 2, picture=False)
            office.notes_deck(seed.path(f"{folder}/Presentation {year} Q{q}.pptx", when(year, month)), f"Review {year} Q{q}", 5)
            for site in ("Haifa", "Center", "South"):
                seed.text(f"{folder}/Sites/{site}/Raw data/orders-{year}-q{q}.csv", when(year, month),
                          "week,orders,late\n" + "".join(f"{w},{r.randint(200, 900)},{r.randint(0, 40)}\n" for w in range(1, 14)))
                seed.text(f"{folder}/Sites/{site}/Summary.md", when(year, month), web.markdown(r, q))

    for client in CLIENTS:
        base = f"Work/Clients/{client}"
        for year in (2024, 2025, 2026):
            deep = f"{base}/Contracts/{year}/Signed/Amendments/Annex B"  # file depth 8 below Documents
            pdfs.report(seed.path(f"{deep}/Annex B - {client} {year}.pdf", when(year)), f"Annex B {client} {year}", 2)
            office.word(seed.path(f"{base}/Contracts/{year}/Master agreement {year}.docx", when(year)), f"Master Agreement {client} {year}", 3, picture=False)
            for i in range(1, 9):
                number = f"INV-{year % 100}{r.randint(1000, 9999)}-{i}"
                pdfs.invoice(seed.path(f"{base}/Invoices/{year}/{number}.pdf", when(year)), number, client, f"{year}-{i + 2:02d}-05")
        for i in range(1, 13):
            seed.text(f"{base}/Correspondence/Email {i:02d} - {sentence(r).split(' ', 2)[2][:40].strip(' .')}.txt", when(2026), paragraph(r, 8) + "\n")

    for name, extension, make in PROJECTS:
        base = f"Projects/{name}"
        seed.text(f"{base}/README.md", when(2026), web.markdown(r), newline="\n")
        seed.text(f"{base}/config.json", when(2026), web.json_text(r), newline="\n")
        seed.text(f"{base}/.gitignore", when(2026), "target/\nnode_modules/\ndist/\n", newline="\n")
        for i in range(110):
            area = ["src", "src/core", "src/core/model", "src/io", "tests", "tests/fixtures/small"][i % 6]
            seed.text(f"{base}/{area}/{r.choice(['order', 'route', 'depot', 'label', 'driver'])}_{i:03d}.{extension}", when(r.choice([2025, 2026])), make(r, i), newline="\n")
        for i in range(6):
            images.photo(640, 400, f"{name}-diagram-{i + 1}").save(seed.path(f"{base}/docs/images/diagram-{i + 1}.png", when(2026)), "PNG")

    for year in range(2019, 2026):
        base = f"Personal/Taxes/{year}"
        pdfs.report(seed.path(f"{base}/Tax return {year}.pdf", when(year)), f"Tax Return {year}", 4)
        office.small_workbook(seed.path(f"{base}/Deductions {year}.xlsx", when(year)), f"Deductions {year}", 40)
        for i in range(1, 11):
            images.photo(700, 1000, f"receipt {year}-{i:02d}").save(seed.path(f"{base}/Receipts/receipt-{year}-{i:02d}.jpg", when(year)), "JPEG", quality=78)
    for dish in ["Shakshuka", "Lentil Soup", "Focaccia", "Lemon Cake", "Pad Thai", "Hummus", "Challah", "Ramen"]:
        seed.text(f"Personal/Recipes/{dish}.md", when(2025), web.markdown(r).replace("# Notes 0", f"# {dish}"))
    for i, title in enumerate(["חוזה דירה", "ביטוח רכב", "רשימת קניות", "מכתב לעירייה"]):
        seed.text(f"Personal/עברית/{title}.txt", when(2025), web.hebrew_text(title))
        pdfs.hebrew(seed.path(f"Personal/עברית/{title}.pdf", when(2025)), title, 1 + i % 2)
    archives.make_zip(seed.path("Personal/Old laptop/desktop-files.zip", when(2022)), archives.notes(40, "Desktop/note-"))

    # Daily notes bring the tree to exactly DOCUMENTS_TOTAL files.
    missing = DOCUMENTS_TOTAL - len(seed.rows)
    for i in range(missing):
        year, month, day = 2025 + i // 336, i % 336 // 28 + 1, i % 28 + 1
        seed.text(f"Notes/{year}/{month:02d}/{year}-{month:02d}-{day:02d}.md", at(f"{year}-{month:02d}-{day:02d}T18:00:00"),
                  f"# {year}-{month:02d}-{day:02d}\n\n{paragraph(r, 4)}\n")


ALBUMS = [  # folder, prefix, count, capture date
    ("2024-07 Lisbon", "IMG_", 70, "2024-07-12"), ("2025-04 Spring Hikes/Day 1", "DSC", 45, "2025-04-09"),
    ("2025-04 Spring Hikes/Day 2", "DSC", 45, "2025-04-10"), ("2025-08 Norway", "PXL_", 90, "2025-08-21"),
    ("2026-02 Office Move", "IMG_", 60, "2026-02-03"), ("2026-10 Family", "IMG_", 50, "2026-10-02"),
    ("Wallpapers", "wallpaper-", 15, "2025-12-01"), ("Screenshots", "Screenshot ", 25, "2026-11-15")]
SIZES = [(1600, 1200), (1200, 1600), (1920, 1080), (1080, 1920), (2016, 1512), (1512, 2016), (2400, 1350), (1500, 1500),
         (2304, 1728), (2800, 1000), (1000, 2200)]


def _picture(job):
    path, name, size, taken, kind = job
    if kind == "shot":
        images.screenshot(*size, name).save(path, "PNG")
    elif path.suffix == ".png":
        images.photo(*size, name).quantize(256).save(path, "PNG")
    else:
        images.photo(*size, name).save(path, "JPEG", quality=84, exif=images.exif(taken))


def pictures(seed):
    jobs, r = [], rng("albums")
    for folder, prefix, count, day in ALBUMS:
        for i in range(1, count + 1):
            shot = folder == "Screenshots"
            suffix = ".png" if shot or folder == "Wallpapers" or i % 12 == 0 else ".jpg"
            name = f"{prefix}{i + 1200 * (len(prefix) == 4):04d}{suffix}" if not shot else f"Screenshot 2026-11-{i:02d} 0930{i:02d}.png"
            size = (1440, 900) if shot else (2560, 1440) if folder == "Wallpapers" else r.choice(SIZES)
            clock = f"{8 + i * 9 // count:02d}:{i * 7 % 60:02d}:{i * 13 % 60:02d}"
            taken = f"2026-11-{i:02d}T09:30:{i:02d}" if shot else f"{day}T{clock}"
            jobs.append((seed.path(f"{folder}/{name}", at(taken)), name, size, taken, "shot" if shot else "photo"))
    with ProcessPoolExecutor() as pool:
        list(pool.map(_picture, jobs, chunksize=4))


def desktop(seed):
    office.small_workbook(seed.path("Budget 2027.xlsx", rel(1, "20:00:00")), "Budget 2027", 45)
    seed.text("todo.txt", rel(0, "08:00:00"), "To do\n\n- Call the carrier\n- Renew the parking permit\n- Send INV-20418\n")
    images.photo(1400, 1000, "whiteboard.jpg").save(seed.path("whiteboard.jpg", rel(2)), "JPEG", quality=84)
    pdfs.report(seed.path("Parking permit.pdf", rel(21)), "Parking Permit", 1)
    office.word(seed.path("Project Handoff/Handoff checklist.docx", rel(5)), "Handoff Checklist", 1, picture=False)
    seed.text("Project Handoff/contacts.csv", rel(5), "role,extension\nOperations,201\nFinance,202\n")
    seed.text("Project Handoff/Archive/old-plan.md", rel(80), web.markdown(rng("old-plan")))


def videos(seed):
    media.video(seed.path("Dashcam 2026-11-30.mp4", rel(23)), "Dashcam 2026-11-30.mp4")
    media.video(seed.path("Screen recording.mp4", rel(6)), "Screen recording.mp4", w=1280, h=720, tone=330)
    media.video(seed.path("Family/Birthday.webm", rel(200)), "Birthday.webm", tone=392)


def music(seed):
    for i, (note, tone) in enumerate([("A", 440), ("C", 523), ("E", 659)], 1):
        media.audio(seed.path(f"Test Tones/{i:02d} - {note} Major.mp3", rel(300 + i)), tone=tone, title=f"{note} Major", album="Test Tones")
    media.audio(seed.path("Test Tones/04 - Lossless.flac", rel(310)), tone=349, title="Lossless", album="Test Tones")


def ops(seed):
    """Real documents and archives for C:\\BexTest\\ops\\src; seed-vm.ps1 adds the bulk files."""
    r = rng("ops")
    pdfs.numbered(seed.path("Documents/Ops Handbook.pdf", at("2026-10-01T10:00:00")), "Ops Handbook", 5)
    office.word(seed.path("Documents/Plan.docx", at("2026-10-02T10:00:00")), "Plan", 2, picture=False)
    office.small_workbook(seed.path("Documents/Numbers.xlsx", at("2026-10-03T10:00:00")), "Numbers", 50)
    office.notes_deck(seed.path("Documents/Slides.pptx", at("2026-10-04T10:00:00")), "Ops Slides", 4)
    seed.text("Documents/הערות.txt", at("2026-10-05T10:00:00"), web.hebrew_text("הערות"))
    for i in range(1, 13):
        images.photo(1200, 800, f"ops-photo-{i:02d}").save(seed.path(f"Photos/ops-photo-{i:02d}.jpg", at(f"2026-10-06T10:{i:02d}:00")), "JPEG", quality=82)
    tree = archives.source_tree(60, "", "ops")
    archives.make_zip(seed.path("Archives/loose-60-files.zip", at("2026-10-07T10:00:00")), {k.replace("/", "-"): v for k, v in tree.items()})
    archives.make_zip(seed.path("Archives/single-folder-60-files.zip", at("2026-10-07T10:01:00")), {f"bundle/{k}": v for k, v in tree.items()})
    archives.seven_zip(seed.path("Archives/bundle-60-files.7z", at("2026-10-07T10:02:00")), {f"bundle/{k}": v for k, v in tree.items()})
    seed.write("Archives/bundle-60-files.tar.gz", at("2026-10-07T10:03:00"), archives.tars({f"bundle/{k}": v for k, v in tree.items()})["tar.gz"])
    seed.text("Archives/README.md", at("2026-10-07T10:04:00"), web.markdown(r))
