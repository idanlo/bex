//! Accepting a server's certificate, against real servers in this process that nobody trusts.
//!
//! Runs on the Mac with its own TLS, and on Windows with SChannel (`cargo test --no-run --target …` makes the exe).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    ops::ControlFlow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
};

use bex_core::{backend::Backend as _, error::Error, job::Cancel, location::Location};
use bex_platform::{MemorySecrets, Secret};
use bex_s3::{Cause, Problem, S3, ServerCertificate};
use bex_settings::{Connection, DataFolder, SignIn};
use native_tls::{Certificate, Identity, Protocol, TlsAcceptor};

const FIRST: (&[u8], &[u8]) = (
    include_bytes!("data/first.pem"),
    include_bytes!("data/first.key"),
);
const SECOND: (&[u8], &[u8]) = (
    include_bytes!("data/second.pem"),
    include_bytes!("data/second.key"),
);

/// A server that shows one of two certificates, and writes down what it is asked.
struct Server {
    port: u16,
    /// Shows the second certificate instead of the first.
    second: Arc<AtomicBool>,
    /// Shows the first certificate and has only the key of the second.
    impostor: Arc<AtomicBool>,
    /// Closes each connection after one answer.
    closes: Arc<AtomicBool>,
    connections: Arc<AtomicUsize>,
    /// The heads of all requests, as they came out of the encryption.
    requests: Arc<Mutex<Vec<String>>>,
}

/// Puts one certificate in the place of another, on its way to the client. They are of the same length.
struct Swap {
    stream: TcpStream,
    from: Vec<u8>,
    to: Vec<u8>,
}

impl Read for Swap {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buffer)
    }
}

impl Write for Swap {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut bytes = bytes.to_vec();
        let at = bytes
            .windows(self.from.len())
            .position(|part| part == self.from);
        if let Some(at) = at {
            bytes[at..at + self.to.len()].copy_from_slice(&self.to);
        }
        self.stream.write_all(&bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn der(pem: &[u8]) -> Vec<u8> {
    Certificate::from_pem(pem).unwrap().to_der().unwrap()
}

const LISTING: &str = "<ListBucketResult><IsTruncated>false</IsTruncated>\
    <Contents><Key>a.txt</Key><Size>1</Size></Contents></ListBucketResult>";

/// One at a time: macOS crashes now and then when two threads import their first key together.
fn identity(pem: &[u8], key: &[u8]) -> native_tls::Result<Identity> {
    static KEYS: Mutex<()> = Mutex::new(());
    let _alone = KEYS.lock();
    Identity::from_pkcs8(pem, key)
}

impl Server {
    /// With the newest TLS that both sides have.
    fn new() -> Self {
        Self::with(None)
    }

    /// `most` is the newest version of TLS that it speaks.
    fn with(most: Option<Protocol>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            second: Arc::default(),
            impostor: Arc::default(),
            closes: Arc::default(),
            connections: Arc::default(),
            requests: Arc::default(),
        };
        // The certificate is only visible on the wire up to TLS 1.2.
        let acceptor = |(pem, key), most| {
            let identity = identity(pem, key).unwrap();
            let mut builder = TlsAcceptor::builder(identity);
            Arc::new(builder.max_protocol_version(most).build().unwrap())
        };
        let old = Some(Protocol::Tlsv12);
        let (first, second, false_one) = (
            acceptor(FIRST, most),
            acceptor(SECOND, most),
            acceptor(SECOND, old),
        );
        let (shows_second, impostor) = (server.second.clone(), server.impostor.clone());
        let (connections, requests) = (server.connections.clone(), server.requests.clone());
        let closes = server.closes.clone();
        let (theirs, own) = (der(FIRST.0), der(SECOND.0));
        assert_eq!(theirs.len(), own.len());
        thread::spawn(move || {
            for stream in listener.incoming() {
                connections.fetch_add(1, SeqCst);
                let is_false = impostor.load(SeqCst);
                let acceptor = match (is_false, shows_second.load(SeqCst)) {
                    (true, _) => false_one.clone(),
                    (_, true) => second.clone(),
                    _ => first.clone(),
                };
                let stream = Swap {
                    stream: stream.unwrap(),
                    from: if is_false { own.clone() } else { vec![0; 9999] },
                    to: theirs.clone(),
                };
                let (requests, closes) = (requests.clone(), closes.clone());
                thread::spawn(move || {
                    // Whoever refuses the certificate hangs up here.
                    let Ok(mut stream) = acceptor.accept(stream) else {
                        return;
                    };
                    loop {
                        let mut head = Vec::new();
                        let mut byte = [0];
                        while !head.ends_with(b"\r\n\r\n") {
                            match stream.read(&mut byte) {
                                Ok(1) => head.push(byte[0]),
                                _ => return,
                            }
                        }
                        let head = String::from_utf8_lossy(&head).into_owned();
                        requests.lock().unwrap().push(head);
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{LISTING}",
                            LISTING.len()
                        );
                        if stream.write_all(answer.as_bytes()).is_err() || closes.load(SeqCst) {
                            return;
                        }
                    }
                });
            }
        });
        server
    }

