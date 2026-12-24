//! Everything against a real S3 server: versitygw, which keeps its objects in a folder.
//!
//! Runs when `BEX_TEST_VERSITYGW` is the path of its program, and does nothing otherwise. `BEX_TEST_TLS` is a folder with
//! `ca.pem`, `srv.pem` and `srv.key`, for a certificate for `localhost` and `127.0.0.1`.
#![allow(clippy::unwrap_used)] // clippy only lets functions marked as tests do it

use std::{
    collections::BTreeSet,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    ops::ControlFlow,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, Backends, WriteOpts},
    entry::{Entry, Kind},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::{ConnId, Location},
};
use bex_platform::{MemorySecrets, Secret};
use bex_s3::{Details, Place, Problem, S3};
use bex_settings::{Addressing, Connection, DataFolder, SignIn, Trust};

struct Server {
    process: Child,
    port: u16,
    folder: tempfile::TempDir,
    scheme: &'static str,
}

impl Drop for Server {
    fn drop(&mut self) {
        _ = self.process.kill();
        _ = self.process.wait();
    }
}

/// A program that starts gets everything that is open at that moment, for an instant. If that is the port that another
/// test is just trying out, its server finds it taken. So: one at a time.
static STARTING: Mutex<()> = Mutex::new(());

/// `None` when there is no server to test with.
fn server(with: &[&str]) -> Option<Server> {
    let Some(program) = std::env::var_os("BEX_TEST_VERSITYGW") else {
        eprintln!("skipped: BEX_TEST_VERSITYGW is not set");
        return None;
    };
    let folder = tempfile::tempdir().unwrap();
    let (data, meta) = (folder.path().join("data"), folder.path().join("meta"));
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&meta).unwrap();
    // Elsewhere it keeps ETags and the like in extended attributes, which it can't on Windows.
    let sidecar = cfg!(windows).then(|| ["--sidecar".into(), meta.into_os_string()]);
    let sidecar = sidecar.into_iter().flatten();
    let one_at_a_time = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut process = Command::new(program)
        .env("ROOT_ACCESS_KEY", "test")
        .env("ROOT_SECRET_KEY", "testsecret")
        .args([
            "--port",
            &format!("127.0.0.1:{port}"),
            "--keep-alive",
            "--quiet",
        ])
        .args(
            with.iter()
                .map(|arg| arg.replace("PORT", &port.to_string())),
        )
        .arg("posix")
        .args(sidecar)
        .arg(&data)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(one_at_a_time);
    let end = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server doesn't start");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(process.try_wait().unwrap().is_none(), "the server ended");
    let scheme = if with.contains(&"--cert") {
        "https"
    } else {
        "http"
    };
    Some(Server {
        process,
        port,
        folder,
        scheme,
    })
}

impl Server {
    fn connection(&self, bucket: &str) -> Connection {
        Connection {
            id: String::new(),
            name: "Test".into(),
            endpoint: Some(format!("{}://127.0.0.1:{}", self.scheme, self.port)),
            region: "us-east-1".into(),
            bucket: bucket.into(),
            prefix: String::new(),
            sign_in: SignIn::AccessKey("test".into()),
            addressing: Addressing::Automatic,
            trust: Trust::System,
            accepted: Vec::new(),
            fetched: Vec::new(),
            ask_at: Vec::new(),
            told: Vec::new(),
            proxy: Default::default(),
        }
    }

    fn s3(&self) -> S3 {
        let store = DataFolder::at(self.folder.path().join("settings")).store();
        S3::new(store, Arc::new(MemorySecrets::default()))
    }

    /// Changes the metadata of an object behind the server's back, where versitygw keeps it.
    fn set_metadata(&self, key: &str, json: &str) {
        if cfg!(windows) {
            let file = format!("meta/box/{key}/meta/metadata");
            std::fs::write(self.folder.path().join(file), json).unwrap();
            return;
        }
        let _one_at_a_time = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
        let set = Command::new("xattr")
            .args(["-w", "user.metadata", json])
            .arg(self.folder.path().join("data/box").join(key))
            .status();
        assert!(set.unwrap().success());
    }

