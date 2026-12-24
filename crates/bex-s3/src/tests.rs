//! What the client does when servers and networks misbehave, played by a server that follows a script.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    ops::ControlFlow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, WriteOpts},
    error::{Error, ErrorKind},
    job::Cancel,
    location::Location,
};
use bex_platform::MemorySecrets;
use bex_settings::{Connection, DataFolder, SignIn};

use crate::{Place, Problem, S3, aws_files::Surroundings};

/// A request as the script sees it.
struct Asked {
    /// Counted from 0, over all connections.
    number: usize,
    /// `GET /bucket/key?query`.
    line: String,
    headers: String,
    body: Vec<u8>,
}

impl Asked {
    fn header(&self, name: &str) -> &str {
        let mut lines = self.headers.lines();
        let found = lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(": "));
        found.unwrap_or("")
    }
}

enum Answer {
    Reply(String),
    /// Sends this and breaks the connection.
    Break(String),
    /// Says nothing for as long as the client waits.
    Silence,
}

fn reply(status: &str, headers: &str, body: &str) -> Answer {
    let length = body.len();
    Answer::Reply(format!(
        "HTTP/1.1 {status}\r\ncontent-length: {length}\r\n{headers}\r\n{body}"
    ))
}

fn error(status: &str, headers: &str, code: &str) -> Answer {
    let body =
        format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>m</Message></Error>");
    reply(status, headers, &body)
}

const EMPTY_LIST: &str = "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>";

struct Server {
    port: u16,
    /// Method and path of everything that was asked.
    log: Arc<Mutex<Vec<String>>>,
}

type Script = dyn Fn(&Asked) -> Answer + Send + Sync;

impl Server {
    fn new(script: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (script, seen): (Arc<Script>, _) = (Arc::new(script), log.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (script, seen) = (script.clone(), seen.clone());
                thread::spawn(move || serve(stream.unwrap(), &*script, &seen));
            }
        });
        Self { port, log }
    }

    fn place(&self) -> Place {
        self.place_with(connection(self.port), &[])
    }

    fn place_with(&self, connection: Connection, variables: &[(&str, &str)]) -> Place {
        let folder = tempfile::tempdir().unwrap();
        let around = Surroundings::fake(variables, folder.path());
        let store = DataFolder::at(folder.path()).store();
        let s3 = S3::with(store, Arc::new(MemorySecrets::default()), around, 0);
        s3.unsaved(&connection, Some(bex_platform::Secret::new("secret")))
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn serve(stream: TcpStream, script: &Script, log: &Mutex<Vec<String>>) {
    let mut out = stream.try_clone().unwrap();
    let mut stream = BufReader::new(stream);
    loop {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read_until(b'\n', &mut head).unwrap_or(0) == 0 {
                return;
            }
        }
        let head = String::from_utf8(head).unwrap();
        let (line, headers) = head.split_once("\r\n").unwrap();
        let line = line.trim_end_matches(" HTTP/1.1").to_owned();
        let number = {
            let mut log = log.lock().unwrap();
            log.push(line.clone());
            log.len() - 1
        };
        let mut asked = Asked {
            number,
            line,
            headers: headers.replace("\r\n", "\n"),
            body: Vec::new(),
        };
        let length = asked.header("content-length").parse().unwrap_or(0);
        if asked.header("expect").is_empty() {
            asked.body.resize(length, 0);
            if stream.read_exact(&mut asked.body).is_err() {
                return;
            }
        }
        match script(&asked) {
            Answer::Reply(text) => _ = out.write_all(text.as_bytes()),
            Answer::Break(text) => {
                _ = out.write_all(text.as_bytes());
                return;
            }
            Answer::Silence => {
                _ = stream.read(&mut [0]); // until the client hangs up
                return;
            }
        }
        if !asked.header("expect").is_empty() {
            return; // the body was never wanted
        }
    }
}

fn connection(port: u16) -> Connection {
    Connection {
        id: "test".into(),
        name: "test".into(),
        endpoint: Some(format!("http://127.0.0.1:{port}")),
        region: "us-east-1".into(),
        bucket: "b".into(),
        prefix: String::new(),
        sign_in: SignIn::AccessKey("KEY".into()),
        addressing: Default::default(),
        trust: Default::default(),
        proxy: Default::default(),
    }
}

