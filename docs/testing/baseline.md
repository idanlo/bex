# Baseline: the foundation without its engines

What Bex costs before the Files tab, the operations, previews and the other engines are in it. Measure again after every
large merge and add a column, so that a slower start or a frame that never ends is found on the day it arrives.

Measured on 2026-12-24, commit `1f3f743`, release builds, in the VM "Bex Lane 4" (Windows 11 ARM64 build 26100, 4 vCPU,
6 GB, on a Mac with an M4 Pro). **The Mac was busy**: other builds kept its load at 19 to 23 on 12 cores the whole time. The
times are upper bounds and spread by a factor of three; idle, memory and sizes are not affected. They say nothing about
an Intel PC.

| | ARM64 | x86-64, emulated | Target (architecture.md, section 1) |
| --- | --- | --- | --- |
| Process start to first frame, median | **181 ms** of 13 starts (111 to 673) | 176 ms of 3 (119 to 554) | 150 ms, with a folder's first rows |
| Processor time while idle | **not zero**, see below. Windows showed 0.0 ms in 20 s, twice | 0.0 ms in 10 s | 0, except GPUI's check |
| Working set, window on Home | **46.9 MB** | 51.9 MB | 60 MB with 1,000 items |
| of it private / committed | 6.0 / 31.5 MB | 12.3 / 39.2 MB | |
| Threads / handles when idle | 12 / 365 | 12 / 401 | |
| Working set with 100,000 items open, scrolled to the end | 67.1 MB (49.7 MB committed) | not measured | 120 MB |
| `bex.exe` | **14,106,624 bytes** (13.5 MB) | 16,174,592 bytes (15.4 MB) | |
| `bex-cli.exe` | 876,544 bytes | 954,880 bytes | |

**The 0.0 ms were too short a look.** Windows counts processor time in steps of 15.6 ms, and GPUI's `VSyncProvider` thread
uses about 0.07 ms twice a second, so 20 s of it stay below the first step. Counted per thread by cycles and context
switches in the whole app (commit `a5f2068`, 125 s): 258 wakes and 17 ms, 0.014% of one core, and no other thread woke
without a reason. This is the one allowed exception, see architecture.md, section 1. To measure idle, count thread by
thread, as in the next section.

## Idle, thread by thread

`tools/vm/idle-threads.ps1 -Id <process id> [-Seconds 120]` lists every thread that woke: how often, for how long by its
cycles, when, and its name. Three things made the counts of 25 December say 94 to 270 ms in a minute, and none was Bex's own:

- **Windows' own number is no measure here.** It gives a whole step of 15.6 ms to whatever runs as the clock ticks, and a
  thread that a timer wakes runs just then. GPUI's check takes 4 to 11 ms in a minute and shows as anything from 0 to 47.
- **VMPal Tools (0.83) ask the window in front.** Through UI Automation, every five seconds, and every two and a half while
  an agent works in the VM: 40 to 200 wakes and 4 to 12 ms each time. Count with another window in front (`run.ps1
  -NoFocus`). The script tells the two apart, and names who asked.
- Windows' timers on the thread pool: about ten wakes and 1 to 3 ms in a minute.

Two things were Bex's, and both are gone ([`research/gpui.md`](../research/gpui.md), "Frames and idling"). ARM64 release,
lane 1, 25 December, another window in front unless it says otherwise, 60 s each after at least 10 quiet seconds, **wakes / ms
in a minute**, of all threads:

