"""PowerPoint, Word and Excel generators."""
import datetime
import io
import re
import zipfile

import xlsxwriter
import xlwt
from docx import Document
from docx.enum.text import WD_ALIGN_PARAGRAPH
from docx.oxml import OxmlElement
from docx.shared import Inches as DocInches, RGBColor as DocRGB
from pptx import Presentation
from pptx.chart.data import CategoryChartData
from pptx.enum.chart import XL_CHART_TYPE, XL_LEGEND_POSITION
from pptx.enum.dml import MSO_THEME_COLOR as THEME
from pptx.enum.shapes import MSO_SHAPE
from pptx.opc.constants import RELATIONSHIP_TYPE as RT
from pptx.util import Emu, Inches, Pt

from . import images
from .common import HEBREW, paragraph, rng, sentence

EPOCH = datetime.datetime(2026, 1, 5, 9, 0, 0)

BOARD_TOPICS = ["Q3 Board Deck", "Agenda", "Highlights", "Company Timeline", "Fleet Photo", "Market",
                "Revenue", "Costs", "Gross Margin", "Customers", "Regions", "Haifa Depot Photo",
                "Service Levels", "Incidents", "Hiring", "Org Structure", "Technology", "Roadmap",
                "Automation Pilot", "Pilot Site Photo", "Pilot Results", "Competitors", "Risks",
                "Risk Matrix", "Compliance", "Cash Flow", "Forecast", "Decisions Needed",
                "Next Steps", "Thank You"]
ACCENTS = {"dk2": "14213D", "lt2": "E8EDF5", "accent1": "1F5FBF", "accent2": "F28C28",
           "accent3": "2E9E6B", "accent4": "8E44AD", "accent5": "D7263D", "accent6": "17A2B8"}


