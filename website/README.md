# The website of Bex

`public/` is the whole site: plain HTML, CSS and a little JavaScript, no build step. Open `public/index.html`, or see it
under the path it has on GitHub:

```
mkdir -p /tmp/bex-site && ln -sfn "$PWD/website/public" /tmp/bex-site/bex
python3 -m http.server 8400 --bind 127.0.0.1 --directory /tmp/bex-site     # http://127.0.0.1:8400/bex/
```

## Exchange the numbers

Every measured number is in the section marked `NUMBERS` in `public/index.html`. A bar is drawn from `--from` and `--to` in
its `style` (milliseconds); the text stands beside it. Change the sentence that says where they were measured as well.

## Deploy

GitHub Pages publishes a branch only from its root or from `/docs`, so this folder needs a workflow. In the repository's
settings, under Pages, choose "GitHub Actions" as the source, and add `.github/workflows/pages.yml` (it does not exist yet):

```yaml
name: Website
on:
  push:
    branches: [main]
    paths: [website/public/**]
  workflow_dispatch:
permissions: { contents: read, pages: write, id-token: write }
jobs:
  deploy:
    runs-on: ubuntu-latest
    environment: { name: github-pages, url: "${{ steps.pages.outputs.page_url }}" }
    steps:
      - uses: actions/checkout@v4
      - uses: actions/upload-pages-artifact@v3
        with: { path: website/public }
      - id: pages
        uses: actions/deploy-pages@v4
```

The download button leads to the latest release. It shows a page without a download until there is one.

## Where the files come from

- `fonts/bex-page-sans.woff2`: Mona Sans, version 2.000, from
  <https://github.com/google/fonts/tree/main/ofl/monasans>, under the SIL Open Font License 1.1 (`fonts/OFL.txt`). Cut to
  Latin letters, widths 100 to 125 and weights 400 to 700. The licence reserves the name "Mona" for the original, so the
  changed file has another name.
- `img/icon.svg`: `assets/icon.svg`. `favicon.svg` and `favicon-32.png`: the same icon as drawn for 32 pixels.
- `img/*.webp`: from `docs/screenshots`, without loss (`cwebp -lossless -z 9`). `quick-look` is the Quick Look window cut
  out of its screenshot. The `-small` ones are cuts of 520 by 624 pixels for phones.
