//! Trees for tests.

use std::{
    sync::{Arc, mpsc::channel},
    time::Duration,
};

use bex_core::{
    backend::Backends,
    entry::{Entry, Time},
    location::Scheme,
    testing::{MemBackend, at},
};
use bex_platform::Services;

use crate::{Phase, Scan, Tree};

/// The day on which the files of [`tree`] were changed, unless they say otherwise.
pub(crate) const DAY: u64 = 86_400;

/// Scans a disk with these files: path, size, and the day they were changed.
pub(crate) fn tree(root: &str, files: &[(&str, u64, u64)]) -> Arc<Tree> {
    let disk = MemBackend::new();
    disk.add_dir(&at(root));
    for (path, size, day) in files {
        disk.add_file(&at(path), "");
        disk.edit(&at(path), |e: &mut Entry| {
            e.size = *size;
            e.modified = Time::from_unix((day * DAY) as i64, 0);
        });
    }
    let backends = Backends::new();
    for scheme in [Scheme::Local, Scheme::S3] {
        let disk = disk.clone();
        backends.register(scheme, move |_, _| Ok(Arc::new(disk.clone())));
    }
    let (tx, woken) = channel();
    let places = Services::fallback().places;
    let scan = Scan::start(&backends, places, at(root), move || _ = tx.send(()));
    while scan.status().phase == Phase::Scanning {
        let woke = woken.recv_timeout(Duration::from_secs(20));
        woke.expect("the scan should end");
    }
    assert_eq!(scan.status().phase, Phase::Done);
    scan.tree()
}
