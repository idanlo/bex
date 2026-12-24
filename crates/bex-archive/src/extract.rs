//! Extraction: many files at once, into a hidden folder, and then into place in one step (engines.md, section 4).
//!
//! Where every file can be reached on its own (zip, plain tar), all threads take work from one list, large files first,
//! and small neighbours in the archive are read with a single call. Where files are packed together (7z, packed tar),
//! one thread per packed stream unpacks and the others write. With large files the time goes into unpacking and writing,
//! and threads help. With thousands of small ones it goes into creating them and into Windows Defender, which looks at
//! each when it is closed, a few at a time however many threads wait for it.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    thread,
};

use bex_core::{
    backend::Backend,
    error::{Error, ErrorKind, Result},
    job::JobCtl,
    location::Location,
    path::LocalPath,
};
use bex_platform::{Places, Secret};
use flate2::{Decompress, FlushDecompress, Status};

use crate::{
    contents::Contents,
    error::damaged,
    format::{self, Codec, Format, stem},
    known::temp_room,
    names::{numbered, safe_name},
    opened::{self, Access, Crc, Opened},
    options::{Ask, Conflict, ExtractOptions, Layout, Resolution, Summary},
    out::{Out, SMALL, read_small, set_folder_time},
    place::{Decisions, Placed, Staging, entry_of, find_conflicts, merge, place_folder},
    problem::{Problems, Why},
    sevenz::{Blocks, NO_BLOCK},
    source::{self, Section, Source, read_exact_at},
    tar::{self, SPARSE},
    tree::{FolderId, Item, Node, Stamp, TOP, Tree, What},
    zip,
    zone::Zone,
};

/// Neighbours are read together up to this much, and this many.
const BATCH_BYTES: u64 = 4 << 20;
const BATCH_FILES: usize = 64;
/// Reading what lies between two wanted files is cheaper than a second read, up to here.
const GAP: u64 = 64 * 1024;
/// Files up to this size are handed to a writing thread. Together with the length of the queue this bounds the memory.
const HANDED_OVER: u64 = 1 << 20;
const QUEUE: usize = 64;
/// Left free on the disk.
const RESERVE: u64 = 64 << 20;
/// How much a packed tar may take as a temporary file, to get at single files in it.
pub(crate) const UNPACKED_COPY: u64 = 2 << 30;

pub(crate) struct Extraction<'a> {
    pub backend: Arc<dyn Backend>,
    pub places: &'a dyn Places,
    pub file: &'a Location,
    /// From browsing the same archive.
    pub known: Option<Opened>,
    pub dest: &'a LocalPath,
    pub options: &'a ExtractOptions,
    pub ask: &'a dyn Ask,
    pub ctl: &'a JobCtl,
}

pub(crate) fn extract(job: Extraction<'_>) -> Result<Summary> {
    let cancel = job.ctl.cancel_flag();
    let name = job.file.file_name().ok_or(ErrorKind::NotFound)?;
    let name = name.display().into_owned();
    let (mut opened, password) = unlock(&job, &name)?;
    if !job.options.only.is_empty() {
        let most = || UNPACKED_COPY.min(temp_room(job.places));
        opened = opened.unpack_tar(job.options.encoding, most, cancel, &mut |_| {})?;
    }

    let mut problems = Problems::default();
    let chosen = Chosen::new(opened.tree(), &job.options.only, &mut problems);
    let folder_name = safe_name(stem(&name, opened.index.format)).into_owned();
    let made = MadeFolders::make(job.dest)?;
    let mut placing = Placing {
        folder: folder_name.clone(),
        layout: match opened.index.format {
            // A folder around a single file of the same name helps nobody.
            Format::Single(_) => Layout::Here,
            _ => job.options.layout,
        },
        dest: job.dest,
        decisions: Decisions::default(),
    };
    let free = job.places.volume_info(job.dest).ok().map(|info| info.free);
    let room = free.map(|free| free.saturating_sub(RESERVE));

    // Everything that can be asked is asked before anything is written.
    let mut paths = Paths::new(chosen);
    if !matches!(opened.index.access, Access::PackedTar(_)) {
        // The size that a single packed file has at its end is only a hint.
        if !matches!(opened.index.access, Access::Single(_)) {
            let (bytes, packed) = (paths.count(&opened).1, opened.index.packed);
            if room.is_some_and(|room| bytes > room) {
                return Err(Error::from(ErrorKind::NoSpace).at(&job.dest.clone().into()));
            }
            if is_suspicious(bytes, packed) && !job.ask.large(bytes, packed) {
                return Err(Error::cancelled());
            }
        }
        placing.ask_before(opened.tree(), &mut paths, job.ask)?;
    }
    job.ctl.checkpoint()?;

    let staging = Staging::create(job.dest, &folder_name)?;
    paths.root = staging.files().to_path_buf();
    let zone = Zone::of(job.file, job.options.zone);
    let out = Out::new(job.ctl, zone, room);
    let run = Run {
        out: &out,
        password: password.as_ref(),
        threads: job
            .options
            .threads
            .unwrap_or_else(default_threads)
            .clamp(1, 64),
    };
    let streamed = run.everything(&opened, &mut paths, &job);
    let wanted = job.ctl.stats.read().items_total;
    let (streamed, written) = match (streamed, out.finish()) {
        (_, Err(e)) => return Err(e),
        (Err(e), _) => return Err(e.or_at(job.file)),
        (Ok(streamed), Ok(written)) => (streamed, written),
    };
    let contents = streamed.as_ref().unwrap_or(&opened.index.contents);
    if job.options.only.is_empty() {
        problems.extend(contents.problems.clone());
    }
    problems.extend(written.problems);
    paths.set_times(&contents.tree);
    let mut summary = Summary {
        files: written.files,
        wanted: wanted
            + if job.options.only.is_empty() {
                contents.refused
            } else {
                0
            },
        bytes: written.bytes,
        encoding: contents.encoding,
        ..Summary::default()
    };
    // An empty folder is all that would come of a completely damaged archive.
    if written.files > 0 || problems.is_empty() {
        // From here on it takes a moment, and half of the files in place would be the worst of all results.
        job.ctl.checkpoint()?;
        let placed = placing.place(&staging, job.ask)?;
        made.keep();
        summary.created = placed.created;
        summary.replaced = placed.replaced;
        summary.files -= (placed.problems.list.len() as u64).min(summary.files);
        problems.extend(placed.problems);
    }
    summary.problems = problems.list;
    summary.more_problems = problems.more;
    Ok(summary)
}

