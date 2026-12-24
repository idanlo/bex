//! `icon`: icons as files, and how long they take.

use std::{
    collections::HashSet,
    fs::File,
    io::{BufWriter, Write},
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::channel},
    time::{Duration, Instant},
};

use bex_core::{entry::Entry, error::Result, job::Cancel, location::Location, path::LocalPath};
use bex_platform::{IconOf, Image, Reply};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "icon",
    usage: "[<item>...] [--ext pdf,docx] [--folder] [--arrow] [--in <folder>]  [--size 16,48] [--to <folder>]",
    about: "Asks for icons one after the other, twice each, and prints how long both took. --to writes them as PNG files.\n\
            --in asks for the icons of everything in a folder at once, as the file list does.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let list = |text: Option<String>| -> Vec<String> {
        let text = text.unwrap_or_default();
        text.split(',')
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let sizes: Vec<u32> = match args.option::<String>("--size")? {
        None => vec![16],
        sizes => list(sizes)
            .iter()
            .map(|size| size.parse())
            .collect::<Result<_, _>>()
            .map_err(|_| Failure::Usage("--size takes numbers with commas".into()))?,
    };
    let to = args.option::<PathBuf>("--to")?;
    let everything_in = args.option::<String>("--in")?;
    let mut all: Vec<(String, IconOf)> = Vec::new();
    for extension in list(args.option("--ext")?) {
        let of = IconOf::Extension(extension.to_lowercase().as_str().into());
        all.push((format!("ext-{extension}"), of));
    }
    if args.flag("--folder") {
        all.push(("folder".into(), IconOf::Folder));
    }
    if args.flag("--arrow") {
        all.push(("arrow".into(), IconOf::LinkArrow));
    }
    while let Some(place) = args.next_place()? {
        let path = local(&place)?;
        let name = path.name_or_root().display().replace(':', "");
        all.push((name, IconOf::Item(path)));
    }
    args.done()?;
    if let Some(folder) = everything_in {
        let folder = Location::parse(&folder)
            .map_err(|_| Failure::Usage(format!("{folder:?} is not a folder")))?;
        return whole_folder(context, &folder, &sizes);
    }
    let icons = &context.services.icons;
    let out = &mut context.out;
    writeln!(out, "asked  got   first ms  again ms  what")?;
    for size in sizes {
        for (name, of) in &all {
            let (image, first) = answer(|reply| icons.icon(of.clone(), size, reply));
            let (_, again) = answer(|reply| icons.icon(of.clone(), size, reply));
            let image = match image {
                Ok(image) => image,
                Err(e) => {
                    writeln!(
                        out,
                        "{size:5}     -  {:9.3}         -  {name}: {e}",
                        ms(first)
                    )?;
                    continue;
                }
            };
            writeln!(
                out,
                "{size:5}  {:4}  {:8.3}  {:8.3}  {name}",
                image.width,
                ms(first),
                ms(again)
            )?;
            if let Some(folder) = &to {
                save(&folder.join(format!("{name}-{size}.png")), &image)?;
            }
        }
    }
    writeln!(out, "{}", memory())?;
    Ok(())
}

/// Asks for the icon of every entry at once and waits for the last one.
fn whole_folder(context: &mut Context, folder: &Location, sizes: &[u32]) -> Result<(), Failure> {
    let entries = entries(context, folder)?;
    let (icons, out) = (&context.services.icons, &mut context.out);
    let own = |entry: &&Entry| matches!(IconOf::entry(entry, folder.local()), IconOf::Item(_));
    writeln!(
        out,
        "{} items, {} of them with an icon of their own",
        entries.len(),
        entries.iter().filter(own).count()
    )?;
    for size in sizes {
        for round in ["first", "again"] {
            let start = Instant::now();
            let (tx, rx) = channel();
            for (at, entry) in entries.iter().enumerate() {
                let tx = tx.clone();
                icons.icon(
                    IconOf::entry(entry, folder.local()),
                    *size,
                    Box::new(move |image| {
                        let _ = tx.send((at, start.elapsed(), image));
                    }),
                );
            }
            drop(tx);
            let asked = start.elapsed();
            let answers: Vec<(usize, Duration, Result<Arc<Image>>)> = rx.iter().collect();
            let took = start.elapsed();
            let good = answers
                .iter()
                .filter_map(|(_, _, image)| image.as_ref().ok());
            let different: HashSet<_> = good.clone().map(Arc::as_ptr).collect();
            writeln!(
                out,
                "{size} pixels, {round}: {:.1} ms, of which asking {:.2} ms. {} pictures, {} different",
                ms(took),
                ms(asked),
                good.count(),
                different.len()
            )?;
            // One slow item, such as a shortcut to a server that is gone, should hold up nothing else.
            if let [.., (_, before, _), (at, last, _)] = &answers[..] {
                let name = entries[*at].name.display();
                writeln!(
                    out,
                    "    the last was {name}, {:.1} ms after all others",
                    ms(*last - *before)
                )?;
            }
        }
    }
    writeln!(out, "{}", memory())?;
    Ok(())
}

/// Everything in a folder.
pub fn entries(context: &Context, folder: &Location) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let backend = context.backends.for_location(folder)?;
    backend.list(folder, &Cancel::new(), &mut |batch| {
        entries.extend(batch);
        ControlFlow::Continue(())
    })?;
    Ok(entries)
}

/// Asks a service, waits for the answer, and says how long that took.
pub fn answer<T: Send + 'static>(ask: impl FnOnce(Reply<T>)) -> (Result<T>, Duration) {
    let (tx, rx) = channel();
    let start = Instant::now();
    ask(Box::new(move |result| {
        let _ = tx.send(result);
    }));
    let result = rx
        .recv()
        .unwrap_or_else(|_| Err(bex_core::Error::other("the service gave no answer")));
    (result, start.elapsed())
}

pub fn local(place: &Location) -> Result<LocalPath, Failure> {
    let path = place.local().cloned();
    path.ok_or_else(|| Failure::Usage(format!("{place} is not on a disk")))
}

/// Writes a picture as a PNG file.
pub fn save(path: &Path, image: &Image) -> Result<(), Failure> {
    let problem = |e: png::EncodingError| Failure::Error(bex_core::Error::other(e.to_string()));
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let file = BufWriter::new(File::create(path)?);
    let mut encoder = png::Encoder::new(file, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut pixels = image.pixels.clone();
    pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p.swap(0, 2));
    let mut writer = encoder.write_header().map_err(problem)?;
    writer.write_image_data(&pixels).map_err(problem)?;
    writer.finish().map_err(problem)
}
