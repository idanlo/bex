//! Everything against a real S3 server: versitygw, which keeps its objects in a folder.
//!
//! Runs when `BEX_TEST_VERSITYGW` is the path of its program, and does nothing otherwise. `BEX_TEST_TLS` is a folder with
//! `ca.pem`, `srv.pem` and `srv.key`, for a certificate for `localhost` and `127.0.0.1`.
#![allow(clippy::unwrap_used)] // clippy only lets functions marked as tests do it

use std::{
    collections::BTreeSet,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    ops::ControlFlow,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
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
use bex_s3::{Place, Problem, S3};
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
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let process = Command::new(program)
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
    let end = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "the server doesn't start");
        thread::sleep(Duration::from_millis(20));
    }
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
            proxy: Default::default(),
        }
    }

    fn s3(&self) -> S3 {
        let store = DataFolder::at(self.folder.path().join("settings")).store();
        S3::new(store, Arc::new(MemorySecrets::default()))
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

    let mut seen = BTreeSet::new();
    place
        .walk(&at(""), &Cancel::new(), &mut |items| {
            seen.extend(items.into_iter().map(|(path, _)| path));
            ControlFlow::Continue(())
        })
        .unwrap();
    let all: BTreeSet<_> = ODD_KEYS.iter().map(|key| (*key).to_owned()).collect();
    assert_eq!(
        seen.iter()
            .filter(|p| !p.ends_with('/'))
            .cloned()
            .collect::<BTreeSet<_>>(),
        all
    );

    // And away with them, in one request.
    let items: Vec<_> = ODD_KEYS.iter().map(|key| at(key)).collect();
    assert_eq!(
        place
            .delete_many(
                &items,
                &Cancel::new(),
                &mut |_, _| ControlFlow::Continue(())
            )
            .unwrap(),
        []
    );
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
    assert_eq!(
        place.storage_class(&at("a/x.PNG")).unwrap().label(),
        "Standard"
    );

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
    let copy = place.copy_native(&at("small"), &at("big"), false, &Cancel::new(), &mut |_| {
        ControlFlow::Continue(())
    });
    assert_eq!(copy.unwrap_err().kind(), ErrorKind::AlreadyExists);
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

    let failed = place
        .delete_many(
            &[at("דוחות של 2026/")],
            &Cancel::new(),
            &mut |_, _| ControlFlow::Continue(()),
        )
        .unwrap();
    assert_eq!(failed, []);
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
        "Connected. The bucket is readable. Uploading and deleting are allowed."
    );
    assert_eq!(good.region, "us-east-1");
    let all = test(&|c| c.bucket.clear(), "testsecret").unwrap();
    assert_eq!(
        (all.buckets, all.text.as_str()),
        (Some(1), "Connected. There is 1 bucket.")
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
    assert!(open(Trust::Anyone).stat(&at("big")).is_ok());
    // Another address of the same server, which the certificate doesn't have.
    let mut other = server.connection("box");
    other.endpoint = Some(format!("https://[::1]:{}", server.port));
    other.trust = Trust::File(file("ca.pem").into());
    let other = s3.unsaved(&other, Some(Secret::new("testsecret")));
    assert_eq!(problem(other.stat(&at(""))), Problem::CertificateName);
    let missing = open(Trust::File(file("nope.pem").into())).stat(&at(""));
    assert_eq!(problem(missing), Problem::Settings);
    assert_eq!(
        problem(open(Trust::File(file("srv.key").into())).stat(&at(""))),
        Problem::Settings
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
