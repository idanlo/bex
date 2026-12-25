//! Fetching the certificate of an issuer that a server leaves out: once by itself unless that is switched off, and then only
//! when somebody presses for it and only from the server they have seen. Never as a reason to trust.
//!
//! The certificates of `data/chain` name http://127.0.0.1:47816 as the place of the missing ones. [`Pki`] listens there and
//! writes down everything that is asked. Runs on the Mac with its own TLS. On Windows, with SChannel, the S3 servers have to
//! be other programs, because SChannel fetches a missing certificate for a *server* by itself and sends it along: start
//! `data/chain/servers.py` first, and run the tests with `--include-ignored --test-threads=1`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    fs::{File, TryLockError},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{backend::Backend as _, error::Error, job::Cancel, location::Location};
use bex_platform::{MemorySecrets, Secret};
use bex_s3::{
    CertificateFault, Found, Missing, Offer, Origin, Problem, Rules, S3, ServerCertificate,
    Unfetched, Verdict,
};
use bex_settings::{Connection, DataFolder, FetchedCertificate, SignIn, Trust, UnknownCertificate};
use native_tls::{Identity, TlsAcceptor};

macro_rules! chain {
    ($name:literal) => {
        include_bytes!(concat!("data/chain/", $name))
    };
}

const ISSUING: &[u8] = chain!("issuing.cer");
const POLICY: &[u8] = chain!("policy.cer");
const ROOT: &[u8] = chain!("root.cer");

/// The address in the certificates belongs to one test at a time.
static ADDRESS: Mutex<()> = Mutex::new(());

/// The same for all programs of this PC. The port alone is not enough: a test that has left it, to see what happens when
/// nobody is there, would ask the server of the same tests in another checkout, and that one would count it.
///
/// The port is in signed certificates, so a test can't take a free one. `bex-s3-ui` has the same lock.
///
/// The system gives it back when the program ends, however it does.
fn only_here() -> File {
    let path = std::env::temp_dir().join("bex-test-port-47816.lock");
    lock(&path, MOST_WAITING).unwrap_or_else(|why| panic!("{why}"))
}

/// Several checkouts can be in the queue, each with all of these tests.
const MOST_WAITING: Duration = Duration::from_secs(600);

/// Locks a file, unless another program keeps it for longer than `most`: a test that hangs while it has the lock must not
/// make those of every other checkout wait for ever without a word.
fn lock(path: &Path, most: Duration) -> Result<File, String> {
    let file = File::create(path).map_err(|e| format!("can't open {}: {e}", path.display()))?;
    let began = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if began.elapsed() < most => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                return Err(format!(
                    "no lock on {} after {} s ({e}). Another test program has it and may hang: look with lsof",
                    path.display(),
                    began.elapsed().as_secs()
                ));
            }
        }
    }
}

#[test]
fn a_lock_that_is_not_given_back_is_named() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("port.lock");
    let held = lock(&path, Duration::ZERO).unwrap();
    let why = lock(&path, Duration::from_millis(200)).unwrap_err();
    assert!(why.contains(&*path.to_string_lossy()), "{why}");
    drop(held);
    lock(&path, Duration::ZERO).unwrap();
}

type Answer = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// The web server of an authority.
struct Pki {
    /// The whole heads of all requests.
    requests: Arc<Mutex<Vec<String>>>,
    connections: Arc<AtomicUsize>,
    ends: Arc<AtomicBool>,
    // Given back in this order.
    _here: File,
    _only: MutexGuard<'static, ()>,
}

/// An answer with a body.
fn ok(body: &[u8]) -> Vec<u8> {
    let mut answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
    let mut answer = std::mem::take(&mut answer).into_bytes();
    answer.extend_from_slice(body);
    answer
}

/// Everything where the certificates say that it is.
fn honest(path: &str) -> Option<Vec<u8>> {
    Some(match path {
        "/issuing.cer" => ok(ISSUING),
        "/further.cer" => ok(chain!("further.cer")),
        "/policy.cer" => ok(POLICY),
        "/root.cer" => ok(ROOT),
        _ => b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n".to_vec(),
    })
}

