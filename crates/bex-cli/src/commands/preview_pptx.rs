//! `preview-pptx`: opens decks as the preview pane does and draws their slides.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{Error, Location, entry::Time};
use bex_preview::{
    Bitmap, ByteSource, Cancel, Content, Fail, FileKind, Identity, Key, PagedDoc, Provider, Reach,
    Request, Tier, pptx::PptxProvider, source::FileSource,
};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "preview-pptx",
    usage: "<deck or folder>... [--width 1280] [--slide <n>] [--out <folder>] [--text] [--quick] [--compare] [--times <n>]",
    about: "Draws the slides of PowerPoint decks and says how long each took.\n\
            --out writes them as PNG files; --text prints what a screen reader gets; --quick shows the stored\n\
            thumbnail instead; --compare says how much the first slide differs from that thumbnail, which\n\
            PowerPoint drew; --times draws everything again to see the time without first-use costs.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let width: u16 = args.option("--width")?.unwrap_or(1280);
    let only: Option<usize> = args.option("--slide")?;
    let folder: Option<PathBuf> = args.option("--out")?;
    let times: u32 = args.option("--times")?.unwrap_or(1);
    let (text, quick) = (args.flag("--text"), args.flag("--quick"));
    let compare = args.flag("--compare");
    let mut decks = Vec::new();
    while let Some(place) = args.next_place()? {
        let Some(path) = place.local() else {
            return Err(Failure::Usage(format!("{place} is not on this computer")));
        };
        let path = path.to_path_buf();
        if path.is_dir() {
            let mut inside: Vec<_> = std::fs::read_dir(&path)
                .map_err(|e| trouble(&path, &e))?
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| is_deck(path))
                .collect();
            inside.sort();
            decks.extend(inside);
        } else {
            decks.push(path);
        }
    }
    args.done()?;
    if decks.is_empty() {
        return Err(Failure::Usage("no deck given".into()));
    }
    if let Some(folder) = &folder {
        std::fs::create_dir_all(folder).map_err(|e| trouble(folder, &e))?;
    }
    let out = &mut context.out;
    let mut failed = 0;
    for path in &decks {
        writeln!(out, "{}", path.display())?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let save = |label: &str, picture: &Bitmap| -> Result<(), Failure> {
            let Some(folder) = &folder else {
                return Ok(());
            };
            let file = folder.join(format!("{name}-{label}.png"));
            write_png(&file, picture).map_err(|e| trouble(&file, &e))
        };
        if compare {
            match compared(path) {
                Ok(Some((difference, both))) => {
                    writeln!(
                        out,
                        "  differs by {difference:.1} % from the stored picture"
                    )?;
                    save("compare", &both)?;
                }
                Ok(None) => writeln!(out, "  no stored picture of the first slide")?,
                Err(error) => {
                    failed += 1;
                    writeln!(out, "  {error}")?;
                }
            }
            continue;
        }
        let start = Instant::now();
        let content = match load(path, width, if quick { Tier::Quick } else { Tier::Full }) {
            Ok(content) => content,
            Err(error) => {
                failed += 1;
                writeln!(out, "  {error}")?;
                continue;
            }
        };
        let opened = start.elapsed();
        let doc = match content {
            Content::Pages(doc) => doc,
            Content::Image(picture) => {
                writeln!(
                    out,
                    "  picture {}x{} in {:.1} ms",
                    picture.width(),
                    picture.height(),
                    ms(opened)
                )?;
                save("thumbnail", &picture)?;
                continue;
            }
            Content::Card(card) => {
                writeln!(out, "  card: {:?}, {:?}", card.reason, card.kind)?;
                continue;
            }
            other => {
                writeln!(out, "  {other:?}")?;
                continue;
            }
        };
        let (w, h) = doc.page_size(0);
        writeln!(
            out,
            "  {} slides of {w:.0} x {h:.0} pt, opened in {:.1} ms",
            doc.page_count(),
            ms(opened)
        )?;
        for round in 0..times {
            let pages: Vec<usize> = match only {
                Some(number) => vec![number.saturating_sub(1)],
                None => (0..doc.page_count()).collect(),
            };
            let mut spent: Vec<Duration> = Vec::new();
            for page in pages {
                let start = Instant::now();
                let drawn = doc.render(page, (width, u16::MAX), &Cancel::new());
                let took = start.elapsed();
                spent.push(took);
                let picture = match drawn {
                    Ok(picture) => picture,
                    Err(error) => {
                        failed += 1;
                        writeln!(out, "  {:>3}  {:>7.1} ms  {error}", page + 1, ms(took))?;
                        continue;
                    }
                };
                if round > 0 {
                    continue;
                }
                save(&format!("{:02}", page + 1), &picture)?;
                let words = doc.text(page, &Cancel::new()).unwrap_or_default();
                writeln!(
                    out,
                    "  {:>3}  {:>7.1} ms  {:>5} letters  {}{}",
                    page + 1,
                    ms(took),
                    words.chars().count(),
                    doc.label(page).as_deref().unwrap_or("-"),
                    if doc.simplified(page) {
                        "  (simplified)"
                    } else {
                        ""
                    }
                )?;
                if text {
                    for line in words.lines() {
                        writeln!(out, "         | {line}")?;
                    }
                }
            }
            summary(out, round, &mut spent, &*doc)?;
        }
    }
    writeln!(out, "{}", memory())?;
    if failed > 0 {
        return Err(Error::other(format!("{failed} could not be shown")).into());
    }
    Ok(())
}

