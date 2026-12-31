//! `preview-doc`: documents through their preview providers, without the pipeline.

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use bex_core::{entry::Time, error::Error};
use bex_preview::{
    Bitmap, ByteSource, Cancel, Content, Fail, FileKind, Identity, Key, PagedDoc, Reach, Request,
    Tier,
    model::{Block, Marker, Rich, TableDoc},
    pdf::PdfDoc,
    registry::providers_for,
    source::FileSource,
};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "preview-doc",
    usage: "<file> [--password P] [--px WIDTHxHEIGHT] [--page N] [--all] [--png FOLDER] [--text] [--windows-pdf] [--share MB/S] \
            [--sheet N] [--at ROW] [--rows N] [--end] [--quiet]",
    about: "Opens a PDF, document, spreadsheet or CSV as the preview does and says what came out and how long it took.\n\
            PDF: draws page 1 and a middle page, or --page, or --all; --png saves them; --text prints their text;\n\
            --windows-pdf uses the system's renderer; --share treats the file as one on a network share of that speed,\n\
            with 1 ms for each read. Tables: prints --rows rows from --at; --end finds the end first.\n\
            --quiet leaves out the content of documents and tables.",
    run,
};

struct Options {
    px: (u16, u16),
    page: Option<usize>,
    all: bool,
    png: Option<PathBuf>,
    text: bool,
    sheet: Option<usize>,
    at: u64,
    rows: u64,
    end: bool,
    quiet: bool,
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let size: Option<String> = args.option("--px")?;
    let px = match &size {
        None => Some((1000, 10_000)),
        Some(text) => text
            .split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))),
    };
    let options = Options {
        px: px.ok_or_else(|| Failure::Usage("--px is like 1000x1400".into()))?,
        page: args.option("--page")?,
        all: args.flag("--all"),
        png: args.option("--png")?,
        text: args.flag("--text"),
        sheet: args.option("--sheet")?,
        at: args.option("--at")?.unwrap_or(0),
        rows: args.option("--rows")?.unwrap_or(20),
        end: args.flag("--end"),
        quiet: args.flag("--quiet"),
    };
    let password: Option<String> = args.option("--password")?;
    let system = args.flag("--windows-pdf");
    let share: Option<u64> = args.option("--share")?;
    let place = args.place()?;
    args.done()?;
    let Some(path) = place.local() else {
        return Err(Failure::Usage("only local files".into()));
    };
    let path = path.to_path_buf();
    let name = place.title();

    let start = Instant::now();
    let file = FileSource::open(&path, Reach::Local).map_err(Error::from)?;
    let read = Arc::new(AtomicU64::new(0));
    let source: Arc<dyn ByteSource> = match share {
        None => Arc::new(file),
        Some(speed) => Arc::new(Share {
            file,
            speed: speed.max(1) << 20,
            read: read.clone(),
        }),
    };
    let cancel = Cancel::new();
    let head = source.read_up_to(0, 4096, &cancel).map_err(Error::from)?;
    let kind = FileKind::of(&name, &head);
    writeln!(context.out, "file      {name}  ({} bytes)", source.len())?;
    writeln!(context.out, "kind      {kind:?}")?;

    if system {
        let doc = PdfDoc::open_with_system(source, password.as_deref(), &cancel);
        writeln!(
            context.out,
            "opened    {:.1} ms with Windows.Data.Pdf",
            ms(start.elapsed())
        )?;
        return match doc {
            Ok(doc) => pages(context, &doc, &path, &options),
            Err(fail) => failed(context, &fail),
        };
    }

    let request = Request {
        key: Key {
            id: Identity {
                location: place.clone(),
                len: source.len(),
                modified: Time::UNKNOWN,
                version: None,
            },
            part: 0,
            px: options.px,
            dark: false,
            cover: 360,
        },
        source,
        kind,
        name: name.as_str().into(),
        password: password.map(Into::into),
        cancel,
    };
    for provider in providers_for(kind) {
        writeln!(
            context.out,
            "provider  {}, expects {:?}",
            provider.name(),
            provider.cost(Tier::Full, &request)
        )?;
        let mut last = None;
        let mut times = Vec::new();
        let result = provider.load(Tier::Full, &request, &mut |content| {
            times.push(format!("{:.1} ms {content:?}", ms(start.elapsed())));
            last = Some(content);
        });
        for time in times {
            writeln!(context.out, "emitted   {time}")?;
        }
        writeln!(context.out, "loaded    {:.1} ms", ms(start.elapsed()))?;
        if let Err(fail) = &result {
            failed(context, fail)?;
        }
        match last {
            Some(Content::Pages(doc)) => pages(context, &*doc, &path, &options)?,
            Some(Content::Table(doc)) => table(context, &*doc, &options)?,
            Some(Content::Blocks(blocks)) if !options.quiet => {
                let mut pictures = Pictures {
                    folder: options.png.as_deref(),
                    path: &path,
                    count: 0,
                };
                for block in &*blocks {
                    print(context, block, 0, &mut pictures)?;
                }
            }
            _ => {}
        }
        if !matches!(result, Err(Fail::Unsupported)) {
            break;
        }
    }
    if share.is_some() {
        let read = read.load(Relaxed) / 1024;
        writeln!(context.out, "read      {read} KB from the share")?;
    }
    writeln!(context.out, "memory    {}", memory())?;
    Ok(())
}