fn at(text: &str) -> Location {
    Location::parse(text).unwrap().without_archives()
}

fn problem<T>(result: Result<T, Error>) -> Problem {
    match result {
        Ok(_) => panic!("it worked"),
        Err(e) => Problem::of(&e).unwrap_or_else(|| panic!("no problem: {e}")),
    }
}

fn names(place: &Place) -> Result<Vec<String>, Error> {
    let mut names = Vec::new();
    place.list(&at("s3://b/"), &Cancel::new(), &mut |batch| {
        names.extend(batch.iter().map(|e| e.name.display().into_owned()));
        ControlFlow::Continue(())
    })?;
    Ok(names)
}

/// Runs `work` and sets the flag a little later. Returns how long it went on after that.
fn cancelled_after<T>(cancel: &Cancel, work: impl FnOnce() -> T) -> (T, Duration) {
    let (flag, wait) = (cancel.clone(), Duration::from_millis(300));
    let start = Instant::now();
    thread::spawn(move || {
        thread::sleep(wait);
        flag.cancel();
    });
    let result = work();
    (result, start.elapsed().saturating_sub(wait))
}

#[test]
fn a_silent_server_does_not_hold_anyone() {
    let server = Server::new(|_| Answer::Silence);
    let place = server.place();
    let cancel = Cancel::new();
    let (result, late) = cancelled_after(&cancel, || {
        place.list(&at("s3://b/"), &cancel, &mut |_| ControlFlow::Continue(()))
    });
    assert!(result.unwrap_err().is_cancelled());
    assert!(late < Duration::from_millis(250), "{late:?}");

    // The same for calls that take no flag.
    let cancel = Cancel::new();
    let (result, late) = cancelled_after(&cancel, || {
        cancel.watch(|| place.open_read(&at("s3://b/k"), None))
    });
    assert!(result.err().unwrap().is_cancelled());
    assert!(late < Duration::from_millis(250), "{late:?}");
}

#[test]
fn a_body_that_stops_can_be_cancelled() {
    let server = Server::new(|_| {
        Answer::Reply(
            "HTTP/1.1 206 P\r\ncontent-length: 1000\r\ncontent-range: bytes 0-999/1000\r\n\r\nab"
                .into(),
        )
    });
    let place = server.place();
    let mut reader = place.open_read(&at("s3://b/k"), None).unwrap();
    let mut buffer = [0; 100];
    let mut got = 0;
    while got < 2 {
        got += reader.read(&mut buffer[got..]).unwrap();
    }
    let cancel = Cancel::new();
    let (result, late) = cancelled_after(&cancel, || cancel.watch(|| reader.read(&mut buffer)));
    assert!(Error::from(result.unwrap_err()).is_cancelled());
    assert!(late < Duration::from_millis(250), "{late:?}");
}

#[test]
fn an_upload_that_nobody_takes_can_be_cancelled() {
    // Reads the head and then nothing, so that the socket fills up.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let held: Vec<_> = listener.incoming().collect();
        drop(held);
    });
    let server = Server::new(|_| Answer::Silence);
    let place = server.place_with(connection(port), &[]);
    let cancel = Cancel::new();
    let options = WriteOpts {
        replace: true,
        ..WriteOpts::default()
    };
    let (result, late) = cancelled_after(&cancel, || {
        cancel.watch(|| {
            let mut sink = place.open_write(&at("s3://b/k"), &options)?;
            sink.write_all(&vec![0; 7 << 20])?;
            sink.commit()
        })
    });
    assert!(result.unwrap_err().is_cancelled());
    assert!(late < Duration::from_millis(250), "{late:?}");
}

#[test]
fn lost_connections_and_busy_servers_are_tried_again() {
    let server = Server::new(|asked| match asked.number {
        0 => Answer::Break(String::new()),
        1 => error("503 Slow Down", "", "SlowDown"),
        2 => error("500 Oops", "", "InternalError"),
        3 => Answer::Break(
            "HTTP/1.1 200 OK\r\ncontent-length: 5000\r\n\r\n<ListBucketResult>".into(),
        ),
        _ => reply("200 OK", "", EMPTY_LIST),
    });
    assert_eq!(names(&server.place()).unwrap(), [""; 0]);
    assert_eq!(server.log().len(), 5);
}

