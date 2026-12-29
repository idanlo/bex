//! S3 in the window: adding a location, the S3 section of the navigation pane, and the commands only S3 has.
//!
//! The person's S3 servers are in their own network. Nothing here, and nothing it calls, talks to a server whose address
//! isn't in a saved location or in the open dialog: there is no default endpoint, no lookup of regions, and no metadata
//! service.
//!
//! # Wiring
//!
//! ```no_run
//! # fn wire(cx: &mut gpui::App) {
//! # use bex_core::backend::Backends;
//! let services = bex_platform::Services::new();
//! let backends = Backends::new();
//! let store = bex_settings::DataFolder::open().store();
//! bex_workbench::init(cx);
//! bex_s3_ui::init(
//!     bex_s3_ui::Setup {
//!         s3: bex_s3::S3::new(store.clone(), services.secrets.clone()),
//!         store,
//!         format: services.format.clone(),
//!         backends: backends.clone(),
//!     },
//!     cx,
//! );
//! # }
//! ```
//!
//! From then on `backends` serves `s3://` locations. The tab that lists files needs nothing else for S3: it opens them
//! with `bex_core::dir::DirEngine` like any folder.
//!
//! # For the tab that lists files
//!
//! - [`trouble`]: the sentence for an error of a listing, and the buttons below it. [`follow`] does what a button says.
//! - [`notice`]: a line above a list that works, about the certificate of its server. [`answer_notice`] does what its buttons
//!   say.
//! - [`waiting`]: the same while a listing still runs, when the server has been busy for long.
//! - [`title`] and [`address`]: what a tab and its address bar call a place. A saved location has a name of its own.
//! - [`menu_entries`]: "Copy S3 URI", "Copy link" and "Properties", for the context menu.
//! - [`storage_class_name`]: what the column "Storage class" says.
//! - [`open_address`]: finds the saved location for an address somebody typed.
//! - [`PlacesEvent`]: a location has other settings now, so its tabs have to read again, maybe somewhere else:
//!   [`Saved::place_for`]. Or somebody got through to it, and a tab that shows an error can try again: [`is_back`]. Or a
//!   certificate is being fetched for it, and its tabs have something else to say.

mod certificate;
mod combo;
mod commands;
mod details;
mod dialog;
mod explain;
#[cfg(test)]
mod fetch_tests;
mod form;
mod properties;
mod section;
mod state;
mod watched;

use bex_core::{
    Location,
    error::{Error, ErrorKind},
    location::{ConnId, Scheme},
};
use bex_s3::{Cause, Offer, Problem, ServerCertificate, Verdict};
use bex_settings::{AcceptedCertificate, UnknownCertificate};
use bex_ui::IconName;
use bex_workbench::{
    Address, AppSettings, Crumb, Dialog, NewTabEntry, OpenIn, TabRequest, Workbench,
    register_nav_section, register_new_tab_entries, show_dialog,
};
use gpui::{App, AppContext as _, SharedString, Window};

use certificate::{Decision, Question};
use state::Fetching;

pub use bex_s3::Action;
pub use commands::{
    AddLocation, CopyAddress, CopyLinkForDay, CopyLinkForHour, CopyLinkForWeek, EditLocation,
    RemoveLocation, ShowProperties, copy_addresses, copy_link, menu_entries,
};
pub use explain::Remedy;
pub use properties::show as show_properties;
pub use state::{PlacesEvent, S3Places, Saved, Setup, places};
pub use watched::{Reach, storage_class_name};

/// Makes `s3://` locations work, and adds what this crate has to the window. After `bex_workbench::init`.
pub fn init(setup: Setup, cx: &mut App) {
    let places = state::init(setup, cx);
    commands::init(cx);
    let section = cx.new(|cx| section::S3Section::new(places.clone(), cx));
    register_nav_section(300, section, cx);
    register_new_tab_entries(
        300,
        move |cx| {
            if !AppSettings::get(cx).show_s3 {
                return Vec::new();
            }
            let saved = places.read(cx).connections();
            saved
                .connections
                .iter()
                .filter_map(|connection| {
                    Some(NewTabEntry {
                        id: format!("s3:{}", connection.name).into(),
                        name: connection.name.clone().into(),
                        icon: IconName::Cloud.into(),
                        request: TabRequest::for_location(&connection.location(), cx)?,
                    })
                })
                .collect()
        },
        cx,
    );
}

