//! Whole extractions, listings and archives, with real files in a temporary folder.

use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read, Write},
    ops::ControlFlow,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    ErrorKind, Location,
    backend::Backends,
    entry::{Entry, Kind, Time},
    error::Result,
    job::{Cancel, JobCtl},
    location::Scheme,
    path::LocalPath,
    testing::{MemBackend, Op},
};
use bex_platform::{Drive, KnownFolder, Places, Registration, Secret, VolumeInfo, register_disks};
use proptest::prelude::*;

use crate::{
    format::{
        folder_name,
        tests::{CODECS, pack},
    },
    sevenz::tests::{pack as pack_7z, pack_with as pack_7z_with},
    zip::tests::{Raw, RawEntry},
    *,
};

/// A disk with a given amount of free space.
struct Disk(u64);

impl Places for Disk {
    fn known_folder(&self, _: KnownFolder) -> Option<LocalPath> {
        None
    }
    fn drives(&self) -> Vec<Drive> {
        Vec::new()
    }
    fn volume_info(&self, _: &LocalPath) -> Result<VolumeInfo> {
        Ok(VolumeInfo {
            label: String::new(),
            file_system: "NTFS".into(),
            total: self.0,
            free: self.0,
            read_only: false,
        })
    }
    fn on_drives_changed(&self, _: bex_platform::Changed) -> Result<Registration> {
        Err(bex_core::Error::unsupported())
    }
}

/// A folder to play in, and everything needed to extract into it.
struct Bench {
    temp: tempfile::TempDir,
    backends: Backends,
    archives: Archives,
}

/// Everything in a folder: files with their contents, folders with `None`.
type Files = BTreeMap<String, Option<Vec<u8>>>;

impl Bench {
    fn new() -> Self {
        Self::with_space(1 << 50)
    }

    fn with_space(free: u64) -> Self {
        let backends = Backends::new();
        register_disks(&backends);
        let archives = Archives::new(Arc::new(Disk(free)));
        archives.register(&backends);
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("out")).unwrap();
        Self {
            temp,
            backends,
            archives,
        }
    }

    fn path(&self, name: &str) -> LocalPath {
        LocalPath::from_path(&self.temp.path().join(name)).unwrap()
    }

    /// Writes an archive next to the destination.
    fn archive(&self, name: &str, bytes: &[u8]) -> Location {
        let path = self.path(name);
        fs::write(path.to_path_buf(), bytes).unwrap();
        path.into()
    }

    fn extract_with(
        &self,
        file: &Location,
        options: &ExtractOptions,
        ask: &dyn Ask,
        ctl: &JobCtl,
    ) -> Result<Summary> {
        let out = self.path("out");
        self.archives
            .extract(&self.backends, file, &out, options, ask, ctl)
    }

    fn extract(&self, file: &Location, layout: Layout) -> Summary {
        let options = ExtractOptions {
            layout,
            ..ExtractOptions::default()
        };
        self.extract_with(file, &options, &Answers::default(), &JobCtl::new())
            .unwrap()
    }

    fn files(&self, name: &str) -> Files {
        let mut files = Files::new();
        read_all(&self.temp.path().join(name), "", &mut files);
        files
    }

    fn list(&self, at: &Location) -> Result<Vec<Entry>> {
        let mut all = Vec::new();
        self.backends
            .for_location(at)?
            .list(at, &Cancel::new(), &mut |entries| {
                all.extend(entries);
                ControlFlow::Continue(())
            })?;
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    fn read(&self, at: &Location, range: Option<std::ops::Range<u64>>) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        let backend = self.backends.for_location(at)?;
        backend.open_read(at, range)?.read_to_end(&mut data)?;
        Ok(data)
    }
}

fn read_all(folder: &Path, prefix: &str, files: &mut Files) {
    for child in fs::read_dir(folder).unwrap() {
        let child = child.unwrap();
        let name = format!("{prefix}{}", child.file_name().to_string_lossy());
        if child.file_type().unwrap().is_dir() {
            files.insert(name.clone(), None);
            read_all(&child.path(), &format!("{name}/"), files);
        } else {
            files.insert(name, Some(fs::read(child.path()).unwrap()));
        }
    }
}

/// Text that packs, and is different at every place.
fn text(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut data = Vec::with_capacity(len + 16);
    while data.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        writeln!(data, "{} lines of {}", x % 1000, x % 7).unwrap();
    }
    data.truncate(len);
    data
}

/// Data that doesn't pack.
fn random(len: usize) -> Vec<u8> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    };
    let mut data: Vec<u8> = (0..len.div_ceil(8)).flat_map(|_| next()).collect();
    data.truncate(len);
    data
}

fn inside(file: &Location, inner: &str) -> Location {
    Location::Archive {
        file: Arc::new(file.clone()),
        inner: inner.into(),
    }
}

fn names(paths: &[LocalPath]) -> Vec<String> {
    let name = |path: &LocalPath| path.file_name().unwrap().display().into_owned();
    paths.iter().map(name).collect()
}

/// Small and large files, an empty one, folders in folders, an empty folder, Hebrew.
fn sample() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("project/", vec![]),
        ("project/readme.md", text(900, 1)),
        ("project/src/", vec![]),
        ("project/src/main.rs", text(70_000, 2)),
        ("project/src/empty.rs", vec![]),
        ("project/assets/", vec![]),
        ("project/assets/video.bin", text(9_500_000, 3)),
        ("project/assets/middle.bin", text(1_500_000, 4)),
        ("project/assets/תמונה 1.txt", text(33, 5)),
        ("project/nothing here/", vec![]),
        ("notes.txt", text(12, 6)),
    ]
}

fn expected(files: &[(&str, Vec<u8>)]) -> Files {
    let entry = |(name, data): &(&str, Vec<u8>)| match name.strip_suffix('/') {
        Some(folder) => (folder.to_owned(), None),
        None => (name.to_string(), Some(data.clone())),
    };
    files.iter().map(entry).collect()
}

const WHEN: u64 = 1_700_000_000;

fn tar_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut tar = ::tar::Builder::new(Vec::new());
    for (name, data) in files {
        let mut header = ::tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mtime(WHEN);
        header.set_mode(0o644);
        if name.ends_with('/') {
            header.set_entry_type(::tar::EntryType::Directory);
        }
        tar.append_data(&mut header, name, &data[..]).unwrap();
    }
    tar.into_inner().unwrap()
}

fn zip_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut raw = Raw::default();
    for (name, data) in files {
        raw.add(RawEntry {
            name: name.as_bytes(),
            data,
            ..RawEntry::default()
        });
    }
    raw.finish()
}

fn sample_7z(solid: bool, password: Option<&str>) -> Vec<u8> {
    let sample = sample();
    let files: Vec<(&str, &[u8])> = sample.iter().map(|(n, d)| (*n, &d[..])).collect();
    pack_7z(&files, solid, password)
}

/// The sample in every format Bex reads.
fn all_formats() -> Vec<(String, Vec<u8>)> {
    let sample = sample();
    let tar = tar_of(&sample);
    let mut all = vec![
        ("all.zip".to_owned(), zip_of(&sample)),
        ("all.tar".to_owned(), tar.clone()),
        ("solid.7z".to_owned(), sample_7z(true, None)),
        ("single.7z".to_owned(), sample_7z(false, None)),
    ];
    let packed = CODECS.map(|codec| {
        (
            format!("all.tar.{codec:?}").to_lowercase(),
            pack(codec, &tar),
        )
    });
    all.extend(packed);
    all
}

