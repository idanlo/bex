"""PDF generators. Each page states what it is, so a preview can be checked by eye."""
import io

from bidi.algorithm import get_display
from reportlab.graphics import renderPDF
from reportlab.graphics.charts.barcharts import VerticalBarChart
from reportlab.graphics.charts.linecharts import HorizontalLineChart
from reportlab.graphics.charts.piecharts import Pie
from reportlab.graphics.shapes import Drawing
from reportlab.lib.colors import HexColor, white
from reportlab.lib.pagesizes import A3, A4, landscape
from reportlab.lib.pdfencrypt import StandardEncryption
from reportlab.lib.utils import ImageReader, simpleSplit
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.pdfgen.canvas import Canvas

from . import images
from .common import HEBREW, PALETTE, SANS, SANS_BOLD, paragraph, rng

pdfmetrics.registerFont(TTFont("Sans", SANS))
pdfmetrics.registerFont(TTFont("Sans-Bold", SANS_BOLD))


def canvas(path, title, size=A4, **options):
    c = Canvas(path if hasattr(path, "write") else str(path), pagesize=size, invariant=1, pageCompression=1, **options)
    c.setTitle(title)
    c.setAuthor("Meridian Freight")
    return c


def body(c, text, x, y, width, font="Sans", size=10, leading=14, bottom=60):
    """Wrapped text from the top `y`; returns the y after the last line."""
    c.setFont(font, size)
    for line in simpleSplit(text, font, size, width):
        if y < bottom:
            break
        c.drawString(x, y, line)
        y -= leading
    return y


def invoice(path, number, customer, date, *key):
    r = rng("invoice", number, *key)
    w, h = A4
    c = canvas(path, f"Invoice {number}")
    c.setFillColor(HexColor("#1F5FBF"))
    c.rect(0, h - 110, w, 110, stroke=0, fill=1)
    c.setFillColor(white)
    c.setFont("Sans-Bold", 34)
    c.drawString(40, h - 65, "INVOICE")
    c.setFont("Sans", 14)
    c.drawString(40, h - 90, "Meridian Freight Ltd")
    c.setFont("Sans-Bold", 20)
    c.drawRightString(w - 40, h - 65, number)
    c.setFillColor(HexColor("#222222"))
    c.setFont("Sans", 11)
    c.drawString(40, h - 145, f"Bill to: {customer}")
    c.drawRightString(w - 40, h - 145, f"Date: {date}")
    y, total = h - 190, 0
    c.setFont("Sans-Bold", 11)
    for x, head in ((40, "Item"), (330, "Qty"), (400, "Price"), (480, "Amount")):
        c.drawString(x, y, head)
    c.setFont("Sans", 11)
    items = ["Pallet storage, weekly", "Container haulage, 40 ft", "Customs handling",
             "Express courier", "Forklift rental, daily", "Shrink wrap, roll",
             "Temperature logging", "Night delivery surcharge"]
    for item in r.sample(items, r.randint(4, 8)):
        y -= 24
        quantity, price = r.randint(1, 40), r.randint(800, 45000) / 100
        total += quantity * price
        c.drawString(40, y, item)
        c.drawString(330, y, str(quantity))
        c.drawString(400, y, f"{price:,.2f}")
        c.drawString(480, y, f"{quantity * price:,.2f}")
        c.setStrokeColor(HexColor("#DDDDDD"))
        c.line(40, y - 7, w - 40, y - 7)
    c.setFont("Sans-Bold", 16)
    c.drawRightString(w - 40, y - 45, f"Total: {total:,.2f} EUR")
    c.showPage()
    c.save()


def numbered(path, title, pages, *key):
    """Each page has a header in its own colour and a giant 'Page N of M'."""
    r = rng("numbered", title, *key)
    w, h = A4
    c = canvas(path, title)
    for n in range(1, pages + 1):
        color = HexColor(PALETTE[(n - 1) % len(PALETTE)])
        c.setFillColor(color)
        c.rect(0, h - 90, w, 90, stroke=0, fill=1)
        c.setFillColor(white)
        c.setFont("Sans-Bold", 24)
        c.drawString(40, h - 55, title)
        c.setFillColor(color)
        c.setFont("Sans-Bold", 64)
        c.drawCentredString(w / 2, h - 200, f"Page {n} of {pages}")
        c.setFillColor(HexColor("#222222"))
        y = h - 270
        for _ in range(4):
            y = body(c, paragraph(r), 50, y, w - 100, size=12, leading=17) - 12
        c.setFont("Sans", 10)
        c.drawCentredString(w / 2, 30, f"{title} - {n}/{pages}")
        c.bookmarkPage(f"p{n}")
        c.addOutlineEntry(f"Page {n}", f"p{n}")
        c.showPage()
    c.save()


def manual(path, title, pages, *key):
    """Text-heavy. Page n carries the unique marker MANUAL-PAGE-000n."""
    r = rng("manual", title, *key)
    w, h = A4
    c = canvas(path, title)
    for n in range(1, pages + 1):
        c.setFillColor(HexColor("#222222"))
        c.setFont("Sans-Bold", 16)
        c.drawString(50, h - 55, f"{(n - 1) // 10 + 1}.{(n - 1) % 10 + 1}  {r.choice(['Intake', 'Dispatch', 'Routing', 'Escalation', 'Recovery', 'Monitoring'])} procedure")
        c.setFont("Sans", 10)
        c.drawRightString(w - 50, h - 55, f"MANUAL-PAGE-{n:04d}")
        y = h - 85
        while y > 70:
            y = body(c, paragraph(r, 6), 50, y, w - 100) - 8
        c.setFont("Sans-Bold", 11)
        c.drawCentredString(w / 2, 30, f"Page {n} of {pages}")
        c.showPage()
    c.save()


