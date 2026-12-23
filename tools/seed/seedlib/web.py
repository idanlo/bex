"""Text formats: source code, markup, data files and HTML pages."""
import json

from .common import HEBREW, paragraph, sentence

NOUNS = ["Order", "Route", "Invoice", "Driver", "Depot", "Shipment", "Label", "Tariff"]


def rust(r, n=0):
    t = r.choice(NOUNS)
    functions = "\n\n".join(
        f"    /// {sentence(r)}\n    pub fn step_{i}(&self, limit: usize) -> Option<u64> {{\n"
        f"        self.items.iter().take(limit).map(|item| item.weight * {r.randint(2, 99)}).max()\n    }}"
        for i in range(1, r.randint(3, 7)))
    return (f"//! {t} planning, module {n}.\n\nuse std::collections::HashMap;\n\n#[derive(Debug, Clone)]\n"
            f"pub struct {t} {{\n    pub id: u64,\n    pub weight: u64,\n}}\n\npub struct {t}Planner {{\n"
            f"    items: Vec<{t}>,\n    index: HashMap<u64, usize>,\n}}\n\nimpl {t}Planner {{\n{functions}\n}}\n")


def python(r, n=0):
    t = r.choice(NOUNS).lower()
    functions = "\n\n".join(
        f"def load_{t}_{i}(path: str, limit: int = {r.randint(10, 900)}) -> list[dict]:\n"
        f'    """{sentence(r)}"""\n    with open(path, newline="") as f:\n'
        f"        return [row for _, row in zip(range(limit), csv.DictReader(f))]"
        for i in range(1, r.randint(3, 7)))
    return f'"""Imports {t} records (part {n})."""\nimport csv\n\nBATCH = {r.randint(50, 5000)}\n\n\n{functions}\n'


def typescript(r, n=0):
    t = r.choice(NOUNS)
    functions = "\n\n".join(
        f"/** {sentence(r)} */\nexport async function fetch{t}{i}(id: string): Promise<{t}> {{\n"
        f"  const response = await fetch(`/api/{t.lower()}s/${{id}}?page={r.randint(1, 50)}`);\n"
        f"  if (!response.ok) throw new Error(`{t} ${{id}}: ${{response.status}}`);\n  return response.json();\n}}"
        for i in range(1, r.randint(3, 6)))
    return f"// {t} client, module {n}\nexport interface {t} {{\n  id: string;\n  weightKg: number;\n  tags: string[];\n}}\n\n{functions}\n"


def json_text(r, n=0):
    return json.dumps({"id": n, "name": f"{r.choice(NOUNS).lower()}-{n}", "enabled": r.random() > 0.3,
                       "limits": {"maxWeightKg": r.randint(100, 24000), "retries": r.randint(1, 9)},
                       "regions": r.sample(["north", "haifa", "center", "south", "export"], 3),
                       "note": sentence(r)}, indent=2) + "\n"


def toml(r, n=0):
    return (f'[package]\nname = "{r.choice(NOUNS).lower()}-planner"\nversion = "0.{n}.{r.randint(0, 30)}"\nedition = "2024"\n\n'
            f'[dependencies]\nserde = {{ version = "1", features = ["derive"] }}\nrayon = "1.11"\n\n'
            f'[profile.release]\nlto = "thin"\ncodegen-units = {r.choice([1, 4, 16])}\n')


def sql(r, n=0):
    t = r.choice(NOUNS).lower() + "s"
    rows = ",\n".join(f"  ({i}, '{r.choice(NOUNS).lower()}-{i}', {r.randint(100, 99999) / 100})" for i in range(1, 9))
    return (f"-- Migration {n}\nCREATE TABLE {t} (\n  id BIGINT PRIMARY KEY,\n  name TEXT NOT NULL,\n"
            f"  amount NUMERIC(12, 2) DEFAULT 0\n);\n\nINSERT INTO {t} (id, name, amount) VALUES\n{rows};\n")


