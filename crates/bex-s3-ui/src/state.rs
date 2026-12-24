//! The saved S3 locations as the UI sees them: one entity for the whole program.

use std::{sync::Arc, time::Duration};

use bex_core::{
    backend::Backends,
    error::Error,
    location::{ConnId, Location},
};
use bex_platform::{Format, Secret};
use bex_s3::S3;
use bex_settings::{Connection, Connections, Store};
use futures::{FutureExt as _, StreamExt as _, channel::oneshot};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};

use crate::watched::{self, Reach, Reports};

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
    /// One was added, or saved with other settings. A tab that shows it should read it again.
    Saved(ConnId),
    /// One is gone, and so is what its tabs show.
    Removed(ConnId),
    /// A location was reached, or something went wrong with it: see [`S3Places::reach`].
    Reach,
}

/// The saved S3 locations.
pub struct S3Places {
    pub(crate) s3: S3,
    pub(crate) store: Store<Connections>,
    pub(crate) backends: Backends,
    pub(crate) format: Arc<dyn Format>,
    reports: Arc<Reports>,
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
        let listening = cx.spawn(async move |this, cx| {
            while changed.next().await.is_some() {
                // One listing can report many times before this gets its turn.
                while let Some(Some(())) = changed.next().now_or_never() {}
                if this.update(cx, Self::reach_changed).is_err() {
                    return;
                }
            }
        });
        Self {
            s3: setup.s3,
            store: setup.store,
            backends: setup.backends,
            format: setup.format,
            reports,
            _listening: listening,
        }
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

    /// Saves a location, and writes it to the disk before it says that it did.
    pub(crate) fn save(
        &mut self,
        connection: Connection,
        secret: Option<Secret>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Connection, Error>> {
        let (s3, store) = (self.s3.clone(), self.store.clone());
        let saving = on_thread(move || {
            let saved = s3.save(connection, secret.as_ref());
            store.flush();
            saved
        });
        cx.spawn(async move |this, cx| {
            let saved = saving.await?;
            this.update(cx, |places, cx| {
                let id = saved.conn_id();
                places.reports.forget(&id);
                cx.emit(PlacesEvent::Saved(id));
                cx.notify();
            })
            .ok();
            Ok(saved)
        })
    }

    /// Forgets a location and its secret. The bucket stays as it is.
    pub(crate) fn remove(&mut self, id: ConnId, cx: &mut Context<Self>) {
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