    /// A new bucket.
    fn place(&self) -> Place {
        let place = self
            .s3()
            .unsaved(&self.connection("box"), Some(Secret::new("testsecret")));
        place.create_bucket("box").unwrap();
        place
    }
}

fn at(key: &str) -> Location {
    Location::S3 {
        conn: ConnId::unresolved(),
        bucket: "box".into(),
        key: key.into(),
    }
}

/// Bytes that don't repeat in step with parts or buffers.
fn content(size: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut bytes = Vec::with_capacity(size + 8);
    while bytes.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(size);
    bytes
}

fn put(place: &Place, key: &str, data: &[u8], replace: bool) -> Result<()> {
    let options = WriteOpts {
        replace,
        size_hint: Some(data.len() as u64),
        modified: None,
    };
    let mut sink = place.open_write(&at(key), &options)?;
    for piece in data.chunks(1 << 18) {
        sink.write_all(piece)?;
    }
    sink.commit()
}

fn get(place: &Place, key: &str, range: Option<std::ops::Range<u64>>) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    place.open_read(&at(key), range)?.read_to_end(&mut data)?;
    Ok(data)
}

fn list(place: &Place, key: &str) -> Result<(Vec<Entry>, Vec<usize>)> {
    let (mut all, mut batches) = (Vec::new(), Vec::new());
    place.list(&at(key), &Cancel::new(), &mut |batch| {
        batches.push(batch.len());
        all.extend(batch);
        ControlFlow::Continue(())
    })?;
    Ok((all, batches))
}

fn names(place: &Place, key: &str) -> Vec<String> {
    let mut names: Vec<_> = list(place, key)
        .unwrap()
        .0
        .iter()
        .map(|e| {
            let slash = if e.kind == Kind::Folder { "/" } else { "" };
            format!("{}{slash}", e.name.display())
        })
        .collect();
    names.sort();
    names
}