/// A file that is read as slowly as from a network share. The person's folders are on some.
struct Share {
    file: FileSource,
    /// Bytes in a second.
    speed: u64,
    read: Arc<AtomicU64>,
}

impl ByteSource for Share {
    fn len(&self) -> u64 {
        self.file.len()
    }

    fn local_path(&self) -> Option<&Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> std::io::Result<usize> {
        let n = self.file.read_at(offset, buf, cancel)?;
        self.read.fetch_add(n as u64, Relaxed);
        let time = Duration::from_secs_f64(n as f64 / self.speed as f64);
        std::thread::sleep(Duration::from_millis(1) + time);
        Ok(n)
    }

    fn reach(&self) -> Reach {
        Reach::Share
    }
}

fn failed(context: &mut Context, fail: &Fail) -> Result<(), Failure> {
    Ok(writeln!(context.out, "failed    {fail}")?)
}

fn pages(
    context: &mut Context,
    doc: &dyn PagedDoc,
    path: &Path,
    options: &Options,
) -> Result<(), Failure> {
    let count = doc.page_count();
    let (w, h) = doc.page_size(0);
    writeln!(
        context.out,
        "pages     {count}, the first {w:.1} by {h:.1} points"
    )?;
    let cancel = Cancel::new();
    let wanted: Vec<usize> = match options.page {
        Some(page) => vec![page.saturating_sub(1)],
        None if options.all => (0..count).collect(),
        None if count > 1 => vec![0, count / 2],
        None => vec![0],
    };
    for page in wanted {
        let start = Instant::now();
        let bitmap = doc.render(page, options.px, &cancel);
        let took = ms(start.elapsed());
        match &bitmap {
            Ok(bitmap) => {
                writeln!(context.out, "page {:<4} {took:.1} ms  {bitmap:?}", page + 1)?;
                save(
                    context,
                    bitmap,
                    path,
                    &format!("p{}", page + 1),
                    options.png.as_deref(),
                )?;
            }
            Err(fail) => failed(context, fail)?,
        }
        let start = Instant::now();
        if let Some(better) = doc.refine(page, options.px, &cancel).ok().flatten() {
            writeln!(context.out, "refined   {:.1} ms more", ms(start.elapsed()))?;
            save(
                context,
                &better,
                path,
                &format!("p{}-refined", page + 1),
                options.png.as_deref(),
            )?;
        }
        if options.text {
            let start = Instant::now();
            match doc.text(page, &cancel) {
                Ok(text) => {
                    writeln!(
                        context.out,
                        "text      {:.1} ms, {} letters",
                        ms(start.elapsed()),
                        text.chars().count()
                    )?;
                    writeln!(context.out, "{text}")?;
                }
                Err(fail) => failed(context, &fail)?,
            }
        }
    }
    writeln!(context.out, "holds     {} KB", doc.byte_len() / 1024)?;
    Ok(())
}