/// Opens "Add S3 location". What is added opens in a new tab.
pub fn add_location(window: &mut Window, cx: &mut App) {
    add_with(form::Form::default(), window, cx);
}

/// The same with the fields filled as far as an address says: `s3://bucket/prefix`.
pub fn add_location_for(address: &Location, window: &mut Window, cx: &mut App) {
    let mut form = form::Form::default();
    if let Location::S3 { bucket, key, .. } = address {
        form.bucket = bucket.to_string();
        // A location starts in a folder. What is behind the last slash can be an object.
        form.prefix = key[..key.rfind('/').map_or(0, |slash| slash + 1)].to_owned();
    }
    add_with(form, window, cx);
}

fn add_with(form: form::Form, window: &mut Window, cx: &mut App) {
    let open = |connection: bex_settings::Connection, window: &mut Window, cx: &mut App| {
        if let Some(workbench) = Workbench::of(window, cx) {
            workbench.update(cx, |workbench, cx| {
                workbench.open_location(connection.location(), None, OpenIn::NewTab, window, cx);
            });
        }
    };
    dialog::show(form, open, window, cx);
}

/// Says what became of the file with the saved locations. The row that opens it goes when it was read.
fn show_unread(window: &mut Window, cx: &mut App) {
    let entity = places(cx);
    let Some(what) = entity.read(cx).unread() else {
        return;
    };
    let dialog = Dialog::new("s3unread", explain::UNREAD, "Close")
        .message(explain::unread(&what))
        .without_cancel()
        .on_answer(move |_, _, cx| {
            entity.update(cx, |places, cx| places.unread_was_told(what.clone(), cx));
        });
    show_dialog(dialog, window, cx);
}

/// Opens the settings of a saved location.
pub fn edit_location(conn: &ConnId, window: &mut Window, cx: &mut App) {
    let saved = places(cx).read(cx).connections();
    if let Some(connection) = saved.get(conn) {
        dialog::show(form::Form::of(connection), |_, _, _| {}, window, cx);
    }
}

/// Asks, and then forgets a saved location and its secret. The bucket stays as it is.
pub fn remove_location(conn: &ConnId, window: &mut Window, cx: &mut App) {
    commands::ask_to_remove(conn, window, cx);
}

/// Why something in S3 didn't work, in the words of ux-spec.md, section 15.
#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    /// What to say.
    pub text: SharedString,
    /// The buttons to show below it, the main one first. See [`Self::label`] and [`follow`].
    pub remedies: Vec<Remedy>,
    /// For [`Remedy::FetchCertificate`]: whom that asks for what, and the certificate that leads there.
    fetch: Option<(Offer, std::sync::Arc<ServerCertificate>)>,
}

impl Trouble {
    /// What the button for one of the remedies says. The one that fetches a certificate names the server it asks, so a
    /// caller that finds another text when it is pressed must not go on.
    pub fn label(&self, remedy: Remedy) -> SharedString {
        remedy.label(self.fetch.as_ref().map(|(offer, _)| offer))
    }
}