#[test]
fn it_ends_when_a_server_keeps_failing() {
    let server = Server::new(|_| error("500 Oops", "", "InternalError"));
    let result = names(&server.place());
    assert_eq!(problem(result), Problem::ServerError);
    assert_eq!(server.log().len(), 5);
    // And at once when trying again can't help.
    let server = Server::new(|_| error("403 Forbidden", "", "AccessDenied"));
    let result = names(&server.place());
    assert_eq!(result.unwrap_err().kind(), ErrorKind::AccessDenied);
    assert_eq!(server.log().len(), 1);
}

#[test]
fn busy_is_visible() {
    let server = Server::new(|asked| match asked.number {
        0..3 => error("503 Slow Down", "", "SlowDown"),
        _ => reply("200 OK", "", EMPTY_LIST),
    });
    let place = server.place();
    assert_eq!(place.busy_for(), None);
    let watcher = {
        let place = place.clone();
        thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end {
                if place.busy_for().is_some() {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        })
    };
    names(&place).unwrap();
    assert!(watcher.join().unwrap());
    assert_eq!(place.busy_for(), None);
}

#[test]
fn the_right_region_is_found_and_remembered() {
    let server = Server::new(|asked| {
        if asked.header("authorization").contains("/eu-west-1/s3/") {
            return reply("200 OK", "", EMPTY_LIST);
        }
        reply("301 Moved", "x-amz-bucket-region: eu-west-1\r\n", "")
    });
    let place = server.place();
    names(&place).unwrap();
    names(&place).unwrap();
    assert_eq!(server.log().len(), 3); // the detour happens once

    // Others say it in the body.
    let server = Server::new(|asked| {
        if asked.header("authorization").contains("/eu-west-1/s3/") {
            return reply("200 OK", "", EMPTY_LIST);
        }
        let body = "<Error><Code>AuthorizationHeaderMalformed</Code><Message>m</Message><Region>eu-west-1</Region></Error>";
        reply("400 Bad", "", body)
    });
    names(&server.place()).unwrap();

    // And one that never agrees doesn't get us into a loop.
    let server = Server::new(|asked| {
        let other = if asked.number % 2 == 0 { "a" } else { "b" };
        reply(
            "301 Moved",
            &format!("x-amz-bucket-region: {other}\r\n"),
            "",
        )
    });
    assert_eq!(problem(names(&server.place())), Problem::WrongRegion);
    assert_eq!(server.log().len(), 2);
}

#[test]
fn a_wrong_clock_is_measured() {
    let date = "date: Thu, 24 Dec 2020 08:15:00 GMT\r\n";
    let server = Server::new(move |_| error("403 Forbidden", date, "RequestTimeTooSkewed"));
    let Problem::ClockWrong { seconds } = problem(names(&server.place())) else {
        panic!("another problem");
    };
    assert!(seconds > 5 * 365 * 86_400, "{seconds}");
    // Also for servers that only say no.
    let server = Server::new(move |_| error("403 Forbidden", date, "AccessDenied"));
    assert!(matches!(
        problem(names(&server.place())),
        Problem::ClockWrong { .. }
    ));
}

#[test]
fn a_download_goes_on_where_it_stopped() {
    let content: String = ('a'..='z').cycle().take(1000).collect();
    let whole = content.clone();
    let server = Server::new(move |asked| {
        let range = asked.header("range").strip_prefix("bytes=").unwrap();
        let start: usize = range.split('-').next().unwrap().parse().unwrap();
        let rest = &whole[start..];
        if asked.number > 0 {
            assert_eq!(asked.header("if-match"), "\"tag\"");
        }
        let head = format!(
            "HTTP/1.1 206 Partial\r\netag: \"tag\"\r\ncontent-length: {}\r\ncontent-range: bytes {start}-999/1000\r\n\r\n",
            rest.len()
        );
        if start < 900 {
            return Answer::Break(head + &rest[..100]);
        }
        Answer::Reply(head + rest)
    });
    let mut read = String::new();
    let mut reader = server.place().open_read(&at("s3://b/k"), None).unwrap();
    reader.read_to_string(&mut read).unwrap();
    assert_eq!(read, content);
    assert_eq!(server.log().len(), 10);
}

