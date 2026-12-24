//! One of each engine, made before the first window.
//!
//! The crates with a window get theirs from here through their `init`. `docs/building-on-the-foundation.md` shows how
//! each engine is used.

use bex_archive::Archives;
use bex_core::{backend::Backends, dir::DirEngine};
use bex_ops::{Engine, Setup};
use bex_platform::Services;
use bex_s3::S3;
use bex_settings::{Connections, DataFolder, Store};

/// Everything that works without a window, wired together. Cheap to clone: the clones are the same engines.
///
/// Settings and window state are not here. They belong to `bex-workbench`.
#[derive(Clone)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "taken by the crates with a window, which are merged after the engines"
    )
)]
pub struct Engines {
    /// What Windows does for us.
    pub services: Services,
    /// Opens any location: disks and shares, the inside of archives, S3.
    pub backends: Backends,
    /// Archives, and passwords for them.
    pub archives: Archives,
    /// S3 with the saved connections.
    pub s3: S3,
    /// The saved S3 connections.
    pub connections: Store<Connections>,
    /// Lists folders, sorts and filters them, and keeps them up to date.
    pub dirs: DirEngine,
    /// Copies, moves, deletes and undoes.
    pub ops: Engine,
}

impl Engines {
    /// Blocks for the time of reading one small file. Starts no thread and asks nothing of Windows.
    pub fn new(folder: &DataFolder) -> Self {
        let services = Services::new();
        let backends = Backends::new();
        bex_platform::register_disks(&backends);
        let archives = Archives::new(services.places.clone());
        archives.register(&backends);
        let connections = folder.store::<Connections>();
        let s3 = S3::new(connections.clone(), services.secrets.clone());
        s3.register(&backends);
        let journal = Some(folder.journal());
        Self {
            dirs: DirEngine::new(backends.clone(), services.sort_keyer.clone()),
            ops: Engine::new(Setup::new(backends.clone(), &services, journal)),
            services,
            backends,
            archives,
            s3,
            connections,
        }
    }

    /// Writes what is not on the disk yet, and waits for it. For the end of Bex.
    pub fn flush(&self) {
        self.connections.flush();
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::mpsc::channel, time::Duration};

    use bex_core::{
        dir::{LoadState, ViewOptions},
        job::JobCtl,
        location::Location,
        path::LocalPath,
    };
    use bex_ops::{Phase, Request};

    use super::*;

    /// A copy that `ops` makes, listed by `dirs`; a zip of it, listed through `backends`; and an S3 location, which asks
    /// for a connection and not for a backend.
    #[test]
    fn every_engine_answers() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| LocalPath::from_path(&folder.path().join(name)).unwrap();
        let at = |name: &str| Location::Local(path(name));
        fs::create_dir(folder.path().join("in")).unwrap();
        fs::create_dir(folder.path().join("out")).unwrap();
        fs::write(folder.path().join("in/report.txt"), "text").unwrap();
        let engines = Engines::new(&DataFolder::at(folder.path().join("data")));

        let job = engines
            .ops
            .start(Request::copy([at("in/report.txt")], at("out")));
        assert!(job.wait_for(Duration::from_secs(20)).is_over());
        assert_eq!(job.status().phase, Phase::Finished);
        assert_eq!(names(&engines, at("out")), ["report.txt"]);

        let zip = path("out.zip");
        engines
            .archives
            .create_zip(
                &engines.backends,
                &[at("out")],
                &zip,
                &Default::default(),
                &JobCtl::new(),
            )
            .unwrap();
        let inside = Location::Local(zip).enter_archive();
        assert_eq!(names(&engines, inside), ["out"]);

        let nowhere = Location::parse("s3://nobody-has-this/").unwrap();
        assert!(engines.s3.connections().connections.is_empty());
        let error = engines.backends.for_location(&nowhere).err().unwrap();
        assert!(
            error.to_string().contains("no saved S3 location"),
            "{error}"
        );
        engines.flush();
    }

    fn names(engines: &Engines, at: Location) -> Vec<String> {
        let (tell, told) = channel();
        let dir = engines
            .dirs
            .open(at, ViewOptions::default(), move || _ = tell.send(()));
        while *dir.snapshot().state() == LoadState::Loading {
            told.recv_timeout(Duration::from_secs(20)).unwrap();
        }
        let snapshot = dir.snapshot();
        assert_eq!(*snapshot.state(), LoadState::Done);
        let rows = snapshot.rows(0..snapshot.len());
        rows.map(|item| item.name.display().to_string()).collect()
    }
}
