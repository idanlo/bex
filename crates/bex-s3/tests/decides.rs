//! What Bex decides by itself about a server's certificate, against a real server in this process that shows one
//! certificate or another. `data/renewed` has one server through the years, and what somebody in between could show.
//!
//! On Windows the servers have to be other programs: SChannel sends the certificates that Windows has, and not those of a
//! file. So these run on the Mac, and the VM has a kit of its own.
#![cfg(not(windows))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpListener,
    ops::ControlFlow,
    sync::{Arc, Mutex, atomic::AtomicUsize, atomic::Ordering::SeqCst},
    thread,
};

use bex_core::{backend::Backend as _, error::Error, job::Cancel, location::Location};
use bex_platform::{MemorySecrets, Secret};
use bex_s3::{Problem, Rules, S3, ServerCertificate};
use bex_settings::{
    Addressing, ByItself, Connection, Connections, DataFolder, SignIn, Store, Trust,
    UnknownCertificate,
};
use native_tls::{Identity, TlsAcceptor};

macro_rules! renewed {
    ($pem:literal, $key:literal) => {
        (
            &include_bytes!(concat!("data/renewed/", $pem, ".pem"))[..],
            &include_bytes!(concat!("data/renewed/", $key, ".key"))[..],
        )
    };
}

const LISTING: &str = "<ListBucketResult><IsTruncated>false</IsTruncated>\
    <Contents><Key>a.txt</Key><Size>1</Size></Contents></ListBucketResult>";

const STARTED: &str =
    "<InitiateMultipartUploadResult><UploadId>u</UploadId></InitiateMultipartUploadResult>";

struct Server {
    port: u16,
    shows: Arc<Mutex<&'static str>>,
    requests: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
}

/// One at a time: macOS crashes now and then when two threads import their first key together.
fn identity(pem: &[u8], key: &[u8]) -> native_tls::Result<Identity> {
    static KEYS: Mutex<()> = Mutex::new(());
    let _alone = KEYS.lock();
    Identity::from_pkcs8(pem, key)
}

