//! The dialog and the state behind it, against a small server in this process.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{Read as _, Write as _},
    net::TcpListener,
    ops::ControlFlow,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use bex_core::{Location, backend::Backends, error::ErrorKind, job::Cancel};
use bex_platform::{Secret, Secrets, Services};
use bex_settings::{Connection, Connections, DataFolder, SignIn, Store};
use bex_ui::{TextField, Theme, ThemeChoice};
use bex_workbench::{NavNode, NavSection as _};
use gpui::{
    AppContext as _, ClipboardItem, ClipboardKind, DismissEvent, Entity, Focusable as _,
    TestAppContext, TestBackgroundExecutorExt as _, VisualTestContext,
};
use parking_lot::Mutex;

use super::{LocationDialog, Outcome};
use crate::{
    PlacesEvent, Reach, Setup,
    form::{Form, SignInKind},
    is_back, places,
    section::S3Section,
};

/// What a test can type and find again: nobody's key.
const SECRET: &str = "correct horse battery staple";

#[derive(Default)]
struct Vault(Mutex<BTreeMap<String, Secret>>);

impl Secrets for Vault {
    fn get(&self, key: &str) -> bex_core::Result<Option<Secret>> {
        Ok(self.0.lock().get(key).cloned())
    }
    fn set(&self, key: &str, secret: &Secret) -> bex_core::Result<()> {
        self.0.lock().insert(key.into(), secret.clone());
        Ok(())
    }
    fn delete(&self, key: &str) -> bex_core::Result<()> {
        self.0.lock().remove(key);
        Ok(())
    }
    fn list(&self) -> bex_core::Result<Vec<String>> {
        Ok(self.0.lock().keys().cloned().collect())
    }
}

/// Answers every request with the same thing, until the test ends.
fn server(status: &'static str, body: &'static str) -> String {
    serve(move |_| (status, body.to_owned()))
}

/// `answer` gets the first line of a request.
fn serve(answer: impl Fn(&str) -> (&'static str, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head);
            let (status, body) = answer(head.lines().next().unwrap_or_default());
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\
                 Date: Thu, 24 Dec 2015 01:00:00 GMT\r\n\r\n{body}",
                body.len()
            );
            _ = stream.write_all(answer.as_bytes());
        }
    });
    format!("http://{address}")
}

/// An address on this computer where nobody answers.
fn nobody() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    format!("http://{}", listener.local_addr().expect("an address"))
}

const BUCKETS: &str = "<ListAllMyBucketsResult><Buckets>\
    <Bucket><Name>logs</Name></Bucket><Bucket><Name>media</Name></Bucket></Buckets></ListAllMyBucketsResult>";

struct Fixture {
    cx: VisualTestContext,
    dialog: Entity<LocationDialog>,
    saved: Rc<RefCell<Vec<Connection>>>,
    closed: Rc<RefCell<bool>>,
    folder: DataFolder,
    store: Store<Connections>,
    vault: Arc<Vault>,
    backends: Backends,
    _files: tempfile::TempDir,
}

fn fixture(form: Form, cx: &mut TestAppContext) -> Fixture {
    fixture_in(tempfile::tempdir().expect("a folder"), form, cx)
}

fn fixture_in(files: tempfile::TempDir, form: Form, cx: &mut TestAppContext) -> Fixture {
    let folder = DataFolder::at(files.path());
    let (vault, backends) = (Arc::new(Vault::default()), Backends::new());
    let store = folder.store::<Connections>();
    let setup = Setup {
        s3: bex_s3::S3::new(store.clone(), vault.clone()),
        store: store.clone(),
        format: Services::fallback().format,
        backends: backends.clone(),
    };
    // Servers and disks answer on threads of their own.
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(ThemeChoice::Dark, cx);
        bex_workbench::init(cx);
        crate::init(setup, cx);
    });
    let saved = Rc::<RefCell<Vec<_>>>::default();
    let closed = Rc::<RefCell<bool>>::default();
    let (note, shut) = (saved.clone(), closed.clone());
    let (dialog, mut cx) = cx.add_window_view(|window, cx| {
        let on_saved = Box::new(move |connection, _: &mut _, _: &mut _| {
            note.borrow_mut().push(connection);
        });
        LocationDialog::new(form, on_saved, window, cx)
    });
    cx.update(|window, cx| {
        cx.subscribe(&dialog, move |_, _: &DismissEvent, _| {
            *shut.borrow_mut() = true
        })
        .detach();
        window.focus(&dialog.read(cx).focus_handle(cx), cx);
        window.activate_window();
    });
    cx.run_until_parked();
    Fixture {
        cx,
        dialog,
        saved,
        closed,
        folder,
        store,
        vault,
        backends,
        _files: files,
    }
}