/// Every key below a folder, those of folders included, in the order in which they come. Checks what a walk promises:
/// a folder is an entry before anything in it comes.
fn walk(place: &Place, key: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let top = at(key);
    place
        .walk(&top, &Cancel::new(), &mut |folder, items| {
            let known = |folder: &Location| *folder == top || keys.contains(&key_of(folder));
            assert!(known(folder), "{folder} comes out of nowhere");
            for entry in items.unwrap() {
                let at = folder.child(&entry.name, entry.kind).unwrap();
                keys.push(key_of(&at));
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    let distinct: BTreeSet<_> = keys.iter().collect();
    assert_eq!(distinct.len(), keys.len(), "something came twice");
    keys
}

fn key_of(at: &Location) -> String {
    match at {
        Location::S3 { key, .. } => key.to_string(),
        other => panic!("{other} is not in S3"),
    }
}

/// How many are gone, as the progress says, and what is left.
fn delete(place: &Place, items: &[Location]) -> (u64, Vec<(Location, Error)>) {
    let mut gone = 0;
    let failed = place.delete_many(items, &Cancel::new(), &mut |count, _| {
        gone += count;
        ControlFlow::Continue(())
    });
    (gone, failed.unwrap())
}

fn problem<T>(result: Result<T>) -> Problem {
    match result {
        Ok(_) => panic!("it worked"),
        Err(e) => Problem::of(&e).unwrap_or_else(|| panic!("no problem: {e}")),
    }
}

const ODD_KEYS: &[&str] = &[
    "hello world.txt",
    "a+b&c=d.txt",
    "שלום עולם/דוח שנתי.txt",
    "100%/%20.txt",
    "q?x#y;z.txt",
    "quotes'\"<>.txt",
    "back\\slash.txt",
    "emoji 🦀.txt",
    "é composed and é not.txt",
    "~tilde_-.!*().txt",
    "deep/er/and/deeper/x",
];

#[test]
fn odd_keys() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    for key in ODD_KEYS {
        put(&place, key, key.as_bytes(), false).unwrap_or_else(|e| panic!("{key}: {e}"));
    }
    for key in ODD_KEYS {
        assert_eq!(get(&place, key, None).unwrap(), key.as_bytes(), "{key}");
        let entry = place.stat(&at(key)).unwrap();
        assert_eq!((entry.kind, entry.size), (Kind::File, key.len() as u64));
        assert_eq!(entry.name.display(), key.rsplit('/').next().unwrap());
        assert!(entry.modified.is_known());
    }
    let mut top: Vec<String> = ODD_KEYS
        .iter()
        .map(|key| {
            key.split_once('/')
                .map_or((*key).into(), |(folder, _)| format!("{folder}/"))
        })
        .collect();
    top.sort();
    assert_eq!(names(&place, ""), top);
    assert_eq!(names(&place, "שלום עולם/"), ["דוח שנתי.txt"]);
    assert_eq!(names(&place, "100%"), ["%20.txt"]);

    // Links are signed in another way than requests.
    for key in ODD_KEYS {
        let link = place
            .share_link(&at(key), Duration::from_secs(60), &Cancel::new())
            .unwrap();
        let body = ureq::get(&link.url)
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap();
        assert_eq!(body, *key);
    }
    let link = place.share_link(
        &at("hello world.txt"),
        Duration::from_secs(1),
        &Cancel::new(),
    );
    thread::sleep(Duration::from_millis(2100));
    assert!(ureq::get(&link.unwrap().url).call().is_err());

    let mut seen = walk(&place, "");
    seen.retain(|key| !key.ends_with('/'));
    seen.sort();
    let mut all = ODD_KEYS.to_vec();
    all.sort();
    assert_eq!(seen, all);

    // And away with them, in one request.
    let items: Vec<_> = ODD_KEYS.iter().map(|key| at(key)).collect();
    assert_eq!(delete(&place, &items), (all.len() as u64, vec![]));
    assert_eq!(names(&place, ""), [""; 0]);
}

#[test]
fn ranges_and_details() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    let data = content(100_000);
    put(&place, "a/x.PNG", &data, false).unwrap();
    assert_eq!(get(&place, "a/x.PNG", Some(10..20)).unwrap(), data[10..20]);
    assert_eq!(
        get(&place, "a/x.PNG", Some(99_990..200_000)).unwrap(),
        data[99_990..]
    );
    assert_eq!(get(&place, "a/x.PNG", Some(5..5)).unwrap(), b"");
    assert_eq!(get(&place, "a/x.PNG", Some(100_000..100_001)).unwrap(), b"");
    let details = place.details(&at("a/x.PNG"), &Cancel::new()).unwrap();
    assert_eq!(details.content_type, "image/png");
    assert_eq!((details.entry.size, details.etag.len()), (100_000, 32));
    assert_eq!(details.storage_class.label(), "Standard");
    // A listing and a look at one object say the same.
    let (listed, _) = list(&place, "a/").unwrap();
    let extra = listed[0].extra.clone().unwrap();
    assert_eq!(extra.version.as_deref(), Some(details.etag.as_str()));
    assert_eq!(extra.storage_class.as_deref(), Some("STANDARD"));
    assert_eq!(place.stat(&at("a/x.PNG")).unwrap().extra, Some(extra));

    put(&place, "empty", b"", false).unwrap();
    assert_eq!(get(&place, "empty", None).unwrap(), b"");
    assert_eq!(place.stat(&at("empty")).unwrap().size, 0);

    assert_eq!(problem(place.stat(&at("nope"))), Problem::NotFound);
    assert_eq!(problem(get(&place, "nope", None)), Problem::NotFound);
    assert_eq!(problem(get(&place, "nope", Some(3..3))), Problem::NotFound);
    let e = place.stat(&at("nope/")).unwrap_err();
    assert_eq!(
        (e.kind(), e.location()),
        (ErrorKind::NotFound, Some(&at("nope/")))
    );
    // Without the slash it is found too.
    assert_eq!(place.stat(&at("a")).unwrap().kind, Kind::Folder);
    assert_eq!(place.stat(&at("a/")).unwrap().name.display(), "a");
    assert_eq!(place.stat(&at("")).unwrap().kind, Kind::Bucket);
}

#[test]
fn nothing_is_overwritten_unasked() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    let big = content(9 << 20);
    put(&place, "small", b"first", false).unwrap();
    put(&place, "big", &big, false).unwrap();
    for (key, data) in [
        ("small", &b"second"[..]),
        ("big", &big[..]),
        ("small", &big[..]),
    ] {
        let e = put(&place, key, data, false).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::AlreadyExists, "{e}");
    }
    assert_eq!(get(&place, "small", None).unwrap(), b"first");
    put(&place, "small", b"second", true).unwrap();
    put(&place, "big", b"small now", true).unwrap();
    assert_eq!(get(&place, "small", None).unwrap(), b"second");
    assert_eq!(get(&place, "big", None).unwrap(), b"small now");
    let copy = |replace| {
        let go_on = &mut |_| ControlFlow::Continue(());
        place.copy_native(&at("small"), &at("big"), replace, &Cancel::new(), go_on)
    };
    assert_eq!(copy(false).unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(get(&place, "big", None).unwrap(), b"small now");
    copy(true).unwrap();
    assert_eq!(get(&place, "big", None).unwrap(), b"second");
    assert_eq!(place.open_uploads(&at(""), &Cancel::new()).unwrap(), []);
}