/// Explains an error of the S3 backend. `None` for errors that came from elsewhere.
///
/// `at` is what was being opened, and `action` what was tried: it decides which permission the sentence asks for.
pub fn trouble(error: &Error, at: &Location, action: Action, cx: &App) -> Option<Trouble> {
    let problem = Problem::of(error)?;
    let Some(connection) = places(cx).read(cx).connection_of(at) else {
        let is_unsaved = problem == Problem::Settings && matches!(at, Location::S3 { .. });
        return is_unsaved.then(|| Trouble {
            text: match places(cx).read(cx).store.unread() {
                Some(what) => format!("{}. {}", explain::UNREAD, explain::unread(&what)).into(),
                None => explain::UNSAVED.into(),
            },
            remedies: Vec::new(),
            fetch: None,
        });
    };
    let bucket = match at {
        Location::S3 { bucket, .. } => bucket.as_ref(),
        _ => "",
    };
    let action = match action {
        Action::List if bucket.is_empty() => Action::ListBuckets,
        action => action,
    };
    let places = places(cx).read(cx);
    let shown = places.s3.refused_certificate(&connection.conn_id());
    let saved = places.connections();
    let (mut text, mut remedies) = explain::browsing(
        problem,
        (&connection, &saved),
        bucket,
        action,
        shown.as_deref(),
        &*places.format,
    );
    if problem == Problem::Tls {
        let evidence = places.s3.unencrypted(&connection.conn_id());
        let is_plain = |e: &std::sync::Arc<bex_s3::Evidence>| e.cause() == Cause::NotEncrypted;
        let warning = evidence
            .as_ref()
            .filter(|e| is_plain(e))
            .and_then(|_| explain::unencrypted_now(&connection, &saved));
        text = warning.unwrap_or_else(|| explain::not_encrypted(text, evidence.as_deref()));
    }
    let shown = shown.filter(|_| problem.is_about_certificate());
    let mut fetch = None;
    if let Some(shown) = shown {
        let offer = explain::offer(&shown).filter(|_| remedies.contains(&Remedy::FetchCertificate));
        let fetching = places
            .fetching(&connection.conn_id())
            .filter(|_| offer.is_some());
        let failed = match fetching {
            Some(Fetching::Running { from, .. }) => {
                return Some(Trouble {
                    text: explain::fetching(from).into(),
                    remedies: vec![Remedy::Stop],
                    fetch: None,
                });
            }
            Some(Fetching::Failed {
                shown: of,
                from,
                why,
            }) if *of == shown.sha256 => Some((from.clone(), *why)),
            // Bex has tried by itself.
            _ => offer
                .as_ref()
                .and_then(|offer| Some((offer.host(), places.s3.unfetched(&shown)?))),
        };
        (text, remedies) = explain::refused(
            (text, remedies),
            &shown,
            (&connection, &saved),
            failed.as_ref().map(|(from, why)| (&**from, *why)),
            places.s3.rules().unknown,
        );
        fetch = offer.map(|offer| (offer, shown));
    }
    Some(Trouble {
        text: text.into(),
        remedies,
        fetch,
    })
}

/// What to say at a place whose listing still runs, when its server has been asking to come back later for more than 30
/// seconds. `None` otherwise. Ask again on [`PlacesEvent::Reach`].
///
/// Bex goes on trying by itself, so the only button is [`Remedy::Stop`]: `Dir::stop`, as Esc does.
pub fn waiting(at: &Location, cx: &App) -> Option<Trouble> {
    let places = places(cx).read(cx);
    let connection = places.connection_of(at)?;
    places.is_busy(&connection.conn_id()).then(|| Trouble {
        text: explain::BUSY.into(),
        remedies: vec![Remedy::Stop],
        fetch: None,
    })
}

/// Whether a listing that failed is worth another try, because somebody got through to its location since. For tabs that
/// show an error: ask on [`PlacesEvent::Reach`], and refresh.
pub fn is_back(error: &Error, at: &Location, cx: &App) -> bool {
    let places = places(cx).read(cx);
    matches!(error.kind(), ErrorKind::Offline | ErrorKind::Auth)
        && places
            .connection_of(at)
            .is_some_and(|connection| places.reach(&connection.conn_id()) == Reach::Online)
}