impl Pki {
    /// `answer` gets the path. `None`: it says nothing and waits.
    fn new(answer: impl Fn(&str) -> Option<Vec<u8>> + Send + Sync + 'static) -> Self {
        let only = ADDRESS.lock().unwrap_or_else(|e| e.into_inner());
        let here = only_here();
        let began = Instant::now();
        let listener = loop {
            match TcpListener::bind("127.0.0.1:47816") {
                Ok(listener) => break listener,
                // The test before is just leaving.
                Err(e) if began.elapsed() > Duration::from_secs(60) => panic!("47816: {e}"),
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        };
        let pki = Self {
            requests: Arc::default(),
            connections: Arc::default(),
            ends: Arc::default(),
            _here: here,
            _only: only,
        };
        let (requests, connections) = (pki.requests.clone(), pki.connections.clone());
        let (ends, answer): (_, Answer) = (pki.ends.clone(), Arc::new(answer));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if ends.load(SeqCst) {
                    return;
                }
                connections.fetch_add(1, SeqCst);
                let (requests, answer) = (requests.clone(), answer.clone());
                thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    while let Some(head) = head(&mut stream) {
                        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                        requests.lock().unwrap().push(head);
                        match answer(&path) {
                            Some(answer) => _ = stream.write_all(&answer),
                            None => thread::sleep(Duration::from_secs(30)),
                        }
                    }
                });
            }
        });
        pki
    }

    fn paths(&self) -> Vec<String> {
        let all = self.requests.lock().unwrap();
        let path = |head: &String| head.split(' ').nth(1).unwrap_or_default().to_owned();
        all.iter().map(path).collect()
    }
}

impl Pki {
    /// Nobody listens there any more. The address stays this test's until it ends.
    fn leave(&self) {
        if !self.ends.swap(true, SeqCst) {
            _ = TcpStream::connect("127.0.0.1:47816");
            // The thread lets go of the address after it has heard that.
            thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Pki {
    fn drop(&mut self) {
        self.leave();
    }
}

fn head(stream: &mut impl Read) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return None,
        }
    }
    Some(String::from_utf8_lossy(&head).into_owned())
}

/// An S3 server that sends only its own certificate.
struct Server {
    port: u16,
    requests: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    /// What it shows to the next connection.
    shows: Arc<Mutex<Arc<TlsAcceptor>>>,
}

const LISTING: &str = "<ListBucketResult><IsTruncated>false</IsTruncated>\
    <Contents><Key>a.txt</Key><Size>1</Size></Contents></ListBucketResult>";

/// One at a time: macOS crashes now and then when two threads import their first key together.
fn identity(pem: &[u8], key: &[u8]) -> native_tls::Result<Identity> {
    static KEYS: Mutex<()> = Mutex::new(());
    let _alone = KEYS.lock();
    Identity::from_pkcs8(pem, key)
}

fn acceptor(pem: &[u8], key: &[u8]) -> Arc<TlsAcceptor> {
    let identity = identity(pem, key).unwrap();
    Arc::new(TlsAcceptor::builder(identity).build().unwrap())
}

impl Server {
    /// One with a certificate of `data/chain`. On Windows it is running already: see the top.
    fn of(name: &str) -> Self {
        let (at, pem, key) = match name {
            "near" => (0, &chain!("near.pem")[..], &chain!("near.key")[..]),
            "far" => (1, &chain!("far.pem")[..], &chain!("far.key")[..]),
            "kinds" => (2, &chain!("kinds.pem")[..], &chain!("kinds.key")[..]),
            "nowhere" => (3, &chain!("nowhere.pem")[..], &chain!("nowhere.key")[..]),
            other => panic!("{other}"),
        };
        if cfg!(windows) {
            let mut running = Self::new(pem, key);
            running.port = 47821 + at;
            return running;
        }
        Self::new(pem, key)
    }

    /// From now on it shows another certificate, that names no address for its issuer's.
    fn change(shows: &Mutex<Arc<TlsAcceptor>>) {
        *shows.lock().unwrap() = acceptor(chain!("nowhere.pem"), chain!("nowhere.key"));
    }

