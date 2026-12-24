//! "Fetch certificate" in the dialog and in a tab, with an S3 server that leaves its issuer's certificate out, and the
//! server of that issuer. The certificates are those of `bex-s3`, and name http://127.0.0.1:47816.

use std::{
    fs::{File, TryLockError},
    io::Write as _,
    net::TcpListener,
    ops::ControlFlow,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bex_core::{Location, backend::Backends, error::Error, job::Cancel};
use bex_platform::{MemorySecrets, Services};
use bex_settings::{Connection, DataFolder, SignIn, Trust};
use bex_ui::{Theme, ThemeChoice};
use bex_workbench::{WindowRequest, open_window};
use gpui::{TestAppContext, TestBackgroundExecutorExt as _, VisualTestContext};
use native_tls::{Identity, TlsAcceptor};

use crate::{Remedy, Setup, Trouble, follow, places, trouble};

macro_rules! chain {
    ($name:literal) => {
        include_bytes!(concat!("../../bex-s3/tests/data/chain/", $name))
    };
}

fn head(stream: &mut impl std::io::Read) -> Option<String> {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return None,
        }
    }
    Some(String::from_utf8_lossy(&head).into_owned())
}

fn answer(status: &str, body: &[u8]) -> Vec<u8> {
    let length = body.len();
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/xml\r\ncontent-length: {length}\r\n\r\n"
    );
    [head.as_bytes(), body].concat()
}

/// What the issuer's server was asked for, and what it has.
#[derive(Clone, Default)]
struct Pki {
    asked: Arc<Mutex<Vec<String>>>,
    has: Arc<Mutex<Option<bool>>>,
}