def css(r, n=0):
    return "\n".join(f".panel-{n}-{i} {{\n  color: #{r.getrandbits(24):06x};\n  padding: {r.randint(2, 32)}px;\n"
                     f"  border-radius: {r.randint(0, 12)}px;\n}}\n" for i in range(1, r.randint(4, 9)))


def html_small(r, n=0):
    return (f"<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>Page {n}</title></head>\n<body>\n"
            f"  <h1>Page {n}</h1>\n  <p>{paragraph(r, 3)}</p>\n</body>\n</html>\n")


def markdown(r, n=0):
    steps = "\n".join(f"{i}. {sentence(r)}" for i in range(1, 6))
    return (f"# Notes {n}\n\n{paragraph(r, 3)}\n\n## Steps\n\n{steps}\n\n| Site | Orders |\n| --- | ---: |\n"
            f"| Haifa | {r.randint(100, 999)} |\n| South | {r.randint(100, 999)} |\n\n```sh\ncargo run --release\n```\n")


def powershell(r, n=0):
    return ("# Restarts the print spooler and clears stuck jobs\nparam([switch]$WhatIf)\n\n"
            "$ErrorActionPreference = 'Stop'\nStop-Service -Name Spooler -Force -WhatIf:$WhatIf\n"
            "Get-ChildItem \"$env:SystemRoot\\System32\\spool\\PRINTERS\" -File |\n    Remove-Item -Force -WhatIf:$WhatIf\n"
            f"Start-Service -Name Spooler -WhatIf:$WhatIf\nWrite-Host 'Done, run {n}' -ForegroundColor Green\n")


def batch(r, n=0):
    return ("@echo off\nrem Nightly copy to the file server\nsetlocal\nset SOURCE=%USERPROFILE%\\Documents\n"
            "set TARGET=\\\\fileserver\\backups\\%COMPUTERNAME%\nrobocopy \"%SOURCE%\" \"%TARGET%\" /E /R:1 /W:1 /NP\n"
            "if errorlevel 8 (echo Backup failed & exit /b 1)\necho Backup finished\n")


