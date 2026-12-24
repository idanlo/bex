//! `scan` and `treemap`: what takes up space.

use std::{
    fs::{self, File},
    io::Write,
    path::PathBuf,
    sync::{Arc, mpsc::channel},
    time::{Duration, Instant},
};

use bex_core::{entry::Kind, error::Error, location::Location};
use bex_scan::{
    Category, FolderState, NodeId, Overview, Phase, Saved, Scan, Show, SizeBy, Tree, Usage,
    map::{MapStyle, Rect, Tile, TileKind},
};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "scan",
    usage: "<place> [--top N] [--inside FOLDER] [--by content|disk] [--larger BYTES] [--time] [--repeat N] [--rescan] \
            [--refresh FOLDER] [--stop-after MS] [--save FILE] [--resume FILE]",
    about: "Adds up what a drive, a folder or a bucket contains: in all, by category, by folder, and the N largest \n\
            items, files and folders. --inside shows a folder of it. --time prints how long it took; --repeat scans \n\
            again and prints each, --rescan reads everything once more into the same tree, and --refresh reads one \n\
            folder again, as after a change in it. \n\
            --save keeps the result in a file, and --resume starts from it instead of from nothing.",
    run,
};

pub const TREEMAP: Command = Command {
    name: "treemap",
    usage: "<place> --out FILE.svg [--width W] [--height H] [--scale S] [--light] [--inside FOLDER] \
            [--by content|disk] [--larger BYTES]",
    about: "Scans a place and draws the map of the Storage tab.",
    run: run_treemap,
};

/// The options that both commands have.
struct Options {
    place: Location,
    inside: Option<Location>,
    show: Show,
}

impl Options {
    fn take(args: &mut Args) -> Result<Self, Failure> {
        let by = match args.option::<String>("--by")?.as_deref() {
            None | Some("disk") => SizeBy::OnDisk,
            Some("content") => SizeBy::Content,
            Some(other) => return Err(Failure::Usage(format!("can't measure by {other}"))),
        };
        let show = Show {
            by,
            at_least: args.option("--larger")?.unwrap_or(0),
            unchanged_since: None,
        };
        Ok(Self {
            inside: place_option(args, "--inside")?,
            place: args.place()?,
            show,
        })
    }

    fn node(&self, tree: &Tree) -> Result<NodeId, Failure> {
        let Some(inside) = &self.inside else {
            return Ok(NodeId::ROOT);
        };
        tree.find(inside)
            .ok_or_else(|| Failure::Usage(format!("{inside} is not in {}", self.place)))
    }
}

fn place_option(args: &mut Args, name: &str) -> Result<Option<Location>, Failure> {
    let text = args.option::<String>(name)?;
    let place = text.map(|text| {
        Location::parse(&text).map_err(|_| Failure::Usage(format!("{text:?} is not a place")))
    });
    place.transpose()
}

/// Times of one scan, from the call that starts it.
struct Run {
    first: Option<(Duration, Usage)>,
    complete: Duration,
    trees: u32,
    /// From the call that stops it, if there was one.
    stopping: Option<Duration>,
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let top = args.option("--top")?.unwrap_or(15usize);
    let time = args.flag("--time");
    let repeat = args.option("--repeat")?.unwrap_or(1usize).max(1);
    let rescan = args.flag("--rescan");
    let refresh = place_option(&mut args, "--refresh")?;
    let stop_after = args.option("--stop-after")?.map(Duration::from_millis);
    let save = args.option::<PathBuf>("--save")?;
    let resume = args.option::<PathBuf>("--resume")?;
    let options = Options::take(&mut args)?;
    args.done()?;

