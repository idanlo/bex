//! `preview`: what the preview providers make of files, as pictures and text to look at.

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{Entry, Location, job::Cancel};
use bex_preview::{
    Bitmap, Content, Fail, FileKind, Identity, Key, Provider, Request, Tier,
    model::{Block, Rich, TableDoc, TextDoc, TreeDoc},
    registry,
    source::{self, BlockCache},
};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "preview",
    usage: "<file>... [--px N|WxH] [--tier quick|full] [--out FILE|FOLDER] [--time] [--repeat N] [--dark] \
            [--as text|hex] [--password TEXT] [--page N] [--lines N] [--asked] [--each]",
    about: "Makes previews without the pipeline around it. --out writes a picture as PNG and everything else as text;\n\
            with several files it is a folder. --each takes the files inside the folders given. --asked reads files\n\
            that are only in the cloud. --time prints how long each step took.",
    run,
};

struct Options {
    px: (u16, u16),
    tier: Tier,
    out: Option<PathBuf>,
    time: bool,
    repeat: u32,
    dark: bool,
    show_as: Option<FileKind>,
    password: Option<Arc<str>>,
    page: usize,
    lines: u64,
    asked: bool,
}

/// `800` or `1200x1600`.
pub fn size(text: &str) -> Result<(u16, u16), Failure> {
    let (w, h) = text.split_once('x').unwrap_or((text, text));
    match (w.parse(), h.parse()) {
        (Ok(w), Ok(h)) if w > 0 && h > 0 => Ok((w, h)),
        _ => Err(Failure::Usage(format!("{text} is not a size"))),
    }
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let px = args.option::<String>("--px")?;
    let options = Options {
        px: size(px.as_deref().unwrap_or("1000"))?,
        tier: match args.option::<String>("--tier")?.as_deref() {
            None | Some("full") => Tier::Full,
            Some("quick") => Tier::Quick,
            Some(other) => return Err(Failure::Usage(format!("no tier is called {other}"))),
        },
        out: args.option("--out")?,
        time: args.flag("--time"),
        repeat: args.option("--repeat")?.unwrap_or(1).max(1),
        dark: args.flag("--dark"),
        show_as: match args.option::<String>("--as")?.as_deref() {
            None => None,
            Some("text") => Some(FileKind::AsText),
            Some("hex") => Some(FileKind::AsHex),
            Some(other) => return Err(Failure::Usage(format!("can't show it as {other}"))),
        },
        password: args.option::<String>("--password")?.map(Arc::from),
        page: args.option("--page")?.unwrap_or(0),
        lines: args.option("--lines")?.unwrap_or(40),
        asked: args.flag("--asked"),
    };
    let each = args.flag("--each");
    let mut files = Vec::new();
    while let Some(place) = args.next_place()? {
        let backend = context.backends.for_location(&place)?;
        let entry = backend.stat(&place)?;
        if !each || !entry.kind.is_container() {
            files.push((place, entry));
            continue;
        }
        let mut inside = Vec::new();
        backend.list(&place, &Cancel::new(), &mut |entries| {
            inside.extend(entries);
            std::ops::ControlFlow::Continue(())
        })?;
        inside.retain(|entry| !entry.kind.is_container());
        inside.sort_by(|a, b| a.name.cmp(&b.name));
        let place = |entry: Entry| Some((place.child(entry.name.as_ref(), entry.kind)?, entry));
        files.extend(inside.into_iter().filter_map(place));
    }
    args.done()?;
    if files.is_empty() {
        return Err(Failure::Usage("a file is missing".into()));
    }
    let several = files.len() > 1;
    if let (true, Some(folder)) = (several, &options.out) {
        std::fs::create_dir_all(folder)?;
    }
    let blocks = BlockCache::default();
    for (place, entry) in &files {
        for round in 0..options.repeat {
            let last = round + 1 == options.repeat;
            one(context, &blocks, place, entry, &options, several, last)?;
        }
    }
    if options.time {
        writeln!(context.out, "memory: {}", memory())?;
    }
    Ok(())
}

/// Something that was emitted, and when.
struct Emitted {
    at: Duration,
    content: Content,
}

