//! The dialog and the state behind it, against a small server in this process.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{Read as _, Write as _},
    net::TcpListener,
    ops::ControlFlow,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{backend::Backends, error::ErrorKind, job::Cancel};
use bex_platform::{Secret, Secrets, Services};
use bex_settings::{Connection, Connections, DataFolder, SignIn, Store};
use bex_ui::{TextField, Theme, ThemeChoice};
use gpui::{
    DismissEvent, Entity, Focusable as _, TestAppContext, TestBackgroundExecutorExt as _,
    VisualTestContext,
};
use parking_lot::Mutex;

use super::{LocationDialog, Outcome};
use crate::{
    Reach, Setup,
    form::{Form, SignInKind},
    is_back, places,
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
    let files = tempfile::tempdir().expect("a folder");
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
        self.cx.simulate_keystrokes("cmd-a ctrl-a");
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
                Some(Outcome::Works(text) | Outcome::Fails { text, .. }) => text.to_string(),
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