    fn connection(&self) -> Connection {
        Connection {
            id: "nas".into(),
            name: "NAS".into(),
            endpoint: Some(format!("https://127.0.0.1:{}", self.port)),
            region: "us-east-1".into(),
            bucket: "b".into(),
            prefix: String::new(),
            sign_in: SignIn::AccessKey("KEYID".into()),
            addressing: Default::default(),
            trust: Default::default(),
            accepted: Vec::new(),
            fetched: Vec::new(),
            ask_at: Vec::new(),
            told: Vec::new(),
            proxy: Default::default(),
        }
    }

    fn requests(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

struct Bex {
    s3: S3,
    folder: tempfile::TempDir,
    secrets: Arc<MemorySecrets>,
}

impl Bex {
    fn new(connection: Connection) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let s3 = S3::new(DataFolder::at(folder.path()).store(), secrets.clone());
        s3.save(connection, Some(&Secret::new("top-secret")))
            .unwrap();
        Self {
            s3,
            folder,
            secrets,
        }
    }

    fn at(&self) -> Location {
        self.s3.connections().connections[0].location()
    }

    fn list(&self) -> Result<usize, Error> {
        let (at, mut found) = (self.at(), 0);
        self.s3
            .place(&at)?
            .list(&at, &Cancel::new(), &mut |entries| {
                found += entries.len();
                ControlFlow::Continue(())
            })?;
        Ok(found)
    }

    fn refused(&self) -> Arc<ServerCertificate> {
        let error = self.list().expect_err("a refusal");
        let problem = Problem::of(&error).expect("one of S3");
        assert!(problem.is_about_certificate(), "{error}");
        let id = &self.s3.connections().connections[0].conn_id();
        self.s3.refused_certificate(id).expect("the certificate")
    }
}

#[test]
fn a_person_decides_about_one_certificate() {
    decide(Server::new());
}

/// The only version that Windows 10 has. The certificate is judged at another point of its handshake.
#[test]
fn a_person_decides_about_one_certificate_over_tls_1_2() {
    decide(Server::with(Some(Protocol::Tlsv12)));
}

fn decide(server: Server) {
    let bex = Bex::new(server.connection());
    let id = server.connection().conn_id();

    // Refused, and nothing was asked. What the person sees is what the server has shown.
    let shown = bex.refused();
    assert_eq!(server.requests(), 0);
    assert_eq!(shown.address, format!("https://127.0.0.1:{}", server.port));
    assert_eq!(shown.names, ["localhost", "127.0.0.1"]);
    assert_eq!(server.connections.load(SeqCst), 1, "no second look");

    // Accepted: the same certificate that was shown, without asking the server again.
    let saved = bex.s3.accept(&id, &shown).unwrap();
    assert_eq!(server.connections.load(SeqCst), 1);
    assert_eq!(saved.accepted[0].sha256, shown.sha256);
    assert_eq!(bex.list().unwrap(), 1);
    assert!(server.requests.lock().unwrap()[0].contains("Credential=KEYID/"));

    // It is remembered, beside the settings and not among the secrets. The secret isn't there.
    let again = S3::new(
        DataFolder::at(bex.folder.path()).store(),
        bex.secrets.clone(),
    );
    let file = || std::fs::read_to_string(bex.folder.path().join("connections.json"));
    let started = std::time::Instant::now();
    while !file().is_ok_and(|text| text.contains(&shown.sha256)) {
        assert!(started.elapsed().as_secs() < 10, "never written");
        thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!file().unwrap().contains("top-secret"));
    drop(again);

    // Another certificate at the same address is another decision.
    let asked = server.requests();
    server.second.store(true, SeqCst);
    let bex_later = Bex {
        s3: S3::new(
            DataFolder::at(bex.folder.path()).store(),
            bex.secrets.clone(),
        ),
        folder: bex.folder,
        secrets: bex.secrets,
    };
    let other = bex_later.refused();
    assert_ne!(other.sha256, shown.sha256);
    assert_eq!(server.requests(), asked, "nothing was sent");
    // Both can be accepted: there may be two servers behind one address.
    bex_later.s3.accept(&id, &other).unwrap();
    assert_eq!(bex_later.list().unwrap(), 1);
    server.second.store(false, SeqCst);
    let both = bex_later.s3.connections().connections[0].clone();
    assert_eq!(both.accepted.len(), 2);

    // Taken back.
    bex_later
        .s3
        .forget_accepted(&id, &both.accepted[0])
        .unwrap();
    let asked = server.requests();
    assert_eq!(bex_later.refused().sha256, shown.sha256);
    assert_eq!(server.requests(), asked);
}

#[test]
fn an_accepted_certificate_counts_for_its_address_only() {
    let (server, other) = (Server::new(), Server::new());
    let bex = Bex::new(server.connection());
    let id = server.connection().conn_id();
    bex.s3.accept(&id, &bex.refused()).unwrap();
    assert_eq!(bex.list().unwrap(), 1);
    // The same location, sent to another server that shows the same certificate.
    let moved = Connection {
        endpoint: other.connection().endpoint,
        ..bex.s3.connections().connections[0].clone()
    };
    bex.s3.save(moved, None).unwrap();
    bex.refused();
    // And by another name.
    let renamed = Connection {
        endpoint: Some(format!("https://localhost:{}", server.port)),
        ..bex.s3.connections().connections[0].clone()
    };
    bex.s3.save(renamed, None).unwrap();
    let asked = server.requests();
    bex.refused();
    assert_eq!((server.requests(), other.requests()), (asked, 0));
}

#[test]
fn a_copy_of_the_accepted_certificate_without_its_key_is_worth_nothing() {
    let server = Server::new();
    let bex = Bex::new(server.connection());
    let id = server.connection().conn_id();
    bex.s3.accept(&id, &bex.refused()).unwrap();
    server.impostor.store(true, SeqCst);
    let error = bex.list().expect_err("a refusal");
    eprintln!("the system says: {error}");
    // Not about the certificate, which is the right one: the server can't prove that it is its own.
    let problem = Problem::of(&error).expect("one of S3");
    assert!(!problem.is_about_certificate(), "{error}");
    assert_eq!(server.requests(), 0);
    server.impostor.store(false, SeqCst);
    assert_eq!(bex.list().unwrap(), 1);
}

#[test]
fn what_is_running_follows_the_decision() {
    let server = Server::new();
    let bex = Bex::new(server.connection());
    let id = server.connection().conn_id();
    // A copy keeps the place it was started with.
    let (at, running) = (bex.at(), bex.s3.place(&bex.at()).unwrap());
    let list = || running.list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()));
    let refused = |error: &Error| Problem::of(error).is_some_and(Problem::is_about_certificate);
    assert!(refused(&list().unwrap_err()));

    let shown = bex.refused();
    let saved = bex.s3.accept(&id, &shown).unwrap();
    list().expect("trusted in the meantime");

    server.closes.store(true, SeqCst);
    list().expect("the last one on this connection");
    bex.s3.forget_accepted(&id, &saved.accepted[0]).unwrap();
    let asked = server.requests();
    assert!(refused(&list().unwrap_err()));
    assert_eq!(server.requests(), asked);

    // Nor does it help to forget the whole location.
    bex.s3.accept(&id, &shown).unwrap();
    list().unwrap();
    bex.s3.remove(&id).unwrap();
    assert!(refused(&list().unwrap_err()));
}

