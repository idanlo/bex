//! Making zip archives, with all cores.
//!
//! Every file is packed by whichever thread is free, and large ones in pieces that are packed at the same time: a
//! piece starts with what the last one ended with as its dictionary, so it packs nearly as well, and ends on a whole
//! byte, so the pieces can simply be put together (the way `pigz` works). One thread writes it all in the right order.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
};

use bex_core::{
    backend::{Backend, Backends},
    entry::{Attrs, Entry, Kind, Time},
    error::{Error, ErrorKind, Result},
    job::JobCtl,
    location::Location,
    name::NameRef,
    path::LocalPath,
};
use bex_platform::legacy::{LocalTime, move_new, set_hidden};
use crossbeam_channel::{Receiver, Sender, bounded};
use flate2::{Compress, Compression, FlushCompress, Status};

use crate::{
    error::damaged,
    names::{numbered, safe_name},
    problem::{Problem, Problems, Why},
};

/// How to pack.
#[derive(Clone, Copy, Debug)]
pub struct CreateOptions {
    /// From 1, fast, to 9, small. 6 is what everybody uses.
    pub level: u32,
    /// How many threads pack. `None` is right unless you are measuring.
    pub threads: Option<usize>,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            level: 6,
            threads: None,
        }
    }
}

/// A new archive.
#[derive(Clone, Debug)]
pub struct Created {
    /// Where it is. Not always where it was asked to be: that name may have been taken.
    pub file: LocalPath,
    #[allow(missing_docs)]
    pub files: u64,
    #[allow(missing_docs)]
    pub folders: u64,
    /// Size of the files before packing.
    pub bytes: u64,
    /// Size of the archive.
    pub packed: u64,
    /// What is missing, and why. Links to folders are left out, because what they lead to is somewhere else.
    pub problems: Vec<Problem>,
    /// Problems beyond the first 10,000.
    pub more_problems: u64,
}

/// The name for a new archive: that of the only item, or of the folder they are in, with `.zip`. Without a number, even
/// if there is one already.
pub fn zip_name(items: &[Location]) -> String {
    let from = match items {
        [single] => single.file_name(),
        [first, ..] => first.parent().and_then(|folder| folder.file_name()),
        [] => None,
    };
    let name = from.map_or_else(|| "Archive".into(), |name| name.display().into_owned());
    let name = match items {
        // `report.pdf` becomes `report.zip`, but a folder called `v1.2` keeps its name.
        [single] if !is_folder(single) => {
            let (stem, _) = NameRef::new(&name).split_for_rename();
            stem.display().into_owned()
        }
        _ => name,
    };
    safe_name(&format!("{name}.zip")).into_owned()
}

/// Looks at the disk only for local items, so it may block. Whoever has the entries at hand knows without asking.
fn is_folder(at: &Location) -> bool {
    match at {
        Location::Local(path) => path.to_path_buf().is_dir(),
        Location::S3 { key, .. } => key.is_empty() || key.ends_with('/'),
        _ => false,
    }
}

/// Deflate looks back this far.
const WINDOW: usize = 32 * 1024;
/// Larger files are packed in pieces of this size.
const PIECE: usize = 1 << 20;
/// Pieces that are finished but wait for their turn. Times the piece size, twice, this is the memory it takes.
const WAITING: usize = 64;

/// Something to put into the archive.
struct Input {
    backend: Arc<dyn Backend>,
    at: Location,
    /// With `/` between names, and at the end of a folder.
    name: String,
    entry: Entry,
}

/// What one thread is to do.
struct Task {
    input: usize,
    work: Work,
    done: Sender<Result<Packed>>,
}

enum Work {
    /// Read and pack a small file.
    Whole,
    /// Pack a piece of a large one. What came before it is in front.
    Piece {
        data: Vec<u8>,
        /// Where the piece starts in `data`.
        start: usize,
        last: bool,
        store: bool,
    },
}

