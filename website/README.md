# The website of Bex

`public/` is the whole site: plain HTML, CSS and a little JavaScript, no build step. Open `public/index.html`, or see it
under the path it has on GitHub:

```
mkdir -p /tmp/bex-site && ln -sfn "$PWD/website/public" /tmp/bex-site/bex
python3 -m http.server 8400 --bind 127.0.0.1 --directory /tmp/bex-site     # http://127.0.0.1:8400/bex/
```

The second address needs the server running; stop it with Ctrl+C.

## Exchange the numbers

Every measured speed is in the section marked `NUMBERS` in `public/index.html`. A bar is drawn from `--from` and `--to` in
its `style` (milliseconds); the text stands beside it. If a bar gets longer than 1,082 ms, change `--scale` in
`public/css/site.css`. Change the sentence that says where they were measured as well.

Two times stand elsewhere. The Storage picture (`img/storage.webp`; the one for phones shows a time of its own) shows
"Scanned 280,233 files in 2.1 seconds", a test folder in a virtual machine, not the whole drive of the table: take it
again together with the numbers. And the paragraph beside the last download button says that the first start can take 5
to 12 seconds, as the main README does. The same paragraph says that our own testing is on Windows 11: take that out
once Bex has been seen working on Windows 10.

## Deploy

`.github/workflows/pages.yml` puts `public/` on <https://idanlo.github.io/bex/>: on every push to `dev` that changes
`website/public/` or the workflow, and by hand (Actions, Website, Run workflow).

Both download buttons fetch `bex.exe` of the latest release directly
(`https://github.com/idanlo/bex/releases/latest/download/bex.exe`). So **every release must carry a file named exactly
`bex.exe`**, the x86-64 build, or the buttons break. The link "All files and checksums" at the foot leads to the release
itself, which also has the zip with the README and the SHA-256 sums.

The repository is public, the first releases are out, and Pages is on since 24 December 2026 (Settings, Pages, Source:
**GitHub Actions**). So a push to `dev` that changes the page is seen by everybody a minute or two later. Do not mark a
release as a pre-release: GitHub's "latest" address leaves those out, and the buttons would go on fetching the one before.

`public/404.html` is what GitHub shows for a wrong address. It can be asked for at any depth, so it carries its style with
it and has the whole address of the page. `public/.nojekyll` tells GitHub to serve the files as they are.

## Where the files come from

- `fonts/bex-page-sans.woff2`: Mona Sans, version 2.000, from
  <https://github.com/google/fonts/tree/main/ofl/monasans>, under the SIL Open Font License 1.1 (`fonts/OFL.txt`). Cut to
  Latin letters, widths 100 to 125 and weights 400 to 700. The licence reserves the name "Mona" for the original, so the
  changed file has another name.
- `img/icon.svg`: `assets/icon.svg`. `favicon.svg` and `favicon-32.png`: the same icon as drawn for 32 pixels.
  `apple-touch-icon.png`: the icon on the ground colour of the page, for the home screen of a phone.
- `img/*.webp`: packed with `cwebp -lossless -z 9`. `folder`, `storage` and `terminal` are `main-window`, `storage`
  and `terminal` of `docs/screenshots`. `s3` is a bucket on a server without a certificate, so that the line about
  certificates of `docs/screenshots/s3-location.png` is not in it: Bex 0.1.5 in a window of 1280 by 792, cut at 760, just
  above the status bar, which shows the address of the test server. These four are all 1280 by 760, so that nothing below
  the window moves when a tab is chosen: keep it so. `quick-look` is the Quick Look window of a Bex window of 914 by 738,
  cut to 826 by 567, so that the file's name is in its title bar.
- `img/*-small.webp`: for phones, up to 640 pixels wide. They are captures of their own, of Bex 0.1.3 with its window at
  640, the narrowest it goes, at 100 percent scaling: `folder`, `storage` and `terminal` 680 high, `s3` 707,
  `quick-look` 600. The first four are cut at 652, just above the status bar (that of S3 shows the address of the test
  server). `quick-look` is the whole window with Quick Look over it, at slide 7. `terminal` has the terminal's text size
  at 15 in Bex's own settings, so that it can be read. `storage` is the same test folder as the wide picture with a
  folder of large made-up files added (videos, archives, tables, photos; their names are invented and they are empty
  inside), so that all colours are there; its "0.9 seconds" is what that one scan took, not a careful measurement.
  `folder` is cut from 802 colours to 44, because it is on the first screen and a phone may load no more for that than
  before: every ground and every thin line inside the window has its exact colour, and only the edges of letters and
  icons are rounded to the nearest one left (without loss it is 19.7 KB instead of 14.6). The others are without loss.
- In the pictures "This PC" and the Drives section of Home are closed: the test PCs have a drive that is named after the
  virtual machine software, and Windows does not let that name be changed.
- `card.png`: the picture for links shared in chats, 1200 by 630. It is `card.html` in this folder, photographed by Chrome
  without a window (`--headless=new --hide-scrollbars --window-size=1200,630 --screenshot=...`) and cut to 192 colours.