    fn new(pem: &'static [u8], key: &'static [u8]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            requests: Arc::default(),
            connections: Arc::default(),
            shows: Arc::new(Mutex::new(acceptor(pem, key))),
        };
        let (requests, connections) = (server.requests.clone(), server.connections.clone());
        let shows = server.shows.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                connections.fetch_add(1, SeqCst);
                let (acceptor, counted) = (shows.lock().unwrap().clone(), requests.clone());
                thread::spawn(move || {
                    // Whoever refuses the certificate hangs up here.
                    let Ok(mut stream) = acceptor.accept(stream.unwrap()) else {
                        return;
                    };
                    while head(&mut stream).is_some() {
                        counted.fetch_add(1, SeqCst);
                        if stream.write_all(&ok(LISTING.as_bytes())).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        server
    }

    fn near() -> Self {
        Self::of("near")
    }

    fn connection(&self, trust: Trust) -> Connection {
        Connection {
            id: "nas".into(),
            name: "NAS".into(),
            endpoint: Some(format!("https://127.0.0.1:{}", self.port)),
            region: "us-east-1".into(),
            bucket: "b".into(),
            prefix: String::new(),
            sign_in: SignIn::AccessKey("KEYID".into()),
            addressing: Default::default(),
            trust,
            accepted: Vec::new(),
            fetched: Vec::new(),
            ask_at: Vec::new(),
            told: Vec::new(),
            proxy: Default::default(),
        }
    }
}

/// The file from IT with the root, which nobody has in the system of a test.
fn root() -> Trust {
    Trust::File(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/chain/root.pem"))
}

/// The same for a test that runs on another machine than it was built on.
fn root_in(folder: &tempfile::TempDir) -> Trust {
    if let Trust::File(path) = root()
        && path.exists()
    {
        return Trust::File(path);
    }
    let path = folder.path().join("root.pem");
    std::fs::write(&path, chain!("root.pem")).unwrap();
    Trust::File(path)
}

struct Bex {
    s3: S3,
    folder: tempfile::TempDir,
    secrets: Arc<MemorySecrets>,
}

impl Bex {
    fn new(server: &Server, with_root: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let s3 = S3::new(DataFolder::at(folder.path()).store(), secrets.clone());
        let trust = if with_root {
            root_in(&folder)
        } else {
            Trust::System
        };
        s3.save(server.connection(trust), Some(&Secret::new("top-secret")))
            .unwrap();
        Self {
            s3,
            folder,
            secrets,
        }
    }

    /// "near" needs two certificates. With the first one in the file from IT, one is enough.
    fn with_all_but_one(server: &Server) -> Self {
        let bex = Self::new(server, true);
        let both = [chain!("root.pem"), pem(POLICY).as_bytes()].concat();
        let file = bex.folder.path().join("both.pem");
        std::fs::write(&file, both).unwrap();
        let with_both = Connection {
            trust: Trust::File(file),
            ..bex.saved()
        };
        bex.s3.save(with_both, None).unwrap();
        bex
    }

    fn saved(&self) -> Connection {
        self.s3.connections().connections[0].clone()
    }

    fn list_at(&self, at: &Location) -> Result<(), Error> {
        let place = self.s3.place(at)?;
        place.list(at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
    }

    fn list(&self) -> Result<(), Error> {
        self.list_at(&self.saved().location())
    }

    fn refused(&self) -> Arc<ServerCertificate> {
        let error = self.list().expect_err("a refusal");
        let problem = Problem::of(&error).expect("one of S3");
        assert!(problem.is_about_certificate(), "{error}");
        let id = &self.saved().conn_id();
        self.s3.refused_certificate(id).expect("the certificate")
    }

    fn offer(&self) -> Offer {
        offer(&self.refused())
    }
}

fn offer(shown: &ServerCertificate) -> Offer {
    match shown.missing() {
        Some(Missing::At(offer)) => offer,
        other => panic!(
            "{other:?} {}",
            bex_s3::details(Some(&shown.evidence), "", "No.")
        ),
    }
}

fn pem(der: &[u8]) -> String {
    use base64::Engine as _;
    let text = base64::prelude::BASE64_STANDARD.encode(der);
    let lines: Vec<_> = text
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        lines.join("\n")
    )
}

fn fetched(der: &[u8]) -> FetchedCertificate {
    use base64::Engine as _;
    FetchedCertificate {
        certificate: base64::prelude::BASE64_STANDARD.encode(der),
        ..FetchedCertificate::default()
    }
}

/// The whole promise: a press, and the location works, also after a restart and without the authority's server.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn a_press_fetches_what_is_missing_and_it_stays() {
    let pki = Pki::new(honest);
    let server = Server::near();
    let bex = Bex::new(&server, true);
    let offer = bex.offer();
    assert_eq!(offer.host(), "127.0.0.1:47816");
    assert_eq!(pki.connections.load(SeqCst), 0, "nobody has pressed yet");

    // A copy that is waiting has opened its place before.
    let at = bex.saved().location();
    let running = bex.s3.place(&at).unwrap();
    let list = || running.list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()));
    list().unwrap_err();