#[test]
fn every_format_comes_out_right() {
    let expected = expected(&sample());
    for (name, bytes) in all_formats() {
        for threads in [1, 3, 16] {
            let bench = Bench::new();
            let file = bench.archive(&name, &bytes);
            let options = ExtractOptions {
                layout: Layout::Here,
                threads: Some(threads),
                ..ExtractOptions::default()
            };
            let ctl = JobCtl::new();
            let summary = bench
                .extract_with(&file, &options, &Answers::default(), &ctl)
                .unwrap();
            assert!(bench.files("out") == expected, "{name}, {threads} threads");
            assert_eq!(summary.problems, [], "{name}");
            assert_eq!((summary.files, summary.wanted), (7, 7), "{name}");
            assert_eq!(names(&summary.created), ["notes.txt", "project"], "{name}");
            let total: usize = sample().iter().map(|(_, data)| data.len()).sum();
            assert_eq!(summary.bytes, total as u64);
            let progress = ctl.stats.read();
            assert_eq!(progress.fraction(), Some(1.0), "{name} {progress:?}");
            assert_eq!(progress.items_done, 7, "{name}");
        }
    }
}

#[test]
fn times_come_along() {
    let mut zip = Raw::default();
    let extra = [&[0x55, 0x54, 5, 0, 1][..], &(WHEN as u32).to_le_bytes()].concat();
    for name in ["old/", "old/file.txt"] {
        zip.add(RawEntry {
            name: name.as_bytes(),
            extra: &extra,
            ..RawEntry::default()
        });
    }
    let tar = tar_of(&[("old/", vec![]), ("old/file.txt", vec![1])]);
    for (name, bytes) in [
        ("a.zip", zip.finish()),
        ("b.tar.gz", pack(Codec::Gzip, &tar)),
        ("c.tar", tar),
    ] {
        let bench = Bench::new();
        bench.extract(&bench.archive(name, &bytes), Layout::Here);
        for path in ["out/old", "out/old/file.txt"] {
            let metadata = fs::metadata(bench.temp.path().join(path)).unwrap();
            let modified = Time::from(metadata.modified().unwrap());
            assert_eq!(modified.unix_seconds(), Some(WHEN as i64), "{name} {path}");
        }
    }
}

/// The folder is the one that the menu names, whatever the ending.
#[test]
fn a_packed_tar_goes_to_a_folder_without_either_ending() {
    let tar = tar_of(&[("a.txt", vec![1]), ("b.txt", vec![2])]);
    for (codec, ends) in CODECS.into_iter().zip([
        [".tar.gz", ".tgz", ".TAR.GZ"],
        [".tar.bz2", ".tbz2", ".Tar.Bz2"],
        [".tar.xz", ".txz", ".TXZ"],
        [".tar.zst", ".tzst", ".tar.ZST"],
    ]) {
        for end in ends {
            let bench = Bench::new();
            let name = format!("t70{end}");
            assert_eq!(folder_name(&name), "t70");
            bench.extract(&bench.archive(&name, &pack(codec, &tar)), Layout::Folder);
            let files = bench.files("out");
            assert!(files.contains_key("t70/a.txt"), "{name} {files:?}");
        }
    }
}

#[test]
fn layouts() {
    let one = zip_of(&[("Tool/a.txt", vec![1])]);
    let two = zip_of(&[("Tool/a.txt", vec![1]), ("b.txt", vec![2])]);
    for (archive, bytes, layout, created) in [
        ("tool.zip", &one, Layout::Folder, "Tool"), // no second level
        ("other.zip", &one, Layout::Folder, "other/Tool"),
        ("tool.zip", &two, Layout::Folder, "tool/Tool"),
        ("tool.zip", &one, Layout::Here, "Tool"),
        ("con.zip", &two, Layout::Folder, "_con/b.txt"),
        (
            "tool-1.2.tar.gz",
            &pack(Codec::Gzip, &tar_of(&[("x", vec![1])])),
            Layout::Folder,
            "tool-1.2/x",
        ),
        (
            "data.json.gz",
            &pack(Codec::Gzip, b"{}"),
            Layout::Folder,
            "data.json",
        ),
    ] {
        let bench = Bench::new();
        let summary = bench.extract(&bench.archive(archive, bytes), layout);
        let files = bench.files("out");
        assert!(files.contains_key(created), "{archive} {files:?}");
        assert_eq!(summary.created.len(), 1, "{archive}");
        let top = created.split('/').next().unwrap();
        assert_eq!(names(&summary.created), [top]);
        assert_eq!(files.keys().filter(|name| !name.contains('/')).count(), 1);
    }
    // The archive itself has the name of its folder.
    let bench = Bench::new();
    fs::write(bench.temp.path().join("out/tool"), &two).unwrap();
    let file = Location::Local(bench.path("out/tool"));
    let summary = bench.extract(&file, Layout::Folder);
    assert_eq!(names(&summary.created), ["tool (2)"]);
}

#[test]
fn hostile_archives_stay_inside() {
    let paths = [
        "good.txt",
        "../evil.txt",
        "docs/../../evil.txt",
        r"..\evil.txt",
        "/evil-absolute.txt",
        "C:/evil-drive.txt",
        "aux.txt",
        "file.txt:evil",
        "trailing. ",
        "same.txt",
        "SAME.txt",
        "same.txt/below", // a file cannot be a folder
    ];
    let mut raw = Raw::default();
    for path in paths {
        raw.add(RawEntry {
            name: path.as_bytes(),
            data: path.as_bytes(),
            ..RawEntry::default()
        });
    }
    // A link out, and a file that would go through it.
    raw.add(RawEntry {
        name: b"link",
        data: b"../../",
        made_by: 3,
        attributes: 0o120_777 << 16,
        ..RawEntry::default()
    });
    raw.add(RawEntry {
        name: b"link/evil.txt",
        data: b"x",
        ..RawEntry::default()
    });
    let bench = Bench::new();
    let before = bench.files(".").len();
    let summary = bench.extract(&bench.archive("hostile.zip", &raw.finish()), Layout::Here);
    let files = bench.files("out");
    let found: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(
        found,
        [
            "SAME (2).txt",
            "_aux.txt",
            "evil-absolute.txt",
            "evil-drive.txt",
            "file.txt_evil",
            "good.txt",
            "link (2)",
            "link (2)/evil.txt",
            "same (3).txt",
            "same (3).txt/below",
            "same.txt",
            "trailing__",
        ]
    );
    assert_eq!(bench.files(".").len(), before + 1 + found.len());
    let why = |why| summary.problems.iter().filter(|p| p.why == why).count();
    assert_eq!((why(Why::Outside), why(Why::Link)), (3, 1));
    assert_eq!((summary.files, summary.wanted), (10, 14));
}

#[test]
fn hostile_tars_stay_inside() {
    let mut tar = ::tar::Builder::new(Vec::new());
    let mut add = |name: &str, kind, link: &str, data: &[u8]| {
        let mut header = ::tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(data.len() as u64);
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.as_gnu_mut().unwrap().linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_cksum();
        tar.append(&header, data).unwrap();
    };
    use ::tar::EntryType as T;
    add("../evil", T::Regular, "", b"x");
    add("/abs", T::Regular, "", b"abs");
    add("dir", T::Symlink, "/etc", b"");
    add("dir/evil", T::Regular, "", b"x");
    add("hard", T::Link, "/etc/passwd", b"");
    add("copy", T::Link, "abs", b"");
    add("copy of copy", T::Link, "./copy", b"");
    add("null", T::Char, "", b"");
    let tar = tar.into_inner().unwrap();
    for (name, bytes) in [
        ("a.tar", tar.clone()),
        ("b.tar.gz", pack(Codec::Gzip, &tar)),
    ] {
        let bench = Bench::new();
        let summary = bench.extract(&bench.archive(name, &bytes), Layout::Here);
        let files = bench.files("out");
        let abs = Some(b"abs".to_vec());
        for path in ["abs", "copy", "copy of copy"] {
            assert_eq!(files[path], abs, "{name} {path}");
        }
        assert_eq!(files.len(), 5, "{name} {files:?}"); // and "dir (2)" with a file in it
        assert_eq!(summary.problems.len(), 4, "{name} {:?}", summary.problems);
        assert_eq!(bench.files(".").len(), 2 + files.len());
    }
}

