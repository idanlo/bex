//! The saved S3 locations as the UI sees them: one entity for the whole program.

use std::{collections::HashMap, sync::Arc, time::Duration};

use bex_core::{
    backend::Backends,
    error::Error,
    job::Cancel,
    location::{ConnId, Location},
};
use bex_platform::{Format, Secret};
use bex_s3::{Fetched, Offer, S3, ServerCertificate, Unfetched};
use bex_settings::{Connection, Connections, Store, UnknownCertificate, Unread};
use bex_workbench::AppSettings;
use futures::{FutureExt as _, StreamExt as _, channel::oneshot};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};

use crate::watched::{self, Reach, Reports};

/// A server that has asked to come back later for this long is called busy (ux-spec.md, section 15). Until then it is
/// only slow.
const BUSY_AFTER: Duration = Duration::from_secs(30);

/// Before this, a place that is being connected to doesn't say so: in an office network it never gets this far, and a
/// word that comes and goes in a blink is only a flicker.
pub(crate) const PATIENCE: Duration = Duration::from_millis(350);

/// What this crate needs from the program around it.
pub struct Setup {
    /// The S3 of this Bex, so that others who use it see the same buckets and unfinished uploads.
    pub s3: S3,
    /// `connections.json`, the store that `s3` was made with.
    pub store: Store<Connections>,
    /// How sizes and dates are written: `Services::format`.
    pub format: Arc<dyn Format>,
    /// Who serves `s3://` here from now on also reports how it went: see [`S3Places::reach`].
    pub backends: Backends,
}

/// What happened to the saved locations. Subscribe to [`crate::places`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacesEvent {
    /// One was added, or saved with other settings, or the settings of Bex don't let its certificate count any more. What was read from it doesn't count any more: a tab that shows it
    /// goes to [`Saved::place_for`] and reads that.
    Saved(Saved),
    /// One is gone, and so is what its tabs show.
    Removed(ConnId),
    /// A location was reached, or something went wrong with it, or its server is busy, or Bex has decided something about
    /// its certificate: see [`S3Places::reach`], [`S3Places::is_busy`] and [`crate::notice`].
    Reach,
    /// Bex began or ended to fetch a certificate for this location. What [`crate::trouble`] says about it is another
    /// sentence now.
    Fetching(ConnId),
}

/// How it stands with the certificate that somebody wanted fetched for a location.
#[derive(Debug)]
pub(crate) enum Fetching {
    /// It is under way.
    Running {
        /// Who is asked.
        from: String,
        cancel: Cancel,
    },
    /// It didn't work.
    Failed {
        /// Which certificate of the server it was for.
        shown: String,
        from: String,
        why: Unfetched,
    },
}

/// A location that was just saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// Which one.
    pub conn: ConnId,
    /// Where it started before. `None` if it is new.
    before: Option<Location>,
    start: Location,
}

impl Saved {
    /// Where a tab belongs now that shows `at`. `None` if that is in another location, and nothing has changed for it.
    ///
    /// With another bucket or prefix the old place may not exist, or not be a part of the location any more. Then it is
    /// the start of the location: that is what the person has just corrected.
    pub fn place_for(&self, at: &Location) -> Option<Location> {
        let Location::S3 { conn, .. } = at else {
            return None;
        };
        if *conn != self.conn {
            return None;
        }
        let moved = self
            .before
            .as_ref()
            .is_some_and(|before| !before.is_same(&self.start));
        let was_at_the_start = self
            .before
            .as_ref()
            .is_some_and(|before| at.is_same(before));
        if moved && was_at_the_start || !is_inside(at, &self.start) {
            Some(self.start.clone())
        } else {
            Some(at.clone())
        }
    }
}

/// Whether a place is at or below the start of its location.
pub(crate) fn is_inside(at: &Location, start: &Location) -> bool {
    match (at, start) {
        (
            Location::S3 { conn, bucket, key },
            Location::S3 {
                conn: own,
                bucket: within,
                key: prefix,
            },
        ) => {
            conn == own
                && (within.is_empty() || bucket == within)
                && (key.starts_with(&**prefix) || at.is_same(start))
        }
        _ => false,
    }
}