/// A packed piece, in the order in which they are written.
struct Turn {
    input: usize,
    first: bool,
    last: bool,
    done: Receiver<Result<Packed>>,
}

struct Packed {
    data: Vec<u8>,
    /// Of what was packed, and how much that was.
    crc: crc32fast::Hasher,
    size: u64,
    stored: bool,
}

pub(crate) fn zip(
    backends: &Backends,
    items: &[Location],
    target: &LocalPath,
    options: &CreateOptions,
    ctl: &JobCtl,
) -> Result<Created> {
    let mut problems = Problems::default();
    let inputs = find_inputs(backends, items, ctl, &mut problems)?;
    ctl.stats.finish_total();
    let unfinished = Unfinished::create(target)?;
    let writer = write_all(&unfinished, &inputs, options, ctl, &mut problems);
    let writer = writer.map_err(|e| e.or_at(&target.clone().into()))?;
    if writer.records == 0
        && let Some(Problem {
            why: Why::Failed(e),
            ..
        }) = problems.list.first()
    {
        return Err(e.clone());
    }
    let mut created = Created {
        file: target.clone(),
        files: writer.files,
        folders: writer.records - writer.files,
        bytes: writer.bytes,
        packed: 0,
        problems: problems.list,
        more_problems: problems.more,
    };
    created.packed = writer.finish()?;
    ctl.checkpoint()?;
    created.file = unfinished.place(target)?;
    Ok(created)
}

/// Lists everything that goes into the archive, folders before what is in them.
fn find_inputs(
    backends: &Backends,
    items: &[Location],
    ctl: &JobCtl,
    problems: &mut Problems,
) -> Result<Vec<Input>> {
    let mut inputs = Vec::new();
    let mut names = HashSet::new();
    for at in items {
        ctl.checkpoint()?;
        let backend = backends.for_location(at)?;
        let entry = match backend.stat(at) {
            Ok(entry) => entry,
            Err(e) => {
                problems.add(at.to_string(), Why::Failed(e));
                continue;
            }
        };
        // Results of a search can have the same name.
        let name = at.file_name().unwrap_or_else(|| entry.name.clone());
        let name = name.display().into_owned();
        let mut unique = name.clone();
        let mut number = 1;
        while !names.insert(unique.to_uppercase()) {
            number += 1;
            unique = numbered(&name, number);
        }
        let first = inputs.len();
        add_input(
            &mut inputs,
            backend.clone(),
            at.clone(),
            unique,
            entry,
            ctl,
            problems,
        );
        // Folders that were found are at the end, waiting to be listed.
        let mut next = first;
        while next < inputs.len() {
            if inputs[next].name.ends_with('/') {
                ctl.checkpoint()?;
                list_into(&mut inputs, next, ctl, problems)?;
            }
            next += 1;
        }
    }
    // A folder and its files lie next to each other then, as in every other archive.
    inputs.sort_by(|a, b| a.name.split('/').cmp(b.name.split('/')));
    Ok(inputs)
}

fn add_input(
    inputs: &mut Vec<Input>,
    backend: Arc<dyn Backend>,
    at: Location,
    mut name: String,
    entry: Entry,
    ctl: &JobCtl,
    problems: &mut Problems,
) {
    let folder = entry.kind.is_container();
    if folder && entry.attrs.is_link() {
        problems.add(at.to_string(), Why::Link);
        return;
    }
    if folder {
        name.push('/');
        ctl.stats.add_total(1, 0);
    } else {
        ctl.stats.add_total(1, entry.size);
    }
    inputs.push(Input {
        backend,
        at,
        name,
        entry,
    });
}