#[test]
fn a_download_notices_that_the_object_was_replaced() {
    let server = Server::new(|asked| {
        match asked.number {
        0 => Answer::Break("HTTP/1.1 206 P\r\netag: \"1\"\r\ncontent-length: 10\r\ncontent-range: bytes 0-9/10\r\n\r\n01234".into()),
        _ => error("412 Precondition Failed", "", "PreconditionFailed"),
    }
    });
    let mut reader = server.place().open_read(&at("s3://b/k"), None).unwrap();
    let e = reader.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(Problem::of(&e.into()), Some(Problem::Changed));
}

#[test]
fn servers_without_ranges() {
    let server = Server::new(|_| reply("200 OK", "", "0123456789"));
    let read = |range| {
        let mut read = String::new();
        let mut reader = server.place().open_read(&at("s3://b/k"), range).unwrap();
        reader.read_to_string(&mut read).unwrap();
        read
    };
    assert_eq!(read(None), "0123456789");
    assert_eq!(read(Some(3..6)), "345");
    assert_eq!(read(Some(8..60)), "89");
    assert_eq!(read(Some(20..60)), "");
}

#[test]
fn empty_objects() {
    let server = Server::new(|_| error("416 Range Not Satisfiable", "", "InvalidRange"));
    let mut read = Vec::new();
    let mut reader = server.place().open_read(&at("s3://b/k"), None).unwrap();
    assert_eq!(reader.read_to_end(&mut read).unwrap(), 0);
}

#[test]
fn a_success_can_be_a_failure() {
    let server = Server::new(|asked| match asked.line.split(' ').next() {
        Some("HEAD") if asked.line.contains("from") => reply("200 OK", "", ""),
        Some("HEAD") => reply("404 Not Found", "", ""),
        _ => reply(
            "200 OK",
            "",
            "<?xml?>\n<Error><Code>AccessDenied</Code></Error>",
        ),
    });
    let place = server.place();
    let copy = place.copy_native(
        &at("s3://b/from"),
        &at("s3://b/to"),
        false,
        &Cancel::new(),
        &mut |_| ControlFlow::Continue(()),
    );
    assert_eq!(problem(copy), Problem::NoAccess);
}

#[test]
fn whatever_answers_may_not_be_s3() {
    let server = Server::new(|_| reply("404 Not Found", "", "<html><body>Not here<br></html>"));
    assert_eq!(problem(names(&server.place())), Problem::NotS3);
    let server = Server::new(|_| reply("200 OK", "", "<html><body>Hello<br></html>"));
    assert_eq!(problem(names(&server.place())), Problem::NotS3);
    let server = Server::new(|_| Answer::Break("SSH-2.0-OpenSSH_9.9\r\n\r\n".into()));
    assert_eq!(problem(names(&server.place())), Problem::NotS3);
}

#[test]
fn nobody_there() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = Server::new(|_| Answer::Silence);
    let place = server.place_with(connection(port), &[]);
    let start = Instant::now();
    assert_eq!(problem(names(&place)), Problem::CantConnect);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    let mut there = connection(port);
    there.endpoint = Some("http://no-such-host.invalid".into());
    let place = server.place_with(there, &[]);
    assert_eq!(problem(names(&place)), Problem::HostUnknown);
}

#[test]
fn a_head_without_a_reason_is_explained() {
    let server = Server::new(|asked| {
        if asked.line.starts_with("HEAD") {
            return reply("403 Forbidden", "", "");
        }
        error("403 Forbidden", "", "SignatureDoesNotMatch")
    });
    assert_eq!(
        problem(server.place().stat(&at("s3://b/k"))),
        Problem::WrongSecret
    );
    assert_eq!(
        problem(server.place().stat(&at("s3://b/"))),
        Problem::WrongSecret
    );
}