/// Does what a button of a [`Trouble`] says. False for what only the caller can do: trying again, stopping a listing, and
/// opening a terminal.
pub fn follow(
    trouble: &Trouble,
    remedy: Remedy,
    at: &Location,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    match remedy {
        Remedy::FetchCertificate | Remedy::FetchAgain => {
            let conn = places(cx).read(cx).connection_of(at).map(|c| c.conn_id());
            if let (Some(conn), Some((offer, shown))) = (conn, &trouble.fetch) {
                fetch_certificate(conn, offer.clone(), shown, window, cx);
            }
            true
        }
        Remedy::Stop => {
            let conn = places(cx).read(cx).connection_of(at).map(|c| c.conn_id());
            conn.is_some_and(|conn| {
                places(cx).update(cx, |places, cx| places.stop_fetching(&conn, cx))
            })
        }
        Remedy::EditLocation => {
            let connection = places(cx).read(cx).connection_of(at);
            if let Some(connection) = connection {
                edit_location(&connection.conn_id(), window, cx);
            }
            true
        }
        Remedy::ShowCertificate => {
            show_certificate(at, window, cx);
            true
        }
        Remedy::ChooseCertificate => {
            if let Some(connection) = places(cx).read(cx).connection_of(at) {
                choose_certificate(connection, window, cx);
            }
            true
        }
        Remedy::CopyDetails => {
            copy_details(at, cx);
            true
        }
        Remedy::OpenTimeSettings => {
            cx.open_url("ms-settings:dateandtime");
            true
        }
        _ => false,
    }
}

/// Asks the server that `offer` names, which the person has just read on the button they pressed, for the certificate
/// that is missing. What comes is saved with the location, and its tabs read again: then Windows judges the server anew.
fn fetch_certificate(
    conn: ConnId,
    offer: Offer,
    shown: &ServerCertificate,
    window: &mut Window,
    cx: &mut App,
) {
    let from = offer.host();
    let entity = places(cx);
    let by_windows = entity
        .read(cx)
        .connections()
        .get(&conn)
        .is_some_and(|c| c.trust == bex_settings::Trust::System);
    let fetching = entity.update(cx, |places, cx| places.fetch(&conn, offer, shown, cx));
    window
        .spawn(cx, async move |cx| {
            let Some(fetched) = fetching.await else {
                return;
            };
            cx.update(|window, cx| {
                if fetched.certificates.is_empty() {
                    return;
                }
                if fetched.verdict == Some(Verdict::Trusted) {
                    commands::note(explain::completed(&from, by_windows), cx);
                }
                // Also when it isn't trusted: it is the way to the next one, or to the sentence that says why not.
                let certificates = fetched.certificates;
                change(move |s3| s3.keep_fetched(&conn, certificates), window, cx);
            })
            .ok();
        })
        .detach();
}

/// Something to know about a place that works: a line above its list.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    /// What it is about: the certificate. The same notice again has the same.
    pub about: SharedString,
    /// What to say.
    pub text: SharedString,
    /// The buttons behind it.
    pub buttons: Vec<NoticeButton>,
    /// Whether the person can close it. It doesn't come back then.
    pub closes: bool,
    certificate: Option<AcceptedCertificate>,
}

/// A button of a [`Notice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeButton {
    /// "Show certificate…".
    ShowCertificate,
    /// "Don't trust it": forgets it, and ends the connection.
    Distrust,
}

impl NoticeButton {
    /// What it says.
    pub fn label(self) -> &'static str {
        match self {
            Self::ShowCertificate => "Show certificate\u{2026}",
            Self::Distrust => "Don't trust it",
        }
    }
}