/// The saved S3 locations.
pub struct S3Places {
    pub(crate) s3: S3,
    pub(crate) store: Store<Connections>,
    pub(crate) backends: Backends,
    pub(crate) format: Arc<dyn Format>,
    reports: Arc<Reports>,
    fetching: HashMap<ConnId, Fetching>,
    /// What the settings said about certificates that Windows doesn't know, the last time they changed.
    unknown: UnknownCertificate,
    /// The person has read that the saved locations could not be read.
    /// What the person has been told about that file.
    told_unread: Option<Unread>,
    _listening: Task<()>,
}

struct Places(Entity<S3Places>);
impl Global for Places {}

impl EventEmitter<PlacesEvent> for S3Places {}

/// The saved S3 locations. [`crate::init`] makes them.
pub fn places(cx: &App) -> Entity<S3Places> {
    cx.global::<Places>().0.clone()
}

pub(crate) fn init(setup: Setup, cx: &mut App) -> Entity<S3Places> {
    let places = cx.new(|cx| S3Places::new(setup, cx));
    cx.set_global(Places(places.clone()));
    places
}

impl S3Places {
    fn new(setup: Setup, cx: &mut Context<Self>) -> Self {
        let (reports, mut changed) = Reports::new();
        watched::register(&setup.s3, &reports, &setup.backends);
        let told = reports.clone();
        setup
            .s3
            .when_busy(BUSY_AFTER, move |conn, busy| told.set_busy(conn, busy));
        let told = reports.clone();
        setup.s3.when_decided(move |_| told.tell());
        let listening = cx.spawn(async move |this, cx| {
            while changed.next().await.is_some() {
                // One listing can report many times before this gets its turn.
                while let Some(Some(())) = changed.next().now_or_never() {}
                if this.update(cx, Self::reach_changed).is_err() {
                    return;
                }
            }
        });
        cx.observe_global::<AppSettings>(Self::settings_changed)
            .detach();
        Self {
            s3: setup.s3,
            store: setup.store,
            backends: setup.backends,
            format: setup.format,
            reports,
            fetching: HashMap::new(),
            unknown: AppSettings::get(cx).unknown_certificate,
            told_unread: None,
            _listening: listening,
        }
    }

    /// What became of the file with the saved locations if it could not be read, until somebody has been told.
    pub(crate) fn unread(&self) -> Option<Unread> {
        let unread = self.store.unread();
        unread.filter(|now| self.told_unread.as_ref() != Some(now))
    }