#[test]
fn damage_costs_only_the_damaged_file() {
    let files: Vec<(String, Vec<u8>)> = (0..40)
        .map(|i| (format!("{i:02}.txt"), text(3000 + i * 97, i as u64)))
        .collect();
    let files: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, d)| (&**n, d.clone())).collect();
    let mut zip = zip_of(&files);
    // In the middle of the data of the third.
    let third = zip.windows(6).position(|w| w == b"02.txt").unwrap() + 300;
    zip[third] ^= 0xFF;
    let bench = Bench::new();
    let ctl = JobCtl::new();
    let logs = bench.archive("logs.zip", &zip);
    let summary = bench
        .extract_with(&logs, &Default::default(), &Answers::default(), &ctl)
        .unwrap();
    assert_eq!((summary.files, summary.wanted), (39, 40));
    let progress = ctl.stats.read();
    assert_eq!((progress.items_done, progress.items_total), (39, 40));
    let [problem] = &summary.problems[..] else {
        panic!("{:?}", summary.problems)
    };
    assert_eq!(problem.path, "02.txt");
    assert!(matches!(&problem.why, Why::Failed(e) if is_damaged(e)));
    let out = bench.files("out/logs");
    assert!(out.len() == 39 && !out.contains_key("02.txt"));
    assert_eq!(out["39.txt"].as_deref(), Some(&files[39].1[..]));

    // Cut off: a zip has nothing to go by, a tar gives what is there.
    let cut = &zip[..zip.len() / 2];
    let file = bench.archive("cut.zip", cut);
    let error = bench
        .extract_with(
            &file,
            &Default::default(),
            &Answers::default(),
            &JobCtl::new(),
        )
        .unwrap_err();
    assert!(is_damaged(&error));
    assert_eq!(error.location(), Some(&file));
    assert!(!bench.path("out/cut").to_path_buf().exists());

    let tar = pack(Codec::Gzip, &tar_of(&files));
    let summary = bench.extract(
        &bench.archive("half.tar.gz", &tar[..tar.len() / 2]),
        Layout::Folder,
    );
    assert!((10..30).contains(&summary.files), "{}", summary.files);
    assert!(!summary.problems.is_empty());
    let out = bench.files("out/half");
    assert_eq!(out.len() as u64, summary.files);
    for (name, data) in &out {
        let original = files.iter().find(|(n, _)| n == name).unwrap();
        assert_eq!(data.as_ref(), Some(&original.1));
    }
}

#[test]
fn a_damaged_file_in_a_block() {
    // Stored, so that the damage stays where it is.
    let files: Vec<(String, Vec<u8>)> = (0..5).map(|i| (format!("{i}"), text(500, i))).collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (&**n, &d[..])).collect();
    let mut writer = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    writer.set_content_methods(vec![sevenz_rust2::EncoderMethod::COPY.into()]);
    let entries = files
        .iter()
        .map(|(n, _)| sevenz_rust2::ArchiveEntry::new_file(n))
        .collect();
    let readers = files
        .iter()
        .map(|(_, d)| sevenz_rust2::SourceReader::from(*d))
        .collect();
    writer.push_archive_entries(entries, readers).unwrap();
    let mut bytes = writer.finish().unwrap().into_inner();
    let second = bytes
        .windows(100)
        .position(|w| w == &files[1].1[..100])
        .unwrap();
    bytes[second + 7] ^= 1;
    let bench = Bench::new();
    let summary = bench.extract(&bench.archive("a.7z", &bytes), Layout::Folder);
    assert_eq!(summary.files, 4);
    assert_eq!(summary.problems.len(), 1);
    assert_eq!(summary.problems[0].path, "1");
    let out = bench.files("out/a");
    assert_eq!(out["4"].as_deref(), Some(files[4].1));
}

#[test]
fn bombs() {
    let mut raw = Raw::default().file("good.txt", b"good");
    // Sizes that aren't true.
    for (name, size) in [("small", 100), ("large", 60_000)] {
        raw.add(RawEntry {
            name: name.as_bytes(),
            data: &[0; 50_000],
            size: Some(size),
            ..RawEntry::default()
        });
    }
    // Many entries with the same data.
    let at = raw.add(RawEntry {
        name: b"shared 0",
        data: b"shared",
        ..RawEntry::default()
    });
    for i in 1..20 {
        raw.add(RawEntry {
            name: format!("shared {i}").as_bytes(),
            data: b"shared",
            at: Some(at),
            ..RawEntry::default()
        });
    }
    let bench = Bench::new();
    let summary = bench.extract(&bench.archive("bomb.zip", &raw.finish()), Layout::Folder);
    assert_eq!(bench.files("out/bomb").len(), 1);
    assert_eq!(summary.problems.len(), 22);

    // More than there is room for. Data that doesn't pack, so that the size is one it could have.
    let random = random(1_200_000);
    let mut huge = Raw::default();
    huge.add(RawEntry {
        name: b"huge",
        data: &random,
        size: Some(1_200_000_000),
        ..RawEntry::default()
    });
    let huge = huge.finish();
    let poor = Bench::with_space(1 << 30);
    let ctl = JobCtl::new();
    let file = poor.archive("huge.zip", &huge);
    let yes = Answers {
        large: true,
        ..Answers::default()
    };
    let error = poor
        .extract_with(&file, &Default::default(), &yes, &ctl)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NoSpace);
    assert!(poor.files("out").is_empty());

    // Suspicious: somebody has to say yes.
    let file = bench.archive("huge.zip", &huge);
    let options = ExtractOptions::default();
    let error = bench
        .extract_with(&file, &options, &Answers::default(), &JobCtl::new())
        .unwrap_err();
    assert!(error.is_cancelled());

    // The same for streams, which only show it on the way. A small disk ends them as well.
    let zeros = pack(Codec::Gzip, &vec![0; 100 << 20]);
    let poor = Bench::with_space(80 << 20);
    for (name, bytes) in [
        ("zeros.gz", zeros.clone()),
        (
            "zeros.tar.gz",
            pack(Codec::Gzip, &tar_of(&[("zeros", vec![0; 100 << 20])])),
        ),
    ] {
        let file = poor.archive(name, &bytes);
        let error = poor
            .extract_with(&file, &options, &yes, &JobCtl::new())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NoSpace, "{name}");
        assert!(poor.files("out").is_empty());
    }
}

#[test]
fn a_size_that_cannot_be_true_costs_one_file() {
    let mut raw = Raw::default().file("good.txt", b"good");
    raw.add(RawEntry {
        name: b"liar",
        data: b"x",
        size: Some(4_000_000_000),
        ..RawEntry::default()
    });
    // Not enough for the liar, and nothing to ask about.
    let bench = Bench::with_space(1 << 30);
    let file = bench.archive("a.zip", &raw.file("also good.txt", b"good").finish());
    let summary = bench.extract(&file, Layout::Here);
    assert_eq!((summary.files, summary.wanted), (2, 3));
    assert_eq!(summary.problems.len(), 1);
    assert_eq!(summary.problems[0].path, "liar");
    assert_eq!(bench.files("out").len(), 2);
    let error = bench.read(&inside(&file, "liar"), None).unwrap_err();
    assert!(is_damaged(&error));
}