impl Server {
    fn new(shows: &'static str) -> Self {
        let all: HashMap<&str, (&[u8], &[u8])> = HashMap::from([
            ("first", renewed!("first", "first")),
            ("second", renewed!("second", "second")),
            ("first alone", renewed!("first.alone", "first")),
            ("second alone", renewed!("second.alone", "second")),
            ("stolen", renewed!("stolen", "stolen")),
            (
                "stolen, real CA",
                renewed!("stolen.with-the-real-one", "stolen"),
            ),
            ("wider", renewed!("wider", "wider")),
            ("old", renewed!("old", "old")),
            (
                "self",
                (
                    include_bytes!("data/first.pem"),
                    include_bytes!("data/first.key"),
                ),
            ),
            (
                "another self",
                (
                    include_bytes!("data/second.pem"),
                    include_bytes!("data/second.key"),
                ),
            ),
        ]);
        let acceptors: HashMap<&str, Arc<TlsAcceptor>> = all
            .into_iter()
            .map(|(name, (pem, key))| {
                let identity = identity(pem, key).expect(name);
                (name, Arc::new(TlsAcceptor::new(identity).unwrap()))
            })
            .collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            shows: Arc::new(Mutex::new(shows)),
            requests: Arc::default(),
            connections: Arc::default(),
        };
        let (shows, requests) = (server.shows.clone(), server.requests.clone());
        let connections = server.connections.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                connections.fetch_add(1, SeqCst);
                let acceptor = acceptors[*shows.lock().unwrap()].clone();
                let requests = requests.clone();
                thread::spawn(move || {
                    let Ok(mut stream) = acceptor.accept(stream.unwrap()) else {
                        return;
                    };
                    loop {
                        let (mut head, mut byte) = (Vec::new(), [0]);
                        while !head.ends_with(b"\r\n\r\n") {
                            match stream.read(&mut byte) {
                                Ok(1) => head.push(byte[0]),
                                _ => return,
                            }
                        }
                        requests.fetch_add(1, SeqCst);
                        // A test of a location begins an upload, and ends it.
                        let body = if head.starts_with(b"POST ") {
                            STARTED
                        } else {
                            LISTING
                        };
                        let length = body.len();
                        let answer =
                            format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n{body}");
                        if stream.write_all(answer.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        server
    }

    fn shows(&self, name: &'static str) {
        *self.shows.lock().unwrap() = name;
    }

    fn requests(&self) -> usize {
        self.requests.load(SeqCst)
    }

    fn connection(&self, id: &str) -> Connection {
        Connection {
            id: id.into(),
            name: id.into(),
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
}

struct Bex {
    s3: S3,
    store: Store<Connections>,
    unknown: Arc<Mutex<UnknownCertificate>>,
    told: Arc<AtomicUsize>,
    folder: tempfile::TempDir,
}

fn secret() -> Option<Secret> {
    Some(Secret::new("top-secret"))
}

impl Bex {
    /// As it is started, with the location "nas".
    fn new(server: &Server) -> Self {
        let bex = Self::start(tempfile::tempdir().unwrap());
        bex.s3
            .save(server.connection("nas"), secret().as_ref())
            .unwrap();
        bex
    }

    fn start(folder: tempfile::TempDir) -> Self {
        let store: Store<Connections> = DataFolder::at(folder.path()).store();
        let s3 = S3::new(store.clone(), Arc::new(MemorySecrets::default()));
        for one in &store.get().connections {
            s3.save(one.clone(), secret().as_ref()).unwrap();
        }
        let unknown = Arc::new(Mutex::new(UnknownCertificate::default()));
        let asked = unknown.clone();
        s3.decide_by(move || Rules {
            unknown: *asked.lock().unwrap(),
            fetch: true,
        });
        let told: Arc<AtomicUsize> = Arc::default();
        let counted = told.clone();
        s3.when_decided(move |_| _ = counted.fetch_add(1, SeqCst));
        Self {
            s3,
            store,
            unknown,
            told,
            folder,
        }
    }

    fn restart(self) -> Self {
        self.store.flush();
        Self::start(self.folder)
    }

    fn set(&self, unknown: UnknownCertificate) {
        *self.unknown.lock().unwrap() = unknown;
    }

    fn saved(&self) -> Connection {
        self.s3.connections().connections[0].clone()
    }

    fn list(&self, id: &str) -> Result<(), Error> {
        let all = self.s3.connections();
        let connection = all.connections.iter().find(|c| c.id == id).unwrap();
        self.list_at(&connection.location())
    }

    fn list_at(&self, at: &Location) -> Result<(), Error> {
        let place = self.s3.place(at)?;
        place.list(at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
    }

    /// The next connection, and not one that is open from before.
    fn anew(&self) {
        let nas = self.saved();
        self.s3.save(nas, None).unwrap();
    }

    #[track_caller]
    fn refused(&self, server: &Server) -> Arc<ServerCertificate> {
        self.anew();
        let (asked, before) = (server.requests(), self.saved());
        let error = self.list("nas").expect_err("a refusal");
        let problem = Problem::of(&error).expect("one of S3");
        assert!(problem.is_about_certificate(), "{error}");
        assert_eq!(server.requests(), asked, "nothing was sent");
        assert_eq!(self.saved(), before, "nothing was remembered");
        let id = self.saved().conn_id();
        self.s3.refused_certificate(&id).expect("the certificate")
    }
}

/// Endpoint and keys, and the files are there. Then the same after a restart, and nothing else.
#[test]
fn the_first_certificate_is_remembered_and_no_other() {
    for (first, other) in [("self", "another self"), ("first alone", "stolen")] {
        let server = Server::new(first);
        let bex = Bex::new(&server);
        bex.list("nas").unwrap();
        assert_eq!(server.connections.load(SeqCst), 1, "no detour");
        assert_eq!(bex.told.load(SeqCst), 1);
        let nas = bex.saved();
        assert_eq!(nas.accepted.len(), 1);
        assert_eq!(nas.accepted[0].by_itself, Some(ByItself::First));
        assert_eq!(
            nas.accepted[0].address,
            format!("https://127.0.0.1:{}", server.port)
        );
        assert!(nas.accepted[0].accepted_on.is_some());
        assert!(bex.s3.connections().vouched.is_empty(), "Windows didn't");
        assert!(bex.s3.remembered(&nas.accepted[0]).is_some());
        // The same connection, and a new one.
        bex.list("nas").unwrap();
        assert_eq!(server.connections.load(SeqCst), 1);
        let bex = bex.restart();
        bex.list("nas").unwrap();
        assert_eq!(bex.told.load(SeqCst), 0, "silently");
        assert_eq!(bex.saved().accepted, nas.accepted);
        assert!(bex.s3.remembered(&nas.accepted[0]).is_some());
        let details = bex_s3::by_itself(&nas, None);
        assert!(
            details.contains("Remembered, as the first one there:"),
            "{details}"
        );

        server.shows(other);
        bex.refused(&server);
        bex.refused(&server);
        assert_eq!(bex.told.load(SeqCst), 0);
        // The right one is still the right one.
        server.shows(first);
        bex.anew();
        bex.list("nas").unwrap();
    }
}

#[test]
fn a_renewal_from_the_same_authority() {
    let server = Server::new("first");
    let bex = Bex::new(&server);
    bex.list("nas").unwrap();
    let first = bex.saved().accepted[0].clone();
    assert!(!first.issuer_key.is_empty());
    // An authority with the same name; the real one's certificate beside a signature that isn't its; another server of the
    // company; one that is too old; and the real renewal, whose issuer the server has left out this time.
    for other in [
        "stolen",
        "stolen, real CA",
        "wider",
        "old",
        "self",
        "second alone",
    ] {
        server.shows(other);
        bex.refused(&server);
    }
    assert_eq!(bex.told.load(SeqCst), 1);

    server.shows("second");
    // Not in the other settings.
    for unknown in [UnknownCertificate::Ask, UnknownCertificate::Refuse] {
        bex.set(unknown);
        bex.refused(&server);
    }
    bex.set(UnknownCertificate::Remember);
    // Nor when Windows vouched for this server before.
    let address = first.address.clone();
    bex.store.update(|all| all.vouch(&address, "ab"));
    bex.refused(&server);
    bex.store.update(|all| all.vouched.clear());

    bex.anew();
    bex.list("nas").unwrap();
    assert_eq!(bex.told.load(SeqCst), 2);
    let now = bex.saved().accepted;
    assert_eq!(now.len(), 1, "in the place of the first");
    assert_ne!(now[0].sha256, first.sha256);
    assert_eq!(now[0].issuer_key, first.issuer_key);
    assert_eq!(now[0].by_itself, Some(ByItself::Renewed));
    // It is the start of the next one.
    server.shows("stolen, real CA");
    bex.refused(&server);
}

/// The first time the server left its issuer out, so nothing can prove a renewal.
#[test]
fn no_renewal_without_the_issuer_before() {
    let server = Server::new("first alone");
    let bex = Bex::new(&server);
    bex.list("nas").unwrap();
    server.shows("second");
    let shown = bex.refused(&server);
    // The person can still say yes, and a renewal of that one needs nobody.
    let id = bex.saved().conn_id();
    bex.s3.accept(&id, &shown).unwrap();
    server.shows("first");
    bex.anew();
    bex.list("nas").unwrap();
}

#[test]
fn taken_back_is_taken_back() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    let id = bex.saved().conn_id();
    // A copy that is running, with its connection open.
    let at = bex.saved().location();
    let running = bex.s3.place(&at).unwrap();
    let list = || running.list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()));
    list().unwrap();
    let remembered = bex.saved().accepted[0].clone();
    bex.s3.forget_accepted(&id, &remembered).unwrap();
    let asked = server.requests();
    let error = list().unwrap_err();
    assert!(
        Problem::of(&error).unwrap().is_about_certificate(),
        "{error}"
    );
    assert_eq!(server.requests(), asked, "also on the open connection");
    // It isn't remembered again behind the person's back, whatever the server shows, also after a restart.
    bex.refused(&server);
    let bex = bex.restart();
    bex.refused(&server);
    server.shows("another self");
    let other = bex.refused(&server);
    // The person decides, and from then on it is as before.
    bex.s3.accept(&id, &other).unwrap();
    bex.list("nas").unwrap();
    assert!(bex.saved().ask_at.is_empty());
    assert_eq!(bex.saved().accepted[0].by_itself, None);
    server.shows("self");
    bex.refused(&server);
}

#[test]
fn the_settings_decide() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    let id = bex.saved().conn_id();
    bex.set(UnknownCertificate::Ask);
    let shown = bex.refused(&server);
    bex.s3.accept(&id, &shown).unwrap();
    bex.list("nas").unwrap();
    // Also what a person has trusted, for as long as that is chosen.
    bex.set(UnknownCertificate::Refuse);
    bex.refused(&server);
    bex.set(UnknownCertificate::Ask);
    bex.anew();
    bex.list("nas").unwrap();
}

#[test]
fn a_server_that_windows_trusted_until_now() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    let address = format!("https://127.0.0.1:{}", server.port);
    bex.store.update(|all| all.vouch(&address, "ab"));
    let shown = bex.refused(&server);
    // The very certificate that Windows accepted.
    bex.store.update(|all| all.vouch(&address, &shown.sha256));
    bex.refused(&server);
    // In a dialog too.
    let new = Connection {
        id: String::new(),
        ..server.connection("new")
    };
    let refused = bex.s3.test(&new, secret(), &Cancel::new()).unwrap_err();
    assert!(refused.problem.is_about_certificate() && refused.decided.is_none());

    // Remembered by Bex first, then trusted by Windows, and now not any more: nobody has decided about that yet.
    bex.store.update(|all| all.vouched.clear());
    bex.anew();
    bex.list("nas").unwrap();
    bex.store.update(|all| all.vouch(&address, &shown.sha256));
    bex.refused(&server);
    let id = bex.saved().conn_id();
    bex.s3.accept(&id, &shown).unwrap();
    bex.list("nas").unwrap();
}

#[test]
fn a_location_with_a_file_trusts_the_file() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    let file = bex.folder.path().join("it.pem");
    std::fs::write(&file, include_bytes!("data/renewed/first.pem")).unwrap();
    let with_file = Connection {
        trust: Trust::File(file),
        ..bex.saved()
    };
    bex.s3.save(with_file, None).unwrap();
    bex.refused(&server);
}