fn one(
    context: &mut Context,
    blocks: &BlockCache,
    place: &Location,
    entry: &Entry,
    options: &Options,
    several: bool,
    last: bool,
) -> Result<(), Failure> {
    let out = &mut context.out;
    let name = entry.name.display();
    let start = Instant::now();
    let opened = source::open(&context.backends, blocks, place, entry, options.asked);
    let source = match opened {
        Ok(source) => source,
        Err(e) => {
            writeln!(out, "{name}: {e}")?;
            return Ok(());
        }
    };
    let cancel = Cancel::new();
    let kind = if source.folder().is_some() {
        FileKind::Folder
    } else {
        match source.read_up_to(0, 4096, &cancel) {
            Ok(head) => FileKind::of(&name, &head),
            Err(e) => {
                writeln!(out, "{name}: can't be read: {e}")?;
                return Ok(());
            }
        }
    };
    let kind = options.show_as.unwrap_or(kind);
    let open_took = start.elapsed();
    let request = Request {
        key: Key {
            id: Identity {
                location: place.clone(),
                len: source.len(),
                modified: entry.modified,
                version: None,
            },
            part: 0,
            px: options.px,
            dark: options.dark,
            cover: 360,
        },
        source,
        kind,
        name: name.into(),
        password: options.password.clone(),
        cancel,
    };
    let mut emitted: Vec<Emitted> = Vec::new();
    let mut result = Err(Fail::Unsupported);
    let mut used: Option<Arc<dyn Provider>> = None;
    let start = Instant::now();
    for provider in registry::providers_for(kind) {
        if provider.cost(options.tier, &request).is_none() {
            continue;
        }
        result = provider.load(options.tier, &request, &mut |content| {
            emitted.push(Emitted {
                at: start.elapsed(),
                content,
            });
        });
        used = Some(provider);
        if !matches!(result, Err(Fail::Unsupported)) || !emitted.is_empty() {
            break;
        }
    }
    let took = start.elapsed();
    let provider = used.as_ref().map_or("none", |p| p.name());
    write!(out, "{}: {kind:?} by {provider}", request.name)?;
    if let Err(e) = &result {
        write!(out, ", {e}")?;
    }
    if options.time {
        write!(out, ", open {:.2} ms", ms(open_took))?;
        for Emitted { at, content } in emitted.iter().take(8) {
            write!(out, ", {content:?} at {:.2} ms", ms(*at))?;
        }
        if emitted.len() > 8 {
            write!(out, ", and {} more", emitted.len() - 8)?;
        }
        write!(out, ", done {:.2} ms", ms(took))?;
    }
    writeln!(out)?;
    if !last {
        return Ok(());
    }
    if result.is_ok()
        && options.tier == Tier::Full
        && let Some(provider) = &used
    {
        let start = Instant::now();
        match provider.facts(&request) {
            Ok(facts) => {
                for (label, value) in &facts {
                    writeln!(out, "    {label}: {value}")?;
                }
                if options.time && !facts.is_empty() {
                    writeln!(out, "    (facts {:.2} ms)", ms(start.elapsed()))?;
                }
            }
            Err(e) => writeln!(out, "    no facts: {e}")?,
        }
    }
    let Some(Emitted { content, .. }) = emitted.pop() else {
        return Ok(());
    };
    // Pages become a picture here, as the pipeline does it.
    let start = Instant::now();
    let content = match content {
        Content::Pages(doc) => {
            let (w, h) = doc.page_size(options.page);
            let (page, count) = (options.page + 1, doc.page_count());
            writeln!(out, "    page {page} of {count}, {w} x {h} points")?;
            match doc.render(options.page, options.px, &request.cancel) {
                Ok(bitmap) => {
                    if options.time {
                        writeln!(out, "    (page {:.2} ms)", ms(start.elapsed()))?;
                    }
                    Content::Image(bitmap)
                }
                Err(e) => {
                    writeln!(out, "    can't be drawn: {e}")?;
                    return Ok(());
                }
            }
        }
        other => other,
    };
    let picture = match &content {
        Content::Image(bitmap) => Some(bitmap),
        Content::Card(card) => card.picture.as_deref(),
        _ => None,
    };
    if let Some(bitmap) = picture {
        writeln!(out, "    {} x {} pixels", bitmap.width(), bitmap.height())?;
    }
    let file = |extension: &str| {
        let path = options.out.as_deref()?;
        Some(if several {
            path.join(format!("{}.{extension}", request.name))
        } else {
            path.to_path_buf()
        })
    };
    if let (Some(bitmap), Some(path)) = (picture, file("png")) {
        save(bitmap, &path)?;
    }
    if !matches!(content, Content::Image(_)) {
        match file("txt").filter(|path| path.extension().is_none_or(|e| e != "png")) {
            Some(path) => {
                let mut file = BufWriter::new(File::create(path)?);
                tell(&mut file, &content, options.lines, &request.cancel)?;
                file.flush()?;
            }
            None => tell(out, &content, options.lines, &request.cancel)?,
        }
    }
    Ok(())
}

fn save(bitmap: &Bitmap, path: &Path) -> Result<(), Failure> {
    let mut pixels = bitmap.bytes().to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let kind = image::ColorType::Rgba8;
    image::save_buffer(path, &pixels, bitmap.width(), bitmap.height(), kind)
        .map_err(|e| Failure::Output(std::io::Error::other(e)))
}

/// Writes what is not a picture as text.
fn tell(
    out: &mut dyn Write,
    content: &Content,
    lines: u64,
    cancel: &Cancel,
) -> Result<(), Failure> {
    match content {
        Content::Image(_) | Content::Pages(_) => {}
        Content::Text(doc) => text(out, &**doc, lines, cancel)?,
        Content::Tree(doc) => tree(out, &**doc, lines)?,
        Content::Table(doc) => table(out, &**doc, lines, cancel)?,
        Content::Blocks(blocks) => self::blocks(out, blocks, 1)?,
        Content::Web(doc) => writeln!(out, "    {doc:?}")?,
        Content::Sound(sound) => {
            let cover = sound.cover.as_ref().map(|it| (it.width(), it.height()));
            writeln!(
                out,
                "    {:?}, {:?}, cover {cover:?}",
                sound.info.tags, sound.info.length
            )?;
        }
        Content::Card(card) => {
            for (label, value) in &card.facts {
                writeln!(out, "    {label}: {value}")?;
            }
            if let Some(reason) = &card.reason {
                writeln!(out, "    because {reason:?}, offers {:?}", card.actions)?;
            }
        }
    }
    Ok(())
}