    let mut last = None;
    for _ in 0..repeat {
        drop(last.take()); // so that memory is that of one tree
        let (tx, rx) = channel();
        let start = Instant::now();
        let places = context.services.places.clone();
        let notify = move || _ = tx.send(());
        let scan = match &resume {
            None => Scan::start(&context.backends, places, options.place.clone(), notify),
            Some(file) => {
                let saved = Saved::read(File::open(file).map_err(Error::from)?)?;
                writeln!(
                    context.out,
                    "read {} items of {} in {:.1} ms",
                    saved.tree.len(),
                    saved.tree.root(),
                    ms(start.elapsed())
                )?;
                Scan::resume(&context.backends, places, saved, notify)
            }
        };
        let result = follow(&scan, &rx, start, stop_after);
        if time {
            report(context, "scan", &scan, &result)?;
        }
        if rescan {
            let start = Instant::now();
            scan.rescan();
            let _ = rx.recv(); // it has begun
            let result = follow(&scan, &rx, start, None);
            report(context, "rescan", &scan, &result)?;
        }
        if let Some(folder) = &refresh {
            let before = scan.tree();
            let start = Instant::now();
            scan.refresh(vec![folder.clone()]);
            // It says nothing when it begins, and the scan may still have been about to say that it was done.
            while Arc::ptr_eq(&before, &scan.tree()) && rx.recv().is_ok() {}
            let took = ms(start.elapsed());
            writeln!(context.out, "time: refresh of {folder} {took:.1} ms")?;
        }
        last = Some(scan);
    }
    let Some(scan) = last else { return Ok(()) };
    if let Phase::Failed(e) = scan.status().phase {
        return Err(e.into());
    }
    if let Some(file) = &save
        && let Some(saved) = scan.saved()
    {
        let start = Instant::now();
        let to = File::create(file).map_err(Error::from)?;
        saved.write(&to)?;
        let size = to.metadata().map_err(Error::from)?.len();
        writeln!(
            context.out,
            "saved {size} bytes in {:.1} ms",
            ms(start.elapsed())
        )?;
    }
    print(context, &scan, &options, top, time)
}

/// Waits until the scan has ended.
fn follow(
    scan: &Scan,
    woken: &std::sync::mpsc::Receiver<()>,
    start: Instant,
    stop_after: Option<Duration>,
) -> Run {
    let mut run = Run {
        first: None,
        complete: Duration::ZERO,
        trees: 0,
        stopping: None,
    };
    let mut stopped_at = None;
    let mut stop_at = stop_after.map(|after| start + after);
    loop {
        let news = match stop_at {
            Some(at) => woken.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => woken.recv().map_err(Into::into),
        };
        let now = Instant::now();
        if news.is_err() && stop_at.take().is_some() {
            scan.stop();
            stopped_at = Some(now);
            continue;
        }
        run.trees += 1;
        if run.first.is_none() {
            run.first = Some((now - start, scan.tree().total()));
        }
        if !matches!(scan.status().phase, Phase::Scanning | Phase::Updating) {
            run.complete = now - start;
            run.stopping = stopped_at.map(|at| now - at);
            return run;
        }
    }
}

fn report(context: &mut Context, what: &str, scan: &Scan, run: &Run) -> Result<(), Failure> {
    let (tree, status) = (scan.tree(), scan.status());
    let first = run.first.map_or("-".into(), |(time, usage)| {
        format!("{:.0} ms with {} files", ms(time), usage.files)
    });
    let stopping = run.stopping.map_or(String::new(), |time| {
        format!(", stopped within {:.1} ms", ms(time))
    });
    let items = tree.len().max(1);
    writeln!(
        context.out,
        "time: {what} {:.1} ms ({:?}), first tree after {first}, {} updates{stopping}\n      \
         {} items, tree {:.1} MB = {:.1} bytes per item, {}",
        ms(run.complete),
        status.phase,
        run.trees,
        items,
        tree.memory() as f64 / f64::from(1 << 20),
        tree.memory() as f64 / items as f64,
        memory(),
    )?;
    Ok(())
}