#[test]
fn large_objects() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    // More than the first request of a download, a part and a bit at the end.
    let data = content((61 << 20) + 12_345);
    put(&place, "big", &data, false).unwrap();
    assert!(get(&place, "big", None).unwrap() == data);
    let details = place.details(&at("big"), &Cancel::new()).unwrap();
    assert!(details.etag.ends_with("-8"), "{}", details.etag);
    let middle = 20_000_001..55_000_003;
    assert!(get(&place, "big", Some(middle.clone())).unwrap() == data[20_000_001..55_000_003]);
    // Without a hint, and with sizes that are exactly some parts.
    for size in [8 << 20, 16 << 20] {
        let mut sink = place
            .open_write(
                &at("exact"),
                &WriteOpts {
                    replace: true,
                    ..Default::default()
                },
            )
            .unwrap();
        sink.write_all(&data[..size]).unwrap();
        sink.commit().unwrap();
        assert!(get(&place, "exact", None).unwrap() == data[..size]);
    }

    let mut last = 0;
    place
        .copy_native(
            &at("big"),
            &at("copy/of big"),
            false,
            &Cancel::new(),
            &mut |done| {
                last = done;
                ControlFlow::Continue(())
            },
        )
        .unwrap();
    assert_eq!(last, data.len() as u64);
    assert!(get(&place, "copy/of big", None).unwrap() == data);
}

#[test]
fn nothing_is_left_of_an_unfinished_upload() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    let data = content(40 << 20);
    let uploads = || place.open_uploads(&at(""), &Cancel::new()).unwrap();

    // Dropped.
    let mut sink = place.open_write(&at("x"), &WriteOpts::default()).unwrap();
    sink.write_all(&data).unwrap();
    assert_eq!(uploads().len(), 1);
    drop(sink);
    assert_eq!(uploads(), []);

    // Cancelled in the middle, by the flag of the job.
    let cancel = Cancel::new();
    let result = cancel.watch(|| {
        let mut sink = place.open_write(&at("x"), &WriteOpts::default())?;
        sink.write_all(&data[..30 << 20])?;
        cancel.cancel();
        sink.write_all(&data[30 << 20..])?;
        sink.commit()
    });
    assert!(result.unwrap_err().is_cancelled());
    assert_eq!(uploads(), []);
    assert_eq!(names(&place, ""), [""; 0]);

    // One of somebody else.
    let mut sink = place.open_write(&at("y"), &WriteOpts::default()).unwrap();
    sink.write_all(&data).unwrap();
    let found = uploads();
    assert_eq!(found[0].key, "y");
    assert!(found[0].started.is_known());
    place.abort_upload(&at(""), &found[0]).unwrap();
    assert_eq!(uploads(), []);
    assert!(sink.commit().is_err());
}