#[test]
fn a_refused_upload_does_not_send_its_content() {
    let server = Server::new(|asked| {
        assert_eq!(asked.header("expect"), "100-continue");
        error("403 Forbidden", "connection: close\r\n", "AccessDenied")
    });
    let place = server.place();
    let options = WriteOpts {
        replace: true,
        ..WriteOpts::default()
    };
    let mut sink = place.open_write(&at("s3://b/k"), &options).unwrap();
    sink.write_all(&vec![0; 7 << 20]).unwrap();
    assert_eq!(problem(sink.commit()), Problem::NoAccess);
    assert_eq!(server.log().len(), 1);
}

#[test]
fn an_upload_that_got_through_unheard_counts() {
    // The server puts the parts together, but the answer gets lost. The second time there is no such upload.
    let server = Server::new(|asked| {
        let is_complete = asked.line.starts_with("POST") && asked.line.contains("uploadId");
        match asked.line.split(' ').next() {
            Some("HEAD") if asked.number == 0 => reply("404 Not Found", "", ""),
            Some("HEAD") => Answer::Reply(
                "HTTP/1.1 200 OK\r\netag: \"abc-2\"\r\ncontent-length: 9437184\r\n\r\n".into(),
            ),
            Some("PUT") => reply("200 OK", "etag: \"p\"\r\n", ""),
            Some("POST") if !is_complete => reply("200 OK", "", "<R><UploadId>u</UploadId></R>"),
            _ if asked.number == 4 => Answer::Break(String::new()),
            _ => error("404 Not Found", "", "NoSuchUpload"),
        }
    });
    let place = server.place();
    let mut sink = place
        .open_write(&at("s3://b/k"), &WriteOpts::default())
        .unwrap();
    sink.write_all(&vec![0; 9 << 20]).unwrap();
    sink.commit().unwrap();
    assert!(!server.log().iter().any(|line| line.starts_with("DELETE")));
}

#[test]
fn a_failed_part_aborts_the_upload() {
    let server = Server::new(|asked| {
        let (method, rest) = asked.line.split_once(' ').unwrap();
        match method {
            "HEAD" => reply("404 Not Found", "", ""),
            "POST" => reply("200 OK", "", "<R><UploadId>u</UploadId></R>"),
            "PUT" if rest.contains("partNumber=2") => error("403 No", "", "AccessDenied"),
            "PUT" => reply("200 OK", "etag: \"p\"\r\n", ""),
            "DELETE" => reply("204 No Content", "", ""),
            _ => error("404 Not Found", "", "NoSuchUpload"),
        }
    });
    let place = server.place();
    let mut sink = place
        .open_write(&at("s3://b/k"), &WriteOpts::default())
        .unwrap();
    let mut result = Ok(());
    for _ in 0..40 {
        result = sink.write_all(&vec![0; 1 << 20]);
        if result.is_err() {
            break;
        }
    }
    let e = result.map_err(Error::from).and_then(|()| sink.commit());
    assert_eq!(problem(e), Problem::NoAccess);
    let log = server.log();
    assert!(
        log.iter().any(|line| line == "DELETE /b/k?uploadId=u"),
        "{log:?}"
    );
    assert!(
        !log.iter()
            .any(|line| line.starts_with("POST /b/k?uploadId"))
    );
}

#[test]
fn many_are_deleted_one_by_one_where_there_is_no_other_way() {
    let server = Server::new(|asked| match asked.line.split(' ').next() {
        Some("POST") => error("501 Not Implemented", "", "NotImplemented"),
        Some("DELETE") if asked.line.ends_with("/kept") => {
            error("403 Forbidden", "", "AccessDenied")
        }
        _ => reply("204 No Content", "", ""),
    });
    let items = ["s3://b/a", "s3://b/kept", "s3://b/c"].map(at);
    let failed = server
        .place()
        .delete_many(
            &items,
            &Cancel::new(),
            &mut |_, _| ControlFlow::Continue(()),
        )
        .unwrap();
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0]
            .0
            .is_same(&at("s3://b/kept").with_conn(&bex_core::location::ConnId::new("test")))
    );
    assert_eq!(failed[0].1.kind(), ErrorKind::AccessDenied);
}