fn text(
    out: &mut dyn Write,
    doc: &dyn TextDoc,
    lines: u64,
    cancel: &Cancel,
) -> Result<(), Failure> {
    let (count, complete) = doc.line_count();
    let more = if complete { "" } else { " so far" };
    writeln!(out, "    {count} lines{more}, {}", doc.encoding())?;
    if let Err(e) = doc.fetch(0..lines, cancel) {
        writeln!(out, "    can't be read: {e}")?;
    }
    for line in doc.lines(0..lines).into_iter().flatten() {
        let direction = if line.rtl { "<" } else { "|" };
        write!(out, "    {direction} {}", line.text)?;
        if line.cut {
            write!(out, " [cut]")?;
        }
        writeln!(out)?;
        if !line.spans.is_empty() {
            let part = |(range, tone): &(std::ops::Range<u32>, _)| {
                let text = line.text.get(range.start as usize..range.end as usize);
                format!("{}={tone:?}", text.unwrap_or("?"))
            };
            let parts: Vec<String> = line.spans.iter().take(12).map(part).collect();
            writeln!(out, "      {}", parts.join(" "))?;
        }
    }
    Ok(())
}

fn tree(out: &mut dyn Write, doc: &dyn TreeDoc, lines: u64) -> Result<(), Failure> {
    fn below(
        out: &mut dyn Write,
        doc: &dyn TreeDoc,
        parent: Option<u32>,
        depth: usize,
        left: &mut u64,
    ) -> Result<(), Failure> {
        for node in doc.children(parent).iter() {
            if *left == 0 {
                return Ok(());
            }
            *left -= 1;
            let (indent, end) = (depth * 2 + 4, if node.folder { "/" } else { "" });
            let packed = node.packed.map(|p| format!(" ({p})")).unwrap_or_default();
            let (name, size, modified) = (&node.name, node.size, node.modified);
            writeln!(
                out,
                "{:indent$}{name}{end}  {size}{packed}  {modified:?}",
                ""
            )?;
            below(out, doc, Some(node.id), depth + 1, left)?;
        }
        Ok(())
    }
    writeln!(out, "    {:?}", doc.summary())?;
    below(out, doc, None, 0, &mut lines.clone())
}

fn table(
    out: &mut dyn Write,
    doc: &dyn TableDoc,
    lines: u64,
    cancel: &Cancel,
) -> Result<(), Failure> {
    for (at, sheet) in doc.sheets().iter().enumerate() {
        let (name, rows, columns) = (&sheet.name, sheet.rows, sheet.columns);
        let more = if sheet.complete { "" } else { " so far" };
        writeln!(out, "    {name}: {rows} rows{more}, {columns} columns")?;
        let range = 0..lines.min(rows);
        if let Err(e) = doc.fetch(at, range.clone(), cancel) {
            writeln!(out, "    can't be read: {e}")?;
        }
        for row in doc.rows(at, range).iter().flat_map(|rows| rows.iter()) {
            let cells: Vec<&str> = row.iter().map(|cell| &*cell.text).collect();
            writeln!(out, "    | {}", cells.join(" | "))?;
        }
    }
    Ok(())
}

fn blocks(out: &mut dyn Write, blocks: &[Block], depth: usize) -> Result<(), Failure> {
    let indent = depth * 4;
    let rich = |text: &Rich| {
        let direction = if text.rtl { "< " } else { "" };
        format!("{direction}{}", text.text)
    };
    for block in blocks {
        match block {
            Block::Heading(level, text) => {
                writeln!(
                    out,
                    "{:indent$}{} {}",
                    "",
                    "#".repeat((*level).into()),
                    rich(text)
                )?;
            }
            Block::Paragraph(text) => writeln!(out, "{:indent$}{}", "", rich(text))?,
            Block::ListItem {
                depth,
                marker,
                text,
            } => {
                let indent = indent + usize::from(*depth) * 2;
                writeln!(out, "{:indent$}{marker:?} {}", "", rich(text))?;
            }
            Block::Quote(inner) => self::blocks(out, inner, depth + 1)?,
            Block::Code(language, text) => {
                let language = language.as_deref().unwrap_or("");
                writeln!(out, "{:indent$}```{language}\n{text}\n```", "")?;
            }
            Block::Table { rows, .. } => {
                for row in rows {
                    let cells: Vec<String> = row.iter().map(rich).collect();
                    writeln!(out, "{:indent$}| {}", "", cells.join(" | "))?;
                }
            }
            Block::Part { block, .. } => {
                self::blocks(out, std::slice::from_ref(&**block), depth)?;
            }
            other => writeln!(out, "{:indent$}{other:?}", "")?,
        }
    }
    Ok(())
}