    let result = bex.s3.fetch(&bex.saved(), &offer, &Cancel::new());
    assert_eq!(result.failed, None);
    assert_eq!(result.verdict, Some(Verdict::Trusted));
    // The first names the second at the same server. The root is in the file, so nobody asks for it.
    assert_eq!(pki.paths(), ["/issuing.cer", "/policy.cer"]);
    for request in pki.requests.lock().unwrap().iter() {
        let mut lines: Vec<_> = request.trim_end().lines().skip(1).collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            ["accept: */*", "host: 127.0.0.1:47816", "user-agent: bex"]
        );
    }
    // Nothing is saved before somebody says so.
    assert!(bex.saved().fetched.is_empty());
    bex.refused();

    let id = bex.saved().conn_id();
    let saved = bex.s3.keep_fetched(&id, result.certificates).unwrap();
    assert_eq!(saved.fetched.len(), 2);
    list().expect("the copy goes on");
    bex.list().unwrap();
    let origin = Origin::of(&saved.fetched[0]);
    assert_eq!(
        (&*origin.name, &*origin.host),
        ("Fetch Issuing", "127.0.0.1:47816")
    );
    assert!(origin.on.is_some());

    // The next start, and the authority's server is gone.
    let file = || std::fs::read_to_string(bex.folder.path().join("connections.json"));
    let started = Instant::now();
    while !file().is_ok_and(|text| text.contains("/policy.cer")) {
        assert!(started.elapsed().as_secs() < 10, "never written");
        thread::sleep(Duration::from_millis(50));
    }
    pki.leave();
    let store = DataFolder::at(bex.folder.path()).store();
    let again = Bex {
        s3: S3::new(store, bex.secrets.clone()),
        folder: bex.folder,
        secrets: bex.secrets,
    };
    again.list().unwrap();
    assert_eq!(pki.paths().len(), 2);

    // Forgotten, the first alone: the gap is back, and only the press can close it.
    let first = again.saved().fetched[0].clone();
    again.s3.forget_fetched(&id, &first).unwrap();
    let shown = again.refused();
    assert_eq!(shown.problem, Problem::CertificateIssuerMissing);
    assert_eq!(offer.host(), self::offer(&shown).host());
}

/// Lets Bex decide as in the settings of a person who hasn't touched them, but for these.
fn decides(bex: &Bex, unknown: UnknownCertificate, fetch: bool) {
    bex.s3.decide_by(move || Rules { unknown, fetch });
}

/// The default: one request to the address in the server's certificate, and the location works as if Windows had known all
/// along. (The authority of the test is in a file here, and in Windows' store on the PC of a colleague.)
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn what_is_missing_is_fetched_once_by_itself() {
    let pki = Pki::new(honest);
    let server = Server::near();
    let bex = Bex::with_all_but_one(&server);
    decides(&bex, UnknownCertificate::Remember, true);
    let checking: Arc<Mutex<Vec<bool>>> = Arc::default();
    let (seen, s3) = (checking.clone(), bex.s3.clone());
    bex.s3
        .when_decided(move |id| seen.lock().unwrap().push(s3.is_checking(id)));
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| bex.list().unwrap());
        }
    });
    assert_eq!(pki.paths(), ["/issuing.cer"]);
    assert!(checking.lock().unwrap().contains(&true));
    assert_eq!(checking.lock().unwrap().last(), Some(&false));
    let saved = bex.saved();
    assert_eq!((saved.fetched.len(), saved.accepted.len()), (1, 0));
    assert!(saved.fetched[0].by_itself);
    let details = bex_s3::by_itself(&saved, None);
    assert!(
        details.contains(" from http://127.0.0.1:47816/issuing.cer on "),
        "{details}"
    );

    // Taken back: it isn't fetched again behind the person's back.
    bex.s3
        .forget_fetched(&saved.conn_id(), &saved.fetched[0])
        .unwrap();
    bex.refused();
    assert_eq!(pki.paths(), ["/issuing.cer"]);
}