/// Two uploads for the same new key, with as many bytes in as many parts but not the same ones. Only one can win, and
/// the other one has to be told.
#[test]
fn the_second_of_two_equal_uploads_is_refused() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    let first = content(20 << 20);
    let mut second = first.clone();
    second.reverse();
    let open = |data: &[u8]| {
        let mut sink = place
            .open_write(&at("same"), &WriteOpts::default())
            .unwrap();
        sink.write_all(data).unwrap();
        sink
    };
    // One after the other: both began before anything was there.
    let (one, two) = (open(&first), open(&second));
    one.commit().unwrap();
    assert_eq!(two.commit().unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert!(get(&place, "same", None).unwrap() == first);
    assert_eq!(place.open_uploads(&at(""), &Cancel::new()).unwrap(), []);

    // At the same moment.
    for round in 0..5 {
        delete(&place, &[at("same")]);
        let sinks = [open(&first), open(&second)];
        let results = thread::scope(|scope| {
            sinks
                .map(|sink| scope.spawn(|| sink.commit()))
                .map(|thread| thread.join().unwrap())
        });
        let there = get(&place, "same", None).unwrap();
        let won = usize::from(there != first);
        assert!(there == first || there == second);
        assert!(results[won].is_ok(), "round {round}: {results:?}");
        // versitygw looks first and writes then, so both can get through. Whoever is refused is told so.
        if let Err(e) = &results[1 - won] {
            assert_eq!(e.kind(), ErrorKind::AlreadyExists, "round {round}");
        }
        assert_eq!(place.open_uploads(&at(""), &Cancel::new()).unwrap(), []);
    }
}