fn table(context: &mut Context, doc: &dyn TableDoc, options: &Options) -> Result<(), Failure> {
    let cancel = Cancel::new();
    let count = doc.sheets().len();
    for sheet in (0..count).filter(|i| options.sheet.is_none_or(|sheet| sheet == i + 1)) {
        if options.end {
            let (start, mut calls) = (Instant::now(), 0);
            let result = doc.read_to_end(sheet, &cancel, &mut || calls += 1);
            writeln!(
                context.out,
                "end       {:.1} ms, told {calls} times",
                ms(start.elapsed())
            )?;
            if let Err(fail) = result {
                failed(context, &fail)?;
            }
        }
        let start = Instant::now();
        let range = options.at..options.at + options.rows;
        let result = doc.fetch(sheet, range.clone(), &cancel);
        writeln!(context.out, "rows      {:.1} ms", ms(start.elapsed()))?;
        if let Err(fail) = result {
            failed(context, &fail)?;
        }
        let facts = doc.sheets()[sheet].clone();
        writeln!(
            context.out,
            "sheet     {:?}: {} rows by {} columns, complete {}, capped {}, widths {:?}",
            facts.name, facts.rows, facts.columns, facts.complete, facts.capped, facts.widths
        )?;
        let shown = options.at.min(facts.rows)..range.end.min(facts.rows);
        match doc.rows(sheet, shown.clone()) {
            Some(rows) if !options.quiet => {
                for (i, row) in shown.zip(&*rows) {
                    let cells: Vec<String> = row
                        .iter()
                        .map(|cell| format!("{}{}", if cell.numeric { "=" } else { "" }, cell.text))
                        .collect();
                    writeln!(context.out, "{:>7} {}", i + 1, cells.join(" | "))?;
                }
            }
            Some(_) => {}
            None => writeln!(
                context.out,
                "failed    the rows are not there after fetching"
            )?,
        }
    }
    writeln!(context.out, "holds     {} KB", doc.byte_len() / 1024)?;
    Ok(())
}

struct Pictures<'a> {
    folder: Option<&'a Path>,
    path: &'a Path,
    count: usize,
}