/// A file that is one hole: nothing of it is in the archive.
fn hole(tar: &mut ::tar::Builder<Vec<u8>>, name: &str, size: u64) {
    let mut header = ::tar::Header::new_gnu();
    header.set_entry_type(::tar::EntryType::GNUSparse);
    header.set_size(0);
    let mut number = [0; 12];
    number[0] = 0x80; // not in octal
    number[4..].copy_from_slice(&size.to_be_bytes());
    let gnu = header.as_gnu_mut().unwrap();
    gnu.name[..name.len()].copy_from_slice(name.as_bytes());
    gnu.realsize = number;
    gnu.sparse[0].offset = number;
    gnu.sparse[0].numbytes = *b"00000000000\0";
    header.set_cksum();
    tar.append(&header, &b""[..]).unwrap();
}

fn add(tar: &mut ::tar::Builder<Vec<u8>>, name: &str, data: &[u8]) {
    let mut header = ::tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
    header.set_cksum();
    tar.append(&header, data).unwrap();
}

#[test]
fn holes_cost_nothing_to_look_at() {
    let mut tar = ::tar::Builder::new(Vec::new());
    add(&mut tar, "before", b"1");
    hole(&mut tar, "hole", 1 << 62);
    hole(&mut tar, "small hole", 100_000);
    add(&mut tar, "after", b"2");
    let tar = tar.into_inner().unwrap();
    for (name, bytes) in [
        ("a.tar", tar.clone()),
        ("b.tar.gz", pack(Codec::Gzip, &tar)),
    ] {
        let bench = Bench::new();
        let file = bench.archive(name, &bytes);
        let started = Instant::now();
        let sizes = bench.list(&inside(&file, "")).unwrap();
        let sizes: Vec<_> = sizes.iter().map(|entry| entry.size).collect();
        assert_eq!(sizes, [1, 1, 1 << 62, 100_000], "{name}");
        // Read as far as somebody wants to, and no further.
        let start = bench.read(&inside(&file, "hole"), Some(0..10)).unwrap();
        assert_eq!(start, [0; 10], "{name}");
        assert_eq!(bench.read(&inside(&file, "after"), None).unwrap(), b"2");
        let small = bench.read(&inside(&file, "small hole"), None).unwrap();
        assert_eq!(small, vec![0; 100_000]);
        assert!(started.elapsed() < Duration::from_secs(5), "{name}");
        // The disk is too small for it, whatever somebody says.
        let yes = Answers {
            large: true,
            ..Answers::default()
        };
        let error = bench
            .extract_with(&file, &ExtractOptions::default(), &yes, &JobCtl::new())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NoSpace, "{name}");
        assert!(bench.files("out").is_empty());
    }
}

#[test]
fn a_large_file_in_a_packed_tar_is_asked_about_before_it_is_written() {
    let mut tar = ::tar::Builder::new(Vec::new());
    add(&mut tar, "before", b"1");
    hole(&mut tar, "large", 3 << 30);
    let bench = Bench::new();
    let file = bench.archive("a.tgz", &pack(Codec::Gzip, &tar.into_inner().unwrap()));
    let started = Instant::now();
    let error = bench
        .extract_with(
            &file,
            &ExtractOptions::default(),
            &Answers::default(),
            &JobCtl::new(),
        )
        .unwrap_err();
    assert!(error.is_cancelled());
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(bench.files("out").is_empty());
}

#[test]
fn a_refused_file_does_not_hide_the_ones_after_it() {
    let mut tar = ::tar::Builder::new(Vec::new());
    add(&mut tar, "before", b"1");
    add(&mut tar, "../large", &random(20 << 20));
    add(&mut tar, "after", b"2");
    let bench = Bench::new();
    let file = bench.archive("a.tgz", &pack(Codec::Gzip, &tar.into_inner().unwrap()));
    let summary = bench.extract(&file, Layout::Here);
    assert_eq!((summary.files, summary.problems.len()), (2, 1));
    assert!(
        !bench
            .archives
            .info(&file)
            .is_some_and(|info| info.incomplete)
    );
}

#[test]
fn paths_without_an_end() {
    let deep = "a/".repeat(32_000) + "b";
    let deeper = "a/".repeat(500_000) + "b";
    let mut raw = Raw::default().file("good", b"good");
    for i in 0..50 {
        let name = format!("{i}/{deep}");
        raw = raw.file(&name, b"x");
    }
    let mut tar = ::tar::Builder::new(Vec::new());
    add(&mut tar, "good", b"good");
    for i in 0..5 {
        let mut header = ::tar::Header::new_gnu();
        header.set_size(1);
        let name = format!("{i}/{deeper}");
        tar.append_data(&mut header, name, &b"x"[..]).unwrap();
    }
    for (name, bytes, refused) in [
        ("a.zip", raw.finish(), 50),
        ("b.tgz", pack(Codec::Gzip, &tar.into_inner().unwrap()), 5),
    ] {
        let bench = Bench::new();
        let file = bench.archive(name, &bytes);
        let summary = bench.extract(&file, Layout::Here);
        assert_eq!(summary.problems.len(), refused, "{name}");
        assert_eq!((summary.files, summary.wanted), (1, 1 + refused as u64));
        assert!(summary.problems.iter().all(|p| p.path.len() < 1000));
        assert_eq!(bench.files("out").len(), 1, "{name}");
        assert_eq!(bench.list(&inside(&file, "")).unwrap().len(), 1, "{name}");
        assert_eq!(bench.archives.info(&file).unwrap().folders, 0, "{name}");
    }
}

#[test]
fn a_single_file_asks_before_it_is_unpacked() {
    let bench = Bench::new();
    fs::write(bench.temp.path().join("out/data.txt"), "mine").unwrap();
    let file = bench.archive("data.txt.gz", &pack(Codec::Gzip, &text(5_000_000, 1)));
    let options = ExtractOptions {
        layout: Layout::Here,
        ..ExtractOptions::default()
    };
    let ctl = JobCtl::new();
    let error = bench
        .extract_with(&file, &options, &Answers::default(), &ctl)
        .unwrap_err();
    assert!(error.is_cancelled());
    assert_eq!(ctl.stats.read().bytes_done, 0);
    assert_eq!(bench.files("out")["data.txt"], Some(b"mine".to_vec()));
}

#[test]
fn what_nobody_looks_at_is_put_away() {
    let bench = Bench::new();
    let tar = tar_of(&[
        ("inner.zip", zip_of(&[("x", b"in".to_vec())])),
        ("y", vec![1]),
    ]);
    let file = bench.archive("a.tgz", &pack(Codec::Gzip, &tar));
    let inner = inside(&file, "inner.zip");
    let known = &bench.archives.known;
    assert_eq!(known.rest(Instant::now()), None);
    assert_eq!(bench.list(&inside(&inner, "")).unwrap().len(), 1);
    let copies = || {
        let copied = |file| known.find(file).map(|archive| archive.copied());
        (copied(&file), copied(&inner))
    };
    assert!(copies().0.unwrap() > 0 && copies().1.unwrap() > 0);
    let wait = known.rest(Instant::now()).unwrap();
    assert!(wait > Duration::from_secs(200) && wait <= Duration::from_secs(300));
    assert!(copies().0.unwrap() > 0);

    assert_eq!(known.rest(Instant::now() + Duration::from_secs(400)), None);
    assert_eq!(copies(), (Some(0), Some(0)));
    // What a menu shows stays, and everything can still be read.
    assert_eq!(bench.archives.info(&file).unwrap().files, 2);
    assert_eq!(bench.read(&inside(&inner, "x"), None).unwrap(), b"in");
    assert!(known.rest(Instant::now()).is_some());

    // Only the last few archives stay, but none without the one it is inside of.
    let others: Vec<_> = (0..3)
        .map(|i| bench.archive(&format!("{i}.zip"), &zip_of(&[("z", vec![1])])))
        .collect();
    for other in &others {
        bench.list(&inside(other, "")).unwrap();
        bench.read(&inside(&inner, "x"), None).unwrap();
        assert!(copies().0.is_some() && copies().1.is_some());
    }
    let other = &others[2];

    // Somebody closes the outer one: the inner one goes with it.
    bench.archives.forget(&file);
    assert_eq!(copies(), (None, None));
    assert!(bench.archives.info(&file).is_none());
    assert!(bench.archives.info(other).is_some());
}