impl Fixture {
    fn write(&mut self, field: impl Fn(&LocationDialog) -> &Entity<TextField>, text: &str) {
        let field = self
            .dialog
            .read_with(&self.cx, |dialog, _| field(dialog).clone());
        self.cx.update(|window, cx| {
            window.focus(&field.read(cx).focus_handle(cx), cx);
        });
        self.cx.run_until_parked();
        self.cx.simulate_keystrokes("cmd-a ctrl-a backspace");
        self.cx.simulate_input(text);
    }

    /// Runs the window until something is so. The threads of the engine are real, and take real time.
    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "waited for {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn confirm(&mut self) {
        self.dialog
            .clone()
            .update_in(&mut self.cx, |dialog, window, cx| {
                dialog.confirm(window, cx)
            });
    }

    /// What the test in the dialog said.
    fn answer(&mut self) -> String {
        self.wait("an answer", |f| {
            f.dialog
                .read_with(&f.cx, |dialog, _| dialog.outcome.is_some())
        });
        self.dialog
            .read_with(&self.cx, |dialog, _| match &dialog.outcome {
                Some(Outcome::Works { text, .. } | Outcome::Fails { text, .. }) => text.to_string(),
                None => String::new(),
            })
    }

    fn saved_file(&self) -> String {
        std::fs::read_to_string(self.folder.path().join("connections.json")).unwrap_or_default()
    }
}

#[gpui::test]
fn a_location_is_tested_then_saved_without_its_secret(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    f.write(|d| &d.fields.endpoint, &server("200 OK", BUCKETS));
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    f.cx.run_until_parked();

    let saved = f.saved.borrow().first().cloned().expect("a saved location");
    // From the endpoint, because there is no bucket.
    assert_eq!(saved.name, "127.0.0.1");
    assert!(matches!(&saved.sign_in, SignIn::AccessKey(id) if id == "test"));
    assert!(f.saved_file().contains(&saved.id));
    assert!(!f.saved_file().contains(SECRET));
    let kept = f.vault.get(&format!("s3/{}", saved.id)).expect("the vault");
    assert_eq!(kept.expect("a secret").reveal(), SECRET);
    // Nor does it come back into the dialog.
    assert_eq!(Form::of(&saved).secret, None);
}

#[gpui::test]
fn nothing_is_asked_before_the_fields_make_sense(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    f.confirm();
    f.cx.run_until_parked();
    f.dialog.read_with(&f.cx, |dialog, _| {
        assert!(dialog.working.is_none() && dialog.outcome.is_none());
    });
    assert!(f.saved.borrow().is_empty() && f.saved_file().is_empty());
}

#[gpui::test]
fn what_failed_is_saved_when_asked_twice(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    f.write(|d| &d.fields.endpoint, &nobody());
    f.write(|d| &d.fields.bucket, "logs");
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    f.confirm();
    let answer = f.answer();
    assert!(answer.contains("refuses connections"), "{answer}");
    assert!(f.saved.borrow().is_empty() && !*f.closed.borrow());

    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    let saved = f.saved_file();
    assert!(saved.contains("logs") && !saved.contains(SECRET));

    // Opening it says so in the navigation pane, and a tab with an error knows when to try again.
    f.cx.run_until_parked();
    let connection = f.saved.borrow()[0].clone();
    let (at, id) = (connection.location(), connection.conn_id());
    let backend = f.backends.for_location(&at).expect("a backend");
    let error = backend
        .list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
        .expect_err("nobody is there");
    assert_eq!(error.kind(), ErrorKind::Offline);
    f.cx.update(|_, cx| {
        let reach = places(cx).read(cx).reach(&id);
        assert!(matches!(reach, Reach::Trouble(_)), "{reach:?}");
        assert!(!is_back(&error, &at, cx));
    });
}

