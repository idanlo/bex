//! One of each service, made before the first window.
//!
//! This is the only place that knows how the engines are put together. A feature crate takes what it needs as parameters
//! of its `init`.

use bex_core::{backend::Backends, dir::DirEngine};

/// What the features get. Cheap to clone.
#[derive(Clone)]
pub struct Services {
    /// Windows.
    pub platform: bex_platform::Services,
    /// Opens folders and keeps them in order.
    pub folders: DirEngine,
    /// Who serves which kind of location. A feature that brings a kind registers it here.
    pub backends: Backends,
}

impl Services {
    /// Asks nothing of Windows, touches no disk and starts no thread.
    pub fn new() -> Self {
        let platform = bex_platform::Services::new();
        let backends = Backends::new();
        bex_platform::register_disks(&backends);
        Self {
            folders: DirEngine::new(backends.clone(), platform.sort_keyer.clone()),
            platform,
            backends,
        }
    }
}