#[test]
fn a_whole_bucket_is_never_deleted() {
    let server = Server::new(|_| reply("204 No Content", "", ""));
    let place = server.place();
    for text in ["s3://b/", "s3://b"] {
        let items = [at("s3://b/a"), at(text)];
        let e = place
            .delete_many(
                &items,
                &Cancel::new(),
                &mut |_, _| ControlFlow::Continue(()),
            )
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Unsupported);
        assert!(place.delete(&at(text)).is_err());
    }
    assert_eq!(server.log().len(), 0);
}

#[test]
fn public_buckets_are_not_signed() {
    let server = Server::new(|asked| {
        assert_eq!(asked.header("authorization"), "");
        reply("200 OK", "", EMPTY_LIST)
    });
    let mut public = connection(server.port);
    public.sign_in = SignIn::None;
    let place = server.place_with(public, &[]);
    names(&place).unwrap();
    assert!(!place.caps().write && !place.caps().share_links);
    assert_eq!(
        problem(place.share_link(&at("s3://b/k"), Duration::from_secs(60), &Cancel::new())),
        Problem::NoSignIn
    );
}

#[test]
fn temporary_keys_send_their_token() {
    let server = Server::new(|asked| {
        assert_eq!(asked.header("x-amz-security-token"), "TOKEN");
        assert!(
            asked
                .header("authorization")
                .contains("x-amz-security-token")
        );
        error("400 Bad Request", "", "ExpiredToken")
    });
    let mut temporary = connection(server.port);
    temporary.sign_in = SignIn::Environment;
    let variables = [
        ("AWS_ACCESS_KEY_ID", "KEY"),
        ("AWS_SECRET_ACCESS_KEY", "secret"),
        ("AWS_SESSION_TOKEN", "TOKEN"),
    ];
    let place = server.place_with(temporary, &variables);
    assert_eq!(problem(names(&place)), Problem::SignInExpired);
    assert_eq!(server.log().len(), 1); // the same keys again would be pointless
}

#[test]
fn content_is_protected_by_hashes() {
    let server = Server::new(|asked| {
        assert_eq!(asked.header("content-md5"), "XUFAKrxLKna5cZ2REBfFkg==");
        assert_eq!(
            asked.header("x-amz-content-sha256"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(asked.header("content-type"), "text/plain");
        assert_eq!(asked.body, b"hello");
        reply("200 OK", "", "")
    });
    let place = server.place();
    let options = WriteOpts {
        replace: true,
        ..WriteOpts::default()
    };
    let mut sink = place.open_write(&at("s3://b/k.txt"), &options).unwrap();
    sink.write_all(b"hello").unwrap();
    sink.commit().unwrap();
    assert_eq!(server.log(), ["PUT /b/k.txt"]);
}

#[test]
fn an_upload_is_aborted_later_if_the_server_is_gone() {
    let aborts = AtomicU32::new(0);
    let server = Server::new(move |asked| {
        let method = asked.line.split(' ').next().unwrap();
        match method {
            "HEAD" => reply("404 Not Found", "", ""),
            "POST" => reply("200 OK", "", "<R><UploadId>u</UploadId></R>"),
            "PUT" => reply("200 OK", "etag: \"p\"\r\n", ""),
            "DELETE" if aborts.fetch_add(1, Relaxed) == 0 => Answer::Silence,
            "DELETE" => reply("204 No Content", "", ""),
            _ => error("404 Not Found", "", "NoSuchUpload"),
        }
    });
    let place = server.place();
    let mut sink = place
        .open_write(&at("s3://b/k"), &WriteOpts::default())
        .unwrap();
    sink.write_all(&vec![0; 17 << 20]).unwrap();
    let start = Instant::now();
    drop(sink);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    let end = Instant::now() + Duration::from_secs(10);
    let is_gone = || {
        server
            .log()
            .last()
            .is_some_and(|line| line.starts_with("GET /b/k?uploadId=u"))
    };
    while !is_gone() {
        assert!(Instant::now() < end, "{:?}", server.log());
        thread::sleep(Duration::from_millis(50));
    }
}