#[gpui::test]
fn a_wrong_clock_is_called_a_wrong_clock(cx: &mut TestAppContext) {
    const SKEWED: &str = "<Error><Code>RequestTimeTooSkewed</Code><Message>The difference between the request time \
        and the server's time is too large.</Message></Error>";
    let mut f = fixture(Form::default(), cx);
    f.write(|d| &d.fields.endpoint, &server("403 Forbidden", SKEWED));
    f.write(|d| &d.fields.bucket, "logs");
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    f.confirm();
    let answer = f.answer();
    assert!(answer.contains("clock"), "{answer}");
}

#[gpui::test]
fn who_comes_with_tab_writes_over(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    // The keyboard starts in Endpoint. The next field has the usual region in it.
    f.cx.simulate_input("nas");
    // The window around the dialog moves the keyboard. Here is only the dialog.
    f.cx.simulate_keystrokes("tab");
    f.cx.update(|window, cx| window.focus_next(cx));
    f.cx.run_until_parked();
    f.cx.simulate_input("eu-west-3");
    let (endpoint, region) = f.dialog.read_with(&f.cx, |dialog, cx| {
        let form = dialog.form(cx);
        (form.endpoint, form.region)
    });
    assert_eq!(region, "eu-west-3");
    assert_eq!(endpoint, "https://nas");
}

#[gpui::test]
fn the_name_can_be_replaced_and_comes_back(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    let name = |f: &mut Fixture| f.dialog.read_with(&f.cx, |dialog, cx| dialog.form(cx).name);
    f.write(|d| &d.fields.bucket, "logs");
    assert_eq!(name(&mut f), "logs");
    // Emptied to type another one. If it filled itself in again, the new one would end up behind the old.
    let field = f
        .dialog
        .read_with(&f.cx, |dialog, _| dialog.fields.name.clone());
    f.cx.update(|window, cx| window.focus(&field.read(cx).focus_handle(cx), cx));
    f.cx.run_until_parked();
    f.cx.simulate_keystrokes("cmd-a ctrl-a backspace");
    assert_eq!(name(&mut f), "");
    f.cx.simulate_input("Mine");
    assert_eq!(name(&mut f), "Mine");
    // A name that somebody typed stays.
    f.write(|d| &d.fields.bucket, "media");
    assert_eq!(name(&mut f), "Mine");
    // Left empty, it is Bex's to choose again.
    f.cx.update(|window, cx| window.focus(&field.read(cx).focus_handle(cx), cx));
    f.cx.run_until_parked();
    f.cx.simulate_keystrokes("cmd-a ctrl-a backspace");
    f.write(|d| &d.fields.prefix, "2026/");
    assert_eq!(name(&mut f), "media");
}

#[gpui::test]
fn addresses_are_taken_apart_wherever_they_are_pasted(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    let parts = |f: &mut Fixture| {
        f.dialog.read_with(&f.cx, |dialog, cx| {
            let form = dialog.form(cx);
            [form.endpoint, form.bucket, form.prefix]
        })
    };
    // The keyboard starts in Endpoint.
    let address = ClipboardItem::new_string("https://nas:9000/logs/2026/".into());
    f.cx.update(|_, cx| cx.write_clipboard(ClipboardKind::Standard, address));
    f.cx.simulate_keystrokes("cmd-v ctrl-v");
    assert_eq!(parts(&mut f), ["https://nas:9000", "logs", "2026/"]);

    // Typed, it can be a gateway that has S3 below a path, and stays.
    f.write(|d| &d.fields.bucket, "");
    f.write(|d| &d.fields.prefix, "");
    f.write(|d| &d.fields.endpoint, "https://gateway/s3");
    f.write(|d| &d.fields.key_id, "test");
    assert_eq!(parts(&mut f), ["https://gateway/s3", "", ""]);

    // Enter doesn't leave the field, and what is in it counts all the same.
    f.write(|d| &d.fields.bucket, "s3://media/raw/");
    f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
        dialog.press_test(window, cx)
    });
    assert_eq!(parts(&mut f), ["https://gateway/s3", "media", "raw/"]);
}

/// A bucket `logs` and nothing else.
fn logs_only(request: &str) -> (&'static str, String) {
    if request.contains("/logs?") {
        let page = "<ListBucketResult><Contents><Key>a.txt</Key><Size>1</Size></Contents></ListBucketResult>";
        ("200 OK", page.into())
    } else {
        let missing = "<Error><Code>NoSuchBucket</Code><Message>no</Message></Error>";
        ("404 Not Found", missing.into())
    }
}

