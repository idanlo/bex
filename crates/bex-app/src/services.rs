//! One of each service, made before the first window.
//!
//! This is the only place that knows how the engines are put together. A feature crate takes what it needs as parameters
//! of its `init`.

use std::path::PathBuf;

use bex_archive::Archives;
use bex_browser::BrowserServices;
use bex_core::{backend::Backends, dir::DirEngine};
use bex_ops::{Engine, Setup};
use bex_settings::{FolderViews, Store};
use bex_workbench::{AppSettings, AppState};
use gpui::App;

/// What the features get. Cheap to clone.
#[derive(Clone)]
pub struct Services {
    /// Windows.
    pub platform: bex_platform::Services,
    /// Where listings and operations find the code for a place.
    pub backends: Backends,
    /// Opens folders and keeps them in order.
    pub folders: DirEngine,
    /// Reads and makes archives.
    pub archives: Archives,
    /// Copies, moves, renames and deletes.
    pub ops: Engine,
}

impl Services {
    /// Asks nothing of Windows, touches no disk and starts no thread. `journal` is where the operations write down what
    /// they are doing.
    pub fn new(journal: PathBuf) -> Self {
        let platform = bex_platform::Services::new();
        let backends = Backends::new();
        bex_platform::register_disks(&backends);
        let archives = Archives::new(platform.places.clone());
        archives.register(&backends);
        Self {
            folders: DirEngine::new(backends.clone(), platform.sort_keyer.clone()),
            ops: Engine::new(Setup::new(backends.clone(), &platform, Some(journal))),
            archives,
            backends,
            platform,
        }
    }

    /// What the Files tab takes. After [`bex_workbench::init_saved`], whose settings it shares.
    pub fn browser(&self, views: Store<FolderViews>, cx: &App) -> BrowserServices {
        BrowserServices {
            platform: self.platform.clone(),
            backends: self.backends.clone(),
            dirs: self.folders.clone(),
            ops: self.ops.clone(),
            archives: self.archives.clone(),
            settings: AppSettings::store(cx),
            state: AppState::store(cx),
            views,
        }
    }
}