| | 0.1.4 (`49367bf8`) | After | |
| --- | --- | --- | --- |
| Home | 132 / 13.7 | 130 / 6.9 (over 300 s) | nothing of ours |
| A PDF in the pane | 130 / 10.8 | 131 / 7.3 (over 300 s) | nothing of ours |
| The same in front, all threads | 2,064 / 108 | not repeated | VMPal Tools asked 22 times. Not asked: 152 / 17.1 |
| Pane closed after a PDF | 126 / 6.5 | 129 / 9.6 (both over 120 s, counted again) | the previews tidy up once and end |
| Minimised, a PDF selected | 127 / 8.3 | 132 / 8.1 (both over 120 s, counted again) | nothing of ours |
| After Quick Look, a terminal, Settings, a copy, the address bar | 164 / 26.2 | 158 / 17.6 | the previews tidy up once and end |
| A Storage tab that has finished | **520 / 29.5** | **145 / 12.1** | `blocking-1` to `-3`, twice a second each, for ever |
| A copy that waits for an answer | **9,990 / 3,964** | **163 / 24.5** | the window was drawn ten times a second |
| The same, minimised | **2,684 / 115** | **126 / 7.6** | |

Both builds side by side for 300 s, on Home and with a PDF: 129 to 131 wakes and 6.6 to 7.3 ms in a minute, of it 4.4 to 5.0
ms `VSyncProvider`. `main` did not wake once in the five minutes. The first frame in `names` is as quick as before: median
of 8 starts each, taking turns, 103 ms before and 105 ms after.

## Until the window is shown

**Since 25 December 2026 a start is measured until its window is on the screen**, and no longer until "first frame". GPUI
reaches that mark before it draws and shows the window: about 20 ms before it on a later start, and up to 0.6 s with an
empty file cache. **Every other number on this page that says "first frame" is older and not comparable** with these.

Two ways to read it, a few milliseconds apart when the files are in memory:

- "Window shown" is Bex's own mark, since the version after 0.1.5. It comes when `ShowWindow` has returned.
- "Window seen" is what [`starts.ps1`](../../tools/vm/starts.ps1) sees from outside, the same for every version. With an empty
  file cache it was 170 to 280 ms before the mark (medians of four visits), because `ShowWindow` takes that long to return.
  That is no fixed distance, and it is longer on a busy PC: don't work out one number from the other.

0.1.5 as released against the build in which the drives and icons wait for the window and no longer for the first frame. ARM64
release, a new process with empty settings each time, no card, preview pane open, in turns within one visit. Milliseconds since Windows
created the process, median (fastest to slowest); the comparison is made round by round, less is sooner.

| Window seen | 0.1.5 | After | Round by round |
| --- | --- | --- | --- |
| Later starts, Home, 30 (lane 1, 12:14) | 122 (94 to 524) | 121 (97 to 792) | -1, sooner in 16 of 30 |
| Later starts, `names`, 30 | 120 (95 to 636) | 118 (94 to 2,055) | 0, sooner in 14 of 30 |
| Empty file cache, Home, 20 (lane 1, 12:19) | 1,124 (790 to 2,045) | 927 (694 to 3,071) | -83, sooner in 15 of 20 |
| Empty file cache, Home, 24 (lane 3, 12:29) | 983 (788 to 1,706) | 971 (527 to 1,781) | -42, sooner in 14 of 24 |
| Empty file cache, `names`, 20 (lane 1) | 1,141 (892 to 4,215) | 1,109 (856 to 1,980) | -65, sooner in 12 of 20 |
| Empty file cache, `names`, 24 (lane 3) | 1,039 (528 to 1,892) | 1,105 (671 to 2,277) | +51, sooner in 11 of 24 |

With an empty file cache single starts differ by more than a second, so the whole number says little. The one step that was changed is clear: on
Home, from "first frame" until the window is seen, 123 and 125 ms before and 22 and 21 ms after, shorter in 43 of 44 rounds. A second
engineer, on a busier Mac, had 125 ms before and 52 after, shorter in 21 of 26. So that step is 70 to 100 ms shorter on Home.
**Over the whole start no gain could be shown for certain**: -72 ms, sooner in 29 of the 44 rounds, and +41 ms, sooner in 12 of 26, in the
second engineer's visits (lanes 3 and 5, 13:28 and 13:44, the Mac's load 13 to 30). A folder gains nothing: GPUI had shown its
window before "first frame" already.

The drives are known a moment later for it: on Home 134 instead of 112 ms on later starts (12 ms after the window), and 49 ms later with an
empty file cache (the median of 44 rounds, sooner in 20 of them).