#[gpui::test]
fn a_misspelt_bucket_can_be_corrected_from_its_tab(cx: &mut TestAppContext) {
    let misspelt = Form {
        id: "1".into(),
        name: "Logs".into(),
        endpoint: serve(logs_only),
        bucket: "logz".into(),
        sign_in: SignInKind::None,
        ..Form::default()
    };
    let old = misspelt.connection();
    let mut f = fixture(misspelt, cx);
    f.store.update(|saved| saved.connections.push(old.clone()));
    let list = |f: &Fixture, at: &Location| {
        let backend = f.backends.for_location(at).expect("a backend");
        let mut names = Vec::new();
        backend
            .list(at, &Cancel::new(), &mut |entries| {
                names.extend(entries.iter().map(|e| e.name.display().into_owned()));
                ControlFlow::Continue(())
            })
            .map(|()| names)
    };
    // What the tab shows that has "Edit location" on it.
    let tab = old.location();
    let error = list(&f, &tab).expect_err("no such bucket");
    f.cx.update(|_, cx| {
        let trouble = crate::trouble(&error, &tab, crate::Action::List, cx).expect("trouble");
        assert!(trouble.text.contains("logz"), "{}", trouble.text);
        assert_eq!(trouble.remedies, [crate::Remedy::EditLocation]);
        let address = crate::address(&tab, cx).expect("an address");
        assert_eq!(address.crumbs.len(), 2);
    });

    let goes_to = Rc::<RefCell<Option<Location>>>::default();
    let (note, shown) = (goes_to.clone(), tab.clone());
    f.cx.update(|_, cx| {
        let places = places(cx);
        cx.subscribe(&places, move |_, event: &PlacesEvent, _| {
            if let PlacesEvent::Saved(saved) = event {
                *note.borrow_mut() = saved.place_for(&shown);
            }
        })
        .detach();
    });
    f.write(|d| &d.fields.bucket, "logs");
    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    f.cx.run_until_parked();
    let now = goes_to.borrow().clone().expect("the tab goes elsewhere");
    assert_eq!(now.to_string(), "s3://logs/");
    assert_eq!(list(&f, &now).expect("a listing"), ["a.txt"]);
}

/// One folder that opens and one that doesn't.
fn half_closed(request: &str) -> (&'static str, String) {
    if request.contains("prefix=closed") {
        let refused = "<Error><Code>AccessDenied</Code><Message>no</Message></Error>";
        return ("403 Forbidden", refused.into());
    }
    let inside = if request.contains("prefix=open") {
        "open/below/"
    } else {
        "open/</Prefix></CommonPrefixes><CommonPrefixes><Prefix>closed/"
    };
    let page = format!(
        "<ListBucketResult><CommonPrefixes><Prefix>{inside}</Prefix></CommonPrefixes></ListBucketResult>"
    );
    ("200 OK", page)
}

#[gpui::test]
fn a_folder_that_does_not_open_says_why(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    let connection = Connection {
        id: "half".into(),
        ..Form {
            name: "half".into(),
            endpoint: serve(half_closed),
            bucket: "b".into(),
            sign_in: SignInKind::None,
            ..Form::default()
        }
        .connection()
    };
    f.store.update(|saved| saved.connections.push(connection));
    let section = f.cx.update(|_, cx| {
        let places = places(cx);
        cx.new(|cx| S3Section::new(places, cx))
    });
    // The rows by id, with what is at their end.
    let rows = |f: &mut Fixture| -> Vec<(String, Option<bool>, Option<String>)> {
        fn all(nodes: &[NavNode], into: &mut Vec<(String, Option<bool>, Option<String>)>) {
            for node in nodes {
                let detail = node.detail.as_ref().map(ToString::to_string);
                into.push((node.id.to_string(), node.expanded, detail));
                all(&node.children, into);
            }
        }
        f.cx.update(|_, cx| {
            let mut found = Vec::new();
            all(&section.read(cx).nodes(cx), &mut found);
            found
        })
    };
    let open = |f: &mut Fixture, id: &'static str, open: bool| {
        section.clone().update_in(&mut f.cx, |section, window, cx| {
            section.set_expanded(&id.into(), open, window, cx);
        });
    };
    let find = |f: &mut Fixture, id: &str| rows(f).into_iter().find(|(row, ..)| row == id);

    open(&mut f, "nav.s3:half", true);
    f.wait("the folders", |f| find(f, "nav.s3:half/closed").is_some());
    open(&mut f, "nav.s3:half/open", true);
    f.wait("the folder", |f| {
        find(f, "nav.s3:half/open/below").is_some()
    });
    open(&mut f, "nav.s3:half/closed", true);
    f.wait("the refusal", |f| {
        find(f, "nav.s3:half/closed").is_some_and(|(_, _, detail)| detail.is_some())
    });
    let closed = find(&mut f, "nav.s3:half/closed").expect("a row");
    assert_eq!(closed.1, Some(false));
    assert_eq!(closed.2.as_deref(), Some("No access"));
    // It is about this folder only.
    assert_eq!(find(&mut f, "nav.s3:half").expect("a row").2, None);

    // The section itself stays as it was left, also in the next window.
    open(&mut f, "nav.s3", false);
    assert_eq!(find(&mut f, "nav.s3").expect("a row").1, Some(false));
    let other = f.cx.update(|_, cx| {
        let places = places(cx);
        cx.new(|cx| S3Section::new(places, cx))
    });
    let expanded = f.cx.update(|_, cx| other.read(cx).nodes(cx)[0].expanded);
    assert_eq!(expanded, Some(false));
}