RELEASE_NOTES = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Release Notes 4.2</title>
<style>
  body { font: 16px/1.55 "Segoe UI", sans-serif; margin: 0; background: #f5f7fb; color: #1b2433; }
  header { background: linear-gradient(120deg, #1f5fbf, #8e44ad); color: white; padding: 40px 48px; }
  header h1 { margin: 0; font-size: 44px; }
  main { display: grid; grid-template-columns: 1fr 1fr; gap: 24px; padding: 32px 48px; }
  section { background: white; border-radius: 12px; padding: 20px 28px; box-shadow: 0 2px 8px #0002; }
  .tag { background: #e9f7ee; color: #15803d; border-radius: 99px; padding: 2px 10px; font-weight: 600; }
</style>
</head>
<body>
<header><h1>Release Notes 4.2</h1><p>Static page: CSS and inline SVG, no scripts.</p></header>
<main>
  <section><span class="tag">New</span><h2>Route planner</h2><p>%s</p></section>
  <section><h2>Orders per week</h2>
    <svg viewBox="0 0 320 140" width="100%%" role="img" aria-label="Bar chart">
      <rect x="10" y="80" width="50" height="50" fill="#1f5fbf"/><rect x="75" y="55" width="50" height="75" fill="#f28c28"/>
      <rect x="140" y="35" width="50" height="95" fill="#2e9e6b"/><rect x="205" y="20" width="50" height="110" fill="#8e44ad"/>
      <circle cx="288" cy="40" r="22" fill="#d7263d"/><text x="288" y="45" text-anchor="middle" fill="white" font-size="13">SVG</text>
    </svg></section>
  <section><h2>Fixed</h2><ul><li>%s</li><li>%s</li></ul></section>
  <section><h2>Known issues</h2><p>%s</p></section>
</main>
</body>
</html>
"""

SCRIPT_PAGE = """<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Order status</title>
<style>body { font: 20px "Segoe UI", sans-serif; padding: 40px; } #out { font-size: 72px; font-weight: 700; }</style></head>
<body>
<h1>Order status (script test)</h1>
<div id="out" style="color:#15803d">JS DID NOT RUN</div>
<noscript><p>NOSCRIPT SHOWN: scripting is disabled.</p></noscript>
<script>
  const out = document.getElementById("out");
  out.textContent = "JS RAN";
  out.style.color = "#b91c1c";
</script>
</body>
</html>
"""

REMOTE_PAGE = """<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Weekly newsletter</title>
<style>body { font: 18px "Segoe UI", sans-serif; padding: 32px; } #out { font-weight: 700; }</style></head>
<body>
<h1>Weekly newsletter (remote content test)</h1>
<p>The frame below shows "Example Domain" only if the previewer allowed a network request.</p>
<iframe src="https://example.com/" width="640" height="260" style="border:3px solid #d7263d"></iframe>
<p><img src="https://example.com/newsletter-banner.png" alt="REMOTE IMAGE BLOCKED OR MISSING" width="400"></p>
<p id="out">REMOTE FETCH NOT ATTEMPTED</p>
<script>
  const out = document.getElementById("out");
  fetch("https://example.com/", { mode: "no-cors" })
    .then(() => { out.textContent = "REMOTE FETCH OK"; }, () => { out.textContent = "REMOTE FETCH BLOCKED"; });
</script>
</body>
</html>
"""

ITINERARY = """<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Travel Itinerary</title><link rel="stylesheet" href="assets/style.css"></head>
<body>
<h1>Travel Itinerary</h1>
<p class="css-check">This text is white on green only when assets/style.css was loaded.</p>
<img src="assets/itinerary-photo.jpg" alt="RELATIVE IMAGE MISSING">
<ol><li>Oslo, 2 nights</li><li>Bergen, 3 nights</li><li>Flam, 1 night</li></ol>
</body>
</html>
"""

ITINERARY_CSS = """body { font: 18px "Segoe UI", sans-serif; margin: 32px; color: #1b2433; }
.css-check { background: #15803d; color: white; padding: 12px 18px; border-radius: 8px; }
img { width: 100%; max-width: 720px; border-radius: 12px; }
"""

ORG_CHART = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 900 480" font-family="Segoe UI, sans-serif">
  <defs><linearGradient id="g" x1="0" x2="1"><stop offset="0" stop-color="#1f5fbf"/><stop offset="1" stop-color="#8e44ad"/></linearGradient></defs>
  <rect width="900" height="480" fill="#f5f7fb"/>
  <text x="450" y="50" font-size="30" font-weight="700" text-anchor="middle" fill="#1b2433">org-chart.svg 900x480</text>
  <path d="M450 150V220M150 270V220H750V270M450 220V270" stroke="#7a8699" stroke-width="3" fill="none"/>
  <g fill="url(#g)"><rect x="340" y="80" width="220" height="70" rx="12"/><rect x="40" y="270" width="220" height="70" rx="12"/>
  <rect x="340" y="270" width="220" height="70" rx="12"/><rect x="640" y="270" width="220" height="70" rx="12"/></g>
  <g fill="white" font-size="22" text-anchor="middle"><text x="450" y="123">Operations</text><text x="150" y="313">Haifa</text>
  <text x="450" y="313">Center</text><text x="750" y="313">South</text></g>
  <circle cx="450" cy="410" r="36" fill="#f28c28" fill-opacity="0.6"/>
</svg>
"""


def release_notes(r):
    return RELEASE_NOTES % (paragraph(r, 3), sentence(r), sentence(r), paragraph(r, 2))


def hebrew_text(title, count=12):
    return title + "\n" + "=" * len(title) + "\n" + "\n".join(
        f"{i}. {HEBREW[i % len(HEBREW)]}" for i in range(1, count + 1)) + "\n"