The Mac's load was 5 to 34 during the later starts, 35 falling to 10 on lane 1 and 4 to 8 on lane 3. The last visit is the quietest and shows the
smallest gain. "Window shown" of the new build: 126 and 125 ms later, 1,110 to 1,298 with an empty cache.

The steps of a later start on Home, medians of the same 30: `main` 19, GPUI's platform and fonts 27, DXGI 30, Direct3D device 66, theme 68, features
70, GPUI's window made 96, "first frame" 101, window shown 126.

## Where the start goes

Medians of the 13 ARM64 starts. The first frame already shows the real folders and drives; the free space follows with the
"drive answered" marks, 25 to 250 ms later.

| Part | Time | |
| --- | --- | --- |
| Windows creates the process, until `main` | 25 ms | 16 to 46 |
| Until GPUI is ready | 106 ms | 45 to 562. GPUI creates its Direct3D device here, and every start over 300 ms lost its time here |
| Window created and first frame drawn | 47 ms | 33 to 76 |

Four more starts of commit `57509f1` on "Windows" (lane 1), with the Mac at a load of 30 to 50, took 225, 246, 710 and
878 ms. The last two were 596 and 815 ms from `main` to GPUI ready, and as quick as the others after that. Idle and memory
were the same as in the table.

Settings cost nothing: a thread has read them 0.2 to 2.3 ms after `main`, long before GPUI asks.

The target of 150 ms was met by 3 of 13 starts, and the first rows of a folder are not in it yet. The part that is ours is
the smaller one. Measure on a quiet Mac, and on a PC, before working on it.

### With an empty file cache

What a start costs once after the PC was turned on. The whole app on `C:\Windows\System32`, ARM64, five starts of each
build in turn, the VM's standby list emptied before every one, on 24 December with a busy Mac:

| First frame, median | Before (`de30023`) | The drives and icons wait for the first frame |
| --- | --- | --- |
| Lane 6, 13:08, with switches in one build | 1,839 ms (1,387 to 2,114) | **844 ms** (762 to 1,383) |
| Lane 3, 13:32, the final build | 2,081 ms (1,612 to 2,893) | **977 ms** (904 to 1,237) |
| Lane 3, 13:34, warm, 16 starts | 229 ms (113 to 953) | 176 ms (115 to 1,530) |

On a quieter Mac the earlier build took 721 to 796 ms, so compare the columns and not the days. The target of 150 ms is
still missed by a cold start. Two other ideas were measured in the same visits and did not move the number by more than
the spread: reading `bex.exe` ahead with `PrefetchVirtualMemory`, alone or with all its libraries, and loading nine
libraries (`winhttp`, `urlmon`, `crypt32`, ...) only when they are used.

### With the preview pane open

Since 0.1.4 the pane is open at the first start. All other numbers on this page were taken with it closed:
`-Env "BEX_LAYOUT=no-preview"` gives that state. The whole app, commit `b28d913`, ARM64 release, lane 3, 25 December, a Mac
with a load of 6 to 13. Open and closed took turns; a start on Home or in `C:\BexTest\names`, nothing selected:

| | Pane open | Pane closed |
| --- | --- | --- |
| First frame on Home, median of 8 | 103 ms (90 to 181) | 96 ms (90 to 163) |
| First frame in `names`, median of 24 | 150 ms (106 to 269) | 160 ms (102 to 438) |
| Processor time in 60 s of idle, Home / `names` | 16 / 16 ms, one step of the counter | 0 / 16 ms |
| Working set, Home / `names` | 63.6 / 64.1 MB | 62.9 / 63.8 MB |
| Threads and processes of the previews | none | none |
| Down held for 300 files of `many-100k`: the list changed, 95% of the steps within | 299 times, 36 ms | 300 times, 39 ms |
| The same in 380 PDF, Office, picture, archive and code files, two runs open and one closed | 295 and 297 times, 47 and 38 ms | 301 times, 39 ms |
| Processor time and working set for that | 4.9 and 4.5 s, 148 and 140 MB | 1.6 s, 73 MB |

