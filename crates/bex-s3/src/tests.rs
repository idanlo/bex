//! What the client does when servers and networks misbehave, played by a server that follows a script.

use std::{
    collections::{BTreeSet, HashMap},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    ops::ControlFlow,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, WriteOpts},
    entry::{Entry, Kind},
    error::{Error, ErrorKind, Reason},
    job::{Cancel, Transit},
    location::{ConnId, Location},
};
use bex_platform::{MemorySecrets, Secret, Secrets};
use bex_settings::{Connection, DataFolder, Proxy, SignIn};
use percent_encoding::percent_decode_str;

use crate::{Place, Problem, S3, aws_files::Surroundings, wire::Stop};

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
    /// Sends this again and again, a byte every 50 ms.
    Drops(String),
    /// Takes its time.
    Late(Duration, Box<Answer>),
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
    s3: S3,
    port: u16,
    /// Method and path of everything that was asked.
    log: Arc<Mutex<Vec<String>>>,
    /// The headers that came with it.
    heads: Arc<Mutex<Vec<String>>>,
}

type Script = dyn Fn(&Asked) -> Answer + Send + Sync;

impl Server {
    fn new(script: impl Fn(&Asked) -> Answer + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let script: Arc<Script> = Arc::new(script);
        let seen = (log.clone(), heads.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (script, seen) = (script.clone(), seen.clone());
                thread::spawn(move || serve(stream.unwrap(), &*script, &seen.0, &seen.1));
            }
        });
        let folder = tempfile::tempdir().unwrap();
        let s3 = s3(&[], folder.path(), Arc::default());
        Self {
            s3,
            port,
            log,
            heads,
        }
    }

    /// A bucket `b` with some keys. Gives them out in pages of `page`, and refuses to delete those with `kept` in them.
    fn with_keys(keys: &[&str], page: usize) -> (Self, Arc<Mutex<BTreeSet<String>>>) {
        let keys: BTreeSet<String> = keys.iter().map(|key| (*key).to_owned()).collect();
        let keys = Arc::new(Mutex::new(keys));
        let bucket = keys.clone();
        let server = Self::new(move |asked| {
            let (method, rest) = asked.line.split_once(' ').unwrap();
            let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
            let decode = |text: &str| percent_decode_str(text).decode_utf8().unwrap().into_owned();
            let query: HashMap<&str, String> = query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(name, value)| (name, decode(value)))
                .collect();
            let mut keys = bucket.lock().unwrap();
            match method {
                "GET" => {
                    let folders = query.contains_key("delimiter");
                    list_keys(
                        &keys,
                        &query["prefix"],
                        folders,
                        query.get("continuation-token"),
                        page,
                    )
                }
                "DELETE" if path.contains("kept") => error("403 No", "", "AccessDenied"),
                "DELETE" => {
                    keys.remove(&decode(path.strip_prefix("/b/").unwrap()));
                    reply("204 No Content", "", "")
                }
                "POST" => {
                    let body = String::from_utf8(asked.body.clone()).unwrap();
                    if body.contains("&#x1;") || body.contains("disliked") {
                        return error("400 Bad Request", "", "MalformedXML");
                    }
                    let mut failed = String::new();
                    for key in body.split("<Key>").skip(1) {
                        let key = key.split("</Key>").next().unwrap();
                        if key.contains("kept") {
                            failed += &format!(
                                "<Error><Key>{key}</Key><Code>AccessDenied</Code><Message/></Error>"
                            );
                        } else {
                            keys.remove(key);
                        }
                    }
                    reply(
                        "200 OK",
                        "",
                        &format!("<DeleteResult>{failed}</DeleteResult>"),
                    )
                }
                _ => error("404 Not Found", "", "NoSuchKey"),
            }
        });
        (server, keys)
    }

    fn place(&self) -> Place {
        self.place_with(connection(self.port), &[])
    }

    fn place_with(&self, connection: Connection, variables: &[(&str, &str)]) -> Place {
        let folder = tempfile::tempdir().unwrap();
        let s3 = match variables {
            [] => self.s3.clone(),
            _ => s3(variables, folder.path(), Arc::default()),
        };
        s3.unsaved(&connection, Some(Secret::new("secret")))
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn s3(variables: &[(&str, &str)], folder: &Path, secrets: Arc<MemorySecrets>) -> S3 {
    let around = Surroundings::fake(variables, folder);
    S3::with(DataFolder::at(folder).store(), secrets, around, 0)
}

/// `ListObjectsV2`. The token is the last key or folder that was given out.
fn list_keys(
    keys: &BTreeSet<String>,
    prefix: &str,
    folders: bool,
    after: Option<&String>,
    page: usize,
) -> Answer {
    let mut items: Vec<(String, bool)> = Vec::new();
    for key in keys.iter().filter(|key| key.starts_with(prefix)) {
        let slash = key[prefix.len()..].find('/').filter(|_| folders);
        let item = match slash {
            Some(at) => (key[..prefix.len() + at + 1].to_owned(), true),
            None => (key.clone(), false),
        };
        if items.last() != Some(&item) {
            items.push(item);
        }
    }
    items.retain(|(item, _)| after.is_none_or(|after| item > after));
    let more = items.len() > page;
    items.truncate(page);
    let mut xml = String::from("<ListBucketResult><EncodingType>url</EncodingType>");
    for (item, is_folder) in &items {
        let name = crate::sign::encode_path(item);
        xml += &match is_folder {
            true => format!("<CommonPrefixes><Prefix>{name}</Prefix></CommonPrefixes>"),
            false => format!("<Contents><Key>{name}</Key><Size>1</Size></Contents>"),
        };
    }
    if more {
        let (last, _) = items.last().unwrap();
        xml += &format!(
            "<IsTruncated>true</IsTruncated><NextContinuationToken>{last}</NextContinuationToken>"
        );
    }
    reply("200 OK", "", &(xml + "</ListBucketResult>"))
}

fn serve(stream: TcpStream, script: &Script, log: &Mutex<Vec<String>>, heads: &Mutex<Vec<String>>) {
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
            heads.lock().unwrap().push(headers.to_owned());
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
        let mut answer = script(&asked);
        while let Answer::Late(time, then) = answer {
            thread::sleep(time);
            answer = *then;
        }
        match answer {
            Answer::Late(..) => {}
            Answer::Reply(text) => _ = out.write_all(text.as_bytes()),
            Answer::Break(text) => {
                _ = out.write_all(text.as_bytes());
                return;
            }
            Answer::Drops(text) => {
                for byte in text.as_bytes().chunks(1).cycle() {
                    if out.write_all(byte).is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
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

pub(crate) fn connection(port: u16) -> Connection {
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
        accepted: Vec::new(),
        fetched: Vec::new(),
        ask_at: Vec::new(),
        told: Vec::new(),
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
fn a_server_that_stays_busy_is_reported_until_it_is_over() {
    let busy = Arc::new(Mutex::new(true));
    let server = {
        let busy = busy.clone();
        Server::new(move |_| match *busy.lock().unwrap() {
            true => error("503 Slow Down", "", "SlowDown"),
            false => reply("200 OK", "", EMPTY_LIST),
        })
    };
    let folder = tempfile::tempdir().unwrap();
    let s3 = s3(&[], folder.path(), Arc::default());
    let saved = s3
        .save(connection(server.port), Some(&Secret::new("secret")))
        .unwrap();
    let told = Arc::new(Mutex::new(Vec::new()));
    let (sender, receiver) = std::sync::mpsc::channel();
    {
        let told = told.clone();
        s3.when_busy(Duration::from_millis(300), move |conn, busy| {
            told.lock().unwrap().push((conn.clone(), busy));
            _ = sender.send(());
        });
    }
    let list = |cancel: Cancel| {
        let (place, at) = (s3.place(&saved.location()).unwrap(), saved.location());
        thread::spawn(move || place.list(&at, &cancel, &mut |_| ControlFlow::Continue(())))
    };
    let patience = Duration::from_secs(5);
    let conn = saved.conn_id();

    // It ends because somebody gives up.
    let cancel = Cancel::new();
    let listing = list(cancel.clone());
    receiver.recv_timeout(patience).unwrap();
    assert_eq!(*told.lock().unwrap(), [(conn.clone(), true)]);
    cancel.cancel();
    assert!(listing.join().unwrap().unwrap_err().is_cancelled());
    let place = s3.place(&saved.location()).unwrap();
    assert_eq!(place.busy_for(), None);
    assert_eq!(told.lock().unwrap()[1..], [(conn.clone(), false)]);

    // And because it answers.
    receiver.recv_timeout(patience).unwrap();
    let listing = list(Cancel::new());
    receiver.recv_timeout(patience).unwrap();
    *busy.lock().unwrap() = false;
    listing.join().unwrap().unwrap();
    let both = [(conn.clone(), true), (conn, false)];
    assert_eq!(*told.lock().unwrap(), [both.clone(), both].concat());
}

#[test]
fn a_test_does_not_wait_until_a_server_has_time() {
    let server = Server::new(|_| error("503 Slow Down", "", "SlowDown"));
    let start = Instant::now();
    let refused = server
        .s3
        .test(&connection(server.port), None, &Cancel::new())
        .unwrap_err();
    assert_eq!(refused.problem, Problem::NoSignIn);
    let secret = Some(Secret::new("secret"));
    let refused = server
        .s3
        .test(&connection(server.port), secret, &Cancel::new())
        .unwrap_err();
    assert_eq!(refused.problem, Problem::Busy);
    assert_eq!(refused.error.code(), Some(503));
    let took = start.elapsed();
    assert!(took < Duration::from_secs(8), "{took:?}");
    // It was worth another try, though.
    assert!(server.log().len() > 1);
}

#[test]
fn a_test_ends_also_when_a_server_answers_bit_by_bit() {
    let server = Server::new(|_| Answer::Drops("HTTP/1.1 200 OK\r\n".into()));
    let place = server.place();
    let start = Instant::now();
    let stop = Stop::default().within(Duration::from_millis(600));
    let (fault, _) = place.test(&stop).unwrap_err();
    assert_eq!(fault.problem, Problem::TooSlow);
    let took = start.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
}

#[test]
fn an_address_with_a_bucket_in_it_is_no_list_of_buckets() {
    // What a server says to `GET /backups/`.
    let server = Server::new(|_| reply("200 OK", "", EMPTY_LIST));
    let everything = Connection {
        endpoint: Some(format!("http://127.0.0.1:{}/backups", server.port)),
        bucket: String::new(),
        ..connection(server.port)
    };
    let secret = Some(Secret::new("secret"));
    let refused = server.s3.test(&everything, secret, &Cancel::new());
    assert_eq!(refused.unwrap_err().problem, Problem::NotS3);
}

#[test]
fn a_link_needs_no_request_once_the_bucket_was_listed() {
    let server = Server::new(|_| reply("200 OK", "", EMPTY_LIST));
    let place = server.place();
    names(&place).unwrap();
    assert_eq!(server.log().len(), 1);
    for key in ["s3://b/k", "s3://b/folder/other"] {
        let link = place.share_link(&at(key), Duration::from_secs(60), &Cancel::new());
        assert!(link.unwrap().url.contains("X-Amz-Signature="));
    }
    assert_eq!(server.log().len(), 1, "{:?}", server.log());
}

#[test]
fn a_file_without_a_certificate_is_not_the_servers_fault() {
    use bex_settings::Trust;
    let folder = tempfile::tempdir().unwrap();
    let server = Server::new(|_| Answer::Silence);
    let with = |name: &str, content: Option<&[u8]>| {
        let path = folder.path().join(name);
        if let Some(content) = content {
            std::fs::write(&path, content).unwrap();
        }
        let connection = Connection {
            endpoint: Some(format!("https://127.0.0.1:{}", server.port)),
            trust: Trust::File(path),
            ..connection(server.port)
        };
        let secret = Some(Secret::new("secret"));
        let test = server.s3.test(&connection, secret, &Cancel::new());
        test.unwrap_err()
    };
    let missing = with("gone.pem", None);
    assert_eq!(missing.problem, Problem::NoCertificateFile);
    assert!(missing.text.contains("gone.pem"), "{}", missing.text);
    let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    for content in ["hello", "0 is how a real one begins", broken, ""] {
        let refused = with("not.pem", Some(content.as_bytes()));
        assert_eq!(refused.problem, Problem::NotACertificate, "{content}");
        assert!(refused.text.contains("not.pem"), "{}", refused.text);
    }
    assert_eq!(server.log().len(), 0);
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
    assert_eq!(problem(names(&place)), Problem::ConnectionRefused);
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

/// Whoever copies a file tries again as a whole, and shows that. Both being patient would add up to minutes.
#[test]
fn the_beginning_of_a_transfer_is_given_up_soon() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let server = Server::new(|_| Answer::Silence);
    let place = server.place_with(connection(port), &[]);
    let options = WriteOpts {
        replace: true,
        ..WriteOpts::default()
    };
    let download = || place.open_read(&at("s3://b/k"), None).map(drop);
    let small = || place.open_write(&at("s3://b/k"), &options)?.commit();
    let large = || {
        let mut sink = place.open_write(&at("s3://b/k"), &options)?;
        sink.write_all(&vec![0; 9 << 20]).map_err(Error::from)
    };
    let all: [&dyn Fn() -> Result<(), Error>; 3] = [&download, &small, &large];
    for work in all {
        let start = Instant::now();
        assert_eq!(problem(work()), Problem::ConnectionRefused);
        let took = start.elapsed();
        // On Windows it takes two seconds to be refused.
        assert!(took < Duration::from_secs(7), "{took:?}");
    }
}

#[test]
fn a_download_that_lost_its_server_says_so_while_it_tries_again() {
    let gone = Arc::new(Mutex::new(false));
    let server = {
        let gone = gone.clone();
        Server::new(move |asked| {
            match (asked.number, *gone.lock().unwrap()) {
            (0, _) => Answer::Break(
                "HTTP/1.1 206 P\r\netag: \"1\"\r\ncontent-length: 10\r\ncontent-range: bytes 0-9/10\r\n\r\n01234"
                    .into(),
            ),
            (_, true) => Answer::Break(String::new()),
            _ => reply(
                "206 P",
                "etag: \"1\"\r\ncontent-range: bytes 5-9/10\r\n",
                "56789",
            ),
        }
        })
    };
    let place = server.place();
    let mut reader = place.open_read(&at("s3://b/k"), None).unwrap();
    let mut buffer = [0; 5];
    reader.read_exact(&mut buffer).unwrap();
    assert!(!place.is_out_of_reach());
    *gone.lock().unwrap() = true;
    let rest = thread::spawn(move || {
        let mut rest = String::new();
        reader.read_to_string(&mut rest).map(|_| rest)
    });
    let end = Instant::now() + Duration::from_secs(5);
    while !place.is_out_of_reach() {
        assert!(Instant::now() < end, "nobody says so");
        thread::sleep(Duration::from_millis(5));
    }
    *gone.lock().unwrap() = false;
    assert_eq!(rest.join().unwrap().unwrap(), "56789");
    assert!(!place.is_out_of_reach());
}

fn wait_for(what: &str, mut is_so: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !is_so() {
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn what_is_fetched_ahead_is_on_its_way() {
    const ALL: usize = 24 << 20;
    let server = Server::new(|asked| {
        let range = asked.header("range").strip_prefix("bytes=").unwrap();
        let (from, to) = range.split_once('-').unwrap();
        let from: usize = from.parse().unwrap();
        let to = to.parse().unwrap_or(ALL - 1);
        reply(
            "206 P",
            &format!("etag: \"1\"\r\ncontent-range: bytes {from}-{to}/{ALL}\r\n"),
            &"x".repeat(to + 1 - from),
        )
    });
    let place = server.place();
    let transit = Transit::default();
    for reads_all in [true, false] {
        let mut reader = transit
            .watch(|| place.open_read(&at("s3://b/k"), Some(0..ALL as u64)))
            .unwrap();
        let mut start = vec![0; 9 << 20];
        reader.read_exact(&mut start).unwrap();
        // The first 16 MiB come in one stream, which is only as fast as it is read.
        wait_for("nothing is fetched ahead", || transit.get() == 8 << 20);
        if reads_all {
            let rest = std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
            assert_eq!(rest, 15 << 20);
            assert_eq!(transit.get(), 0);
        }
        drop(reader);
        wait_for("something is left", || transit.get() == 0);
    }
}

#[test]
fn what_is_written_and_not_sent_is_on_its_way() {
    let options = WriteOpts {
        replace: true,
        ..WriteOpts::default()
    };
    let transit = Transit::default();
    // Nobody reads, so little more than the head leaves this machine.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || listener.incoming().collect::<Vec<_>>());
    let server = Server::new(|asked| match &asked.line[..4] {
        "POST" if !asked.line.contains("uploadId") => {
            reply("200 OK", "", "<R><UploadId>u</UploadId></R>")
        }
        "POST" => reply("200 OK", "", "<R><ETag>\"1-2\"</ETag></R>"),
        _ => reply("200 OK", "etag: \"1\"\r\n", ""),
    });
    let place = server.place_with(connection(port), &[]);
    let cancel = Cancel::new();
    thread::scope(|scope| {
        let upload = scope.spawn(|| {
            transit.watch(|| {
                cancel.watch(|| {
                    let mut sink = place.open_write(&at("s3://b/k"), &options)?;
                    sink.write_all(&vec![0; 7 << 20])?;
                    sink.commit()
                })
            })
        });
        wait_for("nothing was written", || transit.get() < 0);
        thread::sleep(Duration::from_millis(300));
        let way = transit.get();
        assert!((-(7 << 20)..-(3 << 20)).contains(&way), "{way}");
        cancel.cancel();
        assert!(upload.join().unwrap().is_err());
    });
    assert_eq!(transit.get(), 0);

    let place = server.place();
    let mut sink = transit
        .watch(|| place.open_write(&at("s3://b/k"), &options))
        .unwrap();
    sink.write_all(&vec![0; 9 << 20]).unwrap();
    wait_for("the first part didn't arrive", || {
        transit.get() == -(1 << 20)
    });
    sink.commit().unwrap();
    assert_eq!(transit.get(), 0);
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

/// What `complete` meets in [`upload_of_two_parts`].
#[derive(Clone, Copy)]
struct Complete {
    /// The first one is carried out, but its answer gets lost.
    is_lost: bool,
    /// What the next one is told.
    refusal: (&'static str, &'static str),
    /// The ETag of what is there afterwards.
    there: &'static str,
}

/// Uploads 9 MiB in two parts, whose MD5s are those of "hello" and "world". Returns what the server was asked, too.
fn upload_of_two_parts(replace: bool, complete: Complete) -> (Result<(), Error>, Vec<String>) {
    let completed = AtomicU32::new(0);
    let server = Server::new(move |asked| {
        let (method, rest) = asked.line.split_once(' ').unwrap();
        match method {
            "HEAD" if completed.load(Relaxed) == 0 => reply("404 Not Found", "", ""),
            "HEAD" => Answer::Reply(format!(
                "HTTP/1.1 200 OK\r\netag: \"{}\"\r\ncontent-length: 9437184\r\n\r\n",
                complete.there
            )),
            "PUT" if rest.contains("partNumber=1") => reply(
                "200 OK",
                "etag: \"5d41402abc4b2a76b9719d911017c592\"\r\n",
                "",
            ),
            "PUT" => reply(
                "200 OK",
                "etag: \"7d793037a0760186574b0282f2f435e7\"\r\n",
                "",
            ),
            "POST" if !rest.contains("uploadId") => {
                reply("200 OK", "", "<R><UploadId>u</UploadId></R>")
            }
            "POST" if completed.fetch_add(1, Relaxed) == 0 && complete.is_lost => {
                Answer::Break(String::new())
            }
            "POST" => error(complete.refusal.0, "", complete.refusal.1),
            "DELETE" => reply("204 No Content", "", ""),
            _ => error("404 Not Found", "", "NoSuchUpload"),
        }
    });
    let options = WriteOpts {
        replace,
        ..WriteOpts::default()
    };
    let place = server.place();
    let mut sink = place.open_write(&at("s3://b/k"), &options).unwrap();
    sink.write_all(&vec![0; 9 << 20]).unwrap();
    (sink.commit(), server.log())
}

const OURS: &str = "065947336a2f2a95ba8899f3675c3be6-2";
const SOMEBODY_ELSES: &str = "165947336a2f2a95ba8899f3675c3be6-2";
const GONE: (&str, &str) = ("404 Not Found", "NoSuchUpload");
const TAKEN: (&str, &str) = ("412 Precondition Failed", "PreconditionFailed");

fn aborts(log: &[String]) -> usize {
    log.iter()
        .filter(|line| *line == "DELETE /b/k?uploadId=u")
        .count()
}

#[test]
fn an_upload_that_got_through_unheard_counts() {
    // The server puts the parts together, but the answer gets lost. The second time there is no such upload, or the
    // object is in its own way.
    for (replace, refusal) in [(true, GONE), (false, GONE), (false, TAKEN)] {
        let (result, log) = upload_of_two_parts(
            replace,
            Complete {
                is_lost: true,
                refusal,
                there: OURS,
            },
        );
        result.unwrap();
        assert_eq!(aborts(&log), 0, "{log:?}");
    }
}

#[test]
fn a_refused_upload_is_never_taken_for_a_success() {
    let check = |replace, is_lost, refusal, there, expected| {
        let complete = Complete {
            is_lost,
            refusal,
            there,
        };
        let (result, log) = upload_of_two_parts(replace, complete);
        assert_eq!(problem(result), expected);
        assert_eq!(aborts(&log), 1, "{log:?}");
    };
    // Somebody was faster, with an object of the same size and as many parts.
    check(false, false, TAKEN, SOMEBODY_ELSES, Problem::AlreadyExists);
    // Even with the same content: the promise was to make a new one.
    check(false, false, TAKEN, OURS, Problem::AlreadyExists);
    // Our first try may have got through, but what is there isn't ours.
    check(false, true, TAKEN, SOMEBODY_ELSES, Problem::AlreadyExists);
    check(true, true, GONE, SOMEBODY_ELSES, Problem::NotFound);
    // Somebody threw our parts away, and the old object is still there.
    check(true, false, GONE, SOMEBODY_ELSES, Problem::NotFound);
}

#[test]
fn small_objects_are_not_taken_for_ours_either() {
    let upload = |is_lost: bool, there: &'static str| {
        let server = Server::new(move |asked| match asked.line.split(' ').next() {
            Some("HEAD") if asked.number == 0 => reply("404 Not Found", "", ""),
            Some("HEAD") => reply("200 OK", &format!("etag: \"{there}\"\r\n"), ""),
            _ if asked.number == 1 && is_lost => Answer::Break(String::new()),
            _ => error(TAKEN.0, "", TAKEN.1),
        });
        let place = server.place();
        let mut sink = place
            .open_write(&at("s3://b/k"), &WriteOpts::default())
            .unwrap();
        sink.write_all(b"hello").unwrap();
        sink.commit()
    };
    let ours = "5d41402abc4b2a76b9719d911017c592";
    upload(true, ours).unwrap();
    assert_eq!(problem(upload(false, ours)), Problem::AlreadyExists);
    let other = "7d793037a0760186574b0282f2f435e7";
    assert_eq!(problem(upload(true, other)), Problem::AlreadyExists);
}

#[test]
fn starting_and_completing_an_upload_can_be_cancelled() {
    /// Uploads to a server that says nothing for a while to requests that `slow` picks.
    fn check(slow: fn(&str) -> bool, answer: fn() -> Answer) -> Vec<String> {
        let server = Server::new(move |asked| {
            let (method, rest) = asked.line.split_once(' ').unwrap();
            match method {
                "POST" if slow(rest) => Answer::Late(Duration::from_millis(700), answer().into()),
                "POST" => reply("200 OK", "", "<R><UploadId>u</UploadId></R>"),
                "PUT" => reply("200 OK", "etag: \"p\"\r\n", ""),
                "DELETE" => reply("204 No Content", "", ""),
                _ => error("404 Not Found", "", "NoSuchUpload"),
            }
        });
        let place = server.place();
        let cancel = Cancel::new();
        let (result, late) = cancelled_after(&cancel, || {
            cancel.watch(|| {
                let mut sink = place.open_write(&at("s3://b/k"), &WriteOpts::default())?;
                sink.write_all(&vec![0; 9 << 20])?;
                sink.commit()
            })
        });
        assert!(result.unwrap_err().is_cancelled());
        assert!(late < Duration::from_millis(250), "{late:?}");
        assert!(server.s3.settle(Duration::from_secs(10)));
        server.log()
    }
    // The id comes when nobody waits for it any more. Its upload goes all the same.
    let begin = |rest: &str| rest.ends_with("?uploads=");
    let log = check(begin, || {
        reply("200 OK", "", "<R><UploadId>u</UploadId></R>")
    });
    assert_eq!(aborts(&log), 1, "{log:?}");
    // Begun once and not again, or there would be one that nobody knows.
    let begun = log
        .iter()
        .filter(|line| line.ends_with("?uploads="))
        .count();
    assert_eq!(begun, 1, "{log:?}");

    // The parts were put together after all. What is there now is complete, and stays.
    let complete = |rest: &str| rest.contains("uploadId");
    let log = check(complete, || reply("200 OK", "", "<R/>"));
    assert_eq!(aborts(&log), 0, "{log:?}");
    assert!(!log.iter().any(|line| line == "DELETE /b/k"), "{log:?}");
    // Or not.
    let log = check(complete, || error("403 No", "", "AccessDenied"));
    assert_eq!(aborts(&log), 1, "{log:?}");
}

#[test]
fn a_copy_can_be_cancelled() {
    let server = Server::new(|asked| match asked.line.as_str() {
        "HEAD /b/from" => reply("200 OK", "", ""),
        line if line.starts_with("HEAD") => reply("404 Not Found", "", ""),
        _ => Answer::Silence,
    });
    let place = server.place();
    let cancel = Cancel::new();
    let (result, late) = cancelled_after(&cancel, || {
        let (from, to) = (at("s3://b/from"), at("s3://b/to"));
        place.copy_native(
            &from,
            &to,
            true,
            &cancel,
            &mut |_| ControlFlow::Continue(()),
        )
    });
    assert!(result.unwrap_err().is_cancelled());
    assert!(late < Duration::from_millis(250), "{late:?}");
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
    let mut gone = 0;
    let failed = server
        .place()
        .delete_many(&items, &Cancel::new(), &mut |count, _| {
            gone += count;
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!((failed.len(), gone), (1, 2));
    assert!(
        failed[0]
            .0
            .is_same(&at("s3://b/kept").with_conn(&ConnId::new("test")))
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
            .delete_many(&items, &Cancel::new(), &mut |_, _| {
                panic!("nothing is deleted")
            })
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

/// Everything below a place: the key of each folder, and the names in it.
fn walk(place: &Place, top: &str) -> Vec<(String, Vec<String>)> {
    let mut found = Vec::new();
    let collect = &mut |folder: &Arc<Location>, items: Result<Vec<Entry>, Error>| {
        let names = items.unwrap().into_iter().map(|e| {
            let slash = if e.kind == Kind::Folder { "+" } else { "" };
            format!("{}{slash}", e.name.display())
        });
        found.push((folder.to_string(), names.collect()));
        ControlFlow::Continue(())
    };
    place.walk(&at(top), &Cancel::new(), collect).unwrap();
    found
}

#[test]
fn folders_without_a_name_are_shown_and_lead_somewhere() {
    let keys = [
        "/root.txt",
        "docs///deep.txt",
        "docs//hidden1.txt",
        "docs//hidden2.txt",
        "docs/ok.txt",
    ];
    let (server, left) = Server::with_keys(&keys, 1000);
    let place = server.place();
    let list = |at: &Location| {
        let mut all = Vec::new();
        place
            .list(at, &Cancel::new(), &mut |batch| {
                all.extend(batch);
                ControlFlow::Continue(())
            })
            .unwrap();
        all
    };
    let names = |entries: &[Entry]| -> Vec<String> {
        entries
            .iter()
            .map(|e| e.name.display().into_owned())
            .collect()
    };
    assert_eq!(names(&list(&at("s3://b/"))), ["/", "docs"]);
    let docs = list(&at("s3://b/docs/"));
    assert_eq!(names(&docs), ["/", "ok.txt"]);
    // Opened like any other, by its name and by its address.
    let nameless = at("s3://b/docs/")
        .child(&docs[0].name, docs[0].kind)
        .unwrap();
    assert_eq!(nameless, at("s3://b/docs//"));
    assert_eq!(names(&list(&nameless)), ["/", "hidden1.txt", "hidden2.txt"]);
    let entry = place.stat(&nameless).unwrap();
    assert_eq!(
        (entry.kind, entry.name.display().as_ref()),
        (Kind::Folder, "/")
    );
    let taken = place.create_dir(&nameless).unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::AlreadyExists);

    // Whoever follows the listing finds every key that deleting the folder removes.
    let mut seen = Vec::new();
    let mut folders = vec![at("s3://b/")];
    while let Some(folder) = folders.pop() {
        for entry in list(&folder) {
            let item = folder.child(&entry.name, entry.kind).unwrap();
            match entry.kind {
                Kind::Folder => folders.push(item),
                _ => seen.push(item.to_string()),
            }
        }
    }
    seen.sort();
    assert_eq!(seen, keys.map(|key| format!("s3://b/{key}")));
    place
        .delete_many(&[nameless], &Cancel::new(), &mut |_, _| {
            ControlFlow::Continue(())
        })
        .unwrap();
    let left: Vec<_> = left.lock().unwrap().iter().cloned().collect();
    assert_eq!(left, ["/root.txt", "docs/ok.txt"]);
}

#[test]
fn a_walk_goes_through_every_folder() {
    let keys = [
        "top/",
        "top/a.txt",
        "top/b/",
        "top/b/1",
        "top/b/c/d/2",
        "top/b/c/d/3",
        "top/b/e",
        "top/b//4",
        "top/z",
        "topmost",
    ];
    let expected = |text: &str| -> Vec<(String, Vec<String>)> {
        text.split_whitespace()
            .map(|part| {
                let (folder, names) = part.split_once('=').unwrap();
                let names = names.split(',').map(str::to_owned).collect();
                (format!("s3://b/top/{folder}"), names)
            })
            .collect()
    };
    let whole = "=a.txt,b+ b/=/+ b//=4 b/=1,c+ b/c/=d+ b/c/d/=2,3 b/=e =z";
    let (server, _) = Server::with_keys(&keys, 1000);
    assert_eq!(walk(&server.place(), "s3://b/top/"), expected(whole));
    // Pages end anywhere. No folder comes twice, and nothing gets lost.
    for page in 1..keys.len() {
        let (server, _) = Server::with_keys(&keys, page);
        let mut all: Vec<_> = walk(&server.place(), "s3://b/top/")
            .into_iter()
            .flat_map(|(folder, names)| names.into_iter().map(move |n| (folder.clone(), n)))
            .collect();
        let mut whole: Vec<_> = expected(whole)
            .into_iter()
            .flat_map(|(folder, names)| names.into_iter().map(move |n| (folder.clone(), n)))
            .collect();
        all.sort();
        whole.sort();
        assert_eq!(all, whole, "pages of {page}");
    }
    // Stopping in the middle.
    let mut calls = 0;
    let stop = &mut |_: &Arc<Location>, _| {
        calls += 1;
        ControlFlow::Break(())
    };
    let place = server.place();
    place
        .walk(&at("s3://b/top/"), &Cancel::new(), stop)
        .unwrap();
    assert_eq!(calls, 1);
}

#[test]
fn a_listing_that_goes_in_circles_ends() {
    let server = Server::new(|_| {
        reply(
            "200 OK",
            "",
            "<R><Contents><Key>x</Key></Contents><IsTruncated>true</IsTruncated>\
             <NextContinuationToken>same</NextContinuationToken></R>",
        )
    });
    assert_eq!(problem(names(&server.place())), Problem::NotS3);
    assert_eq!(server.log().len(), 2);
}

#[test]
fn a_reason_is_found_wherever_the_first_request_is_a_head() {
    // As S3 does it: an expired token is a 400, and an answer to HEAD has no body to say so.
    let server = Server::new(|asked| match asked.line.split(' ').next() {
        Some("HEAD") => reply("400 Bad Request", "", ""),
        _ => error("400 Bad Request", "", "ExpiredToken"),
    });
    let place = server.place();
    let upload = |size: usize| {
        let mut sink = place.open_write(&at("s3://b/k"), &WriteOpts::default())?;
        sink.write_all(&vec![0; size])?;
        sink.commit()
    };
    assert_eq!(problem(upload(10)), Problem::SignInExpired);
    assert_eq!(problem(upload(9 << 20)), Problem::SignInExpired);
    let copy = place.copy_native(
        &at("s3://b/k"),
        &at("s3://b/to"),
        false,
        &Cancel::new(),
        &mut |_| ControlFlow::Continue(()),
    );
    let error_of_copy = copy.unwrap_err();
    assert_eq!(error_of_copy.reason(), Some(Reason::SessionExpired));
    let link = place.share_link(&at("s3://b/k"), Duration::from_secs(60), &Cancel::new());
    assert_eq!(problem(link), Problem::SignInExpired);

    // The same for a region that only a body names.
    let server = Server::new(|asked| {
        let is_right = asked.header("authorization").contains("/eu-central-1/s3/");
        match asked.line.split(' ').next() {
            Some("HEAD") if is_right => reply("404 Not Found", "", ""),
            Some("HEAD") => reply("400 Bad Request", "", ""),
            _ if is_right => reply("200 OK", "", EMPTY_LIST),
            _ => reply(
                "400 Bad Request",
                "",
                "<Error><Code>AuthorizationHeaderMalformed</Code><Region>eu-central-1</Region></Error>",
            ),
        }
    });
    let place = server.place();
    let mut sink = place
        .open_write(&at("s3://b/k"), &WriteOpts::default())
        .unwrap();
    sink.write_all(b"x").unwrap();
    sink.commit().unwrap();
    assert_eq!(server.log().last().unwrap(), "PUT /b/k");
}

#[test]
fn the_clock_is_not_blamed_for_what_nobody_signed() {
    let date = "date: Thu, 24 Dec 2020 08:15:00 GMT\r\n";
    let server = Server::new(move |_| error("403 Forbidden", date, "AccessDenied"));
    let mut public = connection(server.port);
    public.sign_in = SignIn::None;
    let place = server.place_with(public, &[]);
    assert_eq!(problem(names(&place)), Problem::NoAccess);
}

#[test]
fn one_odd_key_does_not_keep_the_others() {
    let mut keys: Vec<String> = (0..50).map(|n| format!("x/{n}")).collect();
    for odd in [
        "x/ctl\u{1}x",
        "x/disliked",
        "x/kept/1",
        "x/kept/",
        "x/",
        "x/f/",
    ] {
        keys.push(odd.into());
    }
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let (server, left) = Server::with_keys(&keys, 1000);
    let (mut gone, mut last) = (0, None);
    let failed = server
        .place()
        .delete_many(&[at("s3://b/x/")], &Cancel::new(), &mut |count, at| {
            (gone, last) = (gone + count, Some(at.clone()));
            ControlFlow::Continue(())
        })
        .unwrap();
    // What can't be deleted stays, with the folders above it, and is the only thing that is reported.
    let failed: Vec<_> = failed.iter().map(|(at, _)| at.to_string()).collect();
    assert_eq!(failed, ["s3://b/x/kept/1"]);
    let left: Vec<_> = left.lock().unwrap().iter().cloned().collect();
    assert_eq!(left, ["x/", "x/kept/", "x/kept/1"]);
    assert_eq!(gone, 53);
    assert!(last.is_some());
}

#[test]
fn deleting_stops_when_the_progress_says_so() {
    let keys: Vec<String> = (0..5000).map(|n| format!("x/{n:04}")).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let (server, left) = Server::with_keys(&keys, 1000);
    let result = server
        .place()
        .delete_many(&[at("s3://b/x/")], &Cancel::new(), &mut |_, _| {
            ControlFlow::Break(())
        });
    assert!(result.unwrap_err().is_cancelled());
    let left = left.lock().unwrap().len();
    assert!(left < 5000, "some were gone when it was asked");
}

#[test]
fn only_the_version_that_was_asked_for() {
    let server = Server::new(|asked| match asked.header("if-match") {
        "\"new\"" | "" => reply("200 OK", "etag: \"new\"\r\n", "content"),
        _ => error("412 Precondition Failed", "", "PreconditionFailed"),
    });
    let place = server.place();
    let read = |version: &str| {
        let mut text = String::new();
        place
            .open_version(&at("s3://b/k"), version, Some(0..100))?
            .read_to_string(&mut text)?;
        Ok(text)
    };
    let changed: Result<_, Error> = read("old");
    assert_eq!(changed.unwrap_err().kind(), ErrorKind::Changed);
    assert_eq!(read("new").unwrap(), "content");
    // One that doesn't know the condition sends whatever it has.
    let server = Server::new(|_| reply("200 OK", "etag: \"new\"\r\n", "content"));
    let result = server.place().open_version(&at("s3://b/k"), "old", None);
    assert_eq!(result.err().unwrap().kind(), ErrorKind::Changed);
}

#[test]
fn passwords_of_proxies_are_secrets_too() {
    let folder = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let s3 = s3(&[], folder.path(), secrets.clone());
    let store = DataFolder::at(folder.path()).store::<bex_settings::Connections>();
    drop(store);
    // A proxy that says who came.
    let proxy = Server::new(|asked| {
        error(
            "407 Proxy Authentication Required",
            "",
            asked.header("proxy-authorization"),
        )
    });
    let with = |address: String| Connection {
        id: String::new(),
        name: "office".into(),
        proxy: Proxy::Url(address),
        endpoint: Some("https://s3.example".into()),
        ..connection(1)
    };
    let port = proxy.port;
    let typed = with(format!("http://me:hunter2@127.0.0.1:{port}"));
    let saved = s3.save(typed, Some(&Secret::new("secret"))).unwrap();
    assert_eq!(
        saved.proxy,
        Proxy::Url(format!("http://me@127.0.0.1:{port}"))
    );
    let name = format!("s3/{}/proxy", saved.id);
    let password = || secrets.get(&name).unwrap().map(|s| s.reveal().to_owned());
    assert_eq!(password().as_deref(), Some("hunter2"));
    assert!(!format!("{:?}", s3.connections()).contains("hunter2"));

    // It is used when it is needed.
    let place = s3.place(&saved.location()).unwrap();
    assert_eq!(problem(place.stat(&saved.location())), Problem::Proxy);
    let headers = proxy.heads.lock().unwrap().concat();
    assert!(headers.contains("Basic bWU6aHVudGVyMg=="), "{headers}"); // me:hunter2

    // It stays when something else changes, and goes with its proxy or its connection.
    let mut renamed = saved.clone();
    renamed.name = "home".into();
    let renamed = s3.save(renamed, None).unwrap();
    assert_eq!(password().as_deref(), Some("hunter2"));
    let mut moved = renamed.clone();
    moved.proxy = Proxy::Url("http://me@elsewhere:80".into());
    let moved = s3.save(moved, None).unwrap();
    assert_eq!(password(), None, "it was not for that one");
    s3.save(
        Connection {
            proxy: Proxy::Url("http://me:again@elsewhere:80".into()),
            ..moved.clone()
        },
        None,
    )
    .unwrap();
    assert_eq!(password().as_deref(), Some("again"));
    s3.remove(&moved.conn_id()).unwrap();
    assert_eq!(password(), None);
}

#[test]
fn an_endpoint_has_no_password() {
    let folder = tempfile::tempdir().unwrap();
    let s3 = s3(&[], folder.path(), Arc::default());
    let mut bad = connection(1);
    bad.endpoint = Some("https://root:pw123@minio.corp".into());
    let refused = s3.save(bad.clone(), None).unwrap_err();
    assert_eq!(Problem::of(&refused), Some(Problem::Settings));
    assert!(s3.connections().connections.is_empty());
    let tested = s3.test(&bad, None, &Cancel::new()).unwrap_err();
    let shown = format!(
        "{tested:?}, {}",
        Problem::NoAnswer.explain(&bad, "b", crate::Action::List)
    );
    assert!(
        shown.contains("minio.corp") && !shown.contains("pw123"),
        "{shown}"
    );
}

#[test]
fn a_connection_for_all_buckets_finds_its_own() {
    let server = Server::new(|_| {
        reply(
            "200 OK",
            "",
            "<ListAllMyBucketsResult><Buckets><Bucket><Name>one</Name></Bucket>\
             <Bucket><Name>two</Name></Bucket></Buckets></ListAllMyBucketsResult>",
        )
    });
    let folder = tempfile::tempdir().unwrap();
    let s3 = s3(&[], folder.path(), Arc::default());
    let add = |name: &str, bucket: &str| {
        let new = Connection {
            id: String::new(),
            name: name.into(),
            bucket: bucket.into(),
            ..connection(server.port)
        };
        s3.save(new, Some(&Secret::new("secret"))).unwrap()
    };
    let typed = at("s3://two/docs/");
    let resolved = || match s3.resolve(&typed) {
        Location::S3 { conn, .. } => conn,
        other => panic!("{other}"),
    };
    assert!(resolved().is_unresolved());
    // The only one there is gets it, also when nobody looked yet.
    let first = add("first", "");
    assert_eq!(resolved(), first.conn_id());
    // With another one it depends on what they have.
    let second = add("second", "");
    assert!(resolved().is_unresolved(), "it can be either");
    let place = s3.place(&first.location()).unwrap();
    place
        .page(&first.location(), "", 1000, None, &Cancel::new())
        .unwrap();
    assert_eq!(resolved(), first.conn_id());
    let place = s3.place(&second.location()).unwrap();
    place
        .page(&second.location(), "", 1000, None, &Cancel::new())
        .unwrap();
    assert!(resolved().is_unresolved(), "both have it");
    // One for exactly this bucket comes first.
    let own = add("own", "two");
    assert_eq!(resolved(), own.conn_id());
}

#[test]
fn errors_say_why() {
    let of = |code: &'static str, status: &'static str| {
        let server = Server::new(move |_| error(status, "", code));
        let e = names(&server.place()).unwrap_err();
        (e.kind(), e.reason(), e.code())
    };
    for (code, reason) in [
        ("InvalidAccessKeyId", Reason::WrongKey),
        ("SignatureDoesNotMatch", Reason::WrongSecret),
        ("ExpiredToken", Reason::SessionExpired),
        ("NoSuchBucket", Reason::NoSuchBucket),
        ("InvalidObjectState", Reason::Archived),
    ] {
        let expected = (reason.kind(), Some(reason), Some(403));
        assert_eq!(of(code, "403 Forbidden"), expected, "{code}");
    }
    assert_eq!(
        of("AccessDenied", "403 Forbidden"),
        (ErrorKind::AccessDenied, None, Some(403))
    );
}