def charts(path, title, *key):
    """Six pages: bar, line, pie (all vector) and three pages with an embedded photo."""
    r = rng("charts", title, *key)
    w, h = A4
    c = canvas(path, title)

    def heading(n, text):
        c.setFillColor(HexColor(PALETTE[n]))
        c.setFont("Sans-Bold", 26)
        c.drawString(50, h - 80, f"{n}. {text}")
        c.setFillColor(HexColor("#222222"))
        c.setFont("Sans", 10)
        c.drawRightString(w - 50, 30, f"{title} - page {n} of 6")

    quarters = ["Q1", "Q2", "Q3", "Q4"]
    for n, kind in enumerate(["Bar chart", "Line chart", "Pie chart"], 1):
        heading(n, f"{kind} (vector)")
        drawing = Drawing(480, 340)
        if n == 3:
            chart = Pie()
            chart.x, chart.y, chart.width, chart.height = 110, 40, 260, 260
            chart.data = [38, 27, 19, 16]
            chart.labels = ["Road 38%", "Sea 27%", "Air 19%", "Rail 16%"]
            for i in range(4):
                chart.slices[i].fillColor = HexColor(PALETTE[i])
        else:
            chart = VerticalBarChart() if n == 1 else HorizontalLineChart()
            chart.x, chart.y, chart.width, chart.height = 40, 40, 410, 270
            chart.data = [[r.randint(20, 95) for _ in quarters] for _ in range(3)]
            chart.categoryAxis.categoryNames = quarters
            chart.valueAxis.valueMin, chart.valueAxis.valueMax = 0, 100
            for i in range(3):
                if n == 1:
                    chart.bars[i].fillColor = HexColor(PALETTE[i])
                else:
                    chart.lines[i].strokeColor = HexColor(PALETTE[i])
                    chart.lines[i].strokeWidth = 3
        drawing.add(chart)
        renderPDF.draw(drawing, c, 55, h - 470)
        body(c, paragraph(r, 8), 50, h - 510, w - 100)
        c.showPage()
    for n in range(4, 7):
        heading(n, f"Site photo {n - 3} (embedded JPEG)")
        picture = images.photo(1200, 800, f"site-photo-{n - 3}", title)
        data = io.BytesIO(images.encoded(picture, "JPEG", quality=85))
        c.drawImage(ImageReader(data), 50, h - 110 - 330, 495, 330)
        body(c, paragraph(r, 8), 50, h - 480, w - 100)
        c.showPage()
    c.save()


def floorplan(path, title, pages=2):
    size = landscape(A3)
    w, h = size
    c = canvas(path, title, size)
    for n in range(1, pages + 1):
        r = rng("floor", title, n)
        c.setFont("Sans-Bold", 34)
        c.setFillColor(HexColor("#222222"))
        c.drawString(50, h - 70, f"{title} - LANDSCAPE A3 - sheet {n} of {pages}")
        c.setLineWidth(5)
        c.rect(50, 60, w - 100, h - 160)
        c.setLineWidth(2)
        column = (w - 100) / 6
        for i in range(6):
            split = r.uniform(0.3, 0.7) * (h - 160)
            for y, height, side in ((60, split, "A"), (60 + split, h - 160 - split, "B")):
                c.setFillColor(HexColor(["#E8F0FE", "#FDF1E3", "#E9F7EE"][(i + (side == "B")) % 3]))
                c.rect(50 + i * column, y, column, height, fill=1)
                c.setFillColor(HexColor("#222222"))
                c.setFont("Sans-Bold", 18)
                c.drawCentredString(50 + (i + 0.5) * column, y + height / 2, f"Bay {side}{i + 1}")
        c.showPage()
    c.save()


def hebrew(path, title, pages=3):
    """Right-aligned Hebrew. Text is stored in visual order, as reportlab has no bidi pass."""
    w, h = A4
    c = canvas(path, title)
    r = rng("hebrew", title)
    for n in range(1, pages + 1):
        c.setFillColor(HexColor(PALETTE[n]))
        c.setFont("Sans-Bold", 30)
        c.drawRightString(w - 50, h - 80, get_display(title))
        c.setFont("Sans-Bold", 22)
        c.drawRightString(w - 50, h - 120, get_display(f"עמוד {n} מתוך {pages}"))
        c.setFillColor(HexColor("#222222"))
        c.setFont("Sans", 14)
        y = h - 170
        for i in range(1, 22):
            c.drawRightString(w - 50, y, get_display(f"{i}. {r.choice(HEBREW)}"))
            y -= 26
        c.showPage()
    c.save()


def locked(path, title, password):
    w, h = A4
    c = canvas(path, title, encrypt=StandardEncryption(password, strength=128))
    for n in (1, 2):
        c.setFont("Sans-Bold", 30)
        c.drawString(50, h - 90, title)
        c.setFont("Sans", 16)
        c.drawString(50, h - 130, f"Unlocked page {n} of 2")
        c.showPage()
    c.save()


def report(path, title, pages, *key):
    """A generic short report for the Documents tree."""
    r = rng("report", title, *key)
    w, h = A4
    c = canvas(path, title)
    color = HexColor(r.choice(PALETTE))
    for n in range(1, pages + 1):
        c.setFillColor(color)
        c.setFont("Sans-Bold", 22)
        c.drawString(50, h - 75, simpleSplit(title, "Sans-Bold", 22, w - 100)[0])
        c.setFont("Sans-Bold", 13)
        c.drawString(50, h - 100, f"Page {n} of {pages}")
        c.setFillColor(HexColor("#222222"))
        y = h - 135
        while y > 90:
            y = body(c, paragraph(r, 5), 50, y, w - 100, size=11, leading=15) - 10
        c.showPage()
    c.save()