#[test]
fn another_location_with_the_same_server() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    bex.list("nas").unwrap();
    let second = server.connection("second");
    bex.s3.save(second.clone(), secret().as_ref()).unwrap();
    // The same certificate: remembered here too.
    bex.list("second").unwrap();
    bex.s3.remove(&second.conn_id()).unwrap();
    // Another one: the server has changed, and that this location is new says nothing.
    bex.s3.save(second.clone(), secret().as_ref()).unwrap();
    server.shows("another self");
    let asked = server.requests();
    bex.list("second").unwrap_err();
    let new = Connection {
        id: String::new(),
        ..server.connection("new")
    };
    bex.s3.test(&new, secret(), &Cancel::new()).unwrap_err();
    assert_eq!(server.requests(), asked);
}

/// "Test connection" in the dialog: nothing is saved, and the dialog gets what to save.
#[test]
fn a_location_that_is_not_saved_yet() {
    let server = Server::new("first");
    let bex = Bex::start(tempfile::tempdir().unwrap());
    let mut new = Connection {
        id: String::new(),
        ..server.connection("new")
    };
    let tested = bex.s3.test(&new, secret(), &Cancel::new()).unwrap();
    let decided = tested.decided.expect("something was decided");
    assert_eq!(decided.accepted.len(), 1);
    assert!(bex.s3.connections().connections.is_empty());
    assert!(bex.s3.remembered(&decided.accepted[0]).is_some());
    new.accepted = decided.accepted;
    let again = bex.s3.test(&new, secret(), &Cancel::new()).unwrap();
    assert_eq!(again.decided, None);
    server.shows("another self");
    bex.s3.test(&new, secret(), &Cancel::new()).unwrap_err();
    // Another address is another server.
    new.endpoint = Some(format!("https://localhost:{}", server.port));
    server.shows("first");
    let moved = bex.s3.test(&new, secret(), &Cancel::new()).unwrap();
    assert_eq!(moved.decided.unwrap().accepted.len(), 2);
}

