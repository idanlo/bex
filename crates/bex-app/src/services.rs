//! One of each service, made before the first window.
//!
//! Nothing here waits or starts a thread, apart from reading small files in the data folder.

use bex_archive::Archives;
use bex_browser::BrowserServices;
use bex_core::{backend::Backends, dir::DirEngine};
use bex_ops::{Engine, Setup};
use bex_platform::Services;
use bex_settings::DataFolder;
use gpui::App;

/// Wires the engines together, and saves the settings when Bex ends.
pub fn start(cx: &mut App) -> BrowserServices {
    let folder = DataFolder::open();
    let platform = Services::new();
    let backends = Backends::new();
    bex_platform::register_disks(&backends);
    let archives = Archives::new(platform.places.clone());
    archives.register(&backends);
    let ops = Engine::new(Setup::new(
        backends.clone(),
        &platform,
        Some(folder.journal()),
    ));
    let services = BrowserServices {
        dirs: DirEngine::new(backends.clone(), platform.sort_keyer.clone()),
        settings: folder.store(),
        state: folder.store(),
        views: folder.store(),
        platform,
        backends,
        ops,
        archives,
    };
    let (settings, state, views) = (
        services.settings.clone(),
        services.state.clone(),
        services.views.clone(),
    );
    cx.on_app_quit(move |_| {
        settings.flush();
        state.flush();
        views.flush();
        async {}
    })
    .detach();
    services
}