#[test]
fn copies_leave_room_on_the_disk() {
    let bench = Bench::with_space(1000);
    let tar = tar_of(&[
        ("inner.zip", zip_of(&[("x", random(2000))])),
        ("y", vec![1]),
    ]);
    let file = bench.archive("a.tgz", &pack(Codec::Gzip, &tar));
    // Without a copy files are read from the start of the archive.
    assert_eq!(bench.list(&inside(&file, "")).unwrap().len(), 2);
    assert_eq!(bench.read(&inside(&file, "y"), None).unwrap(), [1]);
    // An archive in it has to be taken out to be read at all.
    let error = bench.list(&inside(&file, "inner.zip")).err();
    assert!(error.is_some());
    let inner = inside(&inside(&file, "inner.zip"), "");
    let error = bench.list(&inner).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NoSpace);
}

/// Answers and remembers what was asked.
#[derive(Default)]
struct Person {
    passwords: Mutex<Vec<&'static str>>,
    resolution: Option<Resolution>,
    asked: Mutex<Vec<String>>,
}

impl Ask for Person {
    fn password(&self, archive: &str, wrong: bool) -> Option<Secret> {
        self.asked
            .lock()
            .unwrap()
            .push(format!("{archive} {wrong}"));
        self.passwords.lock().unwrap().pop().map(Secret::new)
    }
    fn conflicts(&self, conflicts: &[Conflict]) -> Option<Vec<Resolution>> {
        let mut asked = self.asked.lock().unwrap();
        for conflict in conflicts {
            let name = conflict.path.file_name().unwrap().display().into_owned();
            asked.push(format!(
                "{name} {}->{}",
                conflict.existing.size, conflict.new.size
            ));
        }
        asked.sort();
        Some(vec![self.resolution?; conflicts.len()])
    }
    fn large(&self, _: u64, _: u64) -> bool {
        true
    }
}

#[test]
fn passwords() {
    let mut writer = ::zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = ::zip::write::SimpleFileOptions::default()
        .with_aes_encryption(::zip::AesMode::Aes256, "bex");
    for (name, data) in sample() {
        if name.ends_with('/') {
            writer.add_directory(name, options).unwrap();
        } else {
            writer.start_file(name, options).unwrap();
            writer.write_all(&data).unwrap();
        }
    }
    let zip = writer.finish().unwrap().into_inner();
    for (name, bytes) in [
        ("p.zip", zip),
        ("p.7z", sample_7z(true, Some("bex"))),
        ("q.7z", sample_7z(false, Some("bex"))),
    ] {
        let bench = Bench::new();
        let file = bench.archive(name, &bytes);
        let options = ExtractOptions {
            layout: Layout::Here,
            ..Default::default()
        };
        let person = Person {
            passwords: Mutex::new(vec!["bex", "wrong"]), // the last one first
            ..Person::default()
        };
        let summary = bench
            .extract_with(&file, &options, &person, &JobCtl::new())
            .unwrap();
        assert_eq!(summary.problems, [], "{name}");
        assert!(bench.files("out") == expected(&sample()), "{name}");
        assert_eq!(
            *person.asked.lock().unwrap(),
            [format!("{name} false"), format!("{name} true")]
        );

        let bench = Bench::new();
        let file = bench.archive(name, &bytes);
        let nobody = Answers::default();
        let error = bench
            .extract_with(&file, &options, &nobody, &JobCtl::new())
            .unwrap_err();
        assert!(error.is_cancelled());
        assert!(bench.files("out").is_empty());

        // Browsing: the list can be read, the files can't.
        let readme = inside(&file, "project/readme.md");
        assert_eq!(bench.list(&inside(&file, "")).unwrap().len(), 2);
        assert!(bench.archives.info(&file).unwrap().encrypted);
        for wrong in [None, Some("nope")] {
            let wrong = wrong.map(Secret::new);
            bench
                .archives
                .set_password(&bench.backends, &file, wrong)
                .unwrap();
            let error = bench.read(&readme, None).unwrap_err();
            assert!(
                error.kind() == ErrorKind::Auth || is_damaged(&error),
                "{name} {error:?}"
            );
        }
        let archives = &bench.archives;
        archives.set_password(&bench.backends, &file, None).unwrap();
        assert!(archives.is_locked(&file), "{name}");
        let unlock = |password: &str| {
            archives.unlock(
                &bench.backends,
                &file,
                Secret::new(password),
                &Cancel::new(),
            )
        };
        assert_eq!(
            unlock("nope").unwrap_err().kind(),
            ErrorKind::Auth,
            "{name}"
        );
        assert!(archives.is_locked(&file), "a wrong one is not kept");
        unlock("bex").unwrap();
        assert!(!archives.is_locked(&file));
        assert_eq!(
            unlock("nope").unwrap_err().kind(),
            ErrorKind::Auth,
            "{name}"
        );
        assert_eq!(bench.read(&readme, None).unwrap(), text(900, 1));
        // And it is tried when extracting.
        let summary = bench
            .extract_with(&file, &options, &nobody, &JobCtl::new())
            .unwrap();
        assert_eq!(summary.files, 7);
    }
}

/// Then not even the list can be read without the password.
#[test]
fn an_archive_with_hidden_names_opens_with_its_password() {
    let files: [(&str, &[u8]); 2] = [("pay/may.txt", b"may"), ("pay/june.txt", b"june")];
    let bench = Bench::new();
    let bytes = pack_7z_with(&files, true, Some("bex"), true);
    let file = bench.archive("pay.7z", &bytes);
    let error = bench.list(&inside(&file, "")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Auth);
    let unlock = |password: &str| {
        bench.archives.unlock(
            &bench.backends,
            &file,
            Secret::new(password),
            &Cancel::new(),
        )
    };
    assert_eq!(unlock("nope").unwrap_err().kind(), ErrorKind::Auth);
    unlock("bex").unwrap();
    assert_eq!(bench.list(&inside(&file, "pay")).unwrap().len(), 2);
    let may = inside(&file, "pay/may.txt");
    assert_eq!(bench.read(&may, None).unwrap(), b"may");
}