/// What there is to know about a place: that Bex has remembered the certificate of its server by itself, until somebody
/// closes that line, or that it is just fetching one. `None` if there is nothing. Ask again on [`PlacesEvent::Reach`] and
/// [`PlacesEvent::Saved`].
pub fn notice(at: &Location, cx: &App) -> Option<Notice> {
    let places = places(cx).read(cx);
    let connection = places.connection_of(at)?;
    let conn = connection.conn_id();
    let reach = places.reach(&conn);
    if places.s3.is_checking(&conn) {
        // Most answers are there before anybody could read that.
        let is_slow =
            !matches!(reach, Reach::Connecting(since) if since.elapsed() < state::PATIENCE);
        return is_slow.then(|| Notice {
            about: "checking".into(),
            text: explain::CHECKING.into(),
            buttons: Vec::new(),
            closes: false,
            certificate: None,
        });
    }
    // The page says what is wrong then, and that may be another certificate.
    if matches!(reach, Reach::Trouble(problem)
        if problem.is_about_certificate() || matches!(problem, Problem::Tls | Problem::PlainHttp))
    {
        return None;
    }
    let untold = |one: &&AcceptedCertificate| {
        one.by_itself.is_some() && !connection.told.contains(&one.sha256)
    };
    let one = connection.accepted.iter().rfind(untold)?;
    Some(Notice {
        about: one.sha256.clone().into(),
        text: explain::remembered(one).into(),
        buttons: match places.s3.remembered(one) {
            Some(_) => vec![NoticeButton::ShowCertificate, NoticeButton::Distrust],
            None => vec![NoticeButton::Distrust],
        },
        closes: true,
        certificate: Some(one.clone()),
    })
}

/// Does what a button of a [`Notice`] says. `None`: the person has closed it.
pub fn answer_notice(
    notice: &Notice,
    button: Option<NoticeButton>,
    at: &Location,
    window: &mut Window,
    cx: &mut App,
) {
    let entity = places(cx);
    let Some(connection) = entity.read(cx).connection_of(at) else {
        return;
    };
    let conn = connection.conn_id();
    let Some(one) = notice.certificate.clone() else {
        return;
    };
    match button {
        None => entity.update(cx, |places, cx| {
            places.s3.told(&conn, &one.sha256);
            cx.emit(PlacesEvent::Reach);
            cx.notify();
        }),
        Some(NoticeButton::Distrust) => {
            change(move |s3| s3.forget_accepted(&conn, &one), window, cx);
        }
        Some(NoticeButton::ShowCertificate) => {
            let places = entity.read(cx);
            let Some(shown) = places.s3.remembered(&one) else {
                return;
            };
            let format = places.format.clone();
            let said = (
                notice.text.to_string(),
                decided(&places.s3, &connection, Some(&shown)),
            );
            let decide = move |decision: Decision, window: &mut Window, cx: &mut App| {
                if decision == Decision::Distrust {
                    change(move |s3| s3.forget_accepted(&conn, &one), window, cx);
                }
            };
            let question = (Question::Distrust, &certificate::Known::Nothing);
            certificate::show(shown, question, said, &*format, decide, window, cx);
        }
    }
}

/// What was decided about certificates in a location, and what Bex couldn't fetch, for "Copy details".
pub(crate) fn decided(
    s3: &bex_s3::S3,
    connection: &bex_settings::Connection,
    shown: Option<&ServerCertificate>,
) -> String {
    let failed =
        shown.and_then(|shown| Some((explain::offer(shown)?.from(), s3.unfetched(shown)?)));
    let failed = failed.as_ref().map(|(from, why)| (&**from, *why));
    bex_s3::by_itself(connection, failed)
}

/// Whether anybody may trust a certificate in front of it.
pub(crate) fn question(s3: &bex_s3::S3) -> Question {
    match s3.rules().unknown {
        UnknownCertificate::Refuse => Question::Nothing,
        UnknownCertificate::Remember | UnknownCertificate::Ask => Question::Trust,
    }
}

/// Copies what is known about a connection that was made without getting as far as a certificate.
fn copy_details(at: &Location, cx: &mut App) {
    let entity = places(cx);
    let places = entity.read(cx);
    let Some(connection) = places.connection_of(at) else {
        return;
    };
    let evidence = places.s3.unencrypted(&connection.conn_id());
    let said = explain::not_encrypted(
        Problem::Tls.explain(&connection, &connection.bucket, Action::List),
        evidence.as_deref(),
    );
    let decided = decided(&places.s3, &connection, None);
    let address = connection.endpoint.unwrap_or_default();
    details::copy(evidence, address, said, decided, cx);
}