/// Passes everything on, except that the first upload to be completed is, but nobody hears of it. The second try is
/// told that there is no such upload, as servers do that don't remember: versitygw would say yes once more.
fn lose_an_answer(to: u16) -> (u16, Arc<AtomicU32>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let tries = Arc::new(AtomicU32::new(0));
    let counted = tries.clone();
    thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, tries) = (client.unwrap(), tries.clone());
            let mut server = TcpStream::connect(("127.0.0.1", to)).unwrap();
            let is_lost = Arc::new(AtomicBool::new(false));
            let lost = is_lost.clone();
            let (mut answers, mut back) =
                (server.try_clone().unwrap(), client.try_clone().unwrap());
            thread::spawn(move || {
                let mut buffer = [0; 1 << 16];
                while let Ok(size @ 1..) = answers.read(&mut buffer) {
                    if is_lost.load(Ordering::SeqCst) {
                        _ = back.shutdown(Shutdown::Both);
                        break;
                    }
                    if back.write_all(&buffer[..size]).is_err() {
                        break;
                    }
                }
            });
            thread::spawn(move || {
                let mut buffer = [0; 1 << 16];
                while let Ok(size @ 1..) = client.read(&mut buffer) {
                    let start = String::from_utf8_lossy(&buffer[..size.min(300)]).into_owned();
                    let line = start.lines().next().unwrap_or_default();
                    if line.starts_with("POST") && line.contains("uploadId") {
                        if tries.fetch_add(1, Ordering::SeqCst) > 0 {
                            let body = "<Error><Code>NoSuchUpload</Code></Error>";
                            _ = write!(
                                client,
                                "HTTP/1.1 404 Not Found\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            break;
                        }
                        lost.store(true, Ordering::SeqCst);
                    }
                    if server.write_all(&buffer[..size]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    (port, counted)
}

#[test]
fn a_lost_answer_is_not_a_lost_upload() {
    let Some(server) = server(&[]) else { return };
    server.place();
    for (key, replace) in [("new", false), ("again", true)] {
        let (port, tries) = lose_an_answer(server.port);
        let mut connection = server.connection("box");
        connection.endpoint = Some(format!("http://127.0.0.1:{port}"));
        let place = server
            .s3()
            .unsaved(&connection, Some(Secret::new("testsecret")));
        let data = content((20 << 20) + 1);
        // Only the ETag of what is there can tell that it is ours.
        put(&place, key, &data, replace).unwrap();
        assert_eq!(tries.load(Ordering::SeqCst), 2);
        assert!(get(&place, key, None).unwrap() == data);
        assert_eq!(place.open_uploads(&at(""), &Cancel::new()).unwrap(), []);
    }
}

#[test]
fn copying_in_parts_keeps_the_details() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    // More than one request may copy.
    let data = content(257 << 20);
    put(&place, "big", &data, false).unwrap();
    // Set by somebody else, with spaces in a row. They are part of what is signed.
    server.set_metadata("big", r#"{"he":"שלום","title":"two  spaces   and three"}"#);
    let details = place.details(&at("big"), &Cancel::new()).unwrap();
    let title = ("title".to_owned(), "two  spaces   and three".to_owned());
    let hebrew = ("he".to_owned(), "שלום".to_owned());
    assert!(details.metadata.contains(&title), "{:?}", details.metadata);
    assert!(details.metadata.contains(&hebrew), "{:?}", details.metadata);
    let go_on = &mut |_| ControlFlow::Continue(());
    place
        .copy_native(&at("big"), &at("copy"), false, &Cancel::new(), go_on)
        .unwrap();
    let copied = place.details(&at("copy"), &Cancel::new()).unwrap();
    assert!(copied.etag.ends_with("-3"), "{}", copied.etag);
    // They come in any order.
    let sorted = |details: &Details| details.metadata.iter().cloned().collect::<BTreeSet<_>>();
    assert_eq!(sorted(&copied), sorted(&details));
    assert!(get(&place, "copy", None).unwrap() == data);
    assert_eq!(place.open_uploads(&at(""), &Cancel::new()).unwrap(), []);
}

#[test]
fn folders() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    place.create_dir(&at("new folder/")).unwrap();
    assert_eq!(names(&place, ""), ["new folder/"]);
    assert_eq!(names(&place, "new folder/"), [""; 0]);
    assert_eq!(place.stat(&at("new folder/")).unwrap().kind, Kind::Folder);
    for key in ["new folder/", "new folder"] {
        let e = place.create_dir(&at(key)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::AlreadyExists);
    }
    put(&place, "new folder/x", b"x", false).unwrap();
    let e = place.delete(&at("new folder/")).unwrap_err();
    assert_eq!(e.code(), Some(145)); // not empty
    place.delete(&at("new folder/x")).unwrap();
    place.delete(&at("new folder/")).unwrap();
    assert_eq!(names(&place, ""), [""; 0]);
}

#[test]
fn thousands_of_objects() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    // Written behind the server's back, which is quicker.
    let folder = server.folder.path().join("data/box/דוחות של 2026");
    std::fs::create_dir_all(folder.join("inner/most")).unwrap();
    for n in 0..2_500 {
        std::fs::write(folder.join(format!("{n:05}.txt")), "x").unwrap();
    }
    for n in 0..30 {
        std::fs::write(folder.join(format!("inner/most/{n}")), "xyz").unwrap();
    }
    let (all, batches) = list(&place, "דוחות של 2026/").unwrap();
    assert_eq!((all.len(), batches), (2501, vec![1000, 1000, 501]));

    let filter = |text: &str, after: Option<&str>| {
        place
            .page(&at("דוחות של 2026/"), text, 7, after, &Cancel::new())
            .unwrap()
    };
    let first = filter("0001", None);
    assert_eq!((first.entries.len(), first.next.is_some()), (7, true));
    let second = filter("0001", first.next.as_deref());
    assert_eq!((second.entries.len(), second.next), (3, None));
    assert_eq!(second.entries[2].name.display(), "00019.txt");
    assert_eq!(filter("nothing", None).entries, []);

    let totals = place
        .totals(&at("דוחות של 2026/"), &Cancel::new(), &mut |_| {})
        .unwrap();
    assert_eq!((totals.objects, totals.bytes), (2530, 2590));

    // Stopping early.
    let mut batches = 0;
    let stop = &mut |_| {
        batches += 1;
        ControlFlow::Break(())
    };
    place
        .list(&at("דוחות של 2026/"), &Cancel::new(), stop)
        .unwrap();
    assert_eq!(batches, 1);

    // Going on where a listing stopped: nothing twice, nothing left out.
    let mut seen = Vec::new();
    let mut from = None;
    loop {
        let stop = &mut |batch: Vec<Entry>| {
            seen.extend(batch.into_iter().map(|e| e.name));
            ControlFlow::Break(())
        };
        let next = place.list_from(&at("דוחות של 2026/"), from.as_ref(), &Cancel::new(), stop);
        from = next.unwrap();
        if from.is_none() {
            break;
        }
    }
    let distinct: BTreeSet<_> = seen.iter().collect();
    assert_eq!((seen.len(), distinct.len()), (2501, 2501));

    let (gone, failed) = delete(&place, &[at("דוחות של 2026/")]);
    assert_eq!(failed, []);
    assert!(gone >= 2530, "{gone}"); // the server may count folders too
    assert_eq!(names(&place, ""), [""; 0]);
}

#[test]
fn problems_have_names() {
    let Some(server) = server(&[]) else { return };
    server.place();
    let s3 = server.s3();
    let test = |change: &dyn Fn(&mut Connection), secret: &str| {
        let mut connection = server.connection("box");
        change(&mut connection);
        s3.test(&connection, Some(Secret::new(secret)), &Cancel::new())
    };
    let good = test(&|_| {}, "testsecret").unwrap();
    assert_eq!(
        good.text,
        "Connected, without encryption. The bucket is readable. Uploading and deleting are allowed."
    );
    assert_eq!(good.region, "us-east-1");
    let all = test(&|c| c.bucket.clear(), "testsecret").unwrap();
    assert_eq!(
        (all.buckets, all.text.as_str()),
        (Some(1), "Connected, without encryption. There is 1 bucket.")
    );

    let bad = |change: &dyn Fn(&mut Connection), secret: &str| test(change, secret).unwrap_err();
    let refused = bad(&|_| {}, "wrong");
    assert_eq!(refused.text, "The secret key doesn't match the access key.");
    assert!(!format!("{refused:?}").contains("wrong\""), "{refused:?}");
    let refused = bad(
        &|c| c.sign_in = SignIn::AccessKey("nobody".into()),
        "testsecret",
    );
    assert_eq!(refused.text, "S3 doesn't recognize this access key.");
    let refused = bad(&|c| c.bucket = "nope".into(), "testsecret");
    assert_eq!(
        refused.text,
        format!("There's no bucket named nope at 127.0.0.1:{}.", server.port)
    );
    let refused = bad(&|c| c.sign_in = SignIn::None, "");
    assert_eq!(refused.problem, Problem::NoAccess);
    let refused = bad(
        &|c| c.endpoint = Some(format!("127.0.0.1:{}", server.port)),
        "testsecret",
    );
    assert_eq!(refused.problem, Problem::PlainHttp, "{refused:?}");

    let store = DataFolder::at(server.folder.path().join("other")).store();
    let late = S3::with_clock_error(store, Arc::new(MemorySecrets::default()), -3600);
    let refused = late
        .test(
            &server.connection("box"),
            Some(Secret::new("testsecret")),
            &Cancel::new(),
        )
        .unwrap_err();
    assert_eq!(
        refused.text,
        "This PC's clock is 60 minutes off, so S3 refuses to sign in. Set the time and try again."
    );
    // The test leaves nothing behind.
    let place = s3.unsaved(&server.connection("box"), Some(Secret::new("testsecret")));
    assert_eq!(names(&place, ""), [""; 0]);
    assert_eq!(place.open_uploads(&at(""), &Cancel::new()).unwrap(), []);
}

#[test]
fn saved_connections() {
    let Some(server) = server(&[]) else { return };
    put(&server.place(), "docs/a.txt", b"hello", false).unwrap();
    let settings = server.folder.path().join("settings");
    let secrets = Arc::new(MemorySecrets::default());
    let store = DataFolder::at(&settings).store();
    let s3 = S3::new(store.clone(), secrets);
    let backends = Backends::new();
    s3.register(&backends);
    let typed = Location::parse("s3://box/docs/").unwrap();
    assert!(backends.for_location(&typed).is_err());

    let secret = Secret::new("testsecret");
    let mut connection = server.connection("box");
    connection.endpoint = connection.endpoint.map(|endpoint| format!(" {endpoint}/ "));
    connection.prefix = "/docs".into();
    let saved = s3.save(connection, Some(&secret)).unwrap();
    assert_eq!(saved.prefix, "docs/");
    assert!(!saved.id.is_empty() && !saved.endpoint.as_ref().unwrap().ends_with('/'));
    let found = s3.resolve(&typed);
    assert!(found.is_same(&saved.location()));
    let entry = backends
        .for_location(&found)
        .unwrap()
        .stat(&found.child("a.txt", Kind::File).unwrap());
    assert_eq!(entry.unwrap().size, 5);

    let mut again = server.connection("box");
    again.name = "test".into();
    assert_eq!(
        s3.save(again, None).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    let mut renamed = saved.clone();
    renamed.name = "Another".into();
    s3.save(renamed, None).unwrap();
    assert_eq!(s3.connections().connections.len(), 1);
    assert!(backends.for_location(&found).unwrap().stat(&found).is_ok());
    store.flush();
    let file = std::fs::read_to_string(settings.join("connections.json")).unwrap();
    assert!(
        file.contains("Another") && !file.contains("testsecret"),
        "{file}"
    );

    s3.remove(&saved.conn_id()).unwrap();
    assert!(backends.for_location(&found).is_err());
}

#[test]
fn encryption() {
    let Some(tls) = std::env::var_os("BEX_TEST_TLS").map(PathBuf::from) else {
        eprintln!("skipped: BEX_TEST_TLS is not set");
        return;
    };
    let file = |name: &str| tls.join(name).to_str().unwrap().to_owned();
    let (cert, key) = (file("srv.pem"), file("srv.key"));
    let Some(server) = server(&["--cert", &cert, "--key", &key, "--port", "[::1]:PORT"]) else {
        return;
    };
    let s3 = server.s3();
    let open = |trust: Trust| {
        let mut connection = server.connection("box");
        connection.trust = trust;
        s3.unsaved(&connection, Some(Secret::new("testsecret")))
    };
    assert_eq!(
        problem(open(Trust::System).stat(&at(""))),
        Problem::CertificateUntrusted
    );
    let place = open(Trust::File(file("ca.pem").into()));
    place.create_bucket("box").unwrap();
    let data = content(30 << 20);
    put(&place, "big", &data, false).unwrap();
    assert!(get(&place, "big", None).unwrap() == data);
    // Another address of the same server, which the certificate doesn't have.
    let mut other = server.connection("box");
    other.endpoint = Some(format!("https://[::1]:{}", server.port));
    other.trust = Trust::File(file("ca.pem").into());
    let other = s3.unsaved(&other, Some(Secret::new("testsecret")));
    assert_eq!(problem(other.stat(&at(""))), Problem::CertificateName);
    let missing = open(Trust::File(file("nope.pem").into())).stat(&at(""));
    assert_eq!(problem(missing), Problem::NoCertificateFile);
    assert_eq!(
        problem(open(Trust::File(file("srv.key").into())).stat(&at(""))),
        Problem::NotACertificate
    );
}

#[test]
fn many_at_once() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    thread::scope(|scope| {
        for n in 0..32 {
            let place = &place;
            scope.spawn(move || {
                for m in 0..10 {
                    let key = format!("{n}/{m}");
                    put(place, &key, key.as_bytes(), false).unwrap();
                    assert_eq!(get(place, &key, None).unwrap(), key.as_bytes());
                }
            });
        }
    });
    assert_eq!(list(&place, "").unwrap().0.len(), 32);
}

#[test]
fn errors_survive_reading() {
    let Some(server) = server(&[]) else { return };
    let place = server.place();
    put(&place, "x", &content(70 << 20), false).unwrap();
    let mut reader = place.open_read(&at("x"), None).unwrap();
    let mut buffer = vec![0; 16 << 20];
    reader.read_exact(&mut buffer).unwrap();
    // The server can't replace a file on Windows as long as it is sending it: until the parts asked for ahead are here.
    let end = Instant::now() + Duration::from_secs(20);
    while let Err(e) = put(&place, "x", b"new", true) {
        assert!(cfg!(windows) && Instant::now() < end, "{e:?}");
        thread::sleep(Duration::from_millis(100));
    }
    let e = std::io::copy(&mut reader, &mut std::io::sink()).unwrap_err();
    assert_eq!(Problem::of(&Error::from(e)), Some(Problem::Changed));
}