#[test]
fn conflicts() {
    let files = [
        ("a.txt", vec![1; 5]),
        ("sub/b.txt", vec![2; 6]),
        ("sub/new.txt", vec![3]),
    ];
    let zip = zip_of(&files);
    let tar = pack(Codec::Gzip, &tar_of(&files));
    for (name, bytes) in [("x.zip", &zip), ("x.tar.gz", &tar)] {
        for resolution in [
            None,
            Some(Resolution::Replace),
            Some(Resolution::Skip),
            Some(Resolution::KeepBoth),
        ] {
            let bench = Bench::new();
            let out = bench.temp.path().join("out/x");
            fs::create_dir_all(out.join("sub")).unwrap();
            fs::write(out.join("a.txt"), "old").unwrap();
            fs::write(out.join("sub/b.txt"), "old!").unwrap();
            fs::write(out.join("sub/other.txt"), "other").unwrap();
            let before = bench.files("out");
            let person = Person {
                resolution,
                ..Person::default()
            };
            let file = bench.archive(name, bytes);
            let done = bench.extract_with(&file, &Default::default(), &person, &JobCtl::new());
            assert_eq!(*person.asked.lock().unwrap(), ["a.txt 3->5", "b.txt 4->6"]);
            let after = bench.files("out");
            let Some(resolution) = resolution else {
                assert!(done.unwrap_err().is_cancelled());
                assert_eq!(after, before);
                continue;
            };
            let summary = done.unwrap();
            assert_eq!(summary.problems, []);
            let mut expected = before.clone();
            expected.insert("x/sub/new.txt".into(), Some(vec![3]));
            let (created, replaced) = match resolution {
                Resolution::Replace => {
                    expected.insert("x/a.txt".into(), Some(vec![1; 5]));
                    expected.insert("x/sub/b.txt".into(), Some(vec![2; 6]));
                    (vec!["new.txt"], vec!["a.txt", "b.txt"])
                }
                Resolution::Skip => (vec!["new.txt"], vec![]),
                Resolution::KeepBoth => {
                    expected.insert("x/a (2).txt".into(), Some(vec![1; 5]));
                    expected.insert("x/sub/b (2).txt".into(), Some(vec![2; 6]));
                    (vec!["a (2).txt", "b (2).txt", "new.txt"], vec![])
                }
            };
            assert_eq!(after, expected, "{name} {resolution:?}");
            assert_eq!(names(&summary.created), created);
            assert_eq!(names(&summary.replaced), replaced);
        }
    }
}

#[test]
fn folders_and_files_in_each_others_way() {
    let zip = zip_of(&[("one/x", vec![1]), ("two", vec![2])]);
    let bench = Bench::new();
    fs::write(bench.temp.path().join("out/one"), "a file").unwrap();
    fs::create_dir(bench.temp.path().join("out/two")).unwrap();
    let person = Person {
        resolution: Some(Resolution::Replace), // which would delete a folder
        ..Person::default()
    };
    let options = ExtractOptions {
        layout: Layout::Here,
        ..Default::default()
    };
    let file = bench.archive("a.zip", &zip);
    bench
        .extract_with(&file, &options, &person, &JobCtl::new())
        .unwrap();
    let files = bench.files("out");
    let found: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(found, ["one", "one (2)", "one (2)/x", "two", "two (2)"]);
}

#[test]
fn a_part_of_an_archive() {
    for (name, bytes) in all_formats() {
        let bench = Bench::new();
        let file = bench.archive(&name, &bytes);
        let options = ExtractOptions {
            layout: Layout::Here,
            only: [
                "project/src",
                "project/readme.md",
                "notes.txt",
                "project/src/main.rs",
                "nope",
            ]
            .map(Arc::from)
            .to_vec(),
            ..Default::default()
        };
        let summary = bench
            .extract_with(&file, &options, &Answers::default(), &JobCtl::new())
            .unwrap();
        let files = bench.files("out");
        let found: Vec<&str> = files.keys().map(String::as_str).collect();
        assert_eq!(
            found,
            [
                "notes.txt",
                "readme.md",
                "src",
                "src/empty.rs",
                "src/main.rs"
            ],
            "{name}"
        );
        assert_eq!(files["src/main.rs"], Some(text(70_000, 2)));
        assert_eq!((summary.files, summary.wanted), (4, 4));
        assert_eq!(
            summary.problems.len(),
            1,
            "{name}: only the one that isn't there"
        );
    }
}

#[test]
fn cancelling_leaves_nothing() {
    for (name, bytes) in all_formats() {
        for round in 0..12 {
            let bench = Bench::new();
            let out = bench.temp.path().join("out");
            fs::write(out.join("mine.txt"), "mine").unwrap();
            let file = bench.archive(&name, &bytes);
            // A destination that has to be made goes again.
            let dest = bench.path("out/new/folder");
            let ctl = Arc::new(JobCtl::new());
            let canceller = {
                let ctl = ctl.clone();
                let start = Instant::now();
                // After a time, or after a number of bytes.
                thread::spawn(move || {
                    while start.elapsed() < Duration::from_micros(round * 900)
                        && ctl.stats.read().bytes_done < round << 19
                    {
                        thread::yield_now();
                    }
                    ctl.cancel();
                })
            };
            let options = ExtractOptions::default();
            let ask = Answers::default();
            let done = bench
                .archives
                .extract(&bench.backends, &file, &dest, &options, &ask, &ctl);
            canceller.join().unwrap();
            match done {
                Err(e) => {
                    assert!(e.is_cancelled(), "{name} {round} {e:?}");
                    assert_eq!(bench.files("out").len(), 1, "{name} {round}");
                }
                // It was faster.
                Ok(summary) => assert_eq!(summary.files, 7),
            }
        }
    }
}

#[test]
fn pausing_holds_an_extraction() {
    let bench = Bench::new();
    let file = bench.archive("a.zip", &zip_of(&sample()));
    let ctl = Arc::new(JobCtl::new());
    ctl.set_paused(true);
    thread::scope(|scope| {
        let extraction = scope
            .spawn(|| bench.extract_with(&file, &Default::default(), &Answers::default(), &ctl));
        thread::sleep(Duration::from_millis(100));
        assert!(!extraction.is_finished());
        ctl.set_paused(false);
        assert_eq!(extraction.join().unwrap().unwrap().files, 7);
    });
}

/// Who left them, and whether somebody has worked in them since, their name doesn't tell. The next start of Bex removes
/// its own.
#[test]
fn an_older_folder_of_an_extraction_stays() {
    for locked in [false, true] {
        let bench = Bench::new();
        let file = bench.archive("a.zip", &zip_of(&[("x", vec![1])]));
        let left = bench.temp.path().join("out/.a.bex-partial");
        fs::create_dir_all(left.join("files")).unwrap();
        fs::write(left.join("files/mine.doc"), "my work").unwrap();
        let lock = fs::File::create(left.join("in use")).unwrap();
        if locked {
            lock.lock().unwrap();
        }
        bench.extract(&file, Layout::Here);
        bench.extract(&file, Layout::Folder);
        assert_eq!(
            fs::read(left.join("files/mine.doc")).unwrap(),
            b"my work",
            "{locked}"
        );
        drop(lock);
        let files = bench.files("out");
        assert_eq!(files.len(), 7, "{files:?}");
    }
}

/// Only Windows keeps marks. Which archives have one and which files get it is tested in `zone.rs`, everywhere.
#[cfg(windows)]
#[test]
fn the_mark_of_the_web() {
    use bex_platform::ZoneMark;

    let bench = Bench::new();
    let file = bench.archive(
        "a.zip",
        &zip_of(&[("setup.exe", vec![1]), ("photo.jpg", vec![2])]),
    );
    let mark = ZoneMark::internet();
    let path = |name: &str| LocalPath::from_path(&bench.temp.path().join(name)).unwrap();
    mark.write(&path("a.zip")).unwrap();
    for (zone, marked) in [
        (ZonePolicy::None, &[][..]),
        (ZonePolicy::Risky, &["setup.exe"]),
        (ZonePolicy::All, &["setup.exe", "photo.jpg"]),
    ] {
        let options = ExtractOptions {
            zone,
            ..ExtractOptions::default()
        };
        let summary = bench
            .extract_with(&file, &options, &Answers::default(), &JobCtl::new())
            .unwrap();
        assert_eq!(summary.problems, []);
        for name in ["setup.exe", "photo.jpg"] {
            let expected = marked.contains(&name).then_some(&mark);
            let found = ZoneMark::read(&path(&format!("out/a/{name}"))).unwrap();
            assert_eq!(found.as_ref(), expected, "{zone:?} {name}");
        }
        fs::remove_dir_all(bench.temp.path().join("out/a")).unwrap();
    }
}