/// Asks for the file with the certificates that a saved location should trust, and saves it with that.
fn choose_certificate(connection: bex_settings::Connection, window: &mut Window, cx: &mut App) {
    let picking = dialog::pick_certificate(cx);
    window
        .spawn(cx, async move |cx| {
            let Some(path) = picking.await else { return };
            let with_file = bex_settings::Connection {
                trust: bex_settings::Trust::File(path),
                ..connection
            };
            cx.update(|window, cx| {
                change(move |s3| s3.save(with_file, None), window, cx);
            })
            .ok();
        })
        .detach();
}

/// Opens the certificate that the server of a place has shown and that was refused. Trusting it saves the location, and
/// its tabs read again.
fn show_certificate(at: &Location, window: &mut Window, cx: &mut App) {
    let entity = places(cx);
    let places = entity.read(cx);
    let Some(connection) = places.connection_of(at) else {
        return;
    };
    let conn = connection.conn_id();
    let Some(shown) = places.s3.refused_certificate(&conn) else {
        return;
    };
    let format = places.format.clone();
    let known = certificate::known(&shown, &connection, &places.connections());
    let (said, _) = explain::browsing(
        shown.problem,
        (&connection, &places.connections()),
        &connection.bucket,
        Action::List,
        Some(&*shown),
        &*format,
    );
    let said = (said, decided(&places.s3, &connection, Some(&shown)));
    let question = question(&places.s3);
    let decided = shown.clone();
    let decide = move |decision: Decision, window: &mut Window, cx: &mut App| match decision {
        Decision::Trust => {
            let accepting = move |s3: &bex_s3::S3| s3.accept(&conn, &decided);
            change(accepting, window, cx);
        }
        Decision::ChooseFile => choose_certificate(connection, window, cx),
        Decision::Fetch(offer) => fetch_certificate(conn, offer, &decided, window, cx),
        Decision::Distrust => {}
    };
    certificate::show(
        shown,
        (question, &known),
        said,
        &*format,
        decide,
        window,
        cx,
    );
}

/// Changes a saved location, and says so if that didn't work.
pub(crate) fn change(
    change: impl FnOnce(&bex_s3::S3) -> bex_core::Result<bex_settings::Connection> + Send + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let changing = places(cx).update(cx, |places, cx| places.change(change, cx));
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = changing.await {
                log::error!("can't change an S3 location: {error}");
                let text = format!("Windows didn't save this location: {error}");
                cx.update(|window, cx| {
                    let dialog = Dialog::new("s3unsaved", "Nothing was changed", "Close")
                        .message(text)
                        .without_cancel();
                    show_dialog(dialog, window, cx);
                })
                .ok();
            }
        })
        .detach();
}

/// What a tab at an S3 place is called: the last folder, or the name of the saved location at its start.
pub fn title(at: &Location, cx: &App) -> Option<SharedString> {
    let connection = places(cx).read(cx).connection_of(at)?;
    if at.is_same(&connection.location()) {
        return Some(connection.name.into());
    }
    Some(at.title().into())
}

/// What the address bar shows at an S3 place: "S3", the saved location, and the folders below it.
///
/// Folders above the start of a saved location are left out: the person said where it starts, and may see nothing there.
/// At a place outside of it, which somebody can type, the way begins at the bucket.
pub fn address(at: &Location, cx: &App) -> Option<Address> {
    let connection = places(cx).read(cx).connection_of(at)?;
    Some(address_in(at, &connection))
}

fn address_in(at: &Location, connection: &bex_settings::Connection) -> Address {
    let start = connection.location();
    let mut crumbs = Vec::new();
    let mut place = Some(at.clone());
    while let Some(here) = place {
        let is_start = here.is_same(&start);
        crumbs.push(Crumb {
            name: if is_start {
                connection.name.clone().into()
            } else {
                here.title().into()
            },
            has_menu: true,
            location: Some(here.clone()),
        });
        // Above a bucket is the list of all buckets, which this location may not have.
        let is_top = is_start
            || !connection.bucket.is_empty()
                && matches!(&here, Location::S3 { key, .. } if key.is_empty());
        place = here
            .parent()
            .filter(|parent| !is_top && parent.scheme() == Scheme::S3);
    }
    crumbs.push(Crumb {
        name: "S3".into(),
        has_menu: false,
        location: None,
    });
    crumbs.reverse();
    Address {
        crumbs,
        text: at.to_string().into(),
    }
}