#[gpui::test]
fn a_location_without_an_endpoint_goes_nowhere(cx: &mut TestAppContext) {
    let f = fixture(Form::default(), cx);
    let connection = Connection {
        id: "byhand".into(),
        name: "By hand".into(),
        endpoint: None,
        bucket: "logs".into(),
        ..Form::default().connection()
    };
    let at = connection.location();
    f.store.update(|saved| saved.connections.push(connection));
    let refused = f
        .backends
        .for_location(&at)
        .map(|_| ())
        .expect_err("no endpoint");
    assert!(refused.to_string().contains("endpoint"), "{refused}");
}

/// 12 pages of 1,000 objects.
fn page(request: &str) -> (&'static str, String) {
    let from: usize = request
        .split_once("continuation-token=")
        .and_then(|(_, rest)| rest.split(['&', ' ']).next()?.parse().ok())
        .unwrap_or(0);
    let mut body = String::from("<ListBucketResult>");
    for index in from..from + 1000 {
        body += &format!(
            "<Contents><Key>{index:05}.bin</Key><LastModified>2026-12-24T01:00:00.000Z</LastModified>\
             <Size>{index}</Size><StorageClass>GLACIER_IR</StorageClass></Contents>"
        );
    }
    let next = from + 1000;
    if next < 12_000 {
        body += &format!(
            "<IsTruncated>true</IsTruncated><NextContinuationToken>{next}</NextContinuationToken>"
        );
    }
    ("200 OK", body + "</ListBucketResult>")
}

#[gpui::test]
fn a_large_folder_stops_and_goes_on(cx: &mut TestAppContext) {
    let f = fixture(Form::default(), cx);
    let connection = Connection {
        id: "large".into(),
        ..Form {
            name: "large".into(),
            endpoint: serve(page),
            bucket: "large".into(),
            sign_in: SignInKind::None,
            ..Form::default()
        }
        .connection()
    };
    let at = connection.location();
    f.store.update(|saved| saved.connections.push(connection));
    let backend = f.backends.for_location(&at).expect("a backend");
    let limit = backend.caps().list_limit.expect("a limit") as usize;
    assert_eq!(limit, 10_000);

    // As the folder model does it: it breaks off at the limit, and asks for the rest when somebody scrolls there.
    let mut seen = Vec::new();
    let place = backend
        .list_from(&at, None, &Cancel::new(), &mut |entries| {
            seen.extend(entries);
            if seen.len() >= limit {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .expect("a listing");
    assert_eq!(seen.len(), limit);
    let end = backend
        .list_from(&at, place.as_ref(), &Cancel::new(), &mut |entries| {
            seen.extend(entries);
            ControlFlow::Continue(())
        })
        .expect("the rest");
    assert!(place.is_some() && end.is_none());
    assert_eq!(seen.len(), 12_000);
    let last = seen.last().expect("an object");
    assert_eq!(last.name.display(), "11999.bin");
    let class = last
        .extra
        .as_ref()
        .and_then(|extra| extra.storage_class.as_deref());
    assert_eq!(class, Some("GLACIER_IR"));
}

/// The same server over https, with a certificate that nobody has heard of. It counts the requests it gets.
fn encrypted(asked: Arc<AtomicUsize>) -> String {
    let certificate = include_bytes!("../../../bex-s3/tests/data/first.pem");
    let key = include_bytes!("../../../bex-s3/tests/data/first.key");
    let identity = native_tls::Identity::from_pkcs8(certificate, key).expect("an identity");
    let acceptor = native_tls::TlsAcceptor::new(identity).expect("a server");
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            // Refused by the other side.
            let Ok(mut stream) = acceptor.accept(stream) else {
                continue;
            };
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            if head.is_empty() {
                continue;
            }
            asked.fetch_add(1, Relaxed);
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BUCKETS}",
                BUCKETS.len()
            );
            _ = stream.write_all(answer.as_bytes());
        }
    });
    format!("https://{address}")
}