fn print(
    context: &mut Context,
    scan: &Scan,
    options: &Options,
    top: usize,
    time: bool,
) -> Result<(), Failure> {
    let (tree, status) = (scan.tree(), scan.status());
    let at = options.node(&tree)?;
    let started = Instant::now();
    let overview = Overview::new(&tree, at, &options.show);
    let overview_took = started.elapsed();
    let started = Instant::now();
    let tiles = overview.layout(Rect::new(0.0, 0.0, 851.0, 644.0), &MapStyle::default());
    let layout_took = started.elapsed();
    let started = Instant::now();
    let by = options.show.by;
    let files = tree.largest_files(at, by, top);
    let folders = tree.largest_folders(at, by, top);
    let largest_took = started.elapsed();

    let format = &context.services.format;
    let out = &mut context.out;
    if time {
        writeln!(
            out,
            "      overview {:.2} ms, layout of {} tiles {:.3} ms, largest files and folders {:.2} ms",
            ms(overview_took),
            tiles.len(),
            ms(layout_took),
            ms(largest_took),
        )?;
    }
    let total = tree.usage(at);
    writeln!(
        out,
        "{} files, {} folders\n{} bytes in files ({})\n{} bytes on disk ({})",
        format.number(total.files.into()),
        format.number(total.folders.into()),
        format.number(total.size),
        format.size(total.size),
        format.number(total.on_disk),
        format.size(total.on_disk),
    )?;
    if let Some(volume) = &status.volume
        && let Some(more) = status.unaccounted(scan.root())
    {
        let used = volume.total - volume.free;
        writeln!(
            out,
            "{} bytes used on the drive ({}), {} of them not in the scan ({:.2}%)",
            format.number(used),
            format.size(used),
            format.number(more),
            more as f64 * 100.0 / used.max(1) as f64,
        )?;
    }
    let unreadable = tree.unreadable();
    if !unreadable.is_empty() {
        writeln!(out, "\n{} folders couldn't be read", unreadable.len())?;
        for (node, why) in unreadable.iter().take(top) {
            writeln!(out, "  {} ({why:?})", place(&tree, *node))?;
        }
    }
    if tree.waiting() > 0 {
        writeln!(out, "\n{} folders haven't been read", tree.waiting())?;
    }

    writeln!(out, "\nBy category")?;
    for (category, size) in overview.categories() {
        writeln!(out, "{:>18}  {}", format.number(size), category.title())?;
    }
    writeln!(
        out,
        "\n{:>18} {:>18} {:>9} {:>8}  Directly inside",
        "Bytes", "On disk", "Files", "Folders"
    )?;
    for node in tree.children_by_size(at, by).into_iter().take(top) {
        let usage = tree.usage(node);
        let what = match (tree.kind(node), tree.state(node)) {
            (Kind::File, _) if tree.is_counted_elsewhere(node) => "  (counted elsewhere)",
            (Kind::File, _) => "",
            _ if !tree.is_folder(node) => "  (link)",
            (_, FolderState::Read) => "\\",
            (_, FolderState::Waiting) => "\\  (not read)",
            (_, FolderState::Online) => "\\  (online only)",
            (_, FolderState::Unreadable(_)) => "\\  (can't be read)",
        };
        writeln!(
            out,
            "{:>18} {:>18} {:>9} {:>8}  {}{what}",
            format.number(usage.size),
            format.number(usage.on_disk),
            format.number(usage.files.into()),
            format.number(usage.folders.into()),
            tree.display(node),
        )?;
    }
    writeln!(out, "\nLargest items, as in the map")?;
    for item in overview.largest().iter().take(top) {
        let (size, name) = (format.number(item.size), place(&tree, item.node));
        writeln!(out, "{size:>18}  {name}  [{}]", item.category.title())?;
    }
    for (title, list) in [("Largest files", files), ("Largest folders", folders)] {
        writeln!(out, "\n{title}")?;
        for node in list {
            let size = format.number(by.of(tree.usage(node)));
            writeln!(out, "{size:>18}  {}", place(&tree, node))?;
        }
    }
    Ok(())
}

fn place(tree: &Tree, node: NodeId) -> String {
    let location = tree.location(node).map(|at| at.to_string());
    location.unwrap_or_else(|| tree.display(node).into_owned())
}

fn run_treemap(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let file: PathBuf = args
        .option("--out")?
        .ok_or_else(|| Failure::Usage("--out is missing".into()))?;
    let width = args.option("--width")?.unwrap_or(851.0f32);
    let height = args.option("--height")?.unwrap_or(644.0f32);
    let scale = args.option("--scale")?.unwrap_or(1.0f32);
    let light = args.flag("--light");
    let options = Options::take(&mut args)?;
    args.done()?;

    let (tx, rx) = channel();
    let scan = Scan::start(
        &context.backends,
        context.services.places.clone(),
        options.place.clone(),
        move || _ = tx.send(()),
    );
    follow(&scan, &rx, Instant::now(), None);
    if let Phase::Failed(e) = scan.status().phase {
        return Err(e.into());
    }
    let tree: Arc<Tree> = scan.tree();
    let overview = Overview::new(&tree, options.node(&tree)?, &options.show);
    let style = MapStyle {
        scale,
        ..MapStyle::default()
    };
    let tiles = overview.layout(Rect::new(16.0, 16.0, width, height), &style);
    let svg = Drawing {
        tree: &tree,
        overview: &overview,
        size: &|bytes| context.services.format.size(bytes),
        light,
    };
    let svg = svg.draw(&tiles, width + 32.0, height + 32.0);
    fs::write(&file, svg).map_err(Error::from)?;
    writeln!(context.out, "{} tiles in {}", tiles.len(), file.display())?;
    Ok(())
}