def settle(data):
    """The same OOXML package without the current time in it, so a rerun gives identical bytes."""
    out = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as source, zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as target:
        for name in source.namelist():
            part = source.read(name)
            if name.endswith(".xlsx"):  # the workbook behind a chart
                part = settle(part)
            elif name == "docProps/core.xml":
                part = re.sub(rb"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", b"2026-01-05T09:00:00Z", part)
            info = zipfile.ZipInfo(name, (2026, 1, 5, 9, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            target.writestr(info, part)
    return out.getvalue()


def save(document, path):
    """Saves a presentation or Word document reproducibly."""
    raw = io.BytesIO()
    document.save(raw)
    path.write_bytes(settle(raw.getvalue()))


def jpeg(w, h, name, *key):
    return io.BytesIO(images.encoded(images.photo(w, h, name, *key), "JPEG", quality=82))


def presentation(wide):
    """python-pptx's template with our theme colours, scaled to 16:9 when `wide`."""
    prs = Presentation()
    prs.core_properties.created = prs.core_properties.modified = EPOCH
    prs.core_properties.author = "Meridian Freight"
    theme = prs.slide_master.part.part_related_by(RT.THEME)
    xml = theme.blob.decode("utf-8")
    for name, color in ACCENTS.items():
        xml = re.sub(rf"(<a:{name}>)\s*<a:\w+ [^>]*/>\s*(</a:{name}>)",
                     rf'\1<a:srgbClr val="{color}"/>\2', xml)
    theme._blob = xml.encode("utf-8")
    if wide:
        factor = Inches(13.333) / prs.slide_width
        prs.slide_width = Inches(13.333)
        for holder in [prs.slide_master, *prs.slide_layouts]:
            for shape in holder.shapes:
                if shape.element.xpath(".//a:xfrm"):  # the others inherit their position
                    shape.left, shape.width = Emu(int(shape.left * factor)), Emu(int(shape.width * factor))
    return prs


def text_box(slide, x, y, w, h, text, size=18, bold=False, color=None):
    box = slide.shapes.add_textbox(Inches(x), Inches(y), Inches(w), Inches(h))
    box.text_frame.word_wrap = True
    run = box.text_frame.paragraphs[0].add_run()
    run.text = text
    run.font.size, run.font.bold = Pt(size), bold
    if color is not None:
        run.font.color.theme_color = color
    return box


def title_only(prs, title):
    slide = prs.slides.add_slide(prs.slide_layouts[5])
    slide.shapes.title.text = title
    slide.shapes.title.text_frame.paragraphs[0].runs[0].font.color.theme_color = THEME.TEXT_2
    return slide


def bullets(prs, title, r, count=5):
    slide = prs.slides.add_slide(prs.slide_layouts[1])
    slide.shapes.title.text = title
    slide.shapes.title.text_frame.paragraphs[0].runs[0].font.color.theme_color = THEME.ACCENT_1
    frame = slide.placeholders[1].text_frame
    for i in range(count):
        p = frame.paragraphs[0] if i == 0 else frame.add_paragraph()
        p.text = sentence(r)
        p.font.size = Pt(22)
        p.level = 1 if i in (2, 3) else 0
    return slide


def picture_slide(prs, title, name, *key):
    slide = title_only(prs, title)
    slide.shapes.add_picture(jpeg(1600, 800, name, *key), Inches(1.65), Inches(1.7), width=Inches(10))
    return slide


def shape_slide(prs, title, names):
    slide = title_only(prs, title)
    kinds = [MSO_SHAPE.ROUNDED_RECTANGLE, MSO_SHAPE.OVAL, MSO_SHAPE.CHEVRON, MSO_SHAPE.HEXAGON,
             MSO_SHAPE.DIAMOND, MSO_SHAPE.PENTAGON]
    accents = [THEME.ACCENT_1, THEME.ACCENT_2, THEME.ACCENT_3, THEME.ACCENT_4, THEME.ACCENT_5, THEME.ACCENT_6]
    for i, name in enumerate(names):
        shape = slide.shapes.add_shape(kinds[i % 6], Inches(0.8 + (i % 3) * 4.0), Inches(1.9 + (i // 3) * 2.6),
                                       Inches(3.6), Inches(2.1))
        shape.fill.solid()
        shape.fill.fore_color.theme_color = accents[i % 6]
        shape.line.fill.background()
        run = shape.text_frame.paragraphs[0].add_run()
        run.text = name
        run.font.size, run.font.bold = Pt(24), True
        run.font.color.theme_color = THEME.BACKGROUND_1
    return slide


def table_slide(prs, title, header, rows):
    slide = title_only(prs, title)
    table = slide.shapes.add_table(len(rows) + 1, len(header), Inches(0.9), Inches(1.8),
                                   Inches(11.5), Inches(4.8)).table
    for y, row in enumerate([header, *rows]):
        for x, value in enumerate(row):
            table.cell(y, x).text = str(value)
            table.cell(y, x).text_frame.paragraphs[0].font.size = Pt(18)
    return slide


def chart_slide(prs, title, kind, categories, series):
    slide = title_only(prs, title)
    data = CategoryChartData()
    data.categories = categories
    for name, values in series:
        data.add_series(name, values)
    chart = slide.shapes.add_chart(kind, Inches(1), Inches(1.6), Inches(11.3), Inches(5.5), data).chart
    chart.has_legend = True
    chart.legend.position = XL_LEGEND_POSITION.BOTTOM
    chart.legend.include_in_layout = False
    if kind == XL_CHART_TYPE.PIE:
        chart.plots[0].vary_by_categories = True  # one theme accent per slice
    return slide


def board_deck(path):
    """30 slides, 16:9. Slide n's title is 'Slide n - <topic>' (see BOARD_TOPICS)."""
    prs = presentation(wide=True)
    r = rng("board")
    regions = ["North", "Haifa", "Center", "South", "Export"]
    for n, topic in enumerate(BOARD_TOPICS, 1):
        title = f"Slide {n} - {topic}"
        if n in (1, 30):
            slide = prs.slides.add_slide(prs.slide_layouts[0])
            slide.background.fill.solid()
            slide.background.fill.fore_color.theme_color = THEME.TEXT_2
            slide.shapes.title.text = title
            slide.shapes.title.text_frame.paragraphs[0].runs[0].font.color.theme_color = THEME.BACKGROUND_1
            slide.placeholders[1].text = "Meridian Freight - 30 slides"
        elif "Photo" in topic:
            picture_slide(prs, title, f"slide-{n}-picture", topic)
        elif topic == "Revenue":
            chart_slide(prs, title, XL_CHART_TYPE.COLUMN_CLUSTERED, ["Q1", "Q2", "Q3"],
                        [("2024", (4.1, 4.6, 4.9)), ("2025", (5.2, 5.9, 6.4)), ("2026", (6.8, 7.5, 8.3))])
        elif topic == "Cash Flow":
            chart_slide(prs, title, XL_CHART_TYPE.LINE_MARKERS, ["May", "Jun", "Jul", "Aug", "Sep"],
                        [("In", (3.1, 3.4, 3.2, 3.9, 4.2)), ("Out", (2.8, 2.9, 3.3, 3.1, 3.0))])
        elif topic == "Customers":
            chart_slide(prs, title, XL_CHART_TYPE.PIE, ["Retail", "Medical", "Industrial", "Food"],
                        [("Share", (0.41, 0.17, 0.28, 0.14))])
        elif topic == "Regions":
            table_slide(prs, title, ["Region", "Orders", "On time", "Revenue (M)"],
                        [[name, f"{r.randint(900, 9000):,}", f"{r.randint(88, 99)}%", f"{r.uniform(0.6, 3.2):.1f}"]
                         for name in regions])
        elif topic in ("Company Timeline", "Org Structure", "Roadmap", "Risk Matrix"):
            shape_slide(prs, title, {
                "Company Timeline": ["2019 Founded", "2021 Haifa", "2023 Fleet 100", "2024 Export", "2025 Rail", "2026 Automation"],
                "Org Structure": ["Operations", "Finance", "Technology", "Sales", "People", "Legal"],
                "Roadmap": ["Discover", "Design", "Pilot", "Rollout", "Measure", "Improve"],
                "Risk Matrix": ["Fuel price", "Strikes", "Customs", "Outages", "Weather", "Currency"]}[topic])
        else:
            bullets(prs, title, r)
    save(prs, path)


def small_deck(path):
    """3 slides, 4:3."""
    prs = presentation(wide=False)
    r = rng("small")
    for n, topic in enumerate(["Kickoff", "Agenda", "Owners"], 1):
        if n == 1:
            slide = prs.slides.add_slide(prs.slide_layouts[0])
            slide.shapes.title.text = f"Slide {n} - {topic}"
            slide.placeholders[1].text = "4:3 deck, 3 slides"
        else:
            bullets(prs, f"Slide {n} - {topic}", r, 4)
    save(prs, path)


def notes_deck(path, title, slides, *key):
    """16:9 deck; slide n's speaker note starts with 'NOTE n:'."""
    prs = presentation(wide=True)
    r = rng("notes", title, *key)
    for n in range(1, slides + 1):
        slide = bullets(prs, f"Slide {n} - {title}", r, 4)
        slide.notes_slide.notes_text_frame.text = f"NOTE {n}: {paragraph(r, 3)}"
    save(prs, path)


def heading(doc, text, level):
    h = doc.add_heading(text, level)
    for run in h.runs:
        run.font.color.rgb = DocRGB(0x1F, 0x5F, 0xBF)


def word(path, title, sections, *key, picture=True):
    """Headings, a table, an optional picture and page breaks between sections."""
    r = rng("word", title, *key)
    doc = Document()
    doc.core_properties.created = doc.core_properties.modified = EPOCH
    doc.core_properties.author = "Meridian Freight"
    doc.add_heading(title, 0)
    for n in range(1, sections + 1):
        heading(doc, f"Section {n} of {sections}", 1)
        doc.add_paragraph(paragraph(r, 6))
        if n == 1:
            table = doc.add_table(rows=1, cols=4, style="Light Grid Accent 1")
            for cell, text in zip(table.rows[0].cells, ["Milestone", "Owner", "Due", "Cost"]):
                cell.text = text
            for m in range(1, 7):
                row = [f"Milestone {m}", r.choice(["Operations", "Finance", "Technology"]),
                       f"2026-{m + 3:02d}-15", f"{r.randint(5, 90) * 1000:,}"]
                for cell, text in zip(table.add_row().cells, row):
                    cell.text = text
        if n == 2 and picture:
            name = f"figure-1 {path.stem}"[:30]
            doc.add_picture(jpeg(1200, 700, name, title), width=DocInches(6))
            doc.add_paragraph("Figure 1. The proposed site.").alignment = WD_ALIGN_PARAGRAPH.CENTER
        heading(doc, f"{n}.1 Scope", 2)
        for _ in range(4):
            doc.add_paragraph(sentence(r), style="List Bullet")
        heading(doc, f"{n}.2 Details", 2)
        doc.add_paragraph(paragraph(r, 12))
        if n < sections:
            doc.add_page_break()
    save(doc, path)


def word_hebrew(path, title):
    doc = Document()
    doc.core_properties.created = doc.core_properties.modified = EPOCH
    lines = [(title, "Heading 1")] + [(line, "Normal") for line in HEBREW * 3]
    for text, style in lines:
        p = doc.add_paragraph(style=style)
        p._p.get_or_add_pPr().append(OxmlElement("w:bidi"))
        run = p.add_run(text)
        run._r.get_or_add_rPr().append(OxmlElement("w:rtl"))
    save(doc, path)


def fleet_workbook(path, rows=3000):
    """Sheets Summary, Trips (`rows` rows) and Vehicles. Formulas carry cached results."""
    r = rng("fleet", rows)
    book = xlsxwriter.Workbook(str(path))
    book.set_properties({"title": "Fleet costs 2025", "author": "Meridian Freight", "created": EPOCH})
    head = book.add_format({"bold": True, "font_color": "white", "bg_color": "#1F5FBF", "border": 1})
    money = book.add_format({"num_format": "#,##0.00"})
    date = book.add_format({"num_format": "yyyy-mm-dd"})
    big = book.add_format({"bold": True, "font_size": 18, "font_color": "#1F5FBF"})
    total_format = book.add_format({"bold": True, "num_format": "#,##0.00", "top": 2, "bg_color": "#E8EDF5"})
    summary, trips, vehicles = (book.add_worksheet(n) for n in ("Summary", "Trips", "Vehicles"))

    columns = ["Trip", "Date", "Vehicle", "Region", "Km", "Fuel cost", "Tolls", "Total"]
    trips.write_row(0, 0, columns, head)
    trips.freeze_panes(1, 0)
    trips.autofilter(0, 0, rows, len(columns) - 1)
    trips.set_column(0, 7, 13)
    regions = ["North", "Haifa", "Center", "South"]
    sums = dict.fromkeys(regions, 0.0)
    for i in range(1, rows + 1):
        region, km = r.choice(regions), r.randint(12, 640)
        fuel, tolls = round(km * r.uniform(0.9, 1.6), 2), round(r.uniform(0, 60), 2)
        trips.write(i, 0, f"T-{i:05d}")
        trips.write_datetime(i, 1, datetime.datetime(2025, 1, 1) + datetime.timedelta(days=i * 365 // (rows + 1)), date)
        trips.write(i, 2, f"MF-{r.randint(1, 120):03d}")
        trips.write(i, 3, region)
        trips.write(i, 4, km)
        trips.write(i, 5, fuel, money)
        trips.write(i, 6, tolls, money)
        trips.write_formula(i, 7, f"=F{i + 1}+G{i + 1}", money, round(fuel + tolls, 2))
        sums[region] += fuel + tolls
    trips.conditional_format(1, 7, rows, 7, {"type": "data_bar", "bar_color": "#F28C28"})

    summary.set_column(0, 0, 22)
    summary.set_column(1, 1, 16)
    summary.write(0, 0, "Fleet costs 2025", big)
    summary.write_row(2, 0, ["Region", "Total"], head)
    for i, region in enumerate(regions):
        summary.write(3 + i, 0, region)
        summary.write_formula(3 + i, 1, f'=SUMIF(Trips!D:D,A{4 + i},Trips!H:H)', money, round(sums[region], 2))
    summary.write(7, 0, "All regions", total_format)
    summary.write_formula(7, 1, "=SUM(B4:B7)", total_format, round(sum(sums.values()), 2))
    chart = book.add_chart({"type": "column"})
    chart.add_series({"name": "Total", "categories": "=Summary!$A$4:$A$7", "values": "=Summary!$B$4:$B$7",
                      "fill": {"color": "#1F5FBF"}})
    summary.insert_chart("D3", chart)

    vehicles.write_row(0, 0, ["Vehicle", "Model", "Year", "Capacity (kg)"], head)
    vehicles.set_column(0, 3, 16)
    for i in range(1, 121):
        vehicles.write_row(i, 0, [f"MF-{i:03d}", r.choice(["Actros", "FH16", "Daily", "Sprinter"]),
                                  r.randint(2014, 2026), r.choice([1500, 3500, 12000, 24000])])
    book.close()
    return round(sum(sums.values()), 2)


def small_workbook(path, title, rows, *key):
    r = rng("small-xlsx", title, *key)
    book = xlsxwriter.Workbook(str(path))
    book.set_properties({"title": title, "created": EPOCH})
    head = book.add_format({"bold": True, "bg_color": "#E8EDF5", "bottom": 1})
    money = book.add_format({"num_format": "#,##0.00"})
    sheet = book.add_worksheet("Data")
    sheet.set_column(0, 3, 20)
    sheet.write(0, 0, title, book.add_format({"bold": True, "font_size": 14}))
    sheet.write_row(1, 0, ["Date", "Category", "Description", "Amount"], head)
    total = 0
    for i in range(rows):
        amount = r.randint(100, 250000) / 100
        total += amount
        sheet.write_row(2 + i, 0, [f"2026-{i % 12 + 1:02d}-{i % 28 + 1:02d}",
                                   r.choice(["Travel", "Office", "Fuel", "Software", "Meals"]), sentence(r)[:40]])
        sheet.write(2 + i, 3, amount, money)
    sheet.write(2 + rows, 2, "Total", head)
    sheet.write_formula(2 + rows, 3, f"=SUM(D3:D{2 + rows})", money, round(total, 2))
    book.close()


def legacy_workbook(path):
    """Excel 97-2003 (.xls)."""
    r = rng("xls")
    book = xlwt.Workbook()
    sheet = book.add_sheet("Tariffs 2009")
    for x, name in enumerate(["Zone", "Weight", "Price"]):
        sheet.write(0, x, name, xlwt.easyxf("font: bold on"))
    for i in range(1, 201):
        sheet.write(i, 0, f"Zone {i % 9 + 1}")
        sheet.write(i, 1, i * 5)
        sheet.write(i, 2, r.randint(100, 9000) / 100)
    book.save(str(path))