#[gpui::test]
fn a_refused_certificate_is_trusted_for_the_location_and_saved_with_it(cx: &mut TestAppContext) {
    let asked = Arc::<AtomicUsize>::default();
    let mut f = fixture(Form::default(), cx);
    f.write(|d| &d.fields.endpoint, &encrypted(asked.clone()));
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
        dialog.press_test(window, cx)
    });
    let text = f.answer();
    assert!(text.contains("it is self-signed"), "{text}");
    assert_eq!(asked.load(Relaxed), 0, "nothing is sent before the answer");
    let shown = f
        .dialog
        .read_with(&f.cx, |dialog, _| match &dialog.outcome {
            Some(Outcome::Fails {
                remedies,
                certificate: Some(shown),
                ..
            }) => {
                assert!(remedies.contains(&crate::Remedy::ShowCertificate));
                shown.clone()
            }
            _ => panic!("no certificate to look at"),
        });

    // What the button in front of the certificate does.
    f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
        dialog.accepted.push(shown.accept());
        dialog.changed(cx);
        dialog.press_test(window, cx);
    });
    let text = f.answer();
    assert!(text.starts_with("Connected."), "{text}");
    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    f.wait("the file", |f| f.saved_file().contains(&shown.sha256));
    assert!(!f.saved_file().contains(SECRET));
    assert_eq!(f.saved.borrow()[0].accepted[0].address, shown.address);
}

/// With nothing but the endpoint and the keys: it connects, says so once, and what it remembered is saved.
#[gpui::test]
fn an_unknown_certificate_is_remembered_and_can_be_taken_back(cx: &mut TestAppContext) {
    let asked = Arc::<AtomicUsize>::default();
    let mut f = fixture(Form::default(), cx);
    let places = f.cx.update(|_, cx| crate::places(cx));
    f.cx.update(|_, cx| {
        places.read(cx).s3.decide_by(|| bex_s3::Rules {
            unknown: Default::default(),
            fetch: false,
        });
    });
    let endpoint = encrypted(asked.clone());
    f.write(|d| &d.fields.endpoint, &endpoint);
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    let test = |f: &mut Fixture| {
        f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
            dialog.press_test(window, cx)
        });
        f.answer()
    };
    let text = test(&mut f);
    assert!(text.starts_with("Connected."), "{text}");
    assert!(
        text.contains("Windows doesn't know the certificate of 127.0.0.1")
            && text
                .contains("Bex has remembered this certificate and will stop if it ever changes."),
        "{text}"
    );
    let one = f
        .dialog
        .read_with(&f.cx, |dialog, _| match &dialog.outcome {
            Some(Outcome::Works {
                remembered: Some(one),
                ..
            }) => one.clone(),
            _ => panic!("nothing was remembered"),
        });

    // "Don't trust it": from then on somebody has to.
    f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
        dialog.forget(&crate::certificate::Kept::Accepted(one.clone()), window, cx);
        assert!(dialog.accepted.is_empty() && dialog.outcome.is_none());
    });
    let before = asked.load(Relaxed);
    let text = test(&mut f);
    assert!(text.contains("it is self-signed"), "{text}");
    assert_eq!(asked.load(Relaxed), before, "nothing is sent");

    // Trusted by a person now.
    f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
        dialog.ask_at.clear();
        dialog.changed(cx);
        dialog.press_test(window, cx);
    });
    f.answer();
    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    f.wait("the file", |f| f.saved_file().contains(&one.sha256));

    // The tab says it until somebody closes the line.
    let at = f.saved.borrow()[0].location();
    let notice = f.cx.update(|_, cx| crate::notice(&at, cx)).expect("a line");
    assert!(notice.closes && notice.about == one.sha256.as_str());
    assert_eq!(
        notice.buttons,
        [
            crate::NoticeButton::ShowCertificate,
            crate::NoticeButton::Distrust
        ]
    );
    f.cx.update(|window, cx| crate::answer_notice(&notice, None, &at, window, cx));
    assert_eq!(f.cx.update(|_, cx| crate::notice(&at, cx)), None);
    f.wait("the file", |f| f.saved_file().contains("told"));

    let id = f.saved.borrow()[0].conn_id();
    f.cx.update(|window, cx| {
        crate::answer_notice(
            &notice,
            Some(crate::NoticeButton::Distrust),
            &at,
            window,
            cx,
        );
    });
    let saved = |f: &mut Fixture| {
        f.cx.update(|_, cx| places.read(cx).connections().get(&id).cloned().unwrap())
    };
    f.wait("trust to be taken back", |f| {
        let connection = saved(f);
        connection.accepted.is_empty() && !connection.ask_at.is_empty()
    });
}