fn wait_for(flag: &AtomicBool) {
    let began = Instant::now();
    while !flag.load(SeqCst) {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "never came there"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

/// Two first connections to one server, in the order that loses the race: Windows' verdict on the first one is there, and
/// before Bex does something about it, the second one comes, and all that Bex does by itself is done for that. `held` says
/// where the first one waits meanwhile: 1 is before Bex looks whether something can be fetched, 2 is after that, when the
/// connection was refused. `between` happens after the second one. Returns what became of the first.
fn overtaken(
    bex: &Bex,
    unknown: UnknownCertificate,
    held: usize,
    between: impl FnOnce(),
) -> Result<(), Error> {
    const LATE: &str = "late";
    let looked = Arc::new(AtomicUsize::new(0));
    let (waits, goes_on) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let flags = (waits.clone(), goes_on.clone());
    // Bex asks for the settings whenever it is about to decide, and that is where a test can hold it.
    bex.s3.decide_by(move || {
        if thread::current().name() == Some(LATE) && looked.fetch_add(1, SeqCst) + 1 == held {
            flags.0.store(true, SeqCst);
            wait_for(&flags.1);
        }
        Rules {
            unknown,
            fetch: true,
        }
    });
    thread::scope(|scope| {
        let late = thread::Builder::new().name(LATE.into());
        let late = late.spawn_scoped(scope, || bex.list()).unwrap();
        wait_for(&waits);
        // Opened anew, so that the first one can't go on with its connection. It may be refused too.
        bex.s3.save(bex.saved(), None).unwrap();
        _ = bex.list();
        between();
        goes_on.store(true, SeqCst);
        late.join().unwrap()
    })
}

/// The one that was judged before another one had fetched the certificate is judged again with it.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn overtaken_by_the_one_that_fetched() {
    let pki = Pki::new(honest);
    for held in [1, 2] {
        let server = Server::near();
        let bex = Bex::with_all_but_one(&server);
        let before = pki.paths().len();
        overtaken(&bex, UnknownCertificate::Remember, held, || ()).unwrap();
        assert_eq!(pki.paths().len(), before + 1, "one request for both");
        let saved = bex.saved();
        // Trusted because of the file, as without the race. Nothing was remembered instead.
        assert_eq!((saved.fetched.len(), saved.accepted.len()), (1, 0));
    }
}

/// The same when nobody has the missing certificate: what was remembered then counts for the first one too.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn overtaken_by_the_one_that_was_remembered() {
    let pki = Pki::new(|_| Some(b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n".to_vec()));
    let server = Server::near();
    for held in [1, 2] {
        let bex = Bex::new(&server, false);
        let before = pki.paths().len();
        overtaken(&bex, UnknownCertificate::Remember, held, || ()).unwrap();
        assert_eq!(pki.paths().len(), before + 1, "one request for both");
        assert_eq!(bex.saved().accepted.len(), 1);
    }
}

/// Being overtaken trusts nothing. What Windows still refuses with the fetched certificate stays refused, after one more
/// connection and no more.
#[test]
#[cfg_attr(
    windows,
    ignore = "the server is another program there, and counts nothing"
)]
fn overtaken_and_still_refused() {
    let pki = Pki::new(honest);
    let server = Server::near();
    for held in [1, 2] {
        // Nobody here knows the authority.
        let bex = Bex::new(&server, false);
        let (asked, before) = (pki.paths().len(), server.connections.load(SeqCst));
        let mut second = 0;
        let error = overtaken(&bex, UnknownCertificate::Ask, held, || {
            second = server.connections.load(SeqCst);
        })
        .expect_err("a refusal");
        let problem = Problem::of(&error).expect("one of S3");
        assert_eq!(problem, Problem::CertificateIssuerMissing);
        // The first attempt of the first one, and both of the second.
        assert_eq!(second, before + 3);
        assert_eq!(server.connections.load(SeqCst), second + 1, "once more");
        assert_eq!(pki.paths().len(), asked + 1);
        assert_eq!(bex.saved().accepted, []);
        // And nobody comes back for a refusal that nothing has overtaken.
        bex.refused();
        assert_eq!(server.connections.load(SeqCst), second + 2);
    }
    assert_eq!(server.requests.load(SeqCst), 0, "nothing was sent");
}

/// The server shows another certificate when the first one comes back: that one has changed, and is not the first.
#[test]
#[cfg_attr(
    windows,
    ignore = "the server is another program there, and can't change"
)]
fn overtaken_and_changed_meanwhile() {
    let _pki = Pki::new(|_| Some(b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n".to_vec()));
    let server = Server::near();
    let bex = Bex::new(&server, false);
    let mut before = (bex.saved(), 0);
    let error = overtaken(&bex, UnknownCertificate::Remember, 2, || {
        before = (bex.saved(), server.requests.load(SeqCst));
        Server::change(&server.shows);
    })
    .expect_err("a refusal");
    assert!(Problem::of(&error).unwrap().is_about_certificate());
    assert_eq!(before.0.accepted.len(), 1);
    assert_eq!(bex.saved(), before.0, "the first one is still the one");
    assert_eq!(server.requests.load(SeqCst), before.1, "nothing was sent");
    let text = format!("{error:?}");
    let first = &before.0.accepted[0].sha256;
    assert!(text.contains("SHA-256 ") && !text.contains(first), "{text}");
}

/// The same with nobody else there, so that nothing is remembered yet: Bex asked because of one certificate, and another
/// one is there when it comes back.
#[test]
#[cfg_attr(
    windows,
    ignore = "the server is another program there, and can't change"
)]
fn changed_while_its_issuer_was_fetched() {
    let server = Server::near();
    let shows = server.shows.clone();
    let _pki = Pki::new(move |_| {
        Server::change(&shows);
        Some(b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n".to_vec())
    });
    let bex = Bex::new(&server, false);
    decides(&bex, UnknownCertificate::Remember, true);
    bex.refused();
    assert_eq!(bex.saved().accepted, []);
    assert_eq!(server.requests.load(SeqCst), 0, "nothing was sent");
}

/// Fetching doesn't help when nobody here knows the authority, or nobody answers. Then the certificate is remembered, or
/// the person asked.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn fetching_by_itself_in_vain() {
    let pki = Pki::new(honest);
    let server = Server::near();
    let bex = Bex::new(&server, false);
    decides(&bex, UnknownCertificate::Remember, true);
    bex.list().unwrap();
    assert_eq!(pki.paths(), ["/issuing.cer"], "one, and not all the way up");
    let saved = bex.saved();
    assert_eq!((saved.fetched.len(), saved.accepted.len()), (1, 1));

    // Whoever wants to be asked is, and the button is still there for the next one.
    let bex = Bex::new(&server, false);
    decides(&bex, UnknownCertificate::Ask, true);
    let shown = bex.refused();
    assert_eq!(pki.paths().len(), 2);
    assert_eq!(bex.s3.unfetched(&shown), None);
    bex.refused();
    // In the dialog.
    bex.s3
        .test(&bex.saved(), Some(Secret::new("x")), &Cancel::new())
        .unwrap_err();
    assert_eq!(pki.paths().len(), 2);
    drop(pki);

    let pki = Pki::new(|_| Some(b"HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n".to_vec()));
    let bex = Bex::new(&server, false);
    decides(&bex, UnknownCertificate::Ask, true);
    let shown = bex.refused();
    bex.refused();
    assert_eq!(pki.paths(), ["/issuing.cer"], "once");
    assert_eq!(bex.s3.unfetched(&shown), Some(Unfetched::Status(404)));
    assert_eq!(offer(&shown).host(), "127.0.0.1:47816");
    decides(&bex, UnknownCertificate::Remember, true);
    bex.list().unwrap();
    assert_eq!(pki.paths().len(), 1);
    drop(pki);

    // Somebody who never answers costs five seconds, once.
    let pki = Pki::new(|_| None);
    let bex = Bex::new(&server, false);
    decides(&bex, UnknownCertificate::Remember, true);
    let began = Instant::now();
    bex.list().unwrap();
    let took = began.elapsed();
    assert!(
        took > Duration::from_secs(4) && took < Duration::from_secs(9),
        "{took:?}"
    );
    assert_eq!(pki.connections.load(SeqCst), 1);
}