#[test]
fn archives_are_folders() {
    for (name, bytes) in all_formats() {
        let bench = Bench::new();
        let file = bench.archive(&name, &bytes);
        let names = |inner: &str| -> Vec<String> {
            let entries = bench.list(&inside(&file, inner)).unwrap();
            entries
                .iter()
                .map(|e| e.name.display().into_owned())
                .collect()
        };
        assert_eq!(names(""), ["notes.txt", "project"], "{name}");
        assert_eq!(
            names("project"),
            ["assets", "nothing here", "readme.md", "src"]
        );
        assert_eq!(names("PROJECT/src"), ["empty.rs", "main.rs"]);
        assert!(names("project/nothing here").is_empty());
        let info = bench.archives.info(&file).unwrap();
        assert_eq!((info.files, info.folders), (7, 4), "{name}");
        assert!(!info.encrypted && !info.incomplete);

        let at = |inner: &str| inside(&file, inner);
        let backend = bench.backends.for_location(&at("")).unwrap();
        let video = backend.stat(&at("project/assets/video.bin")).unwrap();
        assert_eq!((video.kind, video.size), (Kind::File, 9_500_000));
        assert_eq!(backend.stat(&at("project/src")).unwrap().kind, Kind::Folder);
        assert_eq!(backend.stat(&at("")).unwrap().kind, Kind::Folder);
        for (error, kind) in [
            (backend.stat(&at("nope")).err(), ErrorKind::NotFound),
            (bench.list(&at("nope")).err(), ErrorKind::NotFound),
            (bench.list(&at("notes.txt")).err(), ErrorKind::Unsupported),
            (
                bench.read(&at("project"), None).err(),
                ErrorKind::AccessDenied,
            ),
            (backend.create_dir(&at("new")).err(), ErrorKind::Unsupported),
            (
                backend.delete(&at("notes.txt")).err(),
                ErrorKind::Unsupported,
            ),
        ] {
            assert_eq!(error.unwrap().kind(), kind, "{name}");
        }
        assert!(!backend.caps().write);

        let whole = text(9_500_000, 3);
        let video = at("project/assets/video.bin");
        assert!(bench.read(&video, None).unwrap() == whole, "{name}");
        for range in [
            0..10,
            5_000_000..5_000_100,
            9_499_990..20_000_000,
            20_000_000..20_000_010,
            7..7,
        ] {
            let end = range.end.min(9_500_000) as usize;
            let part = &whole[(range.start as usize).min(end)..end];
            assert_eq!(
                bench.read(&video, Some(range.clone())).unwrap(),
                part,
                "{name} {range:?}"
            );
        }
        assert_eq!(bench.read(&at("project/src/empty.rs"), None).unwrap(), b"");
    }
}

#[test]
fn a_single_packed_file_is_a_folder_too() {
    let bench = Bench::new();
    let file = bench.archive("data.json.gz", &pack(Codec::Gzip, b"{\"a\": 1}"));
    let entries = bench.list(&inside(&file, "")).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (&*entries[0].name.display(), entries[0].size),
        ("data.json", 8)
    );
    assert_eq!(
        bench.read(&inside(&file, "data.json"), Some(1..4)).unwrap(),
        b"\"a\""
    );
}

#[test]
fn an_archive_in_an_archive() {
    let inner = zip_of(&[("deep/file.txt", b"deep".to_vec())]);
    let outer = tar_of(&[("dir/inner.zip", inner)]);
    let bench = Bench::new();
    let file = bench.archive("outer.tar.gz", &pack(Codec::Gzip, &outer));
    let inner = inside(&file, "dir/inner.zip");
    assert_eq!(bench.list(&inside(&inner, "deep")).unwrap().len(), 1);
    assert_eq!(
        bench.read(&inside(&inner, "deep/file.txt"), None).unwrap(),
        b"deep"
    );
    bench.extract(&inner, Layout::Folder);
    assert_eq!(
        bench.files("out")["inner/deep/file.txt"],
        Some(b"deep".to_vec())
    );
}

#[test]
fn an_archive_in_the_cloud() {
    let bench = Bench::new();
    let cloud = MemBackend::new();
    let at = bex_core::testing::at("s3://bucket/a.zip");
    cloud.add_file(&at, zip_of(&sample()));
    let backend = cloud.clone();
    bench
        .backends
        .register(Scheme::S3, move |_, _| Ok(Arc::new(backend.clone())));
    let readme = inside(&at, "project/readme.md");
    assert_eq!(bench.read(&readme, None).unwrap(), text(900, 1));
    let requests = cloud.calls(Op::OpenRead);
    assert!(requests <= 3, "{requests} requests for a small file");
    assert_eq!(bench.extract(&at, Layout::Here).files, 7);
}

