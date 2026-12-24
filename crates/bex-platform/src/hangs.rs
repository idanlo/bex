//! What did not answer before, so that it isn't asked again and again. Each time would cost a thread and its time limit.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::path::LocalPath;
use parking_lot::Mutex;

/// How long a server that didn't answer is left alone. Then somebody may wait for it again.
const SILENCE: Duration = Duration::from_secs(15);

/// Files that Windows, or whatever it asked, never came back from. They are not tried again until Bex is restarted.
#[derive(Default)]
pub struct StuckFiles(Mutex<HashSet<LocalPath>>);

impl StuckFiles {
    /// A question about this file took too long.
    pub fn add(&self, path: &LocalPath) {
        log::warn!("{} hangs", path.display());
        self.0.lock().insert(path.clone());
    }

    /// The question was answered after all: it was only slow.
    pub fn remove(&self, path: &LocalPath) {
        let mut all = self.0.lock();
        if !all.is_empty() {
            all.remove(path);
        }
    }

    /// Whether to leave the file alone.
    pub fn contains(&self, path: &LocalPath) -> bool {
        let all = self.0.lock();
        !all.is_empty() && all.contains(path)
    }

    /// Forgets all of them.
    pub fn clear(&self) {
        self.0.lock().clear();
    }
}

/// Servers that don't answer at the moment, by their names in lower case.
#[derive(Default)]
pub struct SilentServers(Mutex<HashMap<Arc<str>, Instant>>);

impl SilentServers {
    /// This one didn't answer.
    pub fn add(&self, server: Arc<str>) {
        self.add_until(server, Instant::now() + SILENCE);
    }

    fn add_until(&self, server: Arc<str>, until: Instant) {
        log::debug!("{server} does not answer");
        self.0.lock().insert(server, until);
    }

    /// This one did.
    pub fn remove(&self, server: &str) {
        self.0.lock().remove(server);
    }

    /// Whether to leave the server alone.
    pub fn contains(&self, server: &str) -> bool {
        let mut all = self.0.lock();
        let over = |until: &Instant| *until <= Instant::now();
        if all.get(server).is_some_and(over) {
            all.remove(server);
        }
        all.contains_key(server)
    }
}

/// The server that a job waits for right now. When the job hangs, this says who is to blame.
#[derive(Clone, Default)]
pub struct WaitsFor(Arc<Mutex<Option<Arc<str>>>>);

impl WaitsFor {
    /// The next thing the job does is to ask this server.
    pub fn server(&self, server: Arc<str>) {
        *self.0.lock() = Some(server);
    }

    /// The server has answered. What the job waits for from now on is something else.
    pub fn nobody(&self) {
        *self.0.lock() = None;
    }

    /// The server, if it is one.
    pub fn who(&self) -> Option<Arc<str>> {
        self.0.lock().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_get_another_chance() {
        let servers = SilentServers::default();
        assert!(!servers.contains("nas"));
        servers.add("nas".into());
        servers.add_until("old".into(), Instant::now());
        assert!(servers.contains("nas") && !servers.contains("old"));
        servers.remove("nas");
        assert!(!servers.contains("nas"));
    }

    #[test]
    fn files_that_were_only_slow_are_asked_again() {
        let path = |text| LocalPath::parse(text).unwrap();
        let files = StuckFiles::default();
        files.add(&path(r"C:\a.mp4"));
        files.add(&path(r"C:\b.mp4"));
        files.remove(&path(r"C:\a.mp4"));
        assert!(!files.contains(&path(r"C:\a.mp4")) && files.contains(&path(r"C:\b.mp4")));
        files.clear();
        assert!(!files.contains(&path(r"C:\b.mp4")));
    }

    #[test]
    fn who_is_to_blame() {
        let waits = WaitsFor::default();
        let seen = waits.clone();
        assert_eq!(seen.who(), None);
        waits.server("nas".into());
        assert_eq!(seen.who().as_deref(), Some("nas"));
        waits.nobody();
        assert_eq!(seen.who(), None);
    }
}
