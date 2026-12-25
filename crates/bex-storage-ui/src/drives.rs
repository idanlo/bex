//! The drives of this PC with their names and their room, for the start page, the titles and the address.

use std::{collections::HashMap, sync::Arc};

use bex_core::{Location, path::LocalPath};
use bex_platform::{Drive, Places, Registration, VolumeInfo, VolumeProbe};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{Context, Task};

use crate::on_thread;

/// Everything that is known about the drives. One for all tabs.
///
/// Nothing is asked before the first tab shows something. From then on Windows says when a drive comes or goes.
pub struct Drives {
    places: Arc<dyn Places>,
    probe: VolumeProbe,
    /// `None` until Windows has answered.
    list: Option<Vec<Drive>>,
    /// By the root's `folder_key`.
    volumes: HashMap<String, VolumeInfo>,
    listening: Option<(Task<()>, Task<()>)>,
    listing: Option<Task<()>>,
}

impl Drives {
    pub fn new(places: Arc<dyn Places>) -> Self {
        Self {
            probe: VolumeProbe::new(places.clone()),
            places,
            list: None,
            volumes: HashMap::new(),
            listening: None,
            listing: None,
        }
    }

    /// The drives in order. `None` as long as they are not known.
    pub fn list(&self) -> Option<&[Drive]> {
        self.list.as_deref()
    }

    pub fn volume(&self, root: &LocalPath) -> Option<&VolumeInfo> {
        self.volumes.get(&key(root))
    }

    /// Takes over what a scan found out: newer than what was asked here.
    pub fn set_volume(&mut self, at: &Location, info: VolumeInfo, cx: &mut Context<Self>) {
        let Some(at) = at.local() else { return };
        let key = key(&at.root());
        if self.volumes.get(&key) != Some(&info) {
            self.volumes.insert(key, info);
            cx.notify();
        }
    }

    /// "Local Disk (C:)" for the top of a drive, "Users" for a folder, the bucket for S3.
    pub fn name_of(&self, place: &Location) -> String {
        let Some(path) = place.local().filter(|path| path.is_root()) else {
            return place.title();
        };
        let known = self.list.iter().flatten();
        for drive in known {
            if drive.root.is_same(path) {
                return drive.display_name(self.volume(path));
            }
        }
        match path.drive_letter() {
            Some(letter) => format!("Local Disk ({letter}:)"),
            None => place.title(),
        }
    }

    /// Asks for the drives, and once more for their room. The answers come later and notify.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.listening.is_none() {
            self.listen(cx);
        }
        let places = self.places.clone();
        let list = on_thread("bex-drives", move || places.drives());
        self.listing = Some(cx.spawn(async move |this, cx| {
            let Ok(list) = list.await else {
                return;
            };
            let (answers, mut answered) = mpsc::unbounded();
            let asked = this.update(cx, |this, cx| {
                for drive in &list {
                    let (root, answers) = (key(&drive.root), answers.clone());
                    this.probe.ask(&drive.root, move |info| {
                        _ = answers.unbounded_send((root, info.ok()));
                    });
                }
                this.list = Some(list);
                cx.notify();
            });
            drop(answers);
            if asked.is_err() {
                return;
            }
            while let Some((root, info)) = answered.next().await {
                let told = this.update(cx, |this, cx| {
                    match info {
                        Some(info) => this.volumes.insert(root, info),
                        None => this.volumes.remove(&root),
                    };
                    cx.notify();
                });
                if told.is_err() {
                    return;
                }
            }
        }));
    }

    fn listen(&mut self, cx: &mut Context<Self>) {
        let (changed, mut changes) = mpsc::unbounded();
        let places = self.places.clone();
        // Making the registration may block, so another thread does it. It lives as long as this task.
        let register = on_thread("bex-drives", move || {
            places.on_drives_changed(Arc::new(move || _ = changed.unbounded_send(())))
        });
        let hold = cx.spawn(async move |_, _| {
            let registration: Option<Registration> = match register.await {
                Ok(Ok(registration)) => Some(registration),
                Err(_) => None, // no thread, which is in the log
                Ok(Err(error)) => {
                    log::info!("drives that come and go show up on the next visit: {error}");
                    None
                }
            };
            std::future::pending::<()>().await;
            drop(registration);
        });
        let follow = cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                while changes.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    return;
                }
            }
        });
        self.listening = Some((hold, follow));
    }
}

fn key(root: &LocalPath) -> String {
    Location::Local(root.clone()).folder_key()
}