/// How far the first slide is from the picture PowerPoint stored of it, in percent, and both side by side. `None` if
/// the deck has no such picture.
fn compared(path: &Path) -> Result<Option<(f32, Bitmap)>, Fail> {
    let stored = match load(path, u16::MAX, Tier::Quick) {
        Ok(Content::Image(picture)) => picture,
        Ok(_) | Err(Fail::Unsupported) => return Ok(None),
        Err(error) => return Err(error),
    };
    let Content::Pages(doc) = load(path, u16::MAX, Tier::Full)? else {
        return Ok(None);
    };
    let side = |length: u32| u16::try_from(length).unwrap_or(u16::MAX);
    let size = (side(stored.width()), side(stored.height()));
    let drawn = doc.render(0, size, &Cancel::new())?;
    // The two can differ by a pixel in size.
    let width = stored.width().min(drawn.width()) as usize;
    let height = stored.height().min(drawn.height()) as usize;
    let pixel = |picture: &Bitmap, x: usize, y: usize| {
        let at = (y * picture.width() as usize + x) * 4;
        [0, 1, 2].map(|channel| f32::from(picture.bytes()[at + channel]))
    };
    // Squares rather than pixels, so that letters shifted by a fraction of a pixel do not count.
    const SQUARE: usize = 4;
    let average = |picture: &Bitmap, x: usize, y: usize| {
        let mut sum = [0.0; 3];
        for at in 0..SQUARE * SQUARE {
            let part = pixel(picture, x + at % SQUARE, y + at / SQUARE);
            sum.iter_mut()
                .zip(part)
                .for_each(|(sum, part)| *sum += part);
        }
        sum.map(|sum| sum / (SQUARE * SQUARE) as f32)
    };
    let (mut total, mut count) = (0.0, 0.0f32);
    for y in (0..height.saturating_sub(SQUARE - 1)).step_by(SQUARE) {
        for x in (0..width.saturating_sub(SQUARE - 1)).step_by(SQUARE) {
            let (a, b) = (average(&stored, x, y), average(&drawn, x, y));
            total += a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / 3.0;
            count += 1.0;
        }
    }
    let difference = total / count.max(1.0) / 255.0 * 100.0;
    let row = |picture: &Bitmap, y: usize| {
        let start = y * picture.width() as usize * 4;
        picture.bytes()[start..start + width * 4].to_vec()
    };
    let both: Vec<u8> = (0..height)
        .flat_map(|y| [row(&stored, y), row(&drawn, y)].concat())
        .collect();
    let both = Bitmap::from_bgra(width as u32 * 2, height as u32, both).ok_or(Fail::Damaged)?;
    Ok(Some((difference, both)))
}

fn summary(
    out: &mut impl Write,
    round: u32,
    spent: &mut [Duration],
    doc: &dyn PagedDoc,
) -> io::Result<()> {
    let total: Duration = spent.iter().sum();
    let first = spent.first().copied().unwrap_or_default();
    spent.sort();
    let (Some(middle), Some(most)) = (spent.get(spent.len() / 2), spent.last()) else {
        return Ok(());
    };
    writeln!(
        out,
        "  round {}: first {:.1}, median {:.1}, slowest {:.1}, all {:.1} ms; holds {} KB",
        round + 1,
        ms(first),
        ms(*middle),
        ms(*most),
        ms(total),
        doc.byte_len() / 1024
    )
}

fn load(path: &Path, width: u16, tier: Tier) -> Result<Content, Fail> {
    let source: Arc<dyn ByteSource> = Arc::new(FileSource::open(path, Reach::Local)?);
    let location = bex_core::path::LocalPath::from_path(path)
        .map(Location::Local)
        .ok_or(Fail::Unsupported)?;
    let request = Request {
        key: Key {
            id: Identity {
                location,
                len: source.len(),
                modified: Time::UNKNOWN,
                version: None,
            },
            part: 0,
            px: (width, u16::MAX),
            dark: false,
            cover: 360,
        },
        source,
        kind: FileKind::Pptx,
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        password: None,
        cancel: Cancel::new(),
    };
    let mut content = None;
    PptxProvider.load(tier, &request, &mut |new| content = Some(new))?;
    content.ok_or(Fail::Unsupported)
}

fn is_deck(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| !name.starts_with("~$") && FileKind::from_name(name) == FileKind::Pptx)
}

fn trouble(path: &Path, error: &io::Error) -> Failure {
    Failure::Error(Error::other(format!("{}: {error}", path.display())))
}

/// Writes a picture as PNG: one block of compressed rows, none of them filtered.
fn write_png(path: &Path, picture: &Bitmap) -> io::Result<()> {
    let mut rows = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut row = Vec::new();
    for pixels in picture.bytes().chunks_exact(picture.width() as usize * 4) {
        row.clear();
        row.push(0);
        row.extend(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|[b, g, r, a]| [*r, *g, *b, *a]),
        );
        rows.write_all(&row)?;
    }
    let mut head = Vec::from(picture.width().to_be_bytes());
    head.extend(picture.height().to_be_bytes());
    // 8 bits, red green blue alpha, and the only compression, filter method and row order there is.
    head.extend([8, 6, 0, 0, 0]);
    let mut file = Vec::from(*b"\x89PNG\r\n\x1A\n");
    for (name, data) in [
        (b"IHDR", head),
        (b"IDAT", rows.finish()?),
        (b"IEND", Vec::new()),
    ] {
        file.extend((data.len() as u32).to_be_bytes());
        let mut sum = flate2::Crc::new();
        sum.update(name);
        sum.update(&data);
        file.extend(name);
        file.extend(&data);
        file.extend(sum.sum().to_be_bytes());
    }
    std::fs::write(path, file)
}