fn list_into(
    inputs: &mut Vec<Input>,
    folder: usize,
    ctl: &JobCtl,
    problems: &mut Problems,
) -> Result<()> {
    let Input {
        backend, at, name, ..
    } = &inputs[folder];
    let (backend, at, prefix) = (backend.clone(), at.clone(), name.clone());
    let mut found = Vec::new();
    let listed = backend.list(&at, ctl.cancel_flag(), &mut |entries| {
        found.extend(entries);
        ControlFlow::Continue(())
    });
    if let Err(e) = listed {
        if e.is_cancelled() {
            return Err(e);
        }
        problems.add(at.to_string(), Why::Failed(e));
    }
    for entry in found {
        let Some(child) = at.child(entry.name.as_ref(), entry.kind) else {
            continue; // a name that can't be part of a path can't be read either
        };
        let name = format!("{prefix}{}", entry.name.display());
        add_input(inputs, backend.clone(), child, name, entry, ctl, problems);
    }
    Ok(())
}

/// The archive while it is being made: a hidden file next to its future place.
struct Unfinished {
    path: Option<LocalPath>,
}

impl Unfinished {
    fn create(target: &LocalPath) -> Result<Self> {
        let folder = target.parent().ok_or(ErrorKind::NotFound)?;
        let name = target.file_name().ok_or(ErrorKind::NotFound)?.display();
        for number in 1..100 {
            let name = match number {
                1 => format!(".{name}.bex-partial"),
                _ => format!(".{name} ({number}).bex-partial"),
            };
            let path = folder.join(&*name).ok_or(ErrorKind::TooLong)?;
            let created = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path.to_path_buf());
            match created {
                Ok(_) => {
                    if let Err(e) = set_hidden(&path, true) {
                        log::debug!("the unfinished archive stays visible: {e}");
                    }
                    return Ok(Self { path: Some(path) });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(Error::from(e).at(&folder.into())),
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    fn open(&self) -> Result<File> {
        let path = self.path.as_ref().ok_or(ErrorKind::NotFound)?;
        Ok(OpenOptions::new().write(true).open(path.to_path_buf())?)
    }

    fn place(mut self, target: &LocalPath) -> Result<LocalPath> {
        let from = self.path.as_ref().ok_or(ErrorKind::NotFound)?;
        set_hidden(from, false)?;
        let folder = target.parent().ok_or(ErrorKind::NotFound)?;
        let name = target.file_name().ok_or(ErrorKind::NotFound)?.display();
        let mut to = target.clone();
        for number in 2..10_000 {
            match move_new(from, &to) {
                Ok(()) => {
                    self.path = None;
                    return Ok(to);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    to = folder
                        .join(&*numbered(&name, number))
                        .ok_or(ErrorKind::TooLong)?;
                }
                Err(e) => return Err(e.at(&target.clone().into())),
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(path) = &self.path
            && let Err(e) = fs::remove_file(path.to_path_buf())
        {
            log::warn!("an unfinished archive could not be deleted: {e}");
        }
    }
}

fn write_all(
    unfinished: &Unfinished,
    inputs: &[Input],
    options: &CreateOptions,
    ctl: &JobCtl,
    problems: &mut Problems,
) -> Result<Writer> {
    let threads = options
        .threads
        .unwrap_or_else(|| thread::available_parallelism().map_or(4, |n| n.get()))
        .clamp(1, 64);
    let level = Compression::new(options.level.clamp(1, 9));
    let mut writer = Writer::new(unfinished.open()?);
    let stop = &AtomicBool::new(false);
    thread::scope(|scope| {
        let (give, take) = bounded::<Task>(threads * 2);
        let (queue, turns) = bounded::<Turn>(WAITING);
        for number in 0..threads {
            let take = take.clone();
            thread::Builder::new()
                .name(format!("bex-fileop-{number}"))
                .spawn_scoped(scope, move || {
                    for task in take {
                        let packed = if stop.load(Relaxed) {
                            Err(Error::cancelled())
                        } else {
                            pack(&inputs[task.input], task.work, level, ctl)
                        };
                        let _ = task.done.send(packed);
                    }
                })?;
        }
        drop(take);
        thread::Builder::new()
            .name("bex-fileop-read".into())
            .spawn_scoped(scope, move || {
                for input in 0..inputs.len() {
                    // Either the writer has given up, and then it knows why, or it gets the error in place of a piece.
                    if stop.load(Relaxed) || hand_out(inputs, input, &give, &queue, ctl).is_err() {
                        break;
                    }
                }
            })?;
        let written = writer.write(turns, inputs, ctl, problems);
        stop.store(true, Relaxed);
        written
    })?;
    ctl.checkpoint()?;
    Ok(writer)
}

/// Types that are packed already. Trying again costs time and saves nothing.
fn is_packed(name: &str) -> bool {
    const PACKED: [&[u8]; 44] = [
        b"7z", b"aac", b"apk", b"appx", b"avif", b"br", b"bz2", b"cab", b"docx", b"epub", b"flac",
        b"gif", b"gz", b"heic", b"heif", b"jar", b"jpeg", b"jpg", b"jxl", b"lz4", b"lzma", b"m4a",
        b"m4v", b"mkv", b"mov", b"mp3", b"mp4", b"msix", b"nupkg", b"ogg", b"opus", b"png",
        b"pptx", b"rar", b"tbz2", b"tgz", b"txz", b"webm", b"webp", b"whl", b"woff2", b"xlsx",
        b"xz", b"zst",
    ];
    let extension = NameRef::new(name).extension().to_ascii_lowercase();
    extension == b"zip" || PACKED.binary_search(&extension.as_slice()).is_ok()
}

/// Reads large files and gives the threads their work, in the order of the archive. `Err` if nobody listens any more.
fn hand_out(
    inputs: &[Input],
    number: usize,
    give: &Sender<Task>,
    queue: &Sender<Turn>,
    ctl: &JobCtl,
) -> Result<(), ()> {
    let input = &inputs[number];
    let give_out = |first, last, work| {
        let (done, wait) = bounded(1);
        let turn = Turn {
            input: number,
            first,
            last,
            done: wait,
        };
        queue.send(turn).map_err(|_| ())?;
        let task = Task {
            input: number,
            work,
            done,
        };
        give.send(task).map_err(|_| ())
    };
    if input.entry.kind.is_container() || input.entry.size <= PIECE as u64 {
        return give_out(true, true, Work::Whole);
    }
    // Reports an error in place of the next piece.
    let fail = |first, e| {
        let (done, wait) = bounded(1);
        let _ = done.send(Err(e));
        let turn = Turn {
            input: number,
            first,
            last: true,
            done: wait,
        };
        queue.send(turn).map_err(|_| ())
    };
    let mut reader = match input.backend.open_read(&input.at, None) {
        Ok(reader) => reader,
        Err(e) => return fail(true, e),
    };
    let store = is_packed(&input.name);
    let mut before = Vec::new();
    let mut next = match read_piece(&mut *reader, &before) {
        Ok(data) => data,
        Err(e) => return fail(true, e),
    };
    let mut first = true;
    loop {
        if let Err(e) = ctl.checkpoint() {
            return fail(first, e);
        }
        let data = next;
        before.clear();
        before.extend_from_slice(&data[data.len().saturating_sub(WINDOW)..]);
        // Only reading on tells whether this was the last piece.
        next = match read_piece(&mut *reader, &before) {
            Ok(data) => data,
            Err(e) => return fail(first, e),
        };
        let last = next.len() == before.len();
        let start = if first { 0 } else { WINDOW.min(data.len()) };
        let work = Work::Piece {
            data,
            start,
            last,
            store,
        };
        give_out(first, last, work)?;
        if last {
            return Ok(());
        }
        first = false;
    }
}

/// The next piece, with the end of the one before it in front.
fn read_piece(reader: &mut dyn Read, before: &[u8]) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(before.len() + PIECE);
    data.extend_from_slice(before);
    reader.take(PIECE as u64).read_to_end(&mut data)?;
    Ok(data)
}

fn pack(input: &Input, work: Work, level: Compression, ctl: &JobCtl) -> Result<Packed> {
    let mut crc = crc32fast::Hasher::new();
    match work {
        Work::Whole if input.entry.kind.is_container() => Ok(Packed {
            data: Vec::new(),
            crc,
            size: 0,
            stored: true,
        }),
        Work::Whole => {
            ctl.checkpoint()?;
            let mut data = Vec::with_capacity(input.entry.size as usize + 1);
            // A file that grows while it is read is cut, not an endless loop.
            let most = PIECE as u64 * 4;
            let mut reader = input.backend.open_read(&input.at, None)?.take(most);
            reader.read_to_end(&mut data)?;
            crc.update(&data);
            let size = data.len() as u64;
            ctl.stats.add_bytes(size);
            if !is_packed(&input.name) && !data.is_empty() {
                let packed = deflate(&data, &[], true, level)?;
                if packed.len() < data.len() {
                    return Ok(Packed {
                        data: packed,
                        crc,
                        size,
                        stored: false,
                    });
                }
            }
            Ok(Packed {
                data,
                crc,
                size,
                stored: true,
            })
        }
        Work::Piece {
            mut data,
            start,
            last,
            store,
        } => {
            ctl.checkpoint()?;
            let (before, piece) = data.split_at(start);
            crc.update(piece);
            let size = piece.len() as u64;
            ctl.stats.add_bytes(size);
            if !store {
                let packed = deflate(piece, before, last, level)?;
                return Ok(Packed {
                    data: packed,
                    crc,
                    size,
                    stored: false,
                });
            }
            data.drain(..start);
            Ok(Packed {
                data,
                crc,
                size,
                stored: true,
            })
        }
    }
}

/// Packs a piece of a deflate stream. All but the last end on a whole byte.
fn deflate(data: &[u8], before: &[u8], last: bool, level: Compression) -> Result<Vec<u8>> {
    let failed = |e: flate2::CompressError| Error::other(e.to_string());
    let mut stream = Compress::new(level, false);
    if !before.is_empty() {
        stream.set_dictionary(before).map_err(failed)?;
    }
    let flush = if last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    let mut packed = Vec::with_capacity(data.len() / 2 + 1024);
    loop {
        let read = stream.total_in() as usize;
        let status = stream
            .compress_vec(&data[read..], &mut packed, flush)
            .map_err(failed)?;
        // With room left over, there was nothing more to write.
        let done = if last {
            status == Status::StreamEnd
        } else {
            stream.total_in() as usize == data.len() && packed.len() < packed.capacity()
        };
        if done {
            return Ok(packed);
        }
        packed.reserve(packed.capacity().max(4096));
    }
}

/// Puts the pieces together.
struct Writer {
    file: BufWriter<File>,
    /// Where the next byte goes.
    at: u64,
    directory: Vec<u8>,
    records: u64,
    files: u64,
    bytes: u64,
}

/// The entry that is being written.
struct Current {
    start: u64,
    data: u64,
    crc: crc32fast::Hasher,
    size: u64,
    stored: bool,
    /// Has room for sizes of 4 GB and more.
    large: bool,
}

const FITS: u64 = u32::MAX as u64;

impl Writer {
    fn new(file: File) -> Self {
        Self {
            file: BufWriter::with_capacity(PIECE, file),
            at: 0,
            directory: Vec::new(),
            records: 0,
            files: 0,
            bytes: 0,
        }
    }

    fn write(
        &mut self,
        turns: Receiver<Turn>,
        inputs: &[Input],
        ctl: &JobCtl,
        problems: &mut Problems,
    ) -> Result<()> {
        let mut current: Option<Current> = None;
        for turn in turns {
            let input = &inputs[turn.input];
            let packed = turn
                .done
                .recv()
                .unwrap_or_else(|_| Err(damaged("packing failed")));
            let packed = match packed {
                Ok(packed) => packed,
                Err(e) if e.is_cancelled() => return Err(e),
                Err(e) => {
                    // What is there of this file is written over by the next one.
                    if let Some(current) = current.take() {
                        self.go_back(current.start)?;
                    }
                    if turn.first
                        || problems
                            .list
                            .last()
                            .is_none_or(|p| p.path != input.at.to_string())
                    {
                        problems.add(input.at.to_string(), Why::Failed(e));
                        ctl.stats.add_items(1);
                    }
                    continue;
                }
            };
            let entry = match &mut current {
                Some(entry) => entry,
                // The rest of a file that failed.
                None if !turn.first => continue,
                None => {
                    // The largest it can become: what doesn't pack grows a little.
                    let large = input.entry.size > FITS - (FITS >> 8);
                    let entry = Current {
                        start: self.at,
                        data: self.at + header_len(input, large) as u64,
                        crc: crc32fast::Hasher::new(),
                        size: 0,
                        stored: packed.stored,
                        large,
                    };
                    current.insert(entry)
                }
            };
            if turn.first {
                // For a file in one piece everything is known now. For others the header is written again at the end.
                let crc = packed.crc.clone().finalize();
                let sizes = (packed.size, packed.data.len() as u64);
                self.put(&local_header(input, entry, crc, sizes))?;
            }
            entry.crc.combine(&packed.crc);
            entry.size += packed.size;
            self.put(&packed.data)?;
            if turn.last
                && let Some(entry) = current.take()
            {
                let sizes = (entry.size, self.at - entry.data);
                let crc = entry.crc.clone().finalize();
                if !turn.first {
                    if !entry.large && (sizes.0 > FITS || sizes.1 > FITS) {
                        // It has grown to more than 4 GB since it was listed.
                        self.go_back(entry.start)?;
                        problems.add(input.at.to_string(), Why::Failed(ErrorKind::InUse.into()));
                        continue;
                    }
                    let end = self.at;
                    self.go_back(entry.start)?;
                    self.put(&local_header(input, &entry, crc, sizes))?;
                    self.go_back(end)?;
                }
                self.record(input, &entry, crc, sizes);
                ctl.stats.add_items(1);
            }
        }
        Ok(())
    }

    fn put(&mut self, data: &[u8]) -> Result<()> {
        self.file.write_all(data)?;
        self.at += data.len() as u64;
        Ok(())
    }

    fn go_back(&mut self, to: u64) -> Result<()> {
        self.file.seek(SeekFrom::Start(to))?;
        self.at = to;
        Ok(())
    }

    fn record(&mut self, input: &Input, entry: &Current, crc: u32, sizes: (u64, u64)) {
        let mut extra = Vec::new();
        // Only the numbers that don't fit, in this order.
        let numbers = [sizes.0, sizes.1, entry.start];
        let large: Vec<u8> = numbers
            .iter()
            .filter(|number| **number >= FITS)
            .flat_map(|number| number.to_le_bytes())
            .collect();
        if !large.is_empty() {
            extra.extend([1, 0, large.len() as u8, 0]);
            extra.extend(&large);
        }
        extra.extend(time_extra(input.entry.modified));
        let short = |number: u64| (number.min(FITS) as u32).to_le_bytes();
        let out = &mut self.directory;
        out.extend(b"PK\x01\x02");
        out.extend([45, 0]); // made by a program that knows zip64, with DOS attributes
        out.extend(common(input, entry, !large.is_empty(), crc));
        out.extend(short(sizes.1));
        out.extend(short(sizes.0));
        out.extend((input.name.len() as u16).to_le_bytes());
        out.extend((extra.len() as u16).to_le_bytes());
        out.extend([0; 6]); // no comment, first disk, no guess about text
        let mut attributes =
            (input.entry.attrs & (Attrs::READ_ONLY | Attrs::HIDDEN | Attrs::SYSTEM)).bits();
        attributes |= if input.entry.kind == Kind::File {
            0x20
        } else {
            0x10
        };
        out.extend(attributes.to_le_bytes());
        out.extend(short(entry.start));
        out.extend(input.name.as_bytes());
        out.extend(extra);
        self.records += 1;
        self.files += u64::from(input.entry.kind == Kind::File);
        self.bytes += sizes.0;
    }

    /// Writes the list of files. Returns the size of the archive.
    fn finish(mut self) -> Result<u64> {
        let start = self.at;
        let directory = std::mem::take(&mut self.directory);
        self.put(&directory)?;
        let size = directory.len() as u64;
        let mut end = Vec::new();
        if self.records >= 0xFFFF || start >= FITS || size >= FITS {
            end.extend(b"PK\x06\x06");
            end.extend(44u64.to_le_bytes());
            end.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            for number in [self.records, self.records, size, start] {
                end.extend(number.to_le_bytes());
            }
            end.extend(b"PK\x06\x07\0\0\0\0");
            end.extend(self.at.to_le_bytes());
            end.extend(1u32.to_le_bytes());
        }
        end.extend(b"PK\x05\x06\0\0\0\0");
        let count = self.records.min(0xFFFF) as u16;
        end.extend(count.to_le_bytes());
        end.extend(count.to_le_bytes());
        end.extend((size.min(FITS) as u32).to_le_bytes());
        end.extend((start.min(FITS) as u32).to_le_bytes());
        end.extend([0, 0]);
        self.put(&end)?;
        let file = self
            .file
            .into_inner()
            .map_err(|e| Error::from(e.into_error()))?;
        // A file that failed at the end can have left something behind.
        file.set_len(self.at)?;
        Ok(self.at)
    }
}

fn header_len(input: &Input, large: bool) -> usize {
    30 + input.name.len() + if large { 20 } else { 0 } + time_extra(input.entry.modified).len()
}

fn local_header(input: &Input, entry: &Current, crc: u32, sizes: (u64, u64)) -> Vec<u8> {
    let mut extra = Vec::new();
    if entry.large {
        extra.extend([1, 0, 16, 0]);
        extra.extend(sizes.0.to_le_bytes());
        extra.extend(sizes.1.to_le_bytes());
    }
    extra.extend(time_extra(input.entry.modified));
    let short = |size: u64| if entry.large { u32::MAX } else { size as u32 }.to_le_bytes();
    let mut out = b"PK\x03\x04".to_vec();
    out.extend(common(input, entry, entry.large, crc));
    out.extend(short(sizes.1));
    out.extend(short(sizes.0));
    out.extend((input.name.len() as u16).to_le_bytes());
    out.extend((extra.len() as u16).to_le_bytes());
    out.extend(input.name.as_bytes());
    out.extend(extra);
    out
}

/// What both headers have in the same order: version, flags, method, time, checksum.
fn common(input: &Input, entry: &Current, large: bool, crc: u32) -> Vec<u8> {
    let local = LocalTime::from_time(input.entry.modified).filter(|time| time.year >= 1980);
    // Without a time, the first one there is.
    let time = local.unwrap_or(LocalTime {
        year: 1980,
        month: 1,
        day: 1,
        ..LocalTime::default()
    });
    let date = time.year.saturating_sub(1980).min(127) << 9
        | u16::from(time.month) << 5
        | u16::from(time.day);
    let clock =
        u16::from(time.hour) << 11 | u16::from(time.minute) << 5 | u16::from(time.second / 2);
    let version: u16 = if large { 45 } else { 20 };
    let utf_8: u16 = if input.name.is_ascii() { 0 } else { 1 << 11 };
    let method: u16 = if entry.stored { 0 } else { 8 };
    let mut out = Vec::with_capacity(14);
    for number in [version, utf_8, method, clock, date] {
        out.extend(number.to_le_bytes());
    }
    out.extend(crc.to_le_bytes());
    out
}

/// The time to the second and in UTC, for programs that read it. The other one is local and even.
fn time_extra(modified: Time) -> Vec<u8> {
    let Some(seconds) = modified.unix_seconds().and_then(|s| i32::try_from(s).ok()) else {
        return Vec::new();
    };
    let mut extra = vec![0x55, 0x54, 5, 0, 1];
    extra.extend(seconds.to_le_bytes());
    extra
}
