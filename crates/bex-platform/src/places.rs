//! Known folders, drives, and what is known about their volumes.

use std::{
    collections::HashMap,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    error::{Error, ErrorKind, Result},
    location::Location,
    path::LocalPath,
};
use parking_lot::Mutex;

use crate::{Changed, LocalBackend, OutsidePins, PinSource, PinsVersion, Registration, Reply};

/// Folders that Windows keeps track of. The person or OneDrive may have moved them anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(missing_docs)] // they are what they are called
pub enum KnownFolder {
    /// `C:\Users\me`.
    Profile,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    /// The personal OneDrive folder.
    OneDrive,
    /// `%APPDATA%`.
    RoamingAppData,
    /// `%LOCALAPPDATA%`.
    LocalAppData,
}

impl KnownFolder {
    /// All of them.
    pub const ALL: [KnownFolder; 10] = [
        Self::Profile,
        Self::Desktop,
        Self::Documents,
        Self::Downloads,
        Self::Pictures,
        Self::Music,
        Self::Videos,
        Self::OneDrive,
        Self::RoamingAppData,
        Self::LocalAppData,
    ];
}

/// What sort of thing a drive letter stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DriveKind {
    /// A disk that stays, also a USB hard disk.
    Fixed,
    /// A USB stick or a memory card.
    Removable,
    /// A share with a letter.
    Network,
    /// CD, DVD, or a mounted disc image.
    Optical,
    /// A disk in memory.
    Ram,
    /// Windows doesn't know.
    Unknown,
}

/// A drive letter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    /// `C:\`.
    pub root: LocalPath,
    /// Fixed, network and so on.
    pub kind: DriveKind,
    /// The share a network drive stands for, or the folder in it: `\\server\share\team`. Save this in tabs and pins. A Bex
    /// that runs as administrator doesn't see the letter.
    pub remote: Option<LocalPath>,
    /// The name a network drive was given in Explorer, or by the administrator who hands out the drives.
    pub label: Option<String>,
    /// False for a network drive that Windows remembers but has not connected, as after a sign-in without network or VPN.
    /// Reading a folder on it connects it, and [`Places::on_drives_changed`] tells when that is done. Says nothing about
    /// whether the server of a connected drive answers.
    pub connected: bool,
}

impl Drive {
    /// The name in Explorer's words. Without `info`, which takes longer to get, it is the generic one.
    ///
    /// `Windows (C:)`, `Local Disk (C:)`, `USB Drive (E:)`, `DVD Drive (D:) INSTALL`, `projects (\\server) (Z:)`,
    /// `team (\\server\projects) (T:)`.
    pub fn display_name(&self, info: Option<&VolumeInfo>) -> String {
        let letter = self.root.name_or_root();
        let letter = letter.display();
        let label = info
            .map(|i| i.label.trim())
            .filter(|label| !label.is_empty());
        if let Some(label) = &self.label {
            return format!("{label} ({letter})");
        }
        if let (DriveKind::Network, Some(remote)) = (self.kind, &self.remote)
            && let Some(above) = remote.parent()
        {
            let name = remote.name_or_root();
            return format!("{} ({}) ({letter})", name.display(), above.display());
        }
        match (self.kind, label) {
            (DriveKind::Optical, label) => {
                format!("DVD Drive ({letter}) {}", label.unwrap_or_default())
                    .trim_end()
                    .into()
            }
            (_, Some(label)) => format!("{label} ({letter})"),
            (DriveKind::Removable, None) => format!("USB Drive ({letter})"),
            (DriveKind::Network, None) => format!("Network Drive ({letter})"),
            (DriveKind::Fixed | DriveKind::Ram | DriveKind::Unknown, None) => {
                format!("Local Disk ({letter})")
            }
        }
    }
}

/// What a volume says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumeInfo {
    /// The name a person gave it. Often empty.
    pub label: String,
    /// `NTFS`, `exFAT`, `ReFS`.
    pub file_system: String,
    /// Bytes altogether.
    pub total: u64,
    /// Bytes this person can still use.
    pub free: u64,
    /// Nothing can be written.
    pub read_only: bool,
}

/// Where things are on this computer (windows-shell.md, section 11).
///
/// Everything but [`outside_pins`](Self::outside_pins) and [`on_drives_changed`](Self::on_drives_changed) **blocks**. Known folders and drives are answered from
/// what Windows has in memory, without looking at a disk or asking a server, but the first question loads parts of the
/// shell: 5 to 50 ms were measured for all of them, which is several frames. Ask on a worker thread when Bex starts,
/// keep the answers, and ask for the drives again when they change.
pub trait Places: Send + Sync {
    /// Where a known folder is. The folder itself is not looked at and may be gone. `None` if there is none, for
    /// example no OneDrive.
    fn known_folder(&self, which: KnownFolder) -> Option<LocalPath>;