/// Locks a file, unless another program keeps it for longer than `most`: a test that hangs while it has the lock must not
/// make those of every other checkout wait for ever without a word.
fn lock(path: &Path, most: Duration) -> Result<File, String> {
    let file = File::create(path).map_err(|e| format!("can't open {}: {e}", path.display()))?;
    let began = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if began.elapsed() < most => {
                std::thread::sleep(Duration::from_millis(50));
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

impl Pki {
    fn new() -> Self {
        let pki = Self::default();
        // Not while the tests of `bex-s3` use the address, here or in another checkout: see `only_here` there. The system
        // gives it back when this program ends, and until then its server is there.
        let here = std::env::temp_dir().join("bex-test-port-47816.lock");
        let here = lock(&here, Duration::from_secs(600)).unwrap_or_else(|why| panic!("{why}"));
        let began = Instant::now();
        let listener = loop {
            match TcpListener::bind("127.0.0.1:47816") {
                Ok(listener) => break listener,
                Err(e) if began.elapsed() > Duration::from_secs(60) => panic!("47816: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        let this = pki.clone();
        std::thread::spawn(move || {
            let _here = here;
            for stream in listener.incoming() {
                let (this, mut stream) = (this.clone(), stream.unwrap());
                std::thread::spawn(move || {
                    let Some(head) = head(&mut stream) else {
                        return;
                    };
                    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                    this.asked.lock().unwrap().push(path.clone());
                    let has = loop {
                        // `None`: it is thinking.
                        match *this.has.lock().unwrap() {
                            Some(has) => break has,
                            None => std::thread::sleep(Duration::from_millis(5)),
                        }
                    };
                    let answer = match &*path {
                        "/issuing.cer" if has => answer("200 OK", chain!("issuing.cer")),
                        "/policy.cer" if has => answer("200 OK", chain!("policy.cer")),
                        _ => answer("404 No", b""),
                    };
                    _ = stream.write_all(&answer);
                });
            }
        });
        pki
    }

    fn has(&self, has: Option<bool>) {
        *self.has.lock().unwrap() = has;
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

fn s3_server() -> String {
    const LISTING: &str =
        "<ListBucketResult><Name>b</Name><IsTruncated>false</IsTruncated></ListBucketResult>";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let identity = Identity::from_pkcs8(chain!("near.pem"), chain!("near.key")).unwrap();
    let acceptor = Arc::new(TlsAcceptor::builder(identity).build().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let acceptor = acceptor.clone();
            std::thread::spawn(move || {
                let Ok(mut stream) = acceptor.accept(stream.unwrap()) else {
                    return;
                };
                while head(&mut stream).is_some() {
                    _ = stream.write_all(&answer("200 OK", LISTING.as_bytes()));
                }
            });
        }
    });
    format!("https://{address}")
}

fn wait(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// One test, because the address in the certificates can only be one server's at a time.
#[gpui::test]
async fn whom_a_button_names_is_asked_when_it_is_pressed(cx: &mut TestAppContext) {
    let pki = Pki::new();
    let files = tempfile::tempdir().unwrap();
    let root = files.path().join("root.pem");
    std::fs::write(&root, chain!("root.pem")).unwrap();
    let store = DataFolder::at(files.path()).store();
    let s3 = bex_s3::S3::new(store.clone(), Arc::new(MemorySecrets::default()));
    let connection = Connection {
        id: "nas".into(),
        name: "NAS".into(),
        endpoint: Some(s3_server()),
        region: "us-east-1".into(),
        bucket: "b".into(),
        prefix: String::new(),
        sign_in: SignIn::None,
        addressing: Default::default(),
        trust: Trust::File(root),
        accepted: Vec::new(),
        fetched: Vec::new(),
        ask_at: Vec::new(),
        told: Vec::new(),
        proxy: Default::default(),
    };
    s3.save(connection.clone(), None).unwrap();
    let backends = Backends::new();
    cx.executor().allow_parking();
    let opening = cx.update(|cx| {
        Theme::init(ThemeChoice::Dark, cx);
        bex_workbench::init(cx);
        let setup = Setup {
            s3,
            store,
            format: Services::fallback().format,
            backends: backends.clone(),
        };
        crate::init(setup, cx);
        open_window(WindowRequest::default(), cx)
    });
    let window = opening.await.expect("the window opens");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let at: Location = connection.location();
    let list = || -> Result<(), Error> {
        let backend = backends.for_location(&at).expect("a backend");
        backend.list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
    };
    let say = |error: &Error, cx: &mut VisualTestContext| -> Trouble {
        cx.update(|_, cx| trouble(error, &at, crate::Action::List, cx).unwrap())
    };
    let labels = |trouble: &Trouble| -> Vec<String> {
        let all = trouble.remedies.iter();
        all.map(|r| trouble.label(*r).to_string()).collect()
    };

    let error = list().unwrap_err();
    let first = say(&error, &mut cx);
    assert!(
        first.text.ends_with("Other programs fetch such a certificate from the network without a word. Bex can ask 127.0.0.1:47816 for it."),
        "{}",
        first.text
    );
    assert_eq!(
        labels(&first),
        [
            "Fetch certificate from 127.0.0.1:47816",
            "Show certificate\u{2026}",
            "Choose certificate\u{2026}",
            "Edit location"
        ]
    );
    // Every other button, but the ones that ask Windows for a file.
    for remedy in [Remedy::ShowCertificate, Remedy::EditLocation, Remedy::Stop] {
        cx.update(|window, cx| follow(&first, remedy, &at, window, cx));
        cx.run_until_parked();
    }
    assert_eq!(pki.asked(), 0);

    // Pressed, and pressed again while it runs.
    let press = |trouble: &Trouble, remedy, cx: &mut VisualTestContext| {
        cx.update(|window, cx| follow(trouble, remedy, &at, window, cx))
    };
    assert!(press(&first, Remedy::FetchCertificate, &mut cx));
    assert!(press(&first, Remedy::FetchCertificate, &mut cx));
    let running = say(&error, &mut cx);
    assert_eq!(
        running.text,
        "Asking 127.0.0.1:47816 for the missing certificate\u{2026}"
    );
    assert_eq!(running.remedies, [Remedy::Stop]);
    wait(&mut cx, "the request", |_| pki.asked() == 1);
    assert!(press(&running, Remedy::Stop, &mut cx));
    assert_eq!(say(&error, &mut cx), first);

    // It has none.
    pki.has(Some(false));
    press(&first, Remedy::FetchCertificate, &mut cx);
    wait(&mut cx, "an answer", |cx| {
        !say(&error, cx).remedies.contains(&Remedy::Stop)
    });
    let failed = say(&error, &mut cx);
    assert!(
        failed.text.starts_with("Bex asked 127.0.0.1:47816 for the missing certificate, but it has none there (HTTP 404). The certificate for 127.0.0.1 still can't be checked."),
        "{}",
        failed.text
    );
    let mut again = labels(&first);
    again[0] = "Try to fetch it again".into();
    assert_eq!(labels(&failed), again);
    assert_eq!(pki.asked(), 2);

    // It has them.
    pki.has(Some(true));
    press(&failed, Remedy::FetchAgain, &mut cx);
    let saved = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let saved = places(cx).read(cx).connections();
            saved.connections[0].clone()
        })
    };
    wait(&mut cx, "the certificates", |cx| {
        saved(cx).fetched.len() == 2
    });
    list().expect("the location works");
    assert_eq!(pki.asked(), 4);

    // The settings name them, and can forget them.
    let saved = saved(&mut cx);
    let kept = crate::certificate::kept(&saved.accepted, &saved.fetched);
    let format = Services::fallback().format;
    let (index, first) = &kept[0];
    assert_eq!((kept.len(), &*first.id(*index)), (2, "s3.fetched:0"));
    assert_eq!(first.in_short(&*format), "\u{201C}Fetch Issuing\u{201D}");
    let why = first.why(&*format).unwrap();
    assert!(
        why.starts_with("Fetched by Bex from 127.0.0.1:47816 on "),
        "{why}"
    );
    let form = crate::form::Form::of(&saved);
    assert_eq!(form.connection().fetched, saved.fetched);
    let gone = saved.fetched[0].clone();
    let id = saved.conn_id();
    cx.update(|window, cx| {
        crate::change(move |s3| s3.forget_fetched(&id, &gone), window, cx);
    });
    wait(&mut cx, "the refusal", |_| list().is_err());
    assert_eq!(pki.asked(), 4);

    in_the_dialog(&connection, &pki, &mut cx);
}

/// The same in "Add S3 location", where nothing is saved yet.
fn in_the_dialog(connection: &Connection, pki: &Pki, cx: &mut VisualTestContext) {
    use crate::dialog::tests_only as dialog;
    let mut form = crate::form::Form::of(connection);
    (form.id, form.name) = (String::new(), "Another".into());
    let asked = pki.asked();
    let view = dialog::open(form, cx);
    cx.update(|window, cx| dialog::press_test(&view, window, cx));
    wait(cx, "the test", |cx| dialog::outcome(&view, cx).is_some());
    let (text, labels) = dialog::outcome(&view, cx).unwrap();
    assert!(
        text.contains("Bex can ask 127.0.0.1:47816 for it."),
        "{text}"
    );
    assert_eq!(
        labels,
        [
            "Fetch certificate from 127.0.0.1:47816",
            "Show certificate\u{2026}",
            "Choose certificate\u{2026}"
        ]
    );
    assert_eq!(pki.asked(), asked);
    cx.update(|window, cx| dialog::press(&view, Remedy::FetchCertificate, window, cx));
    wait(cx, "the second test", |cx| {
        dialog::outcome(&view, cx).is_some()
    });
    let (text, labels) = dialog::outcome(&view, cx).unwrap();
    assert!(
        text.starts_with(
            "Bex fetched the missing certificate from 127.0.0.1:47816. The server is trusted now. "
        ),
        "{text}"
    );
    assert!(labels.is_empty());
    assert_eq!(pki.asked(), asked + 2);
    let connection = cx.update(|_, cx| dialog::connection(&view, cx));
    assert_eq!(connection.fetched.len(), 2);
}