fn is_suspicious(unpacked: u64, packed: u64) -> bool {
    unpacked > opened::suspicious(packed)
}

/// One for each processor, for the sake of large files. With small ones the number hardly matters, because they wait for
/// Defender (5,000 files of 1 KB in a VM with 4 processors: 3.5 s with 2 threads, 3.9 s with 4 and 8, 3.7 s with 16).
/// `tar.exe` needs half of that, but only in System32: a copy of it in another folder is no faster than we are, with its
/// signature or without. Program Files didn't help us either.
fn default_threads() -> usize {
    thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 16))
}

/// Opens the archive and finds the password.
fn unlock(job: &Extraction<'_>, name: &str) -> Result<(Opened, Option<Secret>)> {
    let cancel = job.ctl.cancel_flag();
    let mut password = job.options.password.clone();
    let mut known = job.known.clone();
    let source = match &known {
        Some(opened) => opened.source.clone(),
        None => source::open(&job.backend, job.file, || temp_room(job.places), cancel)?,
    };
    loop {
        let opened = match known.take() {
            Some(opened) => Ok(opened),
            None => opened::open(
                source.clone(),
                name,
                password.as_ref(),
                job.options.encoding,
                cancel,
            ),
        };
        let opened = opened.and_then(|opened| {
            if opened.index.contents.encrypted {
                opened.check_password(password.as_ref(), cancel)?;
            }
            Ok(opened)
        });
        match opened {
            Ok(opened) => return Ok((opened, password)),
            Err(e) if e.kind() == ErrorKind::Auth => {
                let answer = job.ask.password(name, password.is_some());
                password = Some(answer.ok_or_else(Error::cancelled)?);
            }
            Err(e) => return Err(e.or_at(job.file)),
        }
    }
}

/// Folders above the destination that didn't exist. They go again if nothing comes of the extraction.
struct MadeFolders(Vec<PathBuf>);

impl MadeFolders {
    fn make(dest: &LocalPath) -> Result<Self> {
        let mut missing = Vec::new();
        let mut at = Some(dest.clone());
        while let Some(folder) = at.filter(|folder| !folder.to_path_buf().exists()) {
            at = folder.parent();
            missing.push(folder.to_path_buf());
        }
        let mut made = Self(Vec::new());
        for folder in missing.into_iter().rev() {
            fs::create_dir(&folder).map_err(|e| Error::from(e).at(&dest.clone().into()))?;
            made.0.push(folder);
        }
        Ok(made)
    }

    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for MadeFolders {
    fn drop(&mut self) {
        for folder in self.0.iter().rev() {
            let _ = fs::remove_dir(folder); // not if somebody has put something there
        }
    }
}

/// The files and folders that somebody picked, with the names they get. Everything if there are none.
#[derive(Default)]
struct Chosen {
    folders: HashMap<FolderId, String>,
    items: HashMap<u32, String>,
}

impl Chosen {
    fn new(tree: &Tree, only: &[Arc<str>], problems: &mut Problems) -> Option<Self> {
        if only.is_empty() {
            return None;
        }
        let nodes: Vec<Node> = only
            .iter()
            .filter_map(|path| match tree.find(path) {
                Some(node) => Some(node),
                None => {
                    problems.add(&**path, Why::Failed(ErrorKind::NotFound.into()));
                    None
                }
            })
            .collect();
        let folders: HashSet<FolderId> = nodes
            .iter()
            .filter_map(|node| match node {
                Node::Folder(id) => Some(*id),
                Node::Item(_) => None,
            })
            .collect();
        let mut chosen = Self::default();
        let mut names = HashSet::new();
        for node in nodes {
            let (above, name) = match node {
                Node::Folder(TOP) => return None,
                Node::Folder(id) => (tree.folders[id as usize].parent, tree.folder_name(id)),
                Node::Item(id) => {
                    let item = &tree.items[id as usize];
                    (item.folder, tree.item_name(item))
                }
            };
            // What is in a folder that was picked as well comes with it.
            if folders.iter().any(|&folder| tree.is_below(above, folder)) {
                continue;
            }
            let mut unique = name.to_owned();
            let mut number = 1;
            while !names.insert(unique.to_uppercase()) {
                number += 1;
                unique = numbered(name, number);
            }
            match node {
                Node::Folder(id) => chosen.folders.insert(id, unique),
                Node::Item(id) => chosen.items.insert(id, unique),
            };
        }
        Some(chosen)
    }
}

/// Which files are wanted, and where they go in the hidden folder.
struct Paths {
    root: PathBuf,
    chosen: Option<Chosen>,
    /// What the person chose to skip.
    skipped: HashSet<Node>,
    /// By number, whether they are wanted. Grows while a stream is read. Without their paths, which would take most of
    /// the memory of an extraction: a hostile archive has many long ones.
    folders: Vec<bool>,
}

impl Paths {
    fn new(chosen: Option<Chosen>) -> Self {
        Self {
            root: PathBuf::new(),
            chosen,
            skipped: HashSet::new(),
            folders: Vec::new(),
        }
    }

