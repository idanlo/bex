# Previews: pane and Space popup

Written 2026-12-23 for GPUI `main` at `c267f38`, the commit `gpui.md` pins. It covers the preview pane (Alt+P) and the Quick
Look-style popup (Space), which share one pipeline.

How each claim was checked:

- **[measured]** ran natively as ARM64 in the Windows 11 24H2 VM (8 vCPU, 16 GB, virtual GPU). Other agents were using the VM, so read
  the numbers as "which is faster and by how much", not as what a laptop will do.
- **[checked]** the code compiles for Windows ARM64. Not run.
- **[read]** read in source. **[docs]** from vendor documentation.
- **[inferred]** a conclusion nobody has tested. Test it before building on it.

## 1. Decisions

| Format | Primary | Fallback | First pixel, 1000 px wide | Risk |
| --- | --- | --- | --- | --- |
| JPEG, PNG, BMP, ICO, TIFF, WebP | WIC, scaled while decoding | `image` crate | 12 MP JPEG 24 ms, 48 MP 86 ms, 12 MP WebP 140 ms **[measured]** | Low |
| HEIC, AVIF, RAW, JPEG XL | WIC, if the Store codec is installed | Shell thumbnail, then a card naming the missing codec | 12 MP AVIF about 40-60 ms, HEIC 400-450 ms **[measured]** | Codec may be missing |
| Animated GIF, WebP | `image` crate, frame by frame | First frame through WIC | Not measured | Memory |
| SVG | GPUI's own renderer (resvg) | Source view | Not measured | Low |
| PDF | `hayro` 0.10 | `Windows.Data.Pdf` | 1-16 ms cold, plus 4-6 ms to open **[measured]** | Young crate; fonts need our resolver |
| PPTX | Our renderer on Direct2D's software target | `docProps/thumbnail.jpeg`, then the shell handler | About 20-40 ms expected; raster part 3-4 ms **[measured]** | Most work in this document |
| DOCX | Our parser into GPUI text blocks | Shell handler on request | Under 30 ms **[inferred]** | Not page-accurate, by design |
| XLSX, XLS, XLSB, ODS | `calamine` into a virtual grid | Shell handler on request | 8 ms to open + under 1 ms for 200 rows **[measured]** | Huge shared-string tables |
| CSV, TSV | `csv` into the same grid | Text | Same as text | Low |
| HTML | WebView2, locked down | Source view | 0.4-0.6 s cold, 5-13 ms warm **[measured]** | Child window over GPUI |
| Markdown | `pulldown-cmark` into GPUI text blocks | Source view | Same as text | Low |
| Text, code, JSON, logs | Own reader, coloured afterwards by `syntect` | Plain text | 4-9 ms to read and decode 64 KiB **[measured]** | Very long lines |
| ZIP, JAR, APK, NUPKG | `zip` central directory | Card | 100,000 entries in 25 ms **[measured]** | Low |
| 7z, TAR, TGZ | `sevenz-rust2`, `tar` | Card | Not measured | TGZ must be read to the end |
| Video, audio | Shell thumbnail plus properties | Icon card | Not measured | Playback comes later |
| Fonts, EXE/DLL, shortcuts, folders, unknown | Info card, hex on request | Icon and size | A few ms **[inferred]** | Low |

Nothing in the primary column needs cmake, nasm, clang or a C compiler. That rules out `libheif-rs`, `mozjpeg`, `onig`, tree-sitter
grammars and `unrar`. `mupdf` is AGPL and `rawler` LGPL.

Four choices matter more than the rest:

1. **WIC with `WICBitmapInterpolationModeFant`.** It uses the JPEG decoder's own downscaling. The "better" `HighQualityCubic` mode doesn't, and takes 238 ms
   where Fant takes 86 on a 48 MP photo.
2. **hayro before `Windows.Data.Pdf`.** On a set of 21 small files its slowest cold page took 16 ms. The system renderer's first page took between 48 and 1,587 ms.
3. **Our own PPTX renderer, drawing with Direct2D into memory.** One existing crate does the job surprisingly well but adds 11.8 MB and lays out the whole deck to show one slide.
4. **Blocking providers on our own threads with a one-job mailbox.** A held arrow key replaces the waiting job instead of adding to a queue.

## 2. What GPUI imposes

All **[read]**.

- **Decode to the exact pixels you draw.** Textures have no mip levels, so shrinking on the GPU shimmers. The upload happens on the UI thread at first paint: a full 8000x6000
  image is 192 MB there.
- **Pixels are straight-alpha BGRA.** Ask WIC for `32bppBGRA`, not `PBGRA`. Direct2D gives premultiplied pixels: harmless when the page is opaque, otherwise use
  `BgraImage::from_premultiplied_bgra`. hayro gives RGBA, so swap red and blue.
- **`img(path)` is unsuitable** (full-size decode, permanent cache, 200 ms before its loading state). Always pass `Arc<RenderImage>`.
- **Unused textures stay up to 64 MiB per window.** Call `cx.drop_image` when our cache evicts.
- **There is no rotated or scaled text, and no external video texture on Windows.** So slides are rasterized off-thread, and video needs its own window or DirectComposition visual.
- **Child windows cover GPUI content.** Only WebView2 and shell handlers use them.
- Hebrew and Arabic paragraphs lay out right-to-left only on `main`, not in 0.3.0.

## 3. Images

| 1000 px box, median ms **[measured]** | WIC Fant | WIC HQ cubic | WIC full size | `image` + `fast_image_resize` |
| --- | --- | --- | --- | --- |
| JPEG 8000x6000 | **86** | 238 | 138 | 173 + 33 |
| JPEG 8000x6000, progressive | not run | 650 | 567 | not run |
| JPEG 4032x3024 | **24** | 54 | 34 | 37 + 10 |
| PNG 4032x3024, photo | not run | 184 | 164 | 210 + 18 |
| WebP 4032x3024 | not run | 140 | 118 | 191 + 9 |
| HEIC 4032x3024 | not run | 451 | 412 | no support |
| AVIF 4032x3024 | not run | 63 | 45 | no support |
| PNG screenshot 2560x1440 | not run | 15 | 8 | 6 + 3 |

`zune-jpeg` decodes the 48 MP file in 102 ms at full size, so it isn't worth a second path. The first WebP, HEIC or AVIF in a process costs another 34-63 ms to load the codec.

**The 50 ms target** holds for ordinary JPEGs, screenshots and AVIF. It does not hold on first sight of a 48 MP JPEG, a HEIC, a large PNG or a progressive JPEG. For those the quick tier has
to supply the first pixel:

1. Shell thumbnail cache only (`SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY`): 1-2 ms on a hit, about 1 ms on a miss, plus 1-2 ms for the shell item **[measured]**.
2. On a miss, the EXIF thumbnail inside the first 64 KiB. Camera JPEGs nearly always have one. This also makes S3 photos quick. **[inferred]**
3. The full decode at pane size, replacing the first image in place, with no fade.

Never call `GetImage` without `INCACHEONLY` on the way to the first pixel. Extraction took 100-190 ms and does the work we are about to do ourselves.

**Decoder [checked]:**

```rust
/// Straight-alpha BGRA at exactly the size it will be drawn. Runs on an MTA worker.
pub fn decode_still(wic: &IWICImagingFactory, stream: &IStream, boxed: (u32, u32), cancel: &Cancel)
    -> Result<(u32, u32, Vec<u8>, u16)>
{
    unsafe {
        let decoder = wic.CreateDecoderFromStream(stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        let orientation = exif_orientation(&frame).unwrap_or(1);
        let boxed = if orientation >= 5 { (boxed.1, boxed.0) } else { boxed };
        let (tw, th) = fit((w, h), boxed);                     // never enlarges

        let scaled: IWICBitmapSource = if (tw, th) == (w, h) { frame.cast()? } else {
            let scaler = wic.CreateBitmapScaler()?;
            scaler.Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)?;
            scaler.cast()?
        };
        let bgra = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &scaled)?;

        let stride = tw * 4;
        let mut pixels = vec![0; (stride * th) as usize];
        for (i, strip) in pixels.chunks_mut((stride * 64) as usize).enumerate() {
            cancel.check()?;
            let rows = strip.len() as u32 / stride;
            let rect = WICRect { X: 0, Y: i as i32 * 64, Width: tw as i32, Height: rows as i32 };
            bgra.CopyPixels(&rect, stride, strip)?;
        }
        Ok((tw, th, pixels, orientation))                      // rotate/flip the small buffer afterwards
    }
}

fn exif_orientation(frame: &IWICBitmapFrameDecode) -> Option<u16> {
    unsafe {
        let reader = frame.GetMetadataQueryReader().ok()?;
        let mut value = Default::default();
        reader.GetMetadataByName(w!("System.Photo.Orientation"), &mut value).ok()?;
        u16::try_from(&value).ok()
    }
}
```

- Strips let a superseded decode stop early. That works for baseline JPEG and non-interlaced PNG; progressive and interlaced files do all their work in the first strip **[inferred]**. Measure that strips
  don't slow Fant down.
- Create the factory once per process, in the multithreaded apartment (2 ms).
- The HEIF codec may already apply rotation. Test with a portrait iPhone photo, or it will end up rotated twice. **[inferred]**
- Version 1 ignores color profiles. iPhone photos are Display P3 and will look slightly dull. `IWICColorTransform` to sRGB is the fix.
- **Zoom:** decode at 100% only when the user zooms, and only up to 64 MP. Above 16,384 px a side, tile.
- **Animation:** keep at most 64 MiB of frames. For longer files decode ahead on the worker and swap frames ourselves. Stop when the view is hidden or the window is inactive.
- **SVG:** cap the file at 4 MB and the raster at the pane size. Turn off external file and URL references.

A 1000x750 preview is 3 MB, and exists twice: in the `Arc` and as a texture.

## 4. PDF

| First page at 1000 px **[measured]** | hayro 0.10 | pdfium 8230 | `Windows.Data.Pdf` |
| --- | --- | --- | --- |
| Open 2.2 MB, 15 pages | 0.8 ms | 0.4 ms | 2.6-4 ms |
| Open 22.5 MB, 756 pages | 11-13 ms | 13 ms | 55 ms |
| First page in a fresh process | 6-10 ms | 15-32 ms + 3 ms load | 113 ms to 1.9 s |
| Same page again, no cache | 5-7 ms | 8-11 ms | 20-54 ms |
| 21 pdf.js test files, first page, fresh process | 1-16 ms | 1-98 ms | 48-1,587 ms |
| Ships as | +4.7 MB in the exe | 7.1 MB DLL | nothing |
| Code | Rust, `forbid(unsafe_code)` | C++ in our process | C++ in our process |

**Quality.** I compared 24 of the pdf.js test files side by side (timings survived for 21 of them). hayro matched pdfium on transparency, all 16 blend modes, mesh gradients, JPEG 2000, 1-bit and fax images, Type 3 fonts, rotation, Arabic and small text. Differences:

- **hayro left Japanese text out** in two files whose fonts aren't embedded. By default it only knows its bundled Latin fonts. pdfium got one of the two right, Windows both.
- hayro and pdfium left out a form field that has no stored appearance. Windows drew it. (pdfium has a separate form-drawing call that I didn't use.)
- Windows left out a mesh gradient the other two drew.
- hayro's documentation says isolated and knockout transparency groups are missing. No test file showed it.

**hayro first, `Windows.Data.Pdf` second.** Show hayro's page, and re-render that page with Windows when:

- `Pdf::new` returns `Invalid`, or hayro panics.
- Our font resolver was asked for a font it couldn't find, or for a Chinese, Japanese or Korean collection it has no font for.
- The warning sink reports `UnsupportedFont`, `ImageDecodeFailure` or `UnresolvedAnnotationAppearance`.

Initialize the fallback after the first page is on screen, never before. Keep pdfium in reserve: if hayro disappoints on real files, load the DLL directly, without `pdfium-render`.

**One thread per open document.** `RenderCache` borrows the `Pdf` and contains `Rc`s, so neither can move between threads. `render_into` takes any transform, which gives us zoom tiles. **[checked]**

```rust
pub struct Tile { pub page: usize, pub scale: f32, pub origin: (f64, f64), pub size: (u16, u16) }  // device pixels

pub fn pdf_thread(bytes: Vec<u8>, windows_fonts: FontResolverFn, incomplete: Arc<dyn Fn(InterpreterWarning) + Send + Sync>,
                  next: impl Fn() -> Option<Tile>, done: impl Fn(Tile, vello_cpu::Pixmap)) -> Result<(), LoadPdfError> {
    let pdf = Pdf::new(bytes)?;                                // LoadPdfError::Decryption: ask for the password
    let pages = pdf.pages();
    let cache = hayro::RenderCache::new();
    let bundled = InterpreterSettings::default().font_resolver;
    let settings = InterpreterSettings {
        font_resolver: Arc::new(move |query: &FontQuery| windows_fonts(query).or_else(|| bundled(query))),
        warning_sink: incomplete,
        ..Default::default()
    };
    while let Some(tile) = next() {
        let page = &pages[tile.page];
        let mut ctx = vello_cpu::RenderContext::new(tile.size.0, tile.size.1);
        let transform = Affine::translate((-tile.origin.0, -tile.origin.1))
            * Affine::scale(tile.scale as f64) * page.initial_transform(true).to_kurbo();
        hayro::render_into(page, &cache, &settings, &hayro::RenderSettings::default(), &mut ctx, transform);
        ctx.flush();
        let mut out = vello_cpu::Pixmap::new(tile.size.0, tile.size.1);
        ctx.render_with(&mut out, &mut Default::default(), vello_cpu::RasterizerSettings {
            target_init: vello_cpu::TargetInit::Clear(vello_cpu::color::palette::css::WHITE), ..Default::default()
        });
        done(tile, out);                                       // RGBA, opaque: swap R and B before RenderImage
    }
    Ok(())
}
```

**300 pages.** Only page sizes are needed up front, for the scrollbar. Render the visible pages, then one ahead and one behind. A page at 1000x1294 is 5 MB, so keep at most 48 MB per document. Requests are
"what is visible now", replaced on every scroll, so a fast scroll never renders pages that already went by.

**Zoom.** Stretch the bitmap immediately, re-render after 120 ms without a zoom change. Above 4,096 px a side, switch to 1024 px tiles.

**Limits.**

- hayro wants the whole file in memory. Above 128 MB, and for large S3 objects, use `Windows.Data.Pdf`, which reads through a random-access stream.
- `Windows.Data.Pdf` and passwords **[measured]** (25 Dec 2026, Windows 11 24H2; 20 small files: RC4 of 40 and 128 bits, AES-128, AES-256 of revisions 5 and 6, each with no password to open it, a plain one, one with "ö" and one in Hebrew): where it says "wrong password", hayro says the same, with and without a password. AES-256 of revision 6 (PDF 2.0) it can't open at all, also when no password is needed, and answers 0x80048040; hayro opens those.
- hayro can't be cancelled inside a page, and `RenderCache` can't be emptied. Drop the document thread when the selection changes, and see the watchdog in 8.4.

## 5. Office

### 5.1 The layers

| Layer | What | Time | When |
| --- | --- | --- | --- |
| 0 | `docProps/thumbnail.jpeg` | 1 ms local (zip open 0.05-0.25 ms warm) | Only when layer 1 will be slow: S3, network share, over 20 MB |
| 1 | Our renderer | 20-40 ms expected | Always |
| 2 | Installed preview handler (`IPreviewHandler`) | Up to seconds, not measured | The user picks "Show exact preview", or a legacy `.ppt` or `.doc` |

- Every sample deck had a thumbnail, but it's small, and only the first slide.
- This VM has no Office, so no handler exists for these formats. Layer 2 can never be the plan.
- **No COM automation.** It starts a full PowerPoint, shows dialogs and add-ins, and leaves processes behind.
- **No LibreOffice.** Hundreds of megabytes and seconds to start. Only useful for making reference images.

### 5.2 PPTX: build or reuse

`rpptx` 0.16 (MIT/Apache) renders slides in pure Rust. I ran it on eight decks:

| **[measured]** | Result |
| --- | --- |
| Six small decks | Open 9-85 ms, first slide 6-145 ms |
| 48 slides | Open 85-93 ms (331 ms the first time), first slide 440 ms |
| 60 slides, the same noisy photo on each | Open 27 ms, first slide **16.8 s** |
| Those two, cut down to one slide first | First slide 18 ms and 260 ms |
| Looks | Themes, gradients, tables, charts, shadows and Hebrew are good. Wingdings bullets become empty boxes, and text used a bundled Calibri lookalike because I passed it no system fonts |
| Cost | **+11.8 MB**, mostly bundled fonts. Twelve crates of its own, and the project is young |

Its public API always lays out every slide. Our renderer needs far less code than it has, and Windows already has the hard parts. So I measured a slide-sized drawing with Direct2D's
software target and DirectWrite: a gradient, eight wrapped paragraphs, Hebrew with English inside, Japanese, color emoji, a rotated shape.

| 1280x720 **[measured]** | |
| --- | --- |
| Create Direct2D and DirectWrite factories | 0.1 ms |
| First drawing in the process | 16-34 ms |
| Each drawing after that | **3.3-4.1 ms** |
| Added binary size | about nothing |
| Script order, font fallback, emoji | all correct |

Do not give Direct2D a hardware device: that took 1.5-2.2 s on this VM's driver.

**Build our own.** Use `rpptx` on the Mac or in tests to produce reference images, and copy ideas from `oxml-drawing` (preset shapes, color math). If the renderer slips, ship `rpptx` behind a build
feature, fed a deck cut down to one slide (rewrite `sldIdLst` in memory).

```rust
// [checked]
pub fn slide_canvas(wic: &IWICImagingFactory, d2d: &ID2D1Factory, w: u32, h: u32) -> Result<(IWICBitmap, ID2D1RenderTarget)> {
    unsafe {
        let bitmap = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let target = d2d.CreateWicBitmapRenderTarget(&bitmap, &D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0, dpiY: 96.0,
            ..Default::default()
        })?;
        Ok((bitmap, target))
    }
}
```

`Matrix3x2::rotation_around` takes degrees, not radians. I found out by looking at the picture.

**How it runs.** Open the zip directory once, read `presentation.xml` for the slide list and size, then parse only the slide asked for plus its layout, master and theme. Parsing those four took 0.1-0.3 ms. Cache
masters, layouts, themes and scaled pictures per deck. Pictures dominate, so decode them at their drawn size with the WIC path above. The slide strip reuses the same function at a small size.

### 5.3 PPTX renderer, version 1

| Area | In version 1 | Later | Never |
| --- | --- | --- | --- |
| Structure | Slide size and list, hidden slides marked, `mc:AlternateContent` (take the fallback) | Notes, sections | Animations, transitions |
| Inheritance | Placeholders matched by `idx`, then `type`, through layout and master. `txStyles`, `lstStyle` levels 1-9, `clrMap` and overrides, `showMasterSp` | | |
| Color | `srgbClr`, `schemeClr`, `sysClr`, `prstClr` with `lumMod`, `lumOff`, `shade`, `tint`, `alpha` | `hslClr`, `scrgbClr`, remaining transforms | |
| Fill | None, solid, linear and radial gradient, picture (stretch, tile), group fill, background references | Patterns, path gradients by shape | |
| Line | Width, color, dash presets, caps, joins, arrowheads | Compound lines | |
| Shapes | `xfrm` with rotation and flips, nested groups, connectors, `custGeom` with guides. Presets: rectangles (plain, rounded, snipped), ellipse, triangles, diamond, parallelogram, trapezoid, hexagon, arrows, chevron, pentagon arrow, callouts, stars, braces, brackets, donut, arc, pie, flowchart basics, plus | The other presets. An unknown one draws its bounding rectangle | 3D |
| Text | Runs with font, size, color, bold, italic, underline, strike, super- and subscript, caps. Theme fonts (`+mj-lt` and friends). Alignment, spacing, indents, tabs, insets, vertical anchor, wrapping, columns, `normAutofit` using its stored scale. Bullets: characters, numbering, pictures, symbol fonts. Right-to-left paragraphs. Vertical text | Computing autofit ourselves, justified CJK | WordArt warps |
| Pictures | JPEG, PNG, GIF, TIFF, BMP with `srcRect` crop, alpha, shape clipping. SVG through its stored PNG. EMF and WMF through GDI, for files not from the internet | Recolor, duotone, artistic effects | |
| Tables | Grid, merged cells, borders, fills, margins, header and band styles from `tableStyles.xml` | Built-in styles not stored in the file | |
| Charts | Bar, column, line, area, pie and doughnut from the cached values in the chart part | Scatter, combined, stacked variants beyond the basics, trend lines | Recalculation |
| SmartArt | The ready-made drawing part (`dsp:drawing`), same code as shapes | | Our own layout |
| Effects | Outer shadow, as a soft offset copy | Glow, reflection, soft edges | Bevel, 3D |
| Media, OLE | Stored picture with a play or object mark | | Running anything |

Charts are in version 1 because business decks are full of them, and the design mock-up shows one. An element we can't draw becomes a thin outlined box labelled with its kind, and the footer says "Simplified preview".
Encrypted files (an OLE container instead of a zip) get a card.

**Test it** against images made from the Apache POI sample decks: placement within 2 px and no missing text. Keep the pictures in the repository and look at every change.

### 5.4 DOCX, version 1

A flowed reading view in GPUI, not pages. It says so in the footer.

- Paragraphs, headings and runs with `styles.xml` inheritance. Lists from `numbering.xml`. Links open only with Ctrl+click.
- Tables as simple grids. Inline and anchored pictures in the flow. Page breaks as a rule.
- Right-to-left paragraphs (`w:bidi`) and runs.
- Tracked changes shown as accepted. Footnotes at the end. Text boxes in the flow.
- Not in: headers, footers, columns, exact fonts and spacing, fields other than their stored result.
- Parse `word/document.xml` as a stream with `quick-xml`. Emit after 200 blocks, then every 1,000. Draw with GPUI's `list`.

### 5.5 XLSX, version 1

- `calamine` 0.40: a 100,000-row sheet opened in 7.9 ms, its first 200 rows took 0.3 ms with `worksheet_cells_reader`, and the whole sheet 162 ms **[measured]**.
- Show 200 rows at once, continue in the background to 100,000 rows or 32 MB, then say "First 100,000 rows".
- Sheet tabs along the bottom. Column letters and row numbers stay in place. Numbers align right. Column width comes from the first 200 rows.
- `calamine` gives values, not formatted strings. Dates arrive as dates. Currency and percent formats need `styles.xml`, which is worth doing in version 1 for the 20 most common codes.
- It reads all shared strings on open, which can take seconds on huge files. Show sheet names and a skeleton meanwhile.
- No cell colors, charts or frozen panes in version 1.

## 6. HTML and Markdown

### 6.1 WebView2

Use `webview2-com` 0.39 directly. It uses the same `windows` 0.62 as GPUI, and includes the ARM64 loader. `wry` adds window handling and a protocol layer we would work around.

| **[measured]**, runtime 159, scripts off | |
| --- | --- |
| First ever, new data folder | 386-559 ms to a loaded page |
| New process, existing data folder | 218-284 ms |
| Navigate when warm | **5-13 ms** |
| Create again after closing | 60-715 ms |
| Memory | **6 more processes, 83 MB private** |
| Close | 5-12 ms, once 198 ms |

**Lifecycle.** Nothing exists until the first HTML preview. Create it after the selection has rested for 250 ms, and show the source text until it's ready. When the preview changes, hide the controller and call
`TrySuspend` with the memory target on low. After 60 s without HTML, close it so Bex goes back to one process. While it's warm, treat HTML as a fast format.

**Security.** An HTML file in Downloads is hostile until proven otherwise. The page is served from a made-up origin. Scripts are off, and every request comes to us. **[checked]**

```rust
const ORIGIN: &str = "https://bex-preview.invalid/";

/// `serve` answers for files under the previewed file's folder and returns `None` for the rest, which becomes a 403.
pub fn lock_down(env: ICoreWebView2Environment, view: &ICoreWebView2,
                 serve: impl Fn(&str) -> Option<(IStream, &'static str)> + 'static) -> Result<()> {
    unsafe {
        let s = view.Settings()?;
        s.SetIsScriptEnabled(false)?;
        s.SetIsWebMessageEnabled(false)?;
        s.SetAreHostObjectsAllowed(false)?;
        s.SetAreDefaultScriptDialogsEnabled(false)?;
        s.SetAreDevToolsEnabled(false)?;
        s.SetAreDefaultContextMenusEnabled(false)?;
        s.SetIsStatusBarEnabled(false)?;

        let mut token = 0;
        view.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        view.add_WebResourceRequested(&WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            let uri = webview2_com::take_pwstr(uri);
            let response = match uri.strip_prefix(ORIGIN).and_then(&serve) {
                Some((body, mime)) => env.CreateWebResourceResponse(&body, 200, w!("OK"), &HSTRING::from(format!("Content-Type: {mime}")))?,
                None => env.CreateWebResourceResponse(None, 403, w!("Blocked"), w!(""))?,
            };
            args.SetResponse(&response)
        })), &mut token)?;
        view.add_NavigationStarting(&NavigationStartingEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            args.SetCancel(!webview2_com::take_pwstr(uri).starts_with(ORIGIN))
        })), &mut token)?;
        view.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(|_, args|
            args.map_or(Ok(()), |a| a.SetHandled(true)))), &mut token)?;
        view.add_PermissionRequested(&PermissionRequestedEventHandler::create(Box::new(|_, args|
            args.map_or(Ok(()), |a| a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)))), &mut token)?;
        Ok(())
    }
}
```

- `serve` must reject `..`, absolute paths, UNC paths and links that leave the folder.
- Also cancel downloads, use an in-private profile, and keep the data folder in `%LOCALAPPDATA%\Bex\WebView2`.
- Add a `Content-Security-Policy` header that allows only our origin, inline styles and `data:` images. I haven't verified that the resource filter sees every kind of request, such as WebSockets or DNS
  prefetch. **Before shipping, test with a page that tries every way out, against a listening socket.**
- The same function serves S3 objects.

**The window on top.** The child window covers our menus and tooltips. Give it only the content rectangle. When a menu or dialog opens over it, capture the page with `CapturePreview`, show that picture and hide the
child. In the popup, nothing of ours overlaps the content, so there's nothing to solve. The composition controller avoids the problem but makes us forward all input; try it only if the capture flickers. WebView2 inside a real
GPUI window is untested.

**Keys.** Once clicked, the page has the keyboard. Handle `AcceleratorKeyPressed` for Esc, Space, Alt+P and arrows, and give focus back to the list.

### 6.2 Markdown

`pulldown-cmark` 0.13 without default features (+0.28 MB) into the same blocks as DOCX. Tables, task lists, strikethrough, footnotes and front matter. Raw HTML is shown as text. Relative images load through the normal
image path, remote ones become a placeholder. Code blocks are coloured. Ctrl+U toggles the source.

## 7. Everything else

### 7.1 Text, code, logs

1. Read 64 KiB with a positioned read. **No memory mapping**: a network drop or truncated file becomes an access violation.
2. Find the encoding: byte order mark, then valid UTF-8, then a check for UTF-16 without a mark (many zero bytes at even or odd places), then `chardetng` for the rest, including Hebrew windows-1255 and ISO-8859-8.
   Detection and decoding took under 0.1 ms **[measured]**. Show the encoding in the footer and let the user change it.
3. Paint the first screen without colors.
4. Then index line starts in the background, 1 MiB at a time, and grow the scrollbar. Store one offset per 64 lines for files over 100 MB.
5. `uniform_list` draws the visible lines, each decoded when needed. A 4 GB log uses the same memory as a small one.

**Long lines.** Cut display at 2,000 characters and say so. Minified files would otherwise freeze text layout. Wrapping is off by default and uses `list` when on.

**Direction.** Each line takes its direction from its first strong letter. Test with mixed Hebrew and English.

**JSON** is formatted when under 2 MB and valid; the original is one click away. **CSV** goes to the grid, with the delimiter guessed from the first 20 lines.

**Colors: `syntect` 5.3 with `fancy-regex`**, applied after the first paint.

| **[measured]** | |
| --- | --- |
| Load the default grammars | 1.2-1.5 ms |
| 13 KB of dense Rust, first use and later | 54 ms, 30 ms |
| Very long lines, about 60 of them | 149-209 ms |
| Binary size | +1.9 MB |

That's roughly 2 ms per KB, so a normal screenful takes 5-10 ms. Too slow for the first paint, fine right after it. Rules:

- Skip files over 1 MB and lines over 2,000 characters.
- Work from the top and save the parser state every 64 lines, so scrolling doesn't restart.
- Send the visible range first, then batches of 500 lines. Stop after 300 ms of work.

The default grammars don't include TypeScript, TOML, PowerShell or Kotlin. `two-face` 0.5 adds them; measure its size first. `onig` and tree-sitter compile C. If 1.9 MB turns out to matter, a small lexer of our own for comments, strings, numbers and keywords covers
most of the value.

**Binary files** get a hex view: 16 bytes per row, same virtual list. A file is binary if its first 4 KiB contain a zero byte and it isn't UTF-16.

### 7.2 Video and audio

Version 1: poster from the shell thumbnail, plus duration, size, codec, bit rate, artist and album from the property system. Extracting a new poster can take a long time, so it runs as a slow job. No autoplay.

**Playback later.** Audio is easy: `Windows.Media.Playback.MediaPlayer`. Video needs `IMFMediaEngineEx` drawing into a child window, like WebView2, because GPUI has no way to draw an external texture on Windows. A
DirectComposition visual next to GPUI's avoids the child window but needs access to GPUI's composition device. Both use Windows codecs, so nothing is added to the exe. **[inferred]**

### 7.3 Archives and folders

| Format | How | Watch out for |
| --- | --- | --- |
| ZIP family | Central directory at the end of the file. 100,000 entries in 25 ms; reading every entry's header adds 240-307 ms **[measured]** | Use `by_index_raw`, names may be in an old code page |
| 7z | `sevenz-rust2`, header only | Encrypted headers: ask for a password |
| TAR | Stream the headers, skip the bodies | Seek when possible. From a share read only the next header after a long skip, not a window: 4,000 entries took 66 MB with 16 KB each **[measured]** |
| TGZ, TXZ, TZST | Must be decompressed to the end | Show entries as they come, stop at 256 MB unpacked or 5 s with "More than N files". From a share also at 16 MB read or 1 s (5 s if the file is no larger than 16 MB), from S3 at 16 MB read: 256 MB was fetched for one click on a 381 MB file **[measured]** |
| RAR | Card only | The usable library is C++ |
| ISO | Later | |
| CAB, MSI | Card | |

The tree opens collapsed, folders first, with sizes and compression. Selecting an image or text inside an archive could preview it later: `ByteSource` allows it.

**Folders:** item count and the newest items at once. Total size after 250 ms, for local folders only, updating at most 10 times a second.

### 7.4 Cards

| Kind | Shows | Notes |
| --- | --- | --- |
| Fonts | Name, style, version, sample at four sizes, Hebrew sample when supported | Read with `skrifa`, already in GPUI. Draw through Direct2D with a private font collection. GPUI's `add_fonts` never lets go |
| EXE, DLL, MSI | Large icon, description, version, company, processor type | `GetFileVersionInfoW` plus the PE header. Verify the signature only on request, without network checks |
| Shortcuts | Target, arguments, start folder | `IShellLinkW::GetPath` with `SLGP_RAWPATH`. **Never `Resolve()`** |
| `.url` | Address as text | Parse it ourselves |
| Everything else | Icon, type, size, dates, "Show as text", "Show as hex" | |

### 7.5 Files that attack the previewer

In October 2025 Microsoft turned off Explorer previews for files from the internet, because a preview could be made to contact a server and leak the user's password hash. Our own renderers don't follow
references, so Bex can keep previewing these files, under fixed rules:

1. **Nothing in a file's content makes us open a path or address.** That includes UNC paths in shortcuts, icon locations, HTML, SVG, Markdown, linked pictures in Office files, and `.library-ms` and `.searchConnector-ms`. The file
   list has the same problem with shortcut icons.
2. Shell preview handlers never run for files marked as from the internet.
3. EMF and WMF aren't drawn for such files.
4. Decoders get size limits: 256 MP images, 512 MB uncompressed for a zip part, 64 levels of nested XML, 100,000 shapes.
5. Every job runs under `catch_unwind`, so **don't set `panic = "abort"`**. Workers get 8 MB stacks.

A crash inside WIC, `Windows.Data.Pdf` or a handler still takes Bex down. `ByteSource` in and pixels out is a boundary that can move to a helper process (`bex.exe --preview-host`). Do that if crash reports show a need.

## 8. The pipeline

### 8.1 Shape

```
selection changes
  -> PreviewSession (main thread): generation + 1, cancel the running jobs, update the header now
     -> cache hit: draw in this frame, done
     -> Quick job -> worker -> thumbnail, first text, first page
     -> Full job, when the timing rules allow -> worker -> final content
        -> channel -> session drops stale generations -> one notify per frame
     -> after 120 ms of rest: prefetch neighbours
```

One session per window. The pane and the popup are two views of it with different sizes. When the popup opens, the pane pauses.

### 8.2 Types **[checked]**

```rust
/// Set once, checked often. Every loop in a provider that can run for more than 5 ms checks it.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

/// Bytes, wherever they live. Blocking on purpose: every decoder we use is blocking.
pub trait ByteSource: Send + Sync {
    fn len(&self) -> u64;
    /// `Some` only for real local or UNC files, for APIs that insist on a path (shell thumbnails, preview handlers).
    fn local_path(&self) -> Option<&Path>;
    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize>;
    fn reach(&self) -> Reach;
}
pub enum Reach { Local, Share, CloudPlaceholder, Remote }

/// Equal keys mean equal pixels.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key { pub id: Identity, pub part: u32, pub px: (u16, u16), pub dark: bool }
pub enum Identity {
    File { path: PathBuf, modified: Option<SystemTime>, len: u64 },
    Object { bucket: Arc<str>, key: Arc<str>, etag: Arc<str> },
}

pub struct Request {
    pub source: Arc<dyn ByteSource>,
    pub key: Key,           // `key.px` is the target box in device pixels
    pub kind: FileKind,     // from extension, corrected by the first 4 KiB
    pub cancel: Cancel,
}

pub enum Content {
    Image(Arc<RenderImage>),
    Pages(Arc<dyn PagedDoc>),   // pdf, pptx
    Text(Arc<dyn TextDoc>),     // text, code, logs, hex
    Blocks(Arc<[Block]>),       // markdown, docx
    Table(Arc<dyn TableDoc>),   // csv, xlsx
    Tree(Arc<dyn TreeDoc>),     // archives, folders
    Web(WebDoc),                // html, drawn by the WebView2 host
    Card(InfoCard),             // everything else
}

pub enum Tier { Quick, Full }
pub enum Cost { Instant, Fast, Slow, Heavy }

pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn handles(&self, kind: FileKind) -> bool;
    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost>;   // None: this tier does not exist
    /// Runs on a preview worker. May call `emit` more than once; later content replaces earlier content.
    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail>;
}

pub trait PagedDoc: Send + Sync {
    fn page_count(&self) -> usize;
    fn page_size(&self, page: usize) -> (f32, f32);              // points; cheap, needed for the scrollbar
    fn render(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Arc<RenderImage>, Fail>;
}

pub enum Fail { Cancelled, Unsupported, Encrypted, Damaged, TooLarge(u64), Blocked(&'static str), Io(io::Error) }

/// One pending job per worker. A new job replaces the waiting one, so a held arrow key never builds a queue.
#[derive(Default)]
pub struct Slot { job: Mutex<Option<(Cancel, Job)>>, ready: Condvar }
pub type Job = Box<dyn FnOnce() + Send>;
impl Slot {
    pub fn put(&self, cancel: Cancel, job: Job) {
        if let Some((old, _)) = self.job.lock().unwrap().replace((cancel, job)) { old.cancel(); }
        self.ready.notify_one();
    }
    pub fn take(&self) -> (Cancel, Job) {
        let mut job = self.job.lock().unwrap();
        loop {
            if let Some(next) = job.take() { return next; }
            job = self.ready.wait(job).unwrap();
        }
    }
}
```

`load` is blocking, not `async`. Every decoder here blocks, and an async signature would only hide that. The async part is the channel back to the session.

Results go through an unbounded channel that a `cx.spawn` task on the main thread drains completely before calling `notify` once. The view is its own entity, so a preview arriving never redraws the file list.

### 8.3 Timing

Windows repeats a held key about every 33 ms at most. These are starting values to tune on real hardware.

| Event | Rule |
| --- | --- |
| Header: name, icon, size, date | Same frame, always |
| In the cache | Same frame, always |
| Quick tier | At once, even while a key repeats |
| Full tier, `Instant` or `Fast` (under 30 ms) | At once if the previous change was over 200 ms ago. Otherwise after 60 ms of rest |
| Full tier, `Slow` (30-500 ms) | Same as `Fast`, but only one at a time |
| `Heavy`: cold WebView2, handlers, whole S3 objects, folder sizes | After 250 ms of rest |
| Previous preview | Stays up to 100 ms, then header with icon and skeleton. Never blank, never a spinner before 400 ms. A photo that was left while it was decoded may still finish and be shown while the key is held (ux-spec, section 11): cancelling each at 33 ms left the pane blank for 1.3 to 1.9 s of 1.9 s with 48-megapixel photos |
| Neighbours | After 120 ms of rest: two ahead in the direction of travel, one behind. Local files, `Fast` or `Slow` only, not on battery saver |
| Pane resized | Stretch at once, decode again after 120 ms |

One key press gets an instant preview. A held key shows cached thumbnails as it goes and decodes properly where it stops.

### 8.4 Threads

- **Two foreground workers** (`std::thread`, 8 MB stacks, multithreaded COM apartment), each with a `Slot`. Two, because one can be stuck in a decode that can't be interrupted.
- **One prefetch worker** at background priority.
- One thread per open PDF or PPTX, ended when it leaves the cache.
- One single-threaded-apartment thread for shell preview handlers, created on first use.
- Not GPUI's `spawn_blocking`: we want named threads, COM set up once, and a mailbox instead of a queue. In tests, run jobs inline.
- **Watchdog:** a cancelled job still running after 2 s has its worker replaced and is left to finish. Allow two such threads, then show "This file takes too long to preview".
- Threads start with the first preview, not with the app. After 30 s without a preview they end.

### 8.5 Cache

- On the main thread, least recently used first out, counted in bytes. No locks.
- 96 MB of pixels, plus 16 MB of thumbnails. An item over a third of the budget isn't kept.
- After 30 s without a preview, or when minimized: drop to 24 MB.
- An open document counts what it holds, at most 48 MB each and two at a time.
- A file that changes while shown reloads after 200 ms of quiet and keeps its scroll position.

At the default pane size that's about 30 images, enough to go back and forth through a folder without decoding.

### 8.6 Sources

| | Local | Network share | OneDrive placeholder | S3 |
| --- | --- | --- | --- | --- |
| Quick tier | Shell cache | Shell cache | Shell cache | First 64 KiB |
| Full tier | Yes | Yes, up to the same limit as local, 128 MB; of a tar at most 16 MB | **Only on click**: reading downloads the file | Up to 8 MB, a PowerPoint file up to 64 MB, otherwise "Preview anyway" |
| Prefetch | Yes | No | No | No |

Check `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` and `FILE_ATTRIBUTE_OFFLINE` in the listing data before opening anything.

**S3.** `read_at` works on 256 KiB blocks with a shared 32 MB block cache, reads ahead four blocks when access is sequential, and sends `If-Match` so that one preview never mixes two versions. A worker blocks on the Tokio
runtime's handle, and cancelling aborts the request. What each format needs:

| Format | Bytes |
| --- | --- |
| Text | First 64 KiB |
| JPEG | First 64 KiB for the EXIF thumbnail, then all |
| ZIP, PPTX, DOCX, XLSX | Last 64 KiB, then the parts used |
| PDF | All of it for hayro. Above 8 MB, `Windows.Data.Pdf` through the stream below |

This adapter gives WIC, `Windows.Data.Pdf` and shell handlers any source. **[checked]**

```rust
#[implement(IStream)]
struct SourceStream { source: Arc<dyn ByteSource>, position: AtomicU64, cancel: Cancel }

impl ISequentialStream_Impl for SourceStream_Impl {
    fn Read(&self, out: *mut c_void, len: u32, read: *mut u32) -> HRESULT {
        let buffer = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), len as usize) };
        let mut done = 0;
        while done < buffer.len() {
            let at = self.position.load(Ordering::Relaxed);
            match self.source.read_at(at, &mut buffer[done..], &self.cancel) {
                Ok(0) => break,
                Ok(n) => { done += n; self.position.fetch_add(n as u64, Ordering::Relaxed); }
                Err(_) => return STG_E_READFAULT,
            }
        }
        if !read.is_null() { unsafe { *read = done as u32 } }
        if done == buffer.len() { S_OK } else { S_FALSE }
    }
    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT { STG_E_ACCESSDENIED }
}
impl IStream_Impl for SourceStream_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, new: *mut u64) -> Result<()> {
        let base = match origin { STREAM_SEEK_SET => 0, STREAM_SEEK_CUR => self.position.load(Ordering::Relaxed), _ => self.source.len() };
        let position = base.checked_add_signed(delta).ok_or(STG_E_INVALIDFUNCTION)?;
        self.position.store(position, Ordering::Relaxed);
        if !new.is_null() { unsafe { *new = position } }
        Ok(())
    }
    fn Stat(&self, out: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        unsafe { *out = STATSTG { r#type: STGTY_STREAM.0 as u32, cbSize: self.source.len(), ..Default::default() } }
        Ok(())
    }
    // Clone copies the position. Commit and Revert succeed. SetSize, CopyTo, LockRegion and UnlockRegion fail.
}
```

For `Windows.Data.Pdf`, wrap it with `CreateRandomAccessStreamOverStream`.

## 9. How it should feel

**From macOS Quick Look:**

- Space opens, Space or Esc closes. Enter opens the file in its app.
- The arrow keys keep moving the selection in the list, and the popup follows. This is the point of the feature.
- The size fits the content, up to 80% of the screen, and then stays put while moving through files of the same kind. It doesn't jump around.
- With several files selected, it pages through those: "Item 2 of 3".
- Opens in about 100 ms from the row it belongs to. No animation while a key repeats, or with animations turned off.

**What Explorer users expect:**

- Alt+P toggles the pane. Its width and state persist. It stays empty with "Select a file to preview" and says "No preview available" when that's the truth.
- Text can be selected and copied. The pane scrolls without taking the focus from the list.
- **Space already means something.** While type-ahead is active (a letter within the last second), Space belongs to the name being typed. Ctrl+Space still toggles selection.

**Keys while the popup is open:** Up and Down move through files. Page Up and Page Down scroll. Left and Right change page or slide in details view. Ctrl+plus, minus, 0 and Ctrl+wheel zoom. Ctrl+C copies the selected text, or else the file.

**The popup window.** A separate `WindowKind::PopUp` that never takes the focus. Creating a GPUI window on every press costs time, so create it on the first Space and hide it afterwards. GPUI has no call for hiding; use `ShowWindow` with
`SW_HIDE` and `SW_SHOWNOACTIVATE` on its HWND and check that hidden windows stop drawing **[inferred]**. A separate window can be larger than ours, and a web page in it doesn't collide with our menus. It's topmost by default, so hide it when
Bex loses focus.

**What the others do.** From the source of PowerToys Peek and QuickLook:

| | PowerToys Peek | QuickLook |
| --- | --- | --- |
| Images | Full-quality decode first with no target size; the thumbnail is only the fallback | The thumbnail inside the EXIF data first, then the full image |
| Text | Monaco inside WebView2, so text pays a browser's start-up | Capped at 5 MB, colors up to 0.5 MB |
| PDF | WebView2 | pdfium on the UI thread, opened twice |
| Office | Shell handlers in `prevhost.exe`, instances kept | Installed handlers only |
| Fast scrolling | Ignores further key presses for 100 ms, so at most 10 files a second and dropped keys | I found no debounce |

Both are separate apps that must first ask Explorer what's selected. We already know, and already have the thumbnail. QuickLook is GPL: learn from it, don't copy code. I couldn't check Seer: it's closed source.

## 10. Dependencies

Release, ARM64, one codegen unit, thin LTO, stripped, compared with an empty program. **[measured]** except where noted.

| Crate | Version | License | Adds | For |
| --- | --- | --- | --- | --- |
| `hayro` | 0.10 | Apache-2.0/MIT | 4.7 MB (4.0 without bundled fonts and character maps) | PDF |
| `syntect` (`regex-fancy`, no `onig`) | 5.3 | MIT | 1.9 MB | Code colors |
| `image` (jpeg, png, gif, webp) | 0.25 | MIT/Apache-2.0 | 0.6 MB, partly in GPUI already | Animation, fallback |
| `calamine` | 0.40 | MIT | 0.54 MB, including zip and XML | Spreadsheets |
| `pulldown-cmark` | 0.13 | MIT | 0.28 MB | Markdown |
| `encoding_rs` + `chardetng` | 0.8 / 1.0 | Apache-2.0/MIT, BSD-3 | 0.25 MB | Encodings |
| `zip` (`deflate` only) | 9 | MIT | 0.17 MB | Archives, Office |
| `quick-xml` | 0.43 | MIT | 0.03 MB | Office |
| `csv`, `tar` | 1.4 / 0.4 | MIT-compatible | 0.03 MB each | Tables, archives |
| `sevenz-rust2` | 0.30 | Apache-2.0 | not measured | 7z |
| `webview2-com` | 0.39 | MIT | not measured | HTML |
| `windows` | **0.62**, like GPUI | MIT/Apache-2.0 | bindings only | WIC, Direct2D, PDF fallback, shell |

**About 8 MB in total**, more than half of it hayro. Rejected: `rpptx` at 11.8 MB, pdfium at 7.1 MB plus a DLL to ship.

**Build time.** A clean optimized build of all of these plus `rpptx`, 250 crates, took about two minutes on the Mac. The slowest that we'd keep: `read-fonts` 24 s, `skrifa` 9 s, `moxcms` 8 s, `pic-scale` 7 s, hayro's own crates 5-6 s each. GPUI already builds
`read-fonts` and `skrifa`; check with `cargo tree -d` that hayro uses the same versions.

`windows` is at 0.101 on crates.io. Stay on 0.62 until GPUI and `webview2-com` move.

## 11. Order of work and what to test

1. Pipeline, cards, images, text. This is most of what people preview, and proves the timing.
2. PDF.
3. PPTX, with the slide strip.
4. ZIP, Markdown, CSV, XLSX, DOCX.
5. HTML.
6. Fallbacks: `Windows.Data.Pdf`, shell handlers. Then S3 sources, 7z and TAR.
7. Playback.

Gates, on real hardware, optimized build:

| Test | Pass |
| --- | --- |
| Hold Down through 500 mixed files | No frame over 16.7 ms, and the final preview complete within 150 ms of release |
| Uncached 12 MP JPEG, and a 1 MB text file | First pixel under 50 ms at the 95th percentile |
| First page of a 20 MB PDF | Under 150 ms, cold |
| First slide of a 60-slide, 50 MB deck | Under 100 ms, cold |
| Pane open, nothing happening | No frames, no wake-ups |
| 1,000 previews in a row | Memory within 20 MB of where it was after 100 |
| 60 s after the last HTML preview | No WebView2 processes |
| Damaged and hostile files, including the pdf.js set | No crash, no network traffic |
| File deleted, or share unplugged, during a preview | A message, and the list still responds |

## 12. Open risks

- **Not tested at all:** WebView2 or any child window inside a GPUI window, shell handlers with Office installed, video, 7z, S3, and everything on a real ARM laptop or an x64 PC.
- **hayro is young.** 24 files isn't many. Run it over a few thousand real PDFs before release and count how often the fallback is needed.
- **PPTX is the largest piece.** Version 1 will look wrong on some decks. "Simplified preview" and the exact-preview button have to be honest about it.
- **HEIC needs the HEVC extension**, which many PCs don't have. The card must name it and link to the Store.
- **`Windows.Data.Pdf` is unpredictable on first use.** It must never sit between the user and the first page.
- **WIC can't always be interrupted.** A progressive 48 MP JPEG holds a worker for over half a second.
- **The shell can block.** Thumbnail providers run in our process. The watchdog limits the damage but doesn't remove it.

## 13. Sources

Sample files and benchmark code are in `~/.cache/bex/seed/preview` on the development Mac (`src/bench` for the Rust programs, `src/run*.ps1` for how they were run).

- Direct composition layers: <https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd>
- WebView2 performance: <https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/performance>
- Explorer preview change of October 2025: <https://support.microsoft.com/help/5070960>
- hayro: <https://docs.rs/hayro>, <https://github.com/LaurenzV/hayro>
- pdfium builds: <https://github.com/bblanchon/pdfium-binaries>
- syntect: <https://github.com/trishume/syntect>
- rpptx: <https://github.com/tensorbee/rdocx>
- PowerToys Peek: <https://github.com/microsoft/PowerToys/tree/main/src/modules/peek>
- QuickLook: <https://github.com/QL-Win/QuickLook>
- Test files: <https://github.com/mozilla/pdf.js/tree/master/test/pdfs>, <https://github.com/apache/poi/tree/trunk/test-data/slideshow>

## Several artists in an MP3: what other programs write and read

Looked at on 31 Dec 2026 and 1 Jan 2027. Windows is 11 24H2, asked through the shell's properties; not seen on Windows 10.

| Program | Several artists |
| --- | --- |
| Mp3tag 3.37.2 (run) | Typed as `A\\B`. Zero between the values, in its default ID3v2.3 as well as in 2.4, for TPE1 and TPE2. `A/B` stays one text |
| Picard (source) | A list. ID3v2.4 by default; in 2.3 the values are joined with a text that can be set, "/" by default, album artists too |
| Kid3 (source) | One field, with a bar between the values |
| TagLib (source) | Writes 2.4 by default, with zero between |
| Automated-Mp3-Gui (source) | One text in ID3v2.3; no lists |
| `music-metadata` 11.12.3 (run) | 2.3: TPE1 at zero, else at "/". **TPE2 in 2.3 is never split**, so Mp3tag's two album artists come as one text with a zero in it. 2.4: both at zero |
| Windows (run) | 2.4: title, all track artists, album, year, track and disc. Only the **first** album artist and the first genre. No comment if it is in UTF-8, or if its language is "und". File Explorer's Details pane shows the picture too |
| Windows Media Player Legacy (run) | 2.3: everything. 2.4: in its library title, all track artists, first album artist, year and picture. Asked about a file that isn't in its library, it gives the first track artist only, and no year, comment or picture, whatever the encoding, and only the first artist of Mp3tag's 2.4 as well |

So Bex joins track artists with "/" in 2.3, writes 2.4 only when there is more than one album artist, and uses UTF-16 there for
what isn't ASCII, for the sake of Windows' comment.
