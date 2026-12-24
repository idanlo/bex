# The website of Bex

`public/` is the whole site: plain HTML, CSS and a little JavaScript, no build step. Open `public/index.html`, or see it
under the path it has on GitHub:

```
mkdir -p /tmp/bex-site && ln -sfn "$PWD/website/public" /tmp/bex-site/bex
python3 -m http.server 8400 --bind 127.0.0.1 --directory /tmp/bex-site     # http://127.0.0.1:8400/bex/
```

The second address needs the server running; stop it with Ctrl+C.

## Exchange the numbers

Every measured number is in the section marked `NUMBERS` in `public/index.html`. A bar is drawn from `--from` and `--to` in
its `style` (milliseconds); the text stands beside it. If a bar gets longer than 1,082 ms, change `--scale` in
`public/css/site.css`. Change the sentence that says where they were measured as well.

## Deploy

`.github/workflows/pages.yml` puts `public/` on <https://idanlo.github.io/bex/>: on every push to `dev` that changes
`website/public/` or the workflow, and by hand (Actions, Website, Run workflow).

**One thing to do once on GitHub:** in the repository, open Settings, Pages, and under "Build and deployment" set Source to
**GitHub Actions**. If the first run came before that, it failed: start it again by hand.

The download button leads to the latest release. Until one is published, it shows a page without a download.

`public/404.html` is what GitHub shows for a wrong address. It can be asked for at any depth, so it carries its style with
it and has the whole address of the page. `public/.nojekyll` tells GitHub to serve the files as they are.

## Where the files come from

- `fonts/bex-page-sans.woff2`: Mona Sans, version 2.000, from
  <https://github.com/google/fonts/tree/main/ofl/monasans>, under the SIL Open Font License 1.1 (`fonts/OFL.txt`). Cut to
  Latin letters, widths 100 to 125 and weights 400 to 700. The licence reserves the name "Mona" for the original, so the
  changed file has another name.
- `img/icon.svg`: `assets/icon.svg`. `favicon.svg` and `favicon-32.png`: the same icon as drawn for 32 pixels.
- `img/*.webp`: from `docs/screenshots`, without loss (`cwebp -lossless -z 9`). `quick-look` is the Quick Look window cut
  out of its screenshot. The `-small` ones are cuts of 520 by 624 pixels for phones.
  The one of Storage is a cut of 494 by 592.
- `card.png`: the picture for links shared in chats, 1200 by 630. It is `card.html` in this folder, photographed by Chrome
  without a window (`--headless=new --hide-scrollbars --window-size=1200,630 --screenshot=...`) and cut to 192 colours.