### With the card of the first start

The card that offers Win+E is there at a start with an empty data folder. `run.ps1` and `measure.ps1` start without it
(`BEX_LAYOUT=no-offer`), so all other numbers stay comparable; `-Offer` starts with it. Commit `dbb3b6d`, ARM64 release,
lane 4, 25 December, a Mac with a load of 3 to 7. Card and mark took turns, a new process and data folder each time:

| | With the card | With the mark `answered` |
| --- | --- | --- |
| First frame on Home, median of 16 | 110 ms (88 to 226) | 116 ms (77 to 423) |
| From "GPUI ready" to the first frame, median | 39 ms | 42 ms |
| Settings read until it is known who has Win+E, on a thread of its own | 0.2 to 0.6 ms | 0.1 to 0.6 ms, without asking Windows |

## Listing a folder

`C:\BexTest\many-100k`, 100,000 files with mixed names, in natural order, through `DirEngine`, without a window. The folder
had been listed before, so Windows had it in memory.

| | First rows ready (454 files) | Listed | Sorted and complete | Target |
| --- | --- | --- | --- | --- |
| ARM64, 10 times | median 1.5 ms (0.9 to 6.7) | 35 to 85 ms | median **69 ms** (52 to 95) | 50 ms / 300 ms |
| ARM64, 5 times in the busiest minutes | 1.3 to 3.7 ms | 42 to 296 ms | 67 to 327 ms | |
| x86-64, emulated, 3 times | 1.6 to 12.6 ms | 77 to 94 ms | 81 to 103 ms | |

The process that lists it peaks at 31.6 MB. In the window, the placeholder tab had the whole folder 122 ms after its first
rows. The time from the key press to the pixels was not measured.

## The commands

On the Mac:

```text
tools/build-win --release --stage bex-release
tools/build-win --release --x64 --stage foundation-x64
tools/vm/lane acquire --owner <task>
```

To compare two builds: `tools/vm/starts.ps1`, `starts-table` and `starts-pairs`, see [`start-times.md`](start-times.md).

In the VM. [`tools/vm/measure.ps1`](../../tools/vm/measure.ps1) starts the build several times with `BEX_PERF=1`, an empty
data folder and `-NoFocus`, prints the marks of each start, then leaves the last process alone and prints what it used.

```text
powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\measure.ps1 -Stage bex-release -Runs 5
powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\measure.ps1 -Stage bex-release -Runs 8
powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\measure.ps1 -Stage foundation-x64 -Runs 3 -IdleSeconds 10 -Env "BEX_THEME=dark"

cd C:\dev\run\bex-release
.\bex-cli.exe list --time --repeat 10 C:\BexTest\many-100k | Select-String '^time'
```

Nothing may read the window meanwhile: no `vmpal_tree`, and `vmpal_act` only with `"observe": "none"`. The first read turns
accessibility on until the process ends, and Bex then builds that tree with every frame.

## The size of bex.exe

Measured on 2026-12-27 in "Bex Lane 5" (Windows 11 ARM64 build 26100, 4 vCPU, 6 GB; x64 runs emulated there), twice: by the
engineer who did the work and by a second one, who repeated it with builds of their own, repaired two changes and took one out.
Before is `aafbce4f`, after is the end of `exe-size-check`. `tools/check-imports` passed on all four programs.

| Program | | Before | After | Saved |
| --- | --- | --- | --- | --- |
| `bex.exe` | x64 | 53,736,960 B | **42,279,936 B** (42.3 MB) | 11.5 MB (21.3%) |
| `bex-cli.exe` | x64 | 30,868,992 B | **27,569,152 B** (27.6 MB) | 3.3 MB (10.7%) |
| `bex.exe` | ARM64 | 46,280,704 B | **36,087,808 B** (36.1 MB) | 10.2 MB (22.0%) |
| `bex-cli.exe` | ARM64 | 26,174,976 B | **23,202,816 B** (23.2 MB) | 3.0 MB (11.4%) |