/// With the setting off: every way to a server, and nobody at the address in its certificate hears of it.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn nothing_is_fetched_when_that_is_off() {
    let pki = Pki::new(honest);
    let server = Server::near();
    {
        let bex = Bex::new(&server, false);
        decides(&bex, UnknownCertificate::Remember, false);
        bex.list().unwrap();
        assert_eq!(bex.saved().accepted.len(), 1);
    }
    for with_root in [false, true] {
        let bex = Bex::new(&server, with_root);
        decides(&bex, UnknownCertificate::Ask, false);
        let saved = bex.saved();
        let shown = bex.refused();
        // Looking at it, and asking whom Bex would ask.
        _ = (shown.missing(), shown.evidence.steps());
        let details = bex_s3::details(Some(&shown.evidence), "", "No.");
        assert!(
            details.contains("http://127.0.0.1:47816/issuing.cer"),
            "{details}"
        );
        // "Test connection", before and after it is saved.
        let secret = || Some(Secret::new("top-secret"));
        let refused = bex.s3.test(&saved, secret(), &Cancel::new()).unwrap_err();
        assert_eq!(refused.problem, Problem::CertificateIssuerMissing);
        let unsaved = Connection {
            id: String::new(),
            ..saved.clone()
        };
        bex.s3.test(&unsaved, secret(), &Cancel::new()).unwrap_err();
        // A copy that tries again and again, and an upload.
        let at = saved.location();
        let place = bex.s3.place(&at).unwrap();
        for _ in 0..3 {
            place
                .list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
                .unwrap_err();
        }
        let file = Location::parse("s3://b/a.txt").unwrap();
        place.stat(&file).unwrap_err();
        place.create_dir(&file).unwrap_err();
        // Trusted, forgotten, and refused again.
        let id = saved.conn_id();
        let trusted = bex.s3.accept(&id, &shown).unwrap();
        bex.list().unwrap();
        bex.s3.forget_accepted(&id, &trusted.accepted[0]).unwrap();
        bex.refused();
        // The next start.
        let store = DataFolder::at(bex.folder.path()).store();
        let again = S3::new(store, bex.secrets.clone());
        _ = again.place(&at).and_then(|place| place.stat(&at));
    }
    thread::sleep(Duration::from_millis(300));
    assert_eq!(pki.connections.load(SeqCst), 0, "{:?}", pki.requests);
}