    pub(crate) fn unread_was_told(&mut self, what: Unread, cx: &mut Context<Self>) {
        self.told_unread = Some(what);
        cx.notify();
    }

    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let unknown = AppSettings::get(cx).unknown_certificate;
        let before = std::mem::replace(&mut self.unknown, unknown);
        if unknown == UnknownCertificate::Refuse && before != unknown {
            self.end_accepted(cx);
        }
    }

    /// Nothing that was trusted counts any more. The connections that rest on it end, and what was read over them goes from
    /// the screen: the tabs read again, and hear why not.
    fn end_accepted(&mut self, cx: &mut Context<Self>) {
        let s3 = self.s3.clone();
        // Closing a connection can take a moment.
        let ending = on_thread(move || Ok(s3.end_accepted()));
        cx.spawn(async move |this, cx| {
            let ended = ending
                .await
                .inspect_err(|error| log::error!("can't end the S3 connections: {error}"))
                .unwrap_or_default();
            this.update(cx, |places, cx| {
                let saved = places.connections();
                for connection in ended.iter().filter_map(|conn| saved.get(conn)) {
                    places.reports.forget(&connection.conn_id());
                    let start = connection.location();
                    cx.emit(PlacesEvent::Saved(Saved {
                        conn: connection.conn_id(),
                        before: Some(start.clone()),
                        start,
                    }));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn reach_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(PlacesEvent::Reach);
        cx.notify();
        let waits = self
            .connections()
            .connections
            .iter()
            .any(|c| matches!(self.reach(&c.conn_id()), Reach::Connecting(_)));
        if waits {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }

    /// The engine. Everything in it that can wait for a server says so, and belongs on a worker thread.
    pub fn engine(&self) -> &S3 {
        &self.s3
    }

    /// The saved locations, in the order of the navigation pane.
    pub fn connections(&self) -> Arc<Connections> {
        self.s3.connections()
    }

    /// The saved location that a place belongs to.
    pub fn connection_of(&self, at: &Location) -> Option<Connection> {
        match self.s3.resolve(at) {
            Location::S3 { conn, .. } => self.connections().get(&conn).cloned(),
            _ => None,
        }
    }

    /// How it went the last time somebody used a location.
    pub fn reach(&self, conn: &ConnId) -> Reach {
        self.reports.get(conn)
    }

    /// Whether the server of a location has been asking to come back later for more than 30 seconds, and somebody still
    /// waits for it. The requests go on by themselves for some minutes: see [`crate::waiting`].
    pub fn is_busy(&self, conn: &ConnId) -> bool {
        self.reports.is_busy(conn)
    }

    /// Saves a location, and writes it to the disk before it says that it did.
    pub(crate) fn save(
        &mut self,
        connection: Connection,
        secret: Option<Secret>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Connection, Error>> {
        self.fetching.remove(&connection.conn_id());
        self.change(move |s3| s3.save(connection, secret.as_ref()), cx)
    }

    /// Whether a certificate is being fetched for a location, or how that ended.
    pub(crate) fn fetching(&self, conn: &ConnId) -> Option<&Fetching> {
        self.fetching.get(conn)
    }

    /// Fetches what `offer` names for a saved location, because somebody has pressed the button with its name on. `None`
    /// if it was stopped, if one is under way already, or if the location is gone. Saves nothing.
    pub(crate) fn fetch(
        &mut self,
        conn: &ConnId,
        offer: Offer,
        shown: &ServerCertificate,
        cx: &mut Context<Self>,
    ) -> Task<Option<Fetched>> {
        let connection = self.connections().get(conn).cloned();
        let is_running = matches!(self.fetching.get(conn), Some(Fetching::Running { .. }));
        let Some(connection) = connection.filter(|_| !is_running) else {
            return Task::ready(None);
        };
        let (from, cancel) = (offer.host(), Cancel::new());
        let (s3, stop) = (self.s3.clone(), cancel.clone());
        let asking = on_thread(move || Ok(s3.fetch(&connection, &offer, &stop)));
        self.fetching.insert(
            conn.clone(),
            Fetching::Running {
                from: from.clone(),
                cancel: cancel.clone(),
            },
        );
        self.fetching_changed(conn, cx);
        let (conn, shown) = (conn.clone(), shown.sha256.clone());
        cx.spawn(async move |this, cx| {
            let fetched = asking.await;
            this.update(cx, |places, cx| {
                // Somebody stopped it, and may have begun again.
                if cancel.is_cancelled() {
                    return None;
                }
                places.fetching.remove(&conn);
                let fetched = fetched
                    .inspect_err(|error| log::error!("can't fetch a certificate: {error}"))
                    .ok();
                let why = fetched
                    .as_ref()
                    .map_or(Some(Unfetched::Stopped), |f| f.failed);
                if let Some(why) = why {
                    log::info!("no certificate from {from}: {why}");
                    let failed = Fetching::Failed { shown, from, why };
                    places.fetching.insert(conn.clone(), failed);
                }
                places.fetching_changed(&conn, cx);
                fetched
            })
            .ok()
            .flatten()
        })
    }

    /// Whether there was something to stop.
    pub(crate) fn stop_fetching(&mut self, conn: &ConnId, cx: &mut Context<Self>) -> bool {
        let Some(Fetching::Running { cancel, .. }) = self.fetching.get(conn) else {
            return false;
        };
        cancel.cancel();
        self.fetching.remove(conn);
        self.fetching_changed(conn, cx);
        true
    }

    fn fetching_changed(&self, conn: &ConnId, cx: &mut Context<Self>) {
        cx.emit(PlacesEvent::Fetching(conn.clone()));
        cx.notify();
    }

    /// Runs something that saves one location, and tells everybody.
    pub(crate) fn change(
        &mut self,
        change: impl FnOnce(&S3) -> Result<Connection, Error> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Result<Connection, Error>> {
        let (s3, store) = (self.s3.clone(), self.store.clone());
        let all = self.connections();
        let saving = on_thread(move || {
            let saved = change(&s3);
            store.flush();
            saved
        });
        cx.spawn(async move |this, cx| {
            let saved = saving.await?;
            this.update(cx, |places, cx| {
                let conn = saved.conn_id();
                let before = all.get(&conn).map(Connection::location);
                places.reports.forget(&conn);
                cx.emit(PlacesEvent::Saved(Saved {
                    conn,
                    before,
                    start: saved.location(),
                }));
                cx.notify();
            })
            .ok();
            Ok(saved)
        })
    }

    /// Forgets a location and its secret. The bucket stays as it is.
    pub(crate) fn remove(&mut self, id: ConnId, cx: &mut Context<Self>) {
        self.stop_fetching(&id, cx);
        self.fetching.remove(&id);
        let (s3, store) = (self.s3.clone(), self.store.clone());
        let conn = id.clone();
        let removing = on_thread(move || {
            let removed = s3.remove(&conn);
            store.flush();
            removed
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = removing.await {
                // The location is gone from the list. What is left is a secret nobody uses.
                log::warn!("can't remove the secret of an S3 location: {error}");
            }
            this.update(cx, |places, cx| {
                places.reports.forget(&id);
                cx.emit(PlacesEvent::Removed(id));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Runs something that waits for a server or the disk. On a thread of its own and not on GPUI's pool: the wait can be
/// ten seconds, and a pool that is full of waiting jobs draws nothing.
pub(crate) fn on_thread<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> impl Future<Output = Result<T, Error>> {
    let (sender, receiver) = oneshot::channel();
    let started = std::thread::Builder::new()
        .name("bex-s3-ui".into())
        .spawn(move || {
            // Whoever asked may be gone.
            _ = sender.send(job());
        });
    async move {
        if let Err(error) = started {
            return Err(Error::other(format!("can't start a thread: {error}")));
        }
        receiver
            .await
            .unwrap_or_else(|_| Err(Error::other("the thread ended without an answer")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, conn: &str) -> Location {
        let at = Location::parse(text)
            .expect("an address")
            .without_archives();
        at.with_conn(&ConnId::new(conn))
    }

    #[test]
    fn a_tab_follows_a_location_that_moved() {
        let goes = |before: &str, start: &str, tab: &str| {
            let saved = Saved {
                conn: ConnId::new("c"),
                before: Some(at(before, "c")),
                start: at(start, "c"),
            };
            assert_eq!(saved.place_for(&at(tab, "other")), None);
            let place = saved.place_for(&at(tab, "c")).expect("a place");
            place.to_string()
        };
        // Another server or other keys: the same place, read again.
        assert_eq!(goes("s3://b/", "s3://b/", "s3://b/x/y/"), "s3://b/x/y/");
        // A misspelt bucket: whatever the tab shows can't be there.
        assert_eq!(goes("s3://logz/", "s3://logs/", "s3://logz/"), "s3://logs/");
        assert_eq!(
            goes("s3://logz/", "s3://logs/", "s3://logz/a/"),
            "s3://logs/"
        );
        // The start moves with the location, and what is still in it stays.
        assert_eq!(goes("s3://b/x/", "s3://b/", "s3://b/x/"), "s3://b/");
        assert_eq!(goes("s3://b/x/", "s3://b/", "s3://b/x/y/"), "s3://b/x/y/");
        assert_eq!(goes("s3://b/", "s3://b/x/", "s3://b/z/"), "s3://b/x/");
    }
}