### What the remaining 42.3 MB (x86-64) are made of

From the PE headers and linker map of the x86-64 `bex.exe`, by the first engineer (24 KB smaller than the final one):

- **`.text` (code): 31.34 MB (29.89 MiB, 74.2%)**. Largest crates: `gpui` (4.47 MB), `bex-preview` (1.80 MB), `zune-jpeg`
  (0.94 MB), `bex-workbench` (0.89 MB), `bex-s3` (0.86 MB), `bex-browser` (0.75 MB), `bex-platform` (0.64 MB),
  `hayro-interpret` (0.63 MB), `hayro-syntax` (0.53 MB), `usvg` (0.53 MB), `bex-ui` (0.49 MB), `bex-settings` (0.47 MB),
  `harfrust` (0.47 MB), `fearless-simd` (0.46 MB), `read-fonts` (0.45 MB), `regex-automata` (0.43 MB), `bex-preview-ui`
  (0.42 MB), `serde-json` (0.42 MB), `gpui-platform-windows` (0.42 MB), `bex-archive` (0.41 MB).
- **`.rdata` (read-only data): 9.59 MB (9.14 MiB, 22.7%)**, of which ~4.26 MiB is Windows SEH unwind/exception metadata
  (`$unwind`, `$ip2state`, `$cppxdata`), ~2.25 MiB is large static tables (`two-face` syntax definitions 0.96 MiB, PDF
  CMaps/fonts and `brotli_decompressor` dictionary ~0.6+ MiB, `harfrust`/`read-fonts`/`encoding_rs`/`chardetng`/`icu`
  tables, D3D11 precompiled DXBC shaders 65 KiB, compressed third-party notices ~60 KiB), and the rest is strings, vtables
  and switch tables.
- **`.pdata` (x64 unwind directory): 1.15 MB (1.09 MiB, 2.7%)**. Combined with `.rdata` unwind metadata, `panic = "unwind"`
  accounts for ~5.6 MB of the executable.
- **`.reloc`, `.rsrc` (icon + manifest), `.data`, `.tls`: 0.18 MB (0.4%)**.

### What was changed

1. **Release profile** (`Cargo.toml`, about 9.9 MB on x64): `lto = "fat"` instead of `"thin"`, `opt-level = "s"`, and 3 for the
   99 crates that work per picture, row, pixel, byte or token. The program crates themselves are on that list, because their
   level decides how much is inlined at the link.
2. **GPUI without its `image` feature** (about 0.5 MB, and `third_party/exr` could go): Bex decodes pictures itself and gives GPUI
   a `RenderImage`. The one place that let GPUI decode was the still picture of a web page; `decode_png` in
   `crates/bex-preview-ui/src/web.rs` does that with `png`, tested with every kind of PNG.
3. **The picture decoders are in the program once** (0.4 MB): pictures inside documents and picture files are read through the
   same type, `WindowReader`. Its `over` reads bytes that are in memory where they are. At first they were copied into windows
   like those of a file, which made a Word file of many photos 4% slower.
4. **The licence notices are compressed** (0.2 MB) and unpacked on another thread when somebody opens them.
5. **`third_party/jiff-tzdb`** (0.2 MB): only UTC. Nothing but a debug text of GPUI reads it.

Taken out again: `parking_lot` 0.13 and `quick-xml` 0.42, which were to save second copies. `quick-xml` 0.42 copies the name of
each empty element, and Word files took up to 9% longer; `parking_lot` was not in the program once after all, because
`alacritty_terminal` keeps 0.12. Together they had saved about 0.03 MB.

### How speed was compared

Every session had the build of `dev` twice (`base`, `base~2`) beside the new one, in turns, first round dropped, a fresh process
each time. The change is the median of the round-by-round ratios of processor cycles; the noise is what `base~2` differs.

Change in processor cycles against `dev`, by the second engineer. The first report's numbers are used only where it says so.