/// Finds the saved location for an address that somebody typed, `s3://bucket/key`, and returns the place in it.
///
/// `None` if no saved location has the bucket. Then "Add S3 location" is open, with the bucket filled in.
pub fn open_address(address: &Location, window: &mut Window, cx: &mut App) -> Option<Location> {
    let found = locate(address, &places(cx).read(cx).connections());
    if found.is_none() {
        add_location_for(address, window, cx);
    }
    found
}

/// The location that starts closest to the address, or else one that shows every bucket of its account.
fn locate(address: &Location, saved: &bex_settings::Connections) -> Option<Location> {
    let Location::S3 { conn, bucket, key } = address else {
        return None;
    };
    if !conn.is_unresolved() {
        return Some(address.clone());
    }
    let own = saved
        .connections
        .iter()
        .filter(|c| c.bucket == **bucket && key.starts_with(&c.prefix))
        .max_by_key(|c| c.prefix.len())
        // One that starts deeper in the bucket has the keys for it all the same.
        .or_else(|| saved.connections.iter().find(|c| c.bucket == **bucket))
        .or_else(|| saved.connections.iter().find(|c| c.bucket.is_empty()));
    own.map(|connection| address.with_conn(&connection.conn_id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(places: &[(&str, &str)]) -> bex_settings::Connections {
        let connection = |(index, (bucket, prefix)): (usize, &(&str, &str))| {
            let mut connection = form::Form {
                name: index.to_string(),
                endpoint: "https://nas".into(),
                bucket: (*bucket).into(),
                prefix: (*prefix).into(),
                ..form::Form::default()
            }
            .connection();
            connection.id = index.to_string();
            connection
        };
        bex_settings::Connections {
            connections: places.iter().enumerate().map(connection).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn an_address_begins_with_s3_once() {
        let crumbs = |(bucket, prefix): (&str, &str), at: &str| {
            let mut connection = saved(&[(bucket, prefix)]).connections.remove(0);
            connection.name = "Mine".into();
            let at = Location::parse(at).unwrap().without_archives();
            let address = address_in(&at.with_conn(&connection.conn_id()), &connection);
            let names: Vec<_> = address.crumbs.iter().map(|c| c.name.to_string()).collect();
            names.join(" > ")
        };
        assert_eq!(crumbs(("logs", ""), "s3://logs/a/b/"), "S3 > Mine > a > b");
        assert_eq!(crumbs(("logs", "a/"), "s3://logs/a/b/"), "S3 > Mine > b");
        assert_eq!(crumbs(("", ""), "s3://logs/a/"), "S3 > Mine > logs > a");
        // Typed, and outside of what was saved.
        assert_eq!(crumbs(("logs", "a/"), "s3://logs/c/"), "S3 > logs > c");
        assert_eq!(crumbs(("logs", "a/"), "s3://logs/"), "S3 > logs");
    }

    #[test]
    fn typed_addresses_find_their_location() {
        let find = |text: &str, places: &[(&str, &str)]| {
            let address = Location::parse(text).unwrap();
            match locate(&address, &saved(places))? {
                Location::S3 { conn, .. } => conn.as_str().parse::<usize>().ok(),
                _ => None,
            }
        };
        let all = [("logs", ""), ("logs", "2026/"), ("", ""), ("media", "raw/")];
        assert_eq!(find("s3://logs/2026/x", &all), Some(1));
        assert_eq!(find("s3://logs/2025/x", &all), Some(0));
        assert_eq!(find("s3://media/", &all), Some(3));
        assert_eq!(find("s3://other/", &all), Some(2));
        assert_eq!(find("s3://other/", &all[..2]), None);
    }
}