/// Every bucket has an address of its own, and all of them are the same server.
#[test]
fn a_bucket_in_front_of_a_server_that_is_known() {
    for known in ["remembered", "accepted by Windows"] {
        let server = Server::new("first");
        let bex = Bex::new(&server);
        let nas = Connection {
            endpoint: Some(format!("https://localhost:{}", server.port)),
            addressing: Addressing::VirtualHost,
            ..bex.saved()
        };
        bex.s3.save(nas, None).unwrap();
        let bucket = |name: &str| {
            let at = Location::parse(&format!("s3://{name}/")).unwrap();
            at.with_conn(&bex.saved().conn_id())
        };
        if known == "remembered" {
            bex.list_at(&bucket("one")).unwrap();
        } else {
            let endpoint = format!("https://localhost:{}", server.port);
            bex.store.update(|all| all.vouch(&endpoint, "ab"));
        }
        let (asked, before) = (server.requests(), bex.saved());
        server.shows("stolen, real CA");
        bex.list_at(&bucket("two")).unwrap_err();
        assert_eq!(server.requests(), asked, "{known}");
        assert_eq!(bex.saved(), before);
        // In a new location for that server too.
        let new = Connection {
            id: String::new(),
            name: "new".into(),
            bucket: "three".into(),
            ..before.clone()
        };
        bex.s3.test(&new, secret(), &Cancel::new()).unwrap_err();
        assert_eq!(server.requests(), asked, "{known}");
        if known != "remembered" {
            continue;
        }
        // The one it had is the same server, and so is its renewal.
        server.shows("first");
        bex.list_at(&bucket("two")).unwrap();
        server.shows("second");
        bex.list_at(&bucket("three")).unwrap();
        assert_eq!(bex.saved().accepted.len(), 3);
        // Another machine that has such a name, in a location of its own.
        let other = Connection {
            id: String::new(),
            endpoint: Some(format!("https://test.localhost:{}", server.port)),
            addressing: Addressing::Path,
            accepted: Vec::new(),
            ..new
        };
        server.shows("self");
        bex.s3.test(&other, secret(), &Cancel::new()).unwrap();
    }
}