/// Saves a location that signs in with an access key and trusts the self-signed certificate of its server.
fn remembered(f: &mut Fixture, asked: &Arc<AtomicUsize>) -> Connection {
    let places = f.cx.update(|_, cx| crate::places(cx));
    let settings = f.cx.update(|_, cx| bex_workbench::AppSettings::store(cx));
    f.cx.update(|_, cx| {
        places.read(cx).s3.decide_by(move || bex_s3::Rules {
            unknown: settings.get().unknown_certificate,
            fetch: false,
        });
    });
    f.write(|d| &d.fields.endpoint, &encrypted(asked.clone()));
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    let saved = f.saved.borrow()[0].clone();
    assert_eq!(saved.accepted.len(), 1);
    saved
}

/// Also on a PC with a profile, which is preselected in a list that nobody sees.
#[gpui::test]
fn forgetting_alone_is_saved_without_a_test(cx: &mut TestAppContext) {
    let asked = Arc::<AtomicUsize>::default();
    let mut f = fixture(Form::default(), cx);
    let saved = remembered(&mut f, &asked);
    let before = asked.load(Relaxed);
    let closed = Rc::<RefCell<bool>>::default();
    let shut = closed.clone();
    let dialog = f.cx.update(|window, cx| {
        let form = Form::of(&saved);
        let dialog = cx.new(|cx| LocationDialog::new(form, Box::new(|_, _, _| {}), window, cx));
        cx.subscribe(&dialog, move |_, _: &DismissEvent, _| {
            *shut.borrow_mut() = true
        })
        .detach();
        dialog
    });
    f.cx.run_until_parked();
    dialog.update_in(&mut f.cx, |dialog, window, cx| {
        // As `read_profiles` does when there is one.
        dialog._profiles = gpui::Task::ready(());
        dialog.profile.update(cx, |combo, cx| {
            combo.set_choices(vec!["only".into()], Some(0), "Choose a profile", cx);
        });
        let one = saved.accepted[0].clone();
        dialog.forget(&crate::certificate::Kept::Accepted(one), window, cx);
        dialog.confirm(window, cx);
    });
    f.wait("the dialog to close", |_| *closed.borrow());
    assert_eq!(asked.load(Relaxed), before, "no test");
    let now = f.store.get().connections[0].clone();
    assert!(now.accepted.is_empty() && !now.ask_at.is_empty());
    assert_eq!(now.sign_in, saved.sign_in);
}