    /// All drive letters in order, with the network drives that aren't [connected](Drive::connected). No drive and no
    /// server is asked, so drives of servers that are off are among them.
    fn drives(&self) -> Vec<Drive>;

    /// Label, file system and space of the volume a folder is on. Blocks, for a minute if a server is gone or a disk
    /// has to spin up. The UI uses [`VolumeProbe`].
    fn volume_info(&self, at: &LocalPath) -> Result<VolumeInfo>;

    /// Calls back when drives come, go, or get another disc or another name. Ask for everything again then: a disc can
    /// be swapped without a letter changing. Registering returns at once, and ending it too.
    fn on_drives_changed(&self, changed: Changed) -> Result<Registration>;

    /// Calls back when the computer joins or leaves a network, also a VPN. Shares that didn't answer may do so now, and
    /// the other way round. Call [`VolumeProbe::try_again`] and ask about network drives. Registering returns at once.
    fn on_network_changed(&self, changed: Changed) -> Result<Registration> {
        let _ = changed;
        Err(Error::unsupported())
    }

    /// **Asks** for the folders that another program keeps at hand. They are only read. None of them is looked at, so
    /// servers that are off cost nothing, and some of the folders may be gone.
    ///
    /// With the version of an earlier answer, the answer is `None` if nothing has changed since. `NotFound` means that
    /// the person doesn't have that program. After any other error it is worth asking again later.
    fn outside_pins(
        &self,
        of: PinSource,
        known: Option<PinsVersion>,
        reply: Reply<Option<OutsidePins>>,
    ) {
        let _ = (of, known);
        reply(Err(ErrorKind::NotFound.into()));
    }
}

/// Asks for [`VolumeInfo`] without letting dead servers pile up threads. For the main thread.
///
/// At most one question per drive is under way. After one that failed slowly, the answer is remembered for 30 seconds.
#[derive(Clone)]
pub struct VolumeProbe(Arc<Probe>);

struct Probe {
    places: Arc<dyn Places>,
    roots: Mutex<HashMap<String, Asked>>,
}

enum Asked {
    Waiting(Vec<Reply<VolumeInfo>>),
    Failed(Instant, Error),
}

/// A failure that took longer than this costs a thread while it lasts, so it isn't repeated at once.
const SLOW: Duration = Duration::from_millis(500);
const REMEMBER: Duration = Duration::from_secs(30);

impl VolumeProbe {
    /// A probe that asks these places.
    pub fn new(places: Arc<dyn Places>) -> Self {
        Self(Arc::new(Probe {
            places,
            roots: Mutex::default(),
        }))
    }

    /// Forgets that servers didn't answer, because the network has changed.
    pub fn try_again(&self) {
        let mut roots = self.0.roots.lock();
        roots.retain(|_, asked| matches!(asked, Asked::Waiting(_)));
    }

    /// Asks about the drive or share that `at` is on. Returns at once. The answer may never come if a server hangs:
    /// show the drive without the details until then.
    pub fn ask(&self, at: &LocalPath, reply: impl FnOnce(Result<VolumeInfo>) + Send + 'static) {
        let root = at.root();
        let key = Location::Local(root.clone()).folder_key();
        let reply: Reply<VolumeInfo> = Box::new(reply);
        let mut roots = self.0.roots.lock();
        match roots.get_mut(&key) {
            Some(Asked::Waiting(replies)) => return replies.push(reply),
            Some(Asked::Failed(when, error)) if when.elapsed() < REMEMBER => {
                let error = error.clone();
                drop(roots);
                return reply(Err(error));
            }
            _ => {}
        }
        roots.insert(key.clone(), Asked::Waiting(vec![reply]));
        drop(roots);

        let probe = self.0.clone();
        let started = Instant::now();
        let spawned = thread::Builder::new().name("bex-volume".into()).spawn({
            let (probe, key) = (probe.clone(), key.clone());
            move || {
                let result = probe.places.volume_info(&root);
                probe.answer(&key, result, started);
            }
        });
        if let Err(e) = spawned {
            probe.answer(&key, Err(e.into()), started);
        }
    }
}

impl Probe {
    fn answer(&self, key: &str, result: Result<VolumeInfo>, started: Instant) {
        let mut roots = self.roots.lock();
        let asked = roots.remove(key);
        if let Err(error) = &result
            && started.elapsed() > SLOW
        {
            roots.insert(key.into(), Asked::Failed(Instant::now(), error.clone()));
        }
        drop(roots); // a reply may ask again
        if let Some(Asked::Waiting(replies)) = asked {
            replies.into_iter().for_each(|reply| reply(result.clone()));
        }
    }
}