#[test]
fn a_changed_archive_is_read_again() {
    let bench = Bench::new();
    let file = bench.archive("a.zip", &zip_of(&[("old", vec![1])]));
    assert_eq!(
        bench.list(&inside(&file, "")).unwrap()[0].name.display(),
        "old"
    );
    bench.archive("a.zip", &zip_of(&[("newer", vec![2, 3]), ("x", vec![])]));
    assert_eq!(bench.list(&inside(&file, "")).unwrap().len(), 2);
    assert_eq!(bench.read(&inside(&file, "newer"), None).unwrap(), [2, 3]);
    // Nothing keeps the file open.
    fs::remove_file(bench.temp.path().join("a.zip")).unwrap();
    assert_eq!(
        bench.list(&inside(&file, "")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn another_encoding() {
    let mut raw = Raw::default();
    raw.add(RawEntry {
        name: b"\x99\x8C\x85\x8D.txt", // "שלום" in DOS
        data: b"1",
        ..RawEntry::default()
    });
    let bench = Bench::new();
    let file = bench.archive("a.zip", &raw.finish());
    let name = || {
        bench.list(&inside(&file, "")).unwrap()[0]
            .name
            .display()
            .into_owned()
    };
    assert_eq!(name(), "שלום.txt");
    assert_eq!(
        bench.archives.info(&file).unwrap().encoding,
        Some(Encoding::HEBREW_DOS)
    );
    let western = Some(Encoding::WESTERN_DOS);
    bench
        .archives
        .set_encoding(&bench.backends, &file, western)
        .unwrap();
    assert_eq!(name(), "Öîàì.txt");
    // Extracting gives what is on the screen.
    let summary = bench.extract(&file, Layout::Here);
    assert_eq!(names(&summary.created), ["Öîàì.txt"]);
    assert_eq!(summary.encoding, western);
    let hebrew = ExtractOptions {
        layout: Layout::Here,
        encoding: Some(Encoding::HEBREW_DOS),
        ..Default::default()
    };
    let summary = bench
        .extract_with(&file, &hebrew, &Answers::default(), &JobCtl::new())
        .unwrap();
    assert_eq!(names(&summary.created), ["שלום.txt"]);
}

#[test]
fn zips_made_here() {
    let bench = Bench::new();
    let folder = bench.temp.path().join("in");
    for (name, data) in sample() {
        let path = folder.join(name);
        if name.ends_with('/') {
            fs::create_dir_all(path).unwrap();
        } else {
            fs::write(&path, data).unwrap();
        }
    }
    let photo: Vec<u8> = text(3_000_000, 9)
        .iter()
        .map(|b| b.wrapping_mul(167))
        .collect();
    fs::write(folder.join("photo.JPG"), &photo).unwrap();
    let items = ["project", "notes.txt", "photo.JPG"]
        .map(|name| Location::Local(bench.path(&format!("in/{name}"))));
    for threads in [1, 7] {
        let options = CreateOptions {
            threads: Some(threads),
            ..CreateOptions::default()
        };
        let ctl = JobCtl::new();
        let target = bench.path(&format!("made {threads}.zip"));
        let created = bench
            .archives
            .create_zip(&bench.backends, &items, &target, &options, &ctl)
            .unwrap();
        assert_eq!(created.file, target);
        assert_eq!((created.files, created.folders), (8, 4));
        assert_eq!(created.problems, []);
        assert_eq!(ctl.stats.read().fraction(), Some(1.0));
        assert_eq!(
            fs::metadata(target.to_path_buf()).unwrap().len(),
            created.packed
        );
        assert!(created.packed < created.bytes / 2);

        // Somebody else can read it.
        let mut archive =
            ::zip::ZipArchive::new(fs::File::open(target.to_path_buf()).unwrap()).unwrap();
        assert_eq!(archive.len(), 12);
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            let name = entry.name().unwrap().into_owned();
            let original = folder.join(&name);
            if entry.is_dir() {
                assert!(original.is_dir());
            } else {
                assert!(fs::read(original).unwrap() == data, "{name}");
            }
            let stored = entry.compressed_size() >= entry.size();
            assert_eq!(stored, name == "photo.JPG" || entry.size() < 30, "{name}");
        }
        // And so can we, with the times.
        let summary = bench.extract(&target.into(), Layout::Folder);
        assert_eq!(summary.problems, []);
        assert!(bench.files(&format!("out/made {threads}")) == bench.files("in"));
        let time = |path: &str| {
            let metadata = fs::metadata(bench.temp.path().join(path)).unwrap();
            Time::from(metadata.modified().unwrap()).unix_seconds()
        };
        assert_eq!(
            time("in/notes.txt"),
            time(&format!("out/made {threads}/notes.txt"))
        );
    }
    // A name that is taken.
    let created = bench
        .archives
        .create_zip(
            &bench.backends,
            &items[1..2],
            &bench.path("made 1.zip"),
            &Default::default(),
            &JobCtl::new(),
        )
        .unwrap();
    assert_eq!(names(&[created.file]), ["made 1 (2).zip"]);
}

#[test]
fn a_zip_without_the_files_that_cannot_be_read() {
    let bench = Bench::new();
    let cloud = MemBackend::new();
    let at = |name: &str| bex_core::testing::at(&format!("s3://bucket/{name}"));
    let large = text(5_000_000, 1);
    cloud.add_file(&at("dir/a"), text(100, 2));
    cloud.add_file(&at("dir/b broken"), large.clone());
    cloud.add_file(&at("dir/c locked"), vec![1]);
    cloud.add_file(&at("dir/d"), large.clone());
    cloud.refuse(&at("dir/c locked"), Some(ErrorKind::AccessDenied));
    // Somewhere in the middle of the first large file.
    cloud.fail(Op::Read, 40, ErrorKind::Offline);
    let backend = cloud.clone();
    bench
        .backends
        .register(Scheme::S3, move |_, _| Ok(Arc::new(backend.clone())));
    let target = bench.path("a.zip");
    let options = CreateOptions {
        threads: Some(1),
        ..Default::default()
    };
    let make = |items: &[Location]| {
        bench
            .archives
            .create_zip(&bench.backends, items, &target, &options, &JobCtl::new())
    };
    let created = make(&[at("dir/")]).unwrap();
    let problems: Vec<&str> = created.problems.iter().map(|p| &p.path[..]).collect();
    assert_eq!(problems.len(), 2, "{problems:?}");
    let summary = bench.extract(&target.clone().into(), Layout::Here);
    assert_eq!(summary.problems, []);
    let files = bench.files("out");
    assert_eq!(files.len() as u64, created.files + 1);
    assert!(files.values().flatten().any(|data| *data == large));
    // Nothing at all: no archive.
    fs::remove_file(bench.temp.path().join("a.zip")).unwrap();
    let error = make(&[at("dir/c locked")]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AccessDenied);
    let left: Vec<String> = bench
        .files(".")
        .into_keys()
        .filter(|n| !n.starts_with("out"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn cancelling_a_new_zip_leaves_nothing() {
    let bench = Bench::new();
    let folder = bench.temp.path().join("in");
    fs::create_dir(&folder).unwrap();
    for i in 0..30 {
        fs::write(folder.join(format!("{i}")), text(i * 100_000, i as u64)).unwrap();
    }
    for round in 0..10u64 {
        let ctl = Arc::new(JobCtl::new());
        let canceller = {
            let ctl = ctl.clone();
            thread::spawn(move || {
                let start = Instant::now();
                while ctl.stats.read().bytes_done < round * 4_000_000
                    && start.elapsed() < Duration::from_secs(5)
                {
                    thread::yield_now();
                }
                ctl.cancel();
            })
        };
        let items = [Location::Local(bench.path("in"))];
        let target = bench.path("a.zip");
        let done =
            bench
                .archives
                .create_zip(&bench.backends, &items, &target, &Default::default(), &ctl);
        canceller.join().unwrap();
        match done {
            Err(e) => assert!(e.is_cancelled()),
            Ok(created) => fs::remove_file(created.file.to_path_buf()).unwrap(),
        }
        let left = fs::read_dir(bench.temp.path()).unwrap().count();
        assert_eq!(left, 2, "round {round}");
    }
}

#[test]
fn names_for_new_zips() {
    let bench = Bench::new();
    fs::create_dir(bench.temp.path().join("v1.2")).unwrap();
    let at = |name: &str| Location::Local(bench.path(name));
    assert_eq!(zip_name(&[at("report.final.pdf")]), "report.final.zip");
    assert_eq!(zip_name(&[at("v1.2")]), "v1.2.zip");
    assert_eq!(zip_name(&[at("v1.2/a"), at("v1.2/b")]), "v1.2.zip");
    assert_eq!(zip_name(&[]), "Archive.zip");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Whatever is changed in an archive: no panic, nothing outside, and no file with wrong contents where there is a
    /// checksum.
    #[test]
    fn changed_archives(which in 0..8usize, changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6)) {
        let files = [("a/one.txt", text(700, 1)), ("a/two.txt", text(5, 2)), ("three", text(3000, 3))];
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, &d[..])).collect();
        let tar = tar_of(&files);
        let (name, mut bytes) = match which {
            0 => ("a.zip", zip_of(&files)),
            1 => ("a.tar", tar),
            2 => ("a.7z", pack_7z(&refs, true, None)),
            3 => ("a.7z", pack_7z(&refs, false, None)),
            i => ("a.tar.x", pack(CODECS[i - 4], &tar)),
        };
        for (at, value) in changes {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        let bench = Bench::new();
        let file = bench.archive(name, &bytes);
        let answers = Answers { password: Some(Secret::new("x")), conflicts: Some(Resolution::Skip), large: false };
        let options = ExtractOptions { layout: Layout::Here, threads: Some(2), ..Default::default() };
        let _ = bench.extract_with(&file, &options, &answers, &JobCtl::new());
        let top = fs::read_dir(bench.temp.path()).unwrap().count();
        prop_assert_eq!(top, 2);
        if name == "a.zip" {
            for (path, data) in bench.files("out") {
                let Some(data) = data else { continue };
                prop_assert!(data.is_empty() || files.iter().any(|(_, d)| *d == data), "{}", path);
            }
        }
        let _ = bench.list(&inside(&file, ""));
    }
}