    /// Files that are wanted, and the bytes that will come of them.
    fn count(&self, opened: &Opened) -> (u64, u64) {
        let tree = opened.tree();
        let mut wanted: Vec<bool> = Vec::with_capacity(tree.folders.len());
        for (folder, id) in tree.folders.iter().zip(0..) {
            let above = wanted.get(folder.parent as usize).copied();
            wanted.push(self.is_wanted(Node::Folder(id), above.unwrap_or(self.chosen.is_none())));
        }
        let items = tree.items.iter().zip(0..);
        items
            .filter(|(item, id)| self.is_wanted(Node::Item(*id), wanted[item.folder as usize]))
            .fold((0, 0), |(files, bytes), (item, _)| {
                // One size that can't be true must not look like a full disk to all the others.
                let size = opened.damage(item).map_or(item.size, |_| 0);
                (files + 1, size.saturating_add(bytes))
            })
    }

    fn is_wanted(&self, node: Node, with_folder: bool) -> bool {
        let chosen = self.chosen.as_ref().is_some_and(|chosen| match node {
            Node::Folder(id) => chosen.folders.contains_key(&id),
            Node::Item(id) => chosen.items.contains_key(&id),
        });
        (with_folder || chosen) && !self.skipped.contains(&node)
    }

    /// Creates the wanted folders that are new in the tree since the last call.
    fn make_folders(&mut self, tree: &Tree, out: &Out) -> Result<()> {
        for id in self.folders.len()..tree.folders.len() {
            out.check()?;
            let node = Node::Folder(id as FolderId);
            let above = match id {
                0 => self.chosen.is_none(),
                // Folders are in the tree after the ones they are in.
                _ => self.folders[tree.folders[id].parent as usize],
            };
            let wanted = self.is_wanted(node, above);
            self.folders.push(wanted);
            if !wanted || id == TOP as usize {
                continue;
            }
            match fs::create_dir(self.folder(tree, id as FolderId)) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                    out.failed(|| tree.path(node), e.into())?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether a file is wanted. Its folder must have been made.
    fn wants(&self, tree: &Tree, id: u32) -> bool {
        let folder = tree.items[id as usize].folder as usize;
        let with_folder = self.folders.get(folder).copied().unwrap_or(false);
        self.is_wanted(Node::Item(id), with_folder)
    }

    /// Where a file goes, and its name. `None` if it isn't wanted.
    fn file<'t>(&'t self, tree: &'t Tree, id: u32) -> Option<(PathBuf, &'t str)> {
        if !self.wants(tree, id) {
            return None;
        }
        let own_name = self
            .chosen
            .as_ref()
            .and_then(|chosen| chosen.items.get(&id));
        if let Some(name) = own_name {
            return Some((self.root.join(name), name));
        }
        let item = &tree.items[id as usize];
        let name = tree.item_name(item);
        let mut path = self.folder(tree, item.folder);
        path.push(name);
        Some((path, name))
    }

    /// Where a wanted folder goes.
    fn folder(&self, tree: &Tree, mut id: FolderId) -> PathBuf {
        let mut names = Vec::new();
        while id != TOP {
            // One that somebody picked comes without the folders above it.
            if let Some(name) = self.chosen.as_ref().and_then(|c| c.folders.get(&id)) {
                names.push(&**name);
                break;
            }
            names.push(tree.folder_name(id));
            id = tree.folders[id as usize].parent;
        }
        let mut path = self.root.clone();
        path.extend(names.iter().rev());
        path
    }

    /// Times and attributes of the folders, now that nothing changes in them any more. From the inside out.
    fn set_times(&self, tree: &Tree) {
        for (id, wanted) in self.folders.iter().enumerate().skip(1).rev() {
            if !wanted {
                continue;
            }
            let folder = &tree.folders[id];
            let hidden = folder.attrs.contains(bex_core::entry::Attrs::HIDDEN);
            if folder.stamp == Stamp::Unknown && !hidden {
                continue; // most of them: they are only in the archive as a part of paths
            }
            let path = self.folder(tree, id as FolderId);
            if let Err(e) = set_folder_time(&path, folder.stamp.time()) {
                log::debug!("the time of an extracted folder could not be set: {e}");
            }
            let hide = || {
                let path = LocalPath::from_path(&path).ok_or(ErrorKind::NotFound)?;
                bex_platform::legacy::set_hidden(&path, true)
            };
            if hidden && let Err(e) = hide() {
                log::debug!("an extracted folder could not be hidden: {e}");
            }
        }
    }
}

/// Where everything goes in the end.
struct Placing<'a> {
    folder: String,
    layout: Layout,
    dest: &'a LocalPath,
    decisions: Decisions,
}

impl Placing<'_> {
    /// The folder that gets what is at the top of the archive.
    fn target(&self, tops: &[(String, bool)]) -> Result<LocalPath> {
        let same_folder = match tops {
            [(name, true)] => name.to_uppercase() == self.folder.to_uppercase(),
            _ => false,
        };
        if self.layout == Layout::Here || same_folder {
            return Ok(self.dest.clone());
        }
        let mut name = self.folder.clone();
        for number in 2..10_000 {
            let folder = self.dest.join(&*name).ok_or(ErrorKind::TooLong)?;
            // An archive without an extension has the name of its folder.
            match fs::symlink_metadata(folder.to_path_buf()) {
                Ok(there) if !there.is_dir() => name = numbered(&self.folder, number),
                _ => return Ok(folder),
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    /// Finds what is in the way before anything is written, asks, and takes out what will be skipped.
    fn ask_before(&mut self, tree: &Tree, paths: &mut Paths, ask: &dyn Ask) -> Result<()> {
        let tops: Vec<(String, Node)> = match &paths.chosen {
            Some(chosen) => {
                let folders = chosen
                    .folders
                    .iter()
                    .map(|(id, name)| (name.clone(), Node::Folder(*id)));
                let items = chosen
                    .items
                    .iter()
                    .map(|(id, name)| (name.clone(), Node::Item(*id)));
                folders.chain(items).collect()
            }
            None => named_children(tree, TOP),
        };
        let kinds: Vec<_> = tops
            .iter()
            .map(|(name, node)| (name.clone(), matches!(node, Node::Folder(_))))
            .collect();
        let target = self.target(&kinds)?;
        if !target.to_path_buf().is_dir() {
            return Ok(());
        }
        let mut found = Vec::new();
        conflicts_below(tree, tops, &target, &mut found);
        let nodes: Vec<Node> = found.iter().map(|(_, node)| *node).collect();
        let conflicts: Vec<Conflict> = found.into_iter().map(|(conflict, _)| conflict).collect();
        let places: Vec<LocalPath> = conflicts.iter().map(|c| c.path.clone()).collect();
        self.decisions.ask(conflicts, ask)?;
        let skipped = |place| self.decisions.get(place) == Some(Resolution::Skip);
        paths.skipped = nodes
            .into_iter()
            .zip(&places)
            .filter(|(_, place)| skipped(place))
            .map(|(node, _)| node)
            .collect();
        Ok(())
    }

    /// Moves everything into place.
    fn place(&mut self, staging: &Staging, ask: &dyn Ask) -> Result<Placed> {
        let from = staging.files();
        let mut tops = Vec::new();
        for child in fs::read_dir(from.to_path_buf())? {
            let child = child?;
            let name = child.file_name().to_string_lossy().into_owned();
            tops.push((name, child.file_type()?.is_dir()));
        }
        let to = self.target(&tops)?;
        let mut placed = Placed::default();
        if !to.to_path_buf().is_dir() {
            place_folder(from, to, &mut placed)?;
            return Ok(placed);
        }
        let mut conflicts = Vec::new();
        find_conflicts(from, &to, &self.decisions, &mut conflicts)?;
        self.decisions.ask(conflicts, ask)?;
        merge(from, &to, &self.decisions, &mut placed)?;
        Ok(placed)
    }
}

fn named_children(tree: &Tree, folder: FolderId) -> Vec<(String, Node)> {
    let name = |node| match node {
        Node::Folder(id) => tree.folder_name(id).to_owned(),
        Node::Item(id) => tree.item_name(&tree.items[id as usize]).to_owned(),
    };
    tree.children(folder)
        .map(|node| (name(node), node))
        .collect()
}

fn conflicts_below(
    tree: &Tree,
    children: Vec<(String, Node)>,
    target: &LocalPath,
    found: &mut Vec<(Conflict, Node)>,
) {
    for (name, node) in children {
        let Some(path) = target.join(&*name) else {
            continue;
        };
        let Ok(existing) = fs::symlink_metadata(path.to_path_buf()) else {
            continue;
        };
        match node {
            Node::Folder(id) if existing.is_dir() => {
                conflicts_below(tree, named_children(tree, id), &path, found);
            }
            _ => {
                let new = tree.entry(node);
                let existing = entry_of(&name, &existing);
                found.push((
                    Conflict {
                        path,
                        new,
                        existing,
                    },
                    node,
                ));
            }
        }
    }
}

/// The threads of one extraction.
struct Run<'a> {
    out: &'a Out<'a>,
    password: Option<&'a Secret>,
    threads: usize,
}

/// A small file on its way to the thread that writes it.
struct Small {
    path: PathBuf,
    name: String,
    item: Item,
    data: Vec<u8>,
}

/// Something in the list of work for files that can be read on their own.
enum Work {
    /// Neighbours, read with one call: from, to, and which of the jobs.
    Batch(u64, u64, std::ops::Range<usize>),
    Large(usize),
}

/// A file and the part of the archive it is in.
struct Job {
    id: u32,
    start: u64,
    end: u64,
}

/// What a thread keeps from file to file.
#[derive(Default)]
struct Buffers {
    packed: Vec<u8>,
    unpacked: Vec<u8>,
    inflate: Option<Decompress>,
}

impl<'a> Run<'a> {
    /// Extracts everything that is wanted. Returns the contents of an archive whose list wasn't known before.
    fn everything(
        &self,
        opened: &Opened,
        paths: &mut Paths,
        job: &Extraction<'_>,
    ) -> Result<Option<Contents>> {
        let stats = &self.out.ctl().stats;
        match &opened.index.access {
            Access::PackedTar(codec) => {
                stats.add_total(0, opened.source.len());
                stats.finish_total();
                return self.packed_tar(opened, *codec, paths, job).map(Some);
            }
            Access::Single(codec) => {
                stats.add_total(1, opened.source.len());
                stats.finish_total();
                self.single(opened, *codec, paths, job)?;
                return Ok(None);
            }
            _ => {}
        }
        let tree = opened.tree();
        let (files, bytes) = paths.count(opened);
        stats.add_total(files, bytes);
        stats.finish_total();
        paths.make_folders(tree, self.out)?;
        match &opened.index.access {
            Access::SevenZ(blocks) => self.blocks(opened, blocks, paths),
            _ => self.anywhere(opened, paths),
        }?;
        Ok(None)
    }

    /// Runs `work` on all threads.
    fn on_all_threads(&self, threads: usize, work: impl Fn() -> Result<()> + Sync) -> Result<()> {
        thread::scope(|scope| {
            for number in 0..threads {
                let started = thread::Builder::new()
                    .name(format!("bex-fileop-{number}"))
                    .spawn_scoped(scope, || {
                        // Errors for all are kept in `out`.
                        let _ = work();
                    });
                match started {
                    Ok(_) => {}
                    // The ones that run do the work.
                    Err(e) if number > 0 => log::warn!("extracting with {number} threads: {e}"),
                    Err(e) => return Err(self.out.stop(e.into())),
                }
            }
            Ok(())
        })
    }

    /// Runs the unpacking of one file. A decoder that panics has met a damaged file, and costs only that one.
    fn guarded(&self, tree: &Tree, id: u32, f: impl FnOnce() -> Result<()>) -> Result<()> {
        let done = catch_unwind(AssertUnwindSafe(f))
            .unwrap_or_else(|_| Err(damaged("the decoder failed")));
        match done {
            Ok(()) => Ok(()),
            Err(e) => self.out.failed(|| tree.path(Node::Item(id)), e),
        }
    }

    /// Zip and plain tar.
    fn anywhere(&self, opened: &Opened, paths: &Paths) -> Result<()> {
        let tree = opened.tree();
        let zip = matches!(opened.index.access, Access::Zip);
        let mut jobs = Vec::with_capacity(tree.items.len());
        for (item, id) in tree.items.iter().zip(0..) {
            if item.what == What::Link {
                if paths.wants(tree, id) {
                    self.out.left_out(tree.path(Node::Item(id)));
                }
                continue;
            }
            if let Some(damage) = opened.damage(item) {
                if paths.wants(tree, id) {
                    self.out.failed(|| tree.path(Node::Item(id)), damage)?;
                }
                continue;
            }
            let end = item.at.saturating_add(item.packed);
            jobs.push(Job {
                id,
                start: item.at,
                end,
            });
        }
        jobs.sort_by_key(|job| (job.start, job.id));
        if zip {
            self.bound_zip_entries(tree, &mut jobs, opened.source.len(), paths)?;
        }
        jobs.retain(|job| paths.wants(tree, job.id));

        let mut work = Vec::new();
        let mut large = Vec::new();
        let mut batch: Option<(u64, u64, usize)> = None;
        for (i, job) in jobs.iter().enumerate() {
            let item = &tree.items[job.id as usize];
            let is_large = item.size > SMALL
                || item.packed > SMALL
                || (zip && !zip::is_plain(item))
                || item.flags & SPARSE != 0;
            if let Some((start, end, first)) = batch
                && (is_large
                    || job.end.max(end) - start > BATCH_BYTES
                    || job.start.saturating_sub(end) > GAP
                    || i - first >= BATCH_FILES)
            {
                work.push(Work::Batch(start, end, first..i));
                batch = None;
            }
            if is_large {
                large.push(i);
                continue;
            }
            batch = match batch {
                Some((start, end, first)) => Some((start, end.max(job.end), first)),
                None => Some((job.start, job.end, i)),
            };
        }
        if let Some((start, end, first)) = batch {
            work.push(Work::Batch(start, end, first..jobs.len()));
        }
        // The ones that take longest first, so that no thread is alone with one at the end.
        large.sort_by_key(|&i| std::cmp::Reverse(tree.items[jobs[i].id as usize].size));
        let work: Vec<Work> = large.into_iter().map(Work::Large).chain(work).collect();

        let next = AtomicUsize::new(0);
        self.on_all_threads(self.threads.min(work.len()), || {
            let source = opened
                .source
                .another()
                .unwrap_or_else(|| opened.source.clone());
            let opened = Opened {
                source,
                index: opened.index.clone(),
            };
            let mut buffers = Buffers::default();
            while let Some(work) = work.get(next.fetch_add(1, Relaxed)) {
                self.out.check()?;
                match work {
                    Work::Large(i) => {
                        let id = jobs[*i].id;
                        self.guarded(tree, id, || self.one(&opened, id, paths, &mut buffers))?;
                    }
                    Work::Batch(start, end, range) => {
                        self.batch(
                            &opened,
                            *start,
                            *end,
                            &jobs[range.clone()],
                            paths,
                            &mut buffers,
                        )?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Gives every entry the space up to the next one, and refuses entries that need more than that: a few kilobytes
    /// used by thousands of entries at once unpack to petabytes.
    fn bound_zip_entries(
        &self,
        tree: &Tree,
        jobs: &mut Vec<Job>,
        len: u64,
        paths: &Paths,
    ) -> Result<()> {
        // Behind the last entry comes the list of files.
        let directory = tree
            .items
            .iter()
            .map(|item| item.record)
            .min()
            .unwrap_or(len);
        let mut bad = Vec::new();
        let mut taken = 0;
        for i in 0..jobs.len() {
            let (start, end) = (jobs[i].start, jobs[i].end);
            let next = match jobs.get(i + 1) {
                Some(next) => next.start,
                None if start < directory => directory,
                None => len,
            };
            // Another one that starts at the same place, or data that reaches into the next.
            if start < taken || end.saturating_add(30) > next {
                bad.push(jobs[i].id);
            } else {
                // Usually there is nothing but the header in between.
                jobs[i].end = next.min(end.saturating_add(4096));
            }
            taken = taken.max(start.saturating_add(1)).max(end);
        }
        if !bad.is_empty() {
            for &id in &bad {
                if paths.wants(tree, id) {
                    let what = damaged("its data overlaps that of another file");
                    self.out.failed(|| tree.path(Node::Item(id)), what)?;
                }
            }
            let bad: HashSet<u32> = bad.into_iter().collect();
            jobs.retain(|job| !bad.contains(&job.id));
        }
        Ok(())
    }

    /// One file on its own, of any size and packed in any way.
    fn one(&self, opened: &Opened, id: u32, paths: &Paths, buffers: &mut Buffers) -> Result<()> {
        let tree = opened.tree();
        let item = &tree.items[id as usize];
        let Some((path, name)) = paths.file(tree, id) else {
            return Ok(());
        };
        let cancel = self.out.ctl().cancel_flag();
        opened.with_reader(id, self.password, cancel, &mut |reader| {
            if item.size <= SMALL {
                read_small(reader, item.size, &mut buffers.unpacked)?;
                self.out.small(&path, name, item, &buffers.unpacked)
            } else {
                self.out.large(&path, name, item, Some(item.size), reader)
            }
        })
    }

    fn batch(
        &self,
        opened: &Opened,
        start: u64,
        end: u64,
        jobs: &[Job],
        paths: &Paths,
        buffers: &mut Buffers,
    ) -> Result<()> {
        let tree = opened.tree();
        let zip = matches!(opened.index.access, Access::Zip);
        let end = end.min(opened.source.len());
        let mut packed = std::mem::take(&mut buffers.packed);
        packed.resize(end.saturating_sub(start) as usize, 0);
        if let Err(e) = read_exact_at(&*opened.source, start, &mut packed) {
            // Perhaps only one of them can't be read.
            log::debug!("reading {} files one by one: {e}", jobs.len());
            for job in jobs {
                self.out.check()?;
                self.guarded(tree, job.id, || self.one(opened, job.id, paths, buffers))?;
            }
            return Ok(());
        }
        for job in jobs {
            self.out.check()?;
            let item = &tree.items[job.id as usize];
            let Some((path, name)) = paths.file(tree, job.id) else {
                continue;
            };
            let bytes = packed
                .get((job.start - start) as usize..)
                .unwrap_or_default();
            self.guarded(tree, job.id, || {
                let data = if zip {
                    let header = zip::local_header_len(bytes).ok_or_else(zip::no_header)?;
                    match bytes
                        .get(header..)
                        .and_then(|data| data.get(..item.packed as usize))
                    {
                        Some(data) => data,
                        // An unusually long header.
                        None => return self.one(opened, job.id, paths, buffers),
                    }
                } else {
                    let data = bytes.get(..item.size as usize);
                    data.ok_or_else(|| damaged("the file ends too early"))?
                };
                let data = if zip && item.method == zip::DEFLATED {
                    let inflate = buffers
                        .inflate
                        .get_or_insert_with(|| Decompress::new(false));
                    inflate_whole(inflate, data, item.size, &mut buffers.unpacked)?;
                    &buffers.unpacked[..]
                } else {
                    data
                };
                if zip {
                    if data.len() as u64 != item.size {
                        return Err(damaged("its size is not what the list of files says"));
                    }
                    if crc32fast::hash(data) != item.crc {
                        return Err(damaged("its checksum is wrong"));
                    }
                }
                self.out.small(&path, name, item, data)
            })?;
        }
        buffers.packed = packed;
        Ok(())
    }

    /// Lets threads write small files while `unpack` produces them.
    fn with_writers(
        &self,
        unpack: impl FnOnce(&crossbeam_channel::Sender<Small>) -> Result<()>,
    ) -> Result<()> {
        let (sender, receiver) = crossbeam_channel::bounded::<Small>(QUEUE);
        thread::scope(|scope| {
            // The receiver goes along, so that nobody waits for writers that couldn't be started.
            let writers = scope.spawn(move || {
                self.on_all_threads(self.threads, || {
                    // To the end also after an error, or the unpacking thread waits for a place in the queue forever.
                    for small in &receiver {
                        if self.out.check().is_err() {
                            continue;
                        }
                        let Small {
                            path,
                            name,
                            item,
                            data,
                        } = small;
                        if let Err(e) = self.out.small(&path, &name, &item, &data) {
                            let _ = self.out.failed(|| self.inner_path(&path), e);
                        }
                    }
                    Ok(())
                })
            });
            let done = unpack(&sender);
            drop(sender);
            let written = writers
                .join()
                .unwrap_or_else(|_| Err(damaged("writing failed")));
            done.and(written)
        })
    }

    /// A path in the hidden folder as it is in the archive, near enough for a message.
    fn inner_path(&self, path: &Path) -> String {
        let text = path.to_string_lossy();
        let inner = text
            .split_once(".bex-partial")
            .map_or(&*text, |(_, inner)| inner);
        let inner = inner.replace('\\', "/");
        inner.trim_start_matches("/files/").to_owned()
    }

    /// 7z.
    fn blocks(&self, opened: &Opened, blocks: &Blocks, paths: &Paths) -> Result<()> {
        let tree = opened.tree();
        let mut wanted: Vec<Vec<u32>> = vec![Vec::new(); blocks.count()];
        let mut empty = Vec::new();
        for (item, id) in tree.items.iter().zip(0..) {
            if !paths.wants(tree, id) {
                continue;
            }
            if item.what == What::Link {
                self.out.left_out(tree.path(Node::Item(id)));
            } else if item.record == NO_BLOCK {
                empty.push(id);
            } else {
                wanted[item.record as usize].push(id);
            }
        }
        let mut work: Vec<usize> = (0..blocks.count())
            .filter(|&b| !wanted[b].is_empty())
            .collect();
        // Not all blocks at once if that takes more memory than the largest decoder may have.
        let most = work
            .iter()
            .map(|&b| blocks.memory(b))
            .max()
            .unwrap_or(1)
            .max(1);
        let at_once = usize::try_from(format::DECODER_MEMORY / most)
            .unwrap_or(1)
            .max(1);
        let unpackers = self.threads.min(at_once).min(work.len());
        let bytes_of = |b: usize| -> u64 {
            wanted[b]
                .iter()
                .map(|&id| tree.items[id as usize].size)
                .sum()
        };
        work.sort_by_key(|&b| std::cmp::Reverse(bytes_of(b)));
        let next = AtomicUsize::new(0);
        self.with_writers(|writers| {
            for id in empty {
                self.out.check()?;
                self.hand_over(tree, id, paths, &mut io::empty(), writers)?;
            }
            self.on_all_threads(unpackers, || {
                let source = opened
                    .source
                    .another()
                    .unwrap_or_else(|| opened.source.clone());
                while let Some(&block) = work.get(next.fetch_add(1, Relaxed)) {
                    let threads = self.threads / unpackers;
                    self.block(
                        tree,
                        blocks,
                        block,
                        &wanted[block],
                        &source,
                        threads,
                        paths,
                        writers,
                    )?;
                }
                Ok(())
            })
        })
    }

    #[allow(clippy::too_many_arguments)] // all of it belongs to one block
    fn block(
        &self,
        tree: &Tree,
        blocks: &Blocks,
        block: usize,
        wanted: &[u32],
        source: &Arc<dyn Source>,
        threads: usize,
        paths: &Paths,
        writers: &crossbeam_channel::Sender<Small>,
    ) -> Result<()> {
        // The files of a block come in the order of the list.
        let mut left = wanted;
        let unpacked = catch_unwind(AssertUnwindSafe(|| {
            blocks.each(block, source, self.password, threads, &mut |id, reader| {
                self.out.check()?;
                if left.first() != Some(&id) {
                    return Ok(!left.is_empty());
                }
                left = &left[1..];
                let mut reader = Crc::new(reader, &tree.items[id as usize]);
                self.hand_over(tree, id, paths, &mut reader, writers)?;
                Ok(!left.is_empty())
            })
        }))
        .unwrap_or_else(|_| Err(damaged("the decoder failed")));
        self.out.check()?;
        if let Err(e) = unpacked {
            // Nothing after this place can be unpacked.
            for &id in left {
                self.out.failed(|| tree.path(Node::Item(id)), e.clone())?;
            }
        }
        Ok(())
    }

    /// Reads a file from a stream and has it written. An error comes back only if it is one for all.
    fn hand_over(
        &self,
        tree: &Tree,
        id: u32,
        paths: &Paths,
        reader: &mut dyn Read,
        writers: &crossbeam_channel::Sender<Small>,
    ) -> Result<()> {
        let Some((path, name)) = paths.file(tree, id) else {
            return Ok(());
        };
        let item = &tree.items[id as usize];
        let done = if item.size > HANDED_OVER {
            self.out.large(&path, name, item, Some(item.size), reader)
        } else {
            let mut data = Vec::new();
            read_small(reader, item.size, &mut data).map(|()| {
                // Fails only when the writers are gone, and then there is an error for all.
                let _ = writers.send(Small {
                    path,
                    name: name.to_owned(),
                    item: item.clone(),
                    data,
                });
            })
        };
        match done {
            Err(e) => self.out.failed(|| tree.path(Node::Item(id)), e),
            Ok(()) => Ok(()),
        }
    }

    /// Everything that comes out of a decoder of a whole file, with the progress of what goes into it: how much will
    /// come out is only known at the end.
    fn decoder(&self, opened: &Opened, codec: Codec) -> Result<Box<dyn Read + Send>> {
        let read = Arc::new(AtomicU64::new(0));
        self.out.count_instead(read.clone());
        let source = opened.source.clone();
        let counted: Arc<dyn Source> = Arc::new(Counted { source, read });
        format::decoder(codec, Section::all(counted), self.threads)
    }

    /// Asks once if a stream unpacks to suspiciously much.
    fn check_size(&self, asked: &mut bool, size: u64, packed: u64, ask: &dyn Ask) -> Result<()> {
        if !*asked && is_suspicious(size, packed) {
            *asked = true;
            if !ask.large(size, packed) {
                return Err(self.out.stop(Error::cancelled()));
            }
        }
        Ok(())
    }

    fn packed_tar(
        &self,
        opened: &Opened,
        codec: Codec,
        paths: &mut Paths,
        job: &Extraction<'_>,
    ) -> Result<Contents> {
        let decoder = self.decoder(opened, codec)?;
        let mut contents = tar::contents();
        let cancel = self.out.ctl().cancel_flag();
        let mut asked = false;
        // What the headers announce, and not what has been written: the next file can be a terabyte.
        let mut announced = 0u64;
        let mut hard_links = Vec::new();
        self.with_writers(|writers| {
            let encoding = job.options.encoding;
            tar::stream(
                decoder,
                encoding,
                &mut contents,
                cancel,
                &mut |contents, id, reader| {
                    self.out.check()?;
                    let tree = &contents.tree;
                    paths.make_folders(tree, self.out)?;
                    if !paths.wants(tree, id) {
                        return Ok(());
                    }
                    let item = &tree.items[id as usize];
                    announced = announced.saturating_add(item.size);
                    self.check_size(&mut asked, announced, opened.source.len(), job.ask)?;
                    self.out.ctl().stats.add_total(1, 0);
                    match item.what {
                        What::File => self.hand_over(tree, id, paths, reader, writers),
                        What::Link => {
                            self.out.left_out(tree.path(Node::Item(id)));
                            Ok(())
                        }
                        What::HardLink(original) => {
                            hard_links.push((id, original));
                            Ok(())
                        }
                    }
                },
            )?;
            Ok(())
        })?;
        let tree = &contents.tree;
        paths.make_folders(tree, self.out)?; // empty ones at the end
        for (id, original) in hard_links {
            self.out.check()?;
            let Some((to, _)) = paths.file(tree, id) else {
                continue;
            };
            let item = &tree.items[id as usize];
            let copied = paths
                .file(tree, original)
                .ok_or_else(|| {
                    let why = "the file that it is another name for was left out";
                    Error::from(ErrorKind::NotFound).with_text(why)
                })
                .and_then(|(from, _)| Ok(fs::File::open(from)?))
                .and_then(|mut from| {
                    self.out
                        .large(&to, tree.item_name(item), item, Some(item.size), &mut from)
                });
            if let Err(e) = copied {
                self.out.failed(|| tree.path(Node::Item(id)), e)?;
            }
        }
        Ok(contents)
    }

    fn single(
        &self,
        opened: &Opened,
        codec: Codec,
        paths: &mut Paths,
        job: &Extraction<'_>,
    ) -> Result<()> {
        let tree = opened.tree();
        paths.make_folders(tree, self.out)?;
        let Some((path, name)) = paths.file(tree, 0) else {
            return Ok(());
        };
        let mut reader = Asking {
            inner: self.decoder(opened, codec)?,
            run: self,
            asked: false,
            packed: opened.source.len(),
            ask: job.ask,
        };
        self.guarded(tree, 0, || {
            self.out
                .large(&path, name, &tree.items[0], None, &mut reader)
        })
    }
}

/// Notes how much of an archive has been read.
struct Counted {
    source: Arc<dyn Source>,
    read: Arc<AtomicU64>,
}

impl Source for Counted {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read_at(offset, buf)?;
        self.read.fetch_add(n as u64, Relaxed);
        Ok(n)
    }
}

/// Checks a single packed file for being a bomb while it is read.
struct Asking<'a, R> {
    inner: R,
    run: &'a Run<'a>,
    asked: bool,
    packed: u64,
    ask: &'a dyn Ask,
}

impl<R: Read> Read for Asking<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let size = self.run.out.bytes();
        self.run
            .check_size(&mut self.asked, size, self.packed, self.ask)
            .map_err(crate::error::into_io)?;
        self.inner.read(buf)
    }
}

/// Unpacks a whole deflate stream whose size is known.
fn inflate_whole(
    inflate: &mut Decompress,
    data: &[u8],
    size: u64,
    unpacked: &mut Vec<u8>,
) -> Result<()> {
    // One more than needed, so that a stream that is too long is noticed.
    unpacked.resize(size as usize + 1, 0);
    inflate.reset(false);
    let status = inflate
        .decompress(data, unpacked, FlushDecompress::Finish)
        .map_err(|e| damaged(e.to_string()))?;
    if status != Status::StreamEnd || inflate.total_out() != size {
        return Err(damaged("its size is not what the list of files says"));
    }
    unpacked.truncate(size as usize);
    Ok(())
}