/// One [`LocalBackend`] per drive or share.
#[derive(Default)]
pub(crate) struct ByRoot(Mutex<HashMap<String, Arc<LocalBackend>>>);

impl ByRoot {
    pub fn get(&self, path: &LocalPath) -> Arc<LocalBackend> {
        let root = path.root();
        let key = Location::Local(root.clone()).folder_key();
        self.0
            .lock()
            .entry(key)
            .or_insert_with(|| Arc::new(LocalBackend::new(root)))
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::channel,
    };

    fn path(text: &str) -> LocalPath {
        LocalPath::parse(text).unwrap()
    }

    #[test]
    fn drive_names() {
        let name = |kind, label: Option<&str>| {
            let info = label.map(|l| VolumeInfo {
                label: l.into(),
                ..Default::default()
            });
            Drive {
                root: path(r"D:\"),
                kind,
                remote: None,
                label: None,
                connected: true,
            }
            .display_name(info.as_ref())
        };
        assert_eq!(name(DriveKind::Fixed, Some("Data")), "Data (D:)");
        assert_eq!(name(DriveKind::Fixed, Some("")), "Local Disk (D:)");
        assert_eq!(name(DriveKind::Fixed, None), "Local Disk (D:)");
        assert_eq!(name(DriveKind::Removable, None), "USB Drive (D:)");
        assert_eq!(name(DriveKind::Optical, None), "DVD Drive (D:)");
        assert_eq!(
            name(DriveKind::Optical, Some("INSTALL")),
            "DVD Drive (D:) INSTALL"
        );
        let mut mapped = Drive {
            root: path(r"Z:\"),
            kind: DriveKind::Network,
            remote: Some(path(r"\\nas\projects")),
            label: None,
            connected: true,
        };
        assert_eq!(mapped.display_name(None), r"projects (\\nas) (Z:)");
        mapped.remote = Some(path(r"\\nas\c$\Teams\Sales & Co"));
        assert_eq!(
            mapped.display_name(None),
            r"Sales & Co (\\nas\c$\Teams) (Z:)"
        );
        mapped.label = Some("Sales".into());
        assert_eq!(mapped.display_name(None), "Sales (Z:)");
    }

    /// Answers when told to.
    struct Slow {
        asked: AtomicUsize,
        gate: Mutex<std::sync::mpsc::Receiver<Result<VolumeInfo>>>,
    }

    impl Places for Slow {
        fn known_folder(&self, _: KnownFolder) -> Option<LocalPath> {
            None
        }
        fn drives(&self) -> Vec<Drive> {
            Vec::new()
        }
        fn volume_info(&self, _: &LocalPath) -> Result<VolumeInfo> {
            self.asked.fetch_add(1, Relaxed);
            self.gate.lock().recv().unwrap()
        }
        fn on_drives_changed(&self, _: Changed) -> Result<Registration> {
            Err(Error::unsupported())
        }
    }

    #[test]
    fn one_question_at_a_time_per_drive() {
        let (open, gate) = channel();
        let places = Arc::new(Slow {
            asked: AtomicUsize::new(0),
            gate: Mutex::new(gate),
        });
        let probe = VolumeProbe::new(places.clone());
        let (tx, rx) = channel();
        let ask = |at: &str| {
            let tx = tx.clone();
            probe.ask(&path(at), move |result| {
                tx.send(result.map(|i| i.free)).unwrap()
            });
        };
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();

        ["Z:\\", "z:\\a", "Z:\\b"].into_iter().for_each(ask);
        open.send(Ok(VolumeInfo {
            free: 7,
            ..Default::default()
        }))
        .unwrap();
        assert_eq!([next(), next(), next()], [Ok(7), Ok(7), Ok(7)]);
        assert_eq!(places.asked.load(Relaxed), 1);

        // A quick failure is tried again, a slow one is not.
        ask("Z:\\");
        open.send(Err(Error::from_windows(21))).unwrap();
        assert!(next().is_err());
        ask("Z:\\");
        thread::sleep(SLOW + Duration::from_millis(50));
        open.send(Err(Error::from_windows(53))).unwrap();
        assert!(next().is_err());
        ask("Z:\\");
        assert_eq!(next().unwrap_err().code(), Some(53));
        assert_eq!(places.asked.load(Relaxed), 3);

        probe.try_again();
        ask("Z:\\");
        open.send(Ok(VolumeInfo::default())).unwrap();
        assert_eq!(next(), Ok(0));
    }
}