/// Whoever makes a server's certificate can lead Bex to an authority of their own. That authority is worth nothing.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn what_was_fetched_is_never_trusted() {
    let pki = Pki::new(honest);
    let server = Server::near();
    let bex = Bex::new(&server, false);
    let result = bex.s3.fetch(&bex.saved(), &bex.offer(), &Cancel::new());
    // All the way up, to a certificate that vouches for itself.
    assert_eq!(pki.paths(), ["/issuing.cer", "/policy.cer", "/root.cer"]);
    assert_eq!(result.failed, None);
    let Some(Verdict::Refused(shown)) = result.verdict else {
        panic!("{:?}", result.verdict);
    };
    assert_eq!(shown.problem, Problem::CertificateUntrusted);
    let faults = shown.faults(bex_core::entry::Time::now());
    assert_eq!(faults, [CertificateFault::UnknownAuthority]);
    assert_eq!(shown.missing(), None);

    // Saved, it is still refused, with the same words, and nothing was asked of the server.
    let id = bex.saved().conn_id();
    bex.s3.keep_fetched(&id, result.certificates).unwrap();
    let asked = server.requests.load(SeqCst);
    let shown = bex.refused();
    assert_eq!(shown.problem, Problem::CertificateUntrusted);
    let found: Vec<_> = shown.evidence.steps().iter().map(|s| s.found).collect();
    assert_eq!(
        found,
        [Found::Sent, Found::Fetched, Found::Fetched, Found::Fetched]
    );
    assert_eq!(server.requests.load(SeqCst), asked);
    let details = bex_s3::details(Some(&shown.evidence), "", "No.");
    assert!(details.contains("From: http://127.0.0.1:47816/root.cer on "));

    // The person can still trust the server's own certificate, as before.
    let trusted = bex.s3.accept(&id, &shown).unwrap();
    bex.list().unwrap();
    bex.s3.forget_accepted(&id, &trusted.accepted[0]).unwrap();
    bex.refused();
}

/// Also when it is put into the settings by hand: the server's own certificate, or an authority.
#[test]
fn a_certificate_among_the_fetched_vouches_for_nobody() {
    let server = Server::new(
        include_bytes!("data/first.pem"),
        include_bytes!("data/first.key"),
    );
    let bex = Bex::new(&server, false);
    let id = bex.saved().conn_id();
    let own = native_tls::Certificate::from_pem(include_bytes!("data/first.pem"));
    let own = own.unwrap().to_der().unwrap();
    bex.s3.keep_fetched(&id, vec![fetched(&own)]).unwrap();
    let shown = bex.refused();
    assert_eq!(shown.missing(), None);
    let faults = shown.faults(bex_core::entry::Time::now());
    assert_eq!(faults, [CertificateFault::SelfSigned]);
    assert_eq!(server.requests.load(SeqCst), 0);
    // Rubbish does no harm either.
    let rubbish = FetchedCertificate {
        certificate: "*".into(),
        ..FetchedCertificate::default()
    };
    bex.s3
        .keep_fetched(&id, vec![fetched(&own[..99]), rubbish])
        .unwrap();
    bex.refused();
}

/// The certificate that was just fetched names another server for the next one: that is another question to the person.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn another_server_is_another_press() {
    let pki = Pki::new(honest);
    let server = Server::of("far");
    let bex = Bex::new(&server, true);
    let first = bex.offer();
    let result = bex.s3.fetch(&bex.saved(), &first, &Cancel::new());
    assert_eq!(pki.paths(), ["/further.cer"]);
    let Some(Verdict::Refused(shown)) = result.verdict else {
        panic!("{:?}", result.verdict);
    };
    assert_eq!(offer(&shown).host(), "localhost:47816");

    let id = bex.saved().conn_id();
    bex.s3.keep_fetched(&id, result.certificates).unwrap();
    let next = bex.offer();
    assert_eq!(next.host(), "localhost:47816");
    assert_eq!(pki.paths().len(), 1);
    let result = bex.s3.fetch(&bex.saved(), &next, &Cancel::new());
    assert_eq!(result.verdict, Some(Verdict::Trusted));
    assert_eq!(pki.paths(), ["/further.cer", "/policy.cer"]);
}

#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn certificates_that_say_nothing_useful() {
    let pki = Pki::new(honest);
    for (name, expected) in [("kinds", Missing::OtherKind), ("nowhere", Missing::Nowhere)] {
        let bex = Bex::new(&Server::of(name), false);
        assert_eq!(bex.refused().missing(), Some(expected));
    }
    assert_eq!(pki.connections.load(SeqCst), 0);
}