/// The file of a profile or of the environment is as good as one that was chosen in the location.
#[test]
#[allow(unsafe_code)]
fn a_file_that_the_environment_names() {
    let server = Server::new("first");
    let bex = Bex::new(&server);
    let file = bex.folder.path().join("it.pem");
    std::fs::write(&file, include_bytes!("data/renewed/first.pem")).unwrap();
    // SAFETY: only this test reads them, and nothing here reads the environment by other means than Rust's.
    unsafe {
        std::env::set_var("AWS_ACCESS_KEY_ID", "KEYID");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "top-secret");
        std::env::set_var("AWS_CA_BUNDLE", &file);
    }
    let with_environment = Connection {
        sign_in: SignIn::Environment,
        ..bex.saved()
    };
    bex.s3.save(with_environment, None).unwrap();
    server.shows("self");
    bex.refused(&server);
    // What Bex remembered before there was a file doesn't count any more.
    // SAFETY: as above.
    unsafe { std::env::remove_var("AWS_CA_BUNDLE") };
    bex.anew();
    bex.list("nas").unwrap();
    // SAFETY: as above.
    unsafe { std::env::set_var("AWS_CA_BUNDLE", &file) };
    bex.refused(&server);
}

#[test]
fn no_in_one_location_is_no_in_all() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    bex.list("nas").unwrap();
    let nas = bex.saved();
    bex.s3
        .forget_accepted(&nas.conn_id(), &nas.accepted[0])
        .unwrap();
    let second = server.connection("second");
    bex.s3.save(second, secret().as_ref()).unwrap();
    let asked = server.requests();
    bex.list("second").unwrap_err();
    assert_eq!(server.requests(), asked);
}