/// "Refuse" ends what rests on a certificate that Windows doesn't know, and the tabs hear that they have to read again.
#[gpui::test]
fn refusing_ends_what_is_open_at_once(cx: &mut TestAppContext) {
    let asked = Arc::<AtomicUsize>::default();
    let mut f = fixture(Form::default(), cx);
    let at = remembered(&mut f, &asked).location();
    let list = |f: &Fixture| {
        let backend = f.backends.for_location(&at).expect("a backend");
        backend.list(&at, &Cancel::new(), &mut |_| ControlFlow::Continue(()))
    };
    list(&f).expect("a list");
    let again = Rc::<RefCell<Vec<Location>>>::default();
    let (note, place) = (again.clone(), at.clone());
    f.cx.update(|_, cx| {
        cx.subscribe(&places(cx), move |_, event: &PlacesEvent, _| {
            if let PlacesEvent::Saved(saved) = event {
                note.borrow_mut().extend(saved.place_for(&place));
            }
        })
        .detach();
    });
    let choose = |f: &mut Fixture, choice| {
        f.cx.update(|_, cx| {
            bex_workbench::AppSettings::update(cx, |to| to.unknown_certificate = choice);
        });
        f.cx.run_until_parked();
    };
    choose(&mut f, bex_settings::UnknownCertificate::Ask);
    assert!(
        again.borrow().is_empty(),
        "what was remembered still counts"
    );
    choose(&mut f, bex_settings::UnknownCertificate::Refuse);
    f.wait("the tabs to hear", |_| !again.borrow().is_empty());
    assert_eq!(*again.borrow(), std::slice::from_ref(&at));
    let before = asked.load(Relaxed);
    let error = list(&f).expect_err("a refusal");
    assert_eq!(asked.load(Relaxed), before, "nothing is sent");
    let said = f.cx.update(|_, cx| {
        let action = crate::Action::List;
        crate::trouble(&error, &at, action, cx).expect("a sentence")
    });
    assert!(
        said.text.contains("Bex is set to refuse certificates"),
        "{}",
        said.text
    );
}

/// A file that is damaged costs the locations. Whoever looks for them hears why, and where the file is.
#[gpui::test]
fn locations_that_could_not_be_read_are_told_once(cx: &mut TestAppContext) {
    let files = tempfile::tempdir().expect("a folder");
    std::fs::write(
        files.path().join("connections.json"),
        "{ \"connections\": [",
    )
    .expect("a file");
    let mut f = fixture_in(files, Form::default(), cx);
    let section =
        f.cx.update(|_, cx| cx.new(|cx| S3Section::new(places(cx), cx)));
    let rows = |f: &mut Fixture| {
        f.cx.update(|_, cx| {
            let mut nodes = section.read(cx).nodes(cx);
            let rows = std::mem::take(&mut nodes[0].children);
            rows.into_iter()
                .map(|row| (row.id.to_string(), row.description.unwrap_or_default()))
                .collect::<Vec<_>>()
        })
    };
    let first = rows(&mut f);
    assert_eq!((first.len(), &*first[0].0), (2, "nav.s3.unread"));
    assert!(
        first[0].1.contains("connections.corrupt.json"),
        "{}",
        first[0].1
    );
    // A tab from last time.
    let at = Location::parse("s3://reports/").expect("an address");
    let error = f.backends.for_location(&at).err().expect("nowhere to go");
    let said = |f: &mut Fixture| {
        f.cx.update(|_, cx| crate::trouble(&error, &at, crate::Action::List, cx))
            .expect("a sentence")
    };
    assert_eq!(said(&mut f).text, first[0].1);
    f.cx.update(|_, cx| {
        places(cx).update(cx, |places, cx| {
            let what = places.unread().expect("something to tell");
            places.unread_was_told(what, cx);
        });
    });
    assert_eq!(rows(&mut f).len(), 1);
    assert_eq!(
        said(&mut f).text,
        first[0].1,
        "the tab still needs a reason"
    );
}

/// The second location at a server doesn't begin with a name that is taken.
#[gpui::test]
fn a_second_location_gets_a_name_of_its_own(cx: &mut TestAppContext) {
    let mut f = fixture(Form::default(), cx);
    let endpoint = server("200 OK", BUCKETS);
    let mut first = Form {
        name: "127.0.0.1".into(),
        endpoint: endpoint.clone(),
        key_id: "test".into(),
        ..Form::default()
    }
    .connection();
    first.id = "first".into();
    f.store.update(|all| all.connections.push(first));
    f.write(|d| &d.fields.endpoint, &endpoint);
    f.write(|d| &d.fields.key_id, "test");
    f.write(|d| &d.fields.secret, SECRET);
    f.dialog.clone().update_in(&mut f.cx, |dialog, window, cx| {
        dialog.press_test(window, cx)
    });
    let text = f.answer();
    assert!(text.starts_with("Connected"), "{text}");
    f.confirm();
    f.wait("the dialog to close", |f| *f.closed.borrow());
    assert_eq!(f.saved.borrow()[0].name, "127.0.0.1 (2)");
}