/// Answers the greeting with an alert, or not at all.
fn unfriendly(answer: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            _ = stream.read(&mut [0; 4096]);
            _ = stream.write_all(answer);
        }
    });
    address
}

#[test]
fn no_encryption_is_no_refused_certificate() {
    // SSL alerts of the server: protocol_version, bad_certificate, unknown_ca. And one that only hangs up.
    let answers: [(&'static [u8], Cause); 4] = [
        (&[21, 3, 3, 0, 2, 2, 70], Cause::NothingInCommon),
        (&[21, 3, 3, 0, 2, 2, 42], Cause::WantsCertificate),
        (&[21, 3, 3, 0, 2, 2, 48], Cause::WantsCertificate),
        (&[], Cause::HungUp),
    ];
    for (answer, cause) in answers {
        let connection = Connection {
            endpoint: Some(unfriendly(answer)),
            ..Server::new().connection()
        };
        let bex = Bex::new(connection.clone());
        let error = bex.list().expect_err("no encryption");
        eprintln!("{answer:?}: {error}");
        assert_eq!(Problem::of(&error), Some(Problem::Tls), "{error}");
        let evidence = bex.s3.unencrypted(&connection.conn_id());
        let evidence = evidence.expect("what was heard");
        assert_eq!(evidence.cause(), cause);
        let text = bex_s3::details(Some(&evidence), "", "Can't.");
        assert!(
            text.contains("TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384"),
            "{text}"
        );
        assert!(
            !text.contains("KEYID") && !text.contains("top-secret"),
            "{text}"
        );
        assert!(bex.s3.refused_certificate(&connection.conn_id()).is_none());
    }
}

#[test]
fn the_details_of_a_refusal() {
    let server = Server::with(Some(Protocol::Tlsv12));
    let bex = Bex::new(server.connection());
    let shown = bex.refused();
    let text = bex_s3::details(Some(&shown.evidence), "", "It isn't trusted.");
    eprintln!("{text}");
    for part in [
        "Bex said: It isn't trusted.",
        "The server chose: TLS 1.2, TLS_",
        "CERTIFICATES THE SERVER SENT: 1, only its own",
        "For: localhost, 127.0.0.1",
        &shown.fingerprint(),
    ] {
        assert!(text.contains(part), "{part:?} isn't in\n{text}");
    }
    if cfg!(windows) {
        assert!(text.contains("CERT_E_UNTRUSTEDROOT"), "{text}");
        assert!(text.contains("\nWindows 1"), "{text}");
        assert!(text.contains(" build "), "{text}");
        assert!(text.contains("CACHE_ONLY_URL_RETRIEVAL"), "{text}");
    }
    assert!(
        !text.contains("KEYID") && !text.contains("top-secret"),
        "{text}"
    );
}
