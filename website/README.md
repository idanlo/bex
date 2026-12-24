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

Two times stand elsewhere. The Storage picture (`img/storage.webp`) shows "Scanned 295,551 files in 3.4 seconds": take it
again together with the numbers. And the paragraph beside the last download button says that the first start can take 5 to
12 seconds, as the main README does. The same paragraph says that our own testing is on Windows 11: take that out once Bex
has been seen working on Windows 10.

## Deploy

`.github/workflows/pages.yml` puts `public/` on <https://idanlo.github.io/bex/>: on every push to `dev` that changes
`website/public/` or the workflow, and by hand (Actions, Website, Run workflow).

Both download buttons fetch `bex.exe` of the latest release directly
(`https://github.com/idanlo/bex/releases/latest/download/bex.exe`). So **every release must carry a file named exactly
`bex.exe`**, the x86-64 build, or the buttons break. The link "All files and checksums" at the foot leads to the release
itself, which also has the zip with the README and the SHA-256 sums.

**The first time, in this order,** because the buttons lead nowhere until there is a release:

1. Make the repository public. The links to the source, the known problems and the download need that, and so does Pages
   on a free account.
2. Publish a release with the x86-64 `bex.exe` attached, clearly named. Do not mark it as a pre-release: GitHub's
   "latest" address leaves those out.
3. Open Settings, Pages, and under "Build and deployment" set Source to **GitHub Actions**. Nothing is published before
   this. If the workflow ran earlier, it failed: start it again by hand.

`public/404.html` is what GitHub shows for a wrong address. It can be asked for at any depth, so it carries its style with
it and has the whole address of the page. `public/.nojekyll` tells GitHub to serve the files as they are.

## Where the files come from

- `fonts/bex-page-sans.woff2`: Mona Sans, version 2.000, from
  <https://github.com/google/fonts/tree/main/ofl/monasans>, under the SIL Open Font License 1.1 (`fonts/OFL.txt`). Cut to
  Latin letters, widths 100 to 125 and weights 400 to 700. The licence reserves the name "Mona" for the original, so the
  changed file has another name.
- `img/icon.svg`: `assets/icon.svg`. `favicon.svg` and `favicon-32.png`: the same icon as drawn for 32 pixels.
  `apple-touch-icon.png`: the icon on the ground colour of the page, for the home screen of a phone.
- `img/*.webp`: from `docs/screenshots`, without loss (`cwebp -lossless -z 9`). `quick-look` is the Quick Look window cut
  out of its screenshot without the strip of slides, where a test picture can be read. `s3` ends above the foot of the
  window, where the test document names a city. The `-small` ones are cuts for phones: 520 by 624 pixels, Storage 494 by
  592, the slide of Quick Look 704 by 422.
- `card.png`: the picture for links shared in chats, 1200 by 630. It is `card.html` in this folder, photographed by Chrome
  without a window (`--headless=new --hide-scrollbars --window-size=1200,630 --screenshot=...`) and cut to 192 colours.