/// What a server may answer instead. Each gets one request, whatever it says, and nothing is kept.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn answers_that_are_not_the_certificate() {
    let answer = |text: &'static str| move |_: &str| Some(text.as_bytes().to_vec());
    let two = [ISSUING, POLICY].concat();
    let cut = &ISSUING[..ISSUING.len() - 1];
    let huge = vec![b'0'; 70_000];
    type Case = (
        Box<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>,
        Unfetched,
    );
    let cases: Vec<Case> = vec![
        // One that wants the person's Windows account.
        (
            Box::new(answer(
                "HTTP/1.1 401 No\r\nwww-authenticate: Negotiate\r\nwww-authenticate: NTLM\r\ncontent-length: 0\r\n\r\n",
            )),
            Unfetched::WantsSignIn,
        ),
        (
            Box::new(answer(
                "HTTP/1.1 302 There\r\nlocation: http://localhost:47816/issuing.cer\r\ncontent-length: 0\r\n\r\n",
            )),
            Unfetched::Moved,
        ),
        (
            Box::new(answer(
                "HTTP/1.1 301 There\r\nlocation: file://127.0.0.1/share/x.cer\r\ncontent-length: 0\r\n\r\n",
            )),
            Unfetched::Moved,
        ),
        (
            Box::new(answer("HTTP/1.1 404 No\r\ncontent-length: 0\r\n\r\n")),
            Unfetched::Status(404),
        ),
        (
            Box::new(|_| Some(ok(b"<html>Sign in to the guest network</html>"))),
            Unfetched::NotACertificate,
        ),
        (
            Box::new(move |_| Some(ok(&huge))),
            Unfetched::NotACertificate,
        ),
        (
            Box::new(move |_| Some(ok(&two))),
            Unfetched::NotACertificate,
        ),
        (Box::new(move |_| Some(ok(cut))), Unfetched::NotACertificate),
        (Box::new(|_| Some(ok(b""))), Unfetched::NotACertificate),
        (
            Box::new(answer("rubbish\r\n\r\n")),
            Unfetched::NotACertificate,
        ),
        // A certificate, and even one with the right name.
        (Box::new(|_| Some(ok(POLICY))), Unfetched::NotTheIssuer),
        (
            Box::new(|_| Some(ok(chain!("impostor.cer")))),
            Unfetched::NotTheIssuer,
        ),
    ];
    let server = Server::near();
    for (answer, expected) in cases {
        let pki = Pki::new(answer);
        let bex = Bex::new(&server, true);
        let result = bex.s3.fetch(&bex.saved(), &bex.offer(), &Cancel::new());
        assert_eq!(result.failed, Some(expected));
        assert_eq!((result.certificates.len(), result.verdict), (0, None));
        let requests = pki.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:?}");
        let request = requests[0].to_ascii_lowercase();
        assert!(!request.contains("authorization"), "{request}");
    }
}

#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn other_forms_of_the_certificate() {
    let server = Server::near();
    for body in [&chain!("both.p7b")[..], chain!("issuing.pem")] {
        let _pki = Pki::new(move |path| match path {
            "/issuing.cer" => Some(ok(body)),
            other => honest(other),
        });
        let bex = Bex::new(&server, true);
        let result = bex.s3.fetch(&bex.saved(), &bex.offer(), &Cancel::new());
        assert_eq!(
            result.verdict,
            Some(Verdict::Trusted),
            "{:?}",
            result.failed
        );
        assert_eq!(Origin::of(&result.certificates[0]).name, "Fetch Issuing");
    }
}

/// Whoever leaves while Bex looks for the missing certificate has not been refused: the location is not marked for it.
#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn left_while_its_issuer_is_asked_for() {
    let _pki = Pki::new(|_| None);
    let bex = Bex::new(&Server::near(), false);
    decides(&bex, UnknownCertificate::Ask, true);
    let (at, cancel) = (bex.saved().location(), Cancel::new());
    let stops = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        stops.cancel();
    });
    let place = bex.s3.place(&at).unwrap();
    let left = place.list(&at, &cancel, &mut |_| ControlFlow::Continue(()));
    assert!(left.unwrap_err().is_cancelled());
    // And who stays is told.
    let error = bex.list().unwrap_err();
    assert!(Problem::of(&error).unwrap().is_about_certificate());
}

#[test]
#[cfg_attr(windows, ignore = "needs data/chain/servers.py")]
fn a_silent_server_can_be_left_alone() {
    let pki = Pki::new(|_| None);
    let bex = Bex::new(&Server::near(), true);
    let (offer, cancel) = (bex.offer(), Cancel::new());
    let stops = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        stops.cancel();
    });
    let began = Instant::now();
    let result = bex.s3.fetch(&bex.saved(), &offer, &cancel);
    assert_eq!(result.failed, Some(Unfetched::Stopped));
    assert!(began.elapsed() < Duration::from_secs(3));
    // And it doesn't wait forever.
    let began = Instant::now();
    let result = bex.s3.fetch(&bex.saved(), &offer, &Cancel::new());
    assert_eq!(result.failed, Some(Unfetched::NoAnswer));
    assert!(began.elapsed() < Duration::from_secs(20));
    pki.leave();
    let result = bex.s3.fetch(&bex.saved(), &offer, &Cancel::new());
    assert!(
        matches!(
            result.failed,
            Some(Unfetched::Unreachable | Unfetched::NoAnswer)
        ),
        "{:?}",
        result.failed
    );
}
