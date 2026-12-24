//! One of each service, made before the first window.
//!
//! This is the only place that knows how the engines are put together. A feature crate takes what it needs as parameters
//! of its `init`.

use std::path::PathBuf;

use bex_archive::Archives;
use bex_browser::BrowserServices;
use bex_core::{backend::Backends, dir::DirEngine};
use bex_ops::{Engine, Setup};
use bex_s3::S3;
use bex_settings::{Connections, FolderViews, Store};
use bex_workbench::{AppSettings, AppState};
use gpui::App;

/// What the features get. Cheap to clone: the clones are the same engines.
#[derive(Clone)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the features that take the other engines are merged after them"
    )
)]
pub struct Services {
    /// Windows.
    pub platform: bex_platform::Services,
    /// Opens any place: disks and shares, the inside of archives, S3.
    pub backends: Backends,
    /// Opens folders and keeps them in order.
    pub folders: DirEngine,
    /// Copies, moves, deletes and undoes.
    pub operations: Engine,
    /// Extracts and makes archives, and keeps their passwords.
    pub archives: Archives,
    /// S3 with the saved connections.
    pub s3: S3,
    /// Those connections, to change them.
    pub connections: Store<Connections>,
}

impl Services {
    /// Asks nothing of Windows, touches no disk and starts no thread. `journal` is the folder for undoing.
    pub fn new(
        platform: bex_platform::Services,
        connections: Store<Connections>,
        journal: PathBuf,
    ) -> Self {
        let backends = Backends::new();
        bex_platform::register_disks(&backends);
        let archives = Archives::new(platform.places.clone());
        archives.register(&backends);
        let s3 = S3::new(connections.clone(), platform.secrets.clone());
        s3.register(&backends);
        Self {
            folders: DirEngine::new(backends.clone(), platform.sort_keyer.clone()),
            operations: Engine::new(Setup::new(backends.clone(), &platform, Some(journal))),
            platform,
            backends,
            archives,
            s3,
            connections,
        }
    }

    /// What the Files tab takes. After [`bex_workbench::init_saved`], whose settings it shares.
    pub fn browser(&self, views: Store<FolderViews>, cx: &App) -> BrowserServices {
        BrowserServices {
            platform: self.platform.clone(),
            backends: self.backends.clone(),
            dirs: self.folders.clone(),
            ops: self.operations.clone(),
            archives: self.archives.clone(),
            settings: AppSettings::store(cx),
            state: AppState::store(cx),
            views,
        }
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

    /// A copy that `operations` makes, listed by `folders`; a zip of it, listed through `backends`; and an S3 location,
    /// which asks for a connection and not for a backend.
    #[test]
    fn every_engine_answers() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| LocalPath::from_path(&folder.path().join(name)).unwrap();
        let at = |name: &str| Location::Local(path(name));
        fs::create_dir(folder.path().join("in")).unwrap();
        fs::create_dir(folder.path().join("out")).unwrap();
        fs::write(folder.path().join("in/report.txt"), "text").unwrap();
        let services = Services::new(
            bex_platform::Services::fallback(),
            Store::in_memory(Connections::default()),
            folder.path().join("journal"),
        );

        let job = services
            .operations
            .start(Request::copy([at("in/report.txt")], at("out")));
        assert!(job.wait_for(Duration::from_secs(20)).is_over());
        assert_eq!(job.status().phase, Phase::Finished);
        assert_eq!(names(&services, at("out")), ["report.txt"]);

        let zip = path("out.zip");
        services
            .archives
            .create_zip(
                &services.backends,
                &[at("out")],
                &zip,
                &Default::default(),
                &JobCtl::new(),
            )
            .unwrap();
        let inside = Location::Local(zip).enter_archive();
        assert_eq!(names(&services, inside), ["out"]);

        let nowhere = Location::parse("s3://nobody-has-this/").unwrap();
        assert!(services.s3.connections() == services.connections.get());
        let error = services.backends.for_location(&nowhere).err().unwrap();
        assert!(
            error.to_string().contains("no saved S3 location"),
            "{error}"
        );
    }

    fn names(services: &Services, at: Location) -> Vec<String> {
        let (tell, told) = channel();
        let dir = services
            .folders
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