/// The map as in design-language.md, sections 4 and 8. The app draws it with GPUI; this is for looking at the layout.
struct Drawing<'a> {
    tree: &'a Tree,
    overview: &'a Overview,
    size: &'a dyn Fn(u64) -> String,
    light: bool,
}

impl Drawing<'_> {
    fn draw(&self, tiles: &[Tile], width: f32, height: f32) -> String {
        let (back, text, faint) = if self.light {
            ("#FAFAFA", "#1B1B1B", "#5F5F5F")
        } else {
            ("#282828", "#FFFFFF", "#CFCFCF")
        };
        let mut svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
             font-family=\"Segoe UI Variable Text, Segoe UI, Inter, Helvetica, sans-serif\" font-size=\"12\">\n\
             <rect width=\"100%\" height=\"100%\" fill=\"{back}\"/>\n"
        );
        for tile in tiles {
            let Rect { x, y, w, h } = tile.rect;
            let size = (self.size)(tile.size);
            if tile.kind == TileKind::Group {
                let name = self.overview.label(tile.node).unwrap_or_default();
                let name = shorten(name, w - 12.0 - 7.0 * size.len() as f32);
                svg += &format!(
                    "<text x=\"{x}\" y=\"{}\" fill=\"{text}\" font-weight=\"600\">{name}\
                     <tspan dx=\"8\" fill=\"{faint}\" font-weight=\"400\">{size}</tspan></text>\n",
                    y + 15.0
                );
                continue;
            }
            let (fill, ink) = colors(tile.category, self.light);
            svg += &format!(
                "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"2\" fill=\"{fill}\"/>\n"
            );
            let name = match tile.kind {
                TileKind::Rest { count: 1 } => "1 smaller item".into(),
                TileKind::Rest { count } => format!("{count} smaller items"),
                _ => self.tree.display(tile.node).into_owned(),
            };
            if w > 58.0 && h > 20.0 {
                let name = shorten(&name, w - 12.0);
                let y = y + 15.0;
                svg += &format!(
                    "<text x=\"{}\" y=\"{y}\" fill=\"{ink}\">{name}</text>\n",
                    x + 6.0
                );
                if h > 38.0 {
                    let y = y + 16.0;
                    svg += &format!(
                        "<text x=\"{}\" y=\"{y}\" fill=\"{ink}\">{size}</text>\n",
                        x + 6.0
                    );
                }
            }
        }
        svg + "</svg>\n"
    }
}

/// As much of a name as fits, more or less: only the app can measure text.
fn shorten(name: &str, width: f32) -> String {
    let most = (width / 6.3).max(1.0) as usize;
    let mut short: String = name.chars().take(most).collect();
    if short.len() < name.len() {
        short.pop();
        short.push('…');
    }
    short
        .chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            c if c.is_control() => " ".into(),
            c => c.to_string(),
        })
        .collect()
}

/// Fill and ink: `bex-category-*`.
fn colors(category: Category, light: bool) -> (&'static str, &'static str) {
    const WHITE: &str = "#FFFFFF";
    const BLACK: &str = "#1A1A1A";
    match (category, light) {
        (Category::Documents, true) => ("#34559C", WHITE),
        (Category::Documents, false) => ("#4F74C1", WHITE),
        (Category::Pictures, true) => ("#007F68", WHITE),
        (Category::Pictures, false) => ("#319C84", BLACK),
        (Category::Media, true) => ("#D78EDD", BLACK),
        (Category::Media, false) => ("#DD8BE4", BLACK),
        (Category::Archives, true) => ("#A37C0E", BLACK),
        (Category::Archives, false) => ("#C39300", BLACK),
        (Category::Apps, true) => ("#903A1D", WHITE),
        (Category::Apps, false) => ("#C3522C", WHITE),
        (Category::Code, true) => ("#79B976", BLACK),
        (Category::Code, false) => ("#71CA6D", BLACK),
        (Category::Other, true) => ("#8F8F8F", BLACK),
        (Category::Other, false) => ("#6E6E6E", WHITE),
    }
}