/// As when a second one runs as administrator.
#[test]
fn two_of_bex_on_one_folder() {
    let server = Server::new("self");
    let one = Bex::new(&server);
    one.store.flush();
    let store: Store<Connections> = DataFolder::at(one.folder.path()).store();
    let two = S3::new(store.clone(), Arc::new(MemorySecrets::default()));
    two.decide_by(|| Rules {
        unknown: UnknownCertificate::Remember,
        fetch: false,
    });
    let nas = store.get().connections[0].clone();
    one.list("nas").unwrap();
    // The other one was started before that.
    server.shows("another self");
    two.save(nas.clone(), secret().as_ref()).unwrap();
    let asked = server.requests();
    let list = || {
        let at = nas.location();
        let place = two.place(&at)?;
        place.list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
    };
    list().unwrap_err();
    assert_eq!(server.requests(), asked);
    server.shows("self");
    list().unwrap();
    store.flush();
    let after = DataFolder::at(one.folder.path()).store::<Connections>();
    assert_eq!(after.get().connections[0].accepted, one.saved().accepted);
}

/// "Copy details" after Bex was started again.
#[test]
fn what_is_said_about_one_from_before() {
    let server = Server::new("first");
    let bex = Bex::new(&server);
    bex.list("nas").unwrap();
    let one = bex.saved().accepted[0].clone();
    let details = |bex: &Bex| {
        let shown = bex.s3.remembered(&one).unwrap();
        bex_s3::details(Some(&shown.evidence), "", "It works.")
    };
    let first = details(&bex);
    let bex = bex.restart();
    let text = details(&bex);
    assert!(
        text.contains(&format!("Server: {}\n", one.address)),
        "{text}"
    );
    assert!(text.contains("THE SERVER'S CERTIFICATE"), "{text}");
    for wrong in ["nothing was sent", "didn't answer", "No certificate"] {
        assert!(!text.contains(wrong), "{text}");
    }
    // The server was asked again, and it is all there.
    bex.list("nas").unwrap();
    let again = details(&bex);
    assert!(again.contains("CERTIFICATES THE SERVER SENT: 2"), "{again}");
    assert_eq!(again.lines().count(), first.lines().count());
}

#[test]
fn refuse_ends_what_is_open() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    bex.list("nas").unwrap();
    bex.set(UnknownCertificate::Refuse);
    let asked = server.requests();
    bex.list("nas").unwrap_err();
    assert_eq!(server.requests(), asked);
}

/// At the switch, and not only when somebody uses it the next time. What Windows or a file trusts has nothing to do with it.
#[test]
fn who_refuses_can_end_it_at_once() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    let id = bex.saved().conn_id();
    assert_eq!(bex.s3.end_accepted(), [], "nothing is open yet");
    bex.list("nas").unwrap();
    bex.set(UnknownCertificate::Refuse);
    assert_eq!(bex.s3.end_accepted(), [id]);
    assert_eq!(bex.s3.end_accepted(), []);
    let (asked, saved) = (server.requests(), bex.saved());
    bex.list("nas").unwrap_err();
    assert_eq!(server.requests(), asked);
    assert_eq!(
        bex.saved(),
        saved,
        "it counts again when that is changed back"
    );
    // Without a certificate that somebody trusted there is nothing to end.
    let store = &bex.store;
    store.update(|all| all.connections[0].accepted.clear());
    bex.list("nas").unwrap_err();
    assert_eq!(bex.s3.end_accepted(), []);
}

/// Many connections at once are one decision.
#[test]
fn all_at_once() {
    let server = Server::new("self");
    let bex = Bex::new(&server);
    thread::scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| bex.list("nas").unwrap());
        }
    });
    assert_eq!(bex.saved().accepted.len(), 1);
    assert_eq!(bex.told.load(SeqCst), 1);
}

/// Who only asks keeps being asked: `bex-cli`, and everybody who doesn't say how to decide.
#[test]
fn nothing_is_decided_without_rules() {
    let server = Server::new("self");
    let store: Store<Connections> = Store::in_memory(Connections::default());
    let s3 = S3::new(store, Arc::new(MemorySecrets::default()));
    let refused = s3
        .test(&server.connection("nas"), secret(), &Cancel::new())
        .unwrap_err();
    assert!(refused.problem.is_about_certificate() && refused.decided.is_none());
    assert_eq!(server.requests(), 0);
}