| Measure | x64 noise | x64 | ARM64 noise | ARM64 |
| --- | --- | --- | --- | --- |
| Word, 300 pages with photos (before the repair +3.7%) | +0.3% | **+0.1%** ±0.9 | +0.1% | **-0.4%** ±0.8 |
| Word, a letter 60 times (before the repair +8.7%) | +0.8% | **-1.8%** ±2.7 | -1.6% | **-3.0%** ±4.0 |
| PowerPoint, 60 photos | -0.1% | **+0.8%** ±1.3 | +0.5% | **+0.1%** ±1.1 |
| Excel, 200,000 rows | -1.9% | **+0.1%** ±3.4 | -0.4% | **-0.6%** ±1.2 |
| 33 engine tests, median | +0.8% | **+0.3%** | +0.3% | **+0.3%** |
| 19 more: Hebrew names, sorts, storage map, big Markdown, 150 MB log, PDFs, AES zip; median | -0.2% | **-1.4%** | 0.0% | **+0.9%** |
| Old text in Hebrew, Windows-1255 (before the repair +19 to +21%) | +3.0% | **-0.8%** ±4.3 (25 rounds) | +1.2% | **+0.4%** ±1.5 |
| Old text in Japanese, Shift-JIS | +4.3% | **-2.2%** | -0.7% | **-4.2%** ±1.0 |
| Terminal output | -1.2% | **-1.1%** ±1.6 | +0.4% | **-0.3%** (first report) |
| Start until the window is there: Home | 128.5 of 128.2 ms | **128.6 ms** | 103.6 of 98.6 ms | **98.1 ms** |
| the same, a folder of 100,000 | 143.2 of 142.3 ms | **141.7 ms** | 109.8 of 109.2 ms | **108.0 ms** |
| the same, 30 saved tabs and 200 recent places | 136.1 of 134.2 ms | **134.2 ms** | 101.4 of 98.3 ms | **97.0 ms** |
| Window, new tab, palette, paging, Ctrl+Tab: main thread | 0.0% | **-3.0%** | -2.9% | **-3.3%** |
| Window, walking and holding through previews: main thread | +0.4% | **-2.8%** | +1.1% | **-2.5%** |
| Window, scrolling previews of 8 kinds, per picture | -0.8% | **-4.3%** | 0.0% | **-5.1%** |
| Window, Hebrew list of 100,000, paging held, per picture | -0.6% | **-3.0%** | 0.0% | **+0.9%** (6 rounds) |
| Working set | +0.2% | **-1.1%** | +0.2% | **-1.6%** |
| S3, list, get and put (first report) | -0.7% | **+0.3%** | -0.1% | **-2.0%** |
| Idle for 60 s, wakes (first report) | 147 | **145** | 149 | **147** |

What was looked at: 278 files (every kind of preview, odd and damaged ones) give the same text and the same pictures, byte for byte,
in the old and the new `bex-cli`; on ARM64, 115 files in the preview pane and 35 in Quick Look look the same to the last pixel.

Now and then a process runs in a slower state (9 MB more memory, 20% more time on the main thread), whatever the build. Two
rounds say nothing, therefore: take four to six.

### Put aside (costs speed or needs an owner decision)

- **`opt-level = "z"` outside the hot list (~1.6 MB smaller)**: on par on ARM64, but on x64 paging took 4 to 12% longer per
  picture. Rejected.
- **`panic = "abort"` (~5.6 MB smaller)**: removes SEH unwind tables (`.pdata` + `.rdata` unwind metadata), but violates
  `docs/architecture.md` section 2 (a panic in a preview or terminal parser thread would crash the whole app).
- **Executable packers such as UPX**: slower start and frequent false positives from enterprise endpoint protection.
- **Trimming `two-face` syntaxes (~0.96 MB) or PDF/Office/image decoders**: would drop user-visible formats or languages.
- **Lowering `gpui`, `bex-preview`, `zune-jpeg`, `bex-s3` from `opt-level = 3` to `"s"`**: saves only ~0.55 MB and risks hot-path
  regressions.