fn print(
    context: &mut Context,
    block: &Block,
    depth: usize,
    pictures: &mut Pictures,
) -> Result<(), Failure> {
    let pad = "    ".repeat(depth);
    let out = &mut context.out;
    match block {
        Block::Heading(level, text) => writeln!(out, "{pad}H{level} {}", rich(text))?,
        Block::Paragraph(text) => writeln!(out, "{pad}P  {}", rich(text))?,
        Block::ListItem {
            depth,
            marker,
            text,
        } => {
            let marker = match marker {
                Marker::Bullet => "-".into(),
                Marker::Number(number) => number.to_string(),
                Marker::Task(done) => format!("[{}]", if *done { 'x' } else { ' ' }),
            };
            writeln!(
                out,
                "{pad}LI {}{marker} {}",
                "  ".repeat((*depth).into()),
                rich(text)
            )?;
        }
        Block::InItem { block, .. } => {
            writeln!(out, "{pad}IN")?;
            print(context, block, depth + 1, pictures)?;
        }
        Block::Quote(blocks) => {
            writeln!(out, "{pad}QUOTE")?;
            for block in blocks {
                print(context, block, depth + 1, pictures)?;
            }
        }
        Block::Code(language, text) => {
            writeln!(out, "{pad}CODE {}", language.as_deref().unwrap_or("-"))?;
            for line in text.lines() {
                writeln!(out, "{pad}    {line}")?;
            }
        }
        Block::Table {
            rows,
            header_rows,
            rtl,
        } => {
            writeln!(
                out,
                "{pad}TABLE {} rows, {header_rows} of them headers{}",
                rows.len(),
                if *rtl { ", from the right" } else { "" }
            )?;
            for row in rows {
                let cells: Vec<String> = row.iter().map(rich).collect();
                writeln!(out, "{pad}    {}", cells.join(" | "))?;
            }
        }
        Block::Part { block, .. } => {
            writeln!(out, "{pad}PART")?;
            print(context, block, depth, pictures)?;
        }
        Block::FirstRows(rows) => writeln!(out, "{pad}FIRST {rows} ROWS")?,
        Block::Picture { bitmap, size, alt } => {
            pictures.count += 1;
            writeln!(
                out,
                "{pad}PICTURE {bitmap:?} for {:.0} by {:.0} points: {alt}",
                size.0, size.1
            )?;
            save(
                context,
                bitmap,
                pictures.path,
                &format!("i{}", pictures.count),
                pictures.folder,
            )?;
        }
        Block::PictureSpace(size) => writeln!(out, "{pad}SPACE {size:?}")?,
        Block::PictureFile { path, alt } => writeln!(out, "{pad}PICTURE FILE {path} ({alt})")?,
        Block::PictureMissing(reason) => writeln!(out, "{pad}PICTURE MISSING {reason}")?,
        Block::Rule => writeln!(out, "{pad}----")?,
        Block::PageBreak => writeln!(out, "{pad}==== page")?,
        _ => writeln!(out, "{pad}?")?,
    }
    Ok(())
}

/// The text with its formatting in marks, so that a person can check it.
fn rich(text: &Rich) -> String {
    let mut out = String::new();
    if text.rtl {
        out.push_str("<rtl>");
    }
    if text.align != Default::default() {
        out.push_str(&format!("<{:?}>", text.align));
    }
    let mut at = 0;
    for (range, style) in &text.runs {
        let (start, end) = (range.start as usize, range.end as usize);
        out.push_str(&text.text[at..start]);
        let mut marks = String::new();
        for (set, mark) in [
            (style.bold, "b"),
            (style.italic, "i"),
            (style.underline, "u"),
            (style.strike, "s"),
            (style.code, "`"),
            (style.shift > 0, "^"),
            (style.shift < 0, "_"),
        ] {
            if set {
                marks.push_str(mark);
            }
        }
        if let Some([r, g, b]) = style.color {
            marks.push_str(&format!("#{r:02x}{g:02x}{b:02x}"));
        }
        if let Some(link) = &style.link {
            marks.push_str(&format!("->{link}"));
        }
        out.push_str(&format!("{{{marks}:{}}}", &text.text[start..end]));
        at = end;
    }
    out.push_str(&text.text[at..]);
    out.replace('\n', "\\n")
}

/// Writes a picture as `<file name>-<part>.png`.
fn save(
    context: &mut Context,
    bitmap: &Bitmap,
    path: &Path,
    part: &str,
    folder: Option<&Path>,
) -> Result<(), Failure> {
    let Some(folder) = folder else { return Ok(()) };
    let stem = path.file_name().unwrap_or_default().to_string_lossy();
    let file = folder.join(format!("{stem}-{part}.png"));
    let rgba: Vec<u8> = bitmap
        .bytes()
        .as_chunks()
        .0
        .iter()
        .flat_map(|&[b, g, r, a]| [r, g, b, a])
        .collect();
    std::fs::create_dir_all(folder)?;
    let out = BufWriter::new(File::create(&file)?);
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(out),
        &rgba,
        bitmap.width(),
        bitmap.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(std::io::Error::other)?;
    writeln!(context.out, "saved     {}", file.display())?;
    Ok(())
}
