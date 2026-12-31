//! Services for every system but Windows, from the standard library alone.

mod disk;
mod file_ops;
mod shell;

use std::{
    collections::HashMap,
    env,
    sync::{Arc, Weak},
    time::Duration,
};

use bex_core::{
    dir::Days,
    entry::{Time, civil_from_days},
    error::{Error, Result},
    path::LocalPath,
};
use parking_lot::Mutex;

pub use disk::StdDisk;
pub use file_ops::StdFileOps;
pub use shell::{GenericIcons, GenericShell, NoThumbnails};

use crate::{
    Accent, Changed, Clipboard, Drive, DriveKind, FileIntent, FilesOnClipboard, Format,
    KnownFolder, Look, Owner, Pasted, Places, Registration, Reply, Rgb, Secret, Secrets, System,
    VolumeInfo,
};

/// One drive, `/`, and the usual folders in the home folder.
pub struct StdPlaces;

impl Places for StdPlaces {
    fn known_folder(&self, which: KnownFolder) -> Option<LocalPath> {
        let home = LocalPath::from_path(&env::home_dir()?)?;
        let below = match which {
            KnownFolder::Profile => return Some(home),
            KnownFolder::Desktop => "Desktop",
            KnownFolder::Documents => "Documents",
            KnownFolder::Downloads => "Downloads",
            KnownFolder::Pictures => "Pictures",
            KnownFolder::Music => "Music",
            KnownFolder::Videos => "Movies",
            KnownFolder::RoamingAppData => {
                return home.join("Library")?.join("Application Support");
            }
            KnownFolder::LocalAppData => return home.join("Library")?.join("Caches"),
            KnownFolder::OneDrive => return None,
        };
        home.join(below)
    }

    fn drives(&self) -> Vec<Drive> {
        let root = LocalPath::parse(if cfg!(windows) { r"C:\" } else { "/" });
        root.map(|root| Drive {
            root,
            kind: DriveKind::Fixed,
            remote: None,
            label: None,
            connected: true,
        })
        .into_iter()
        .collect()
    }

    /// The standard library can't tell.
    fn volume_info(&self, _: &LocalPath) -> Result<VolumeInfo> {
        Err(Error::unsupported())
    }

    fn on_drives_changed(&self, _: Changed) -> Result<Registration> {
        Err(Error::unsupported())
    }
}

/// American English, in UTC. Sizes come out as on Windows.
pub struct GenericFormat;

fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() * 4 / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

impl Format for GenericFormat {
    fn size_in_kb(&self, bytes: u64) -> String {
        format!("{} KB", grouped(bytes.div_ceil(1024)))
    }

    fn size(&self, bytes: u64) -> String {
        if bytes < 1024 {
            return if bytes == 1 {
                "1 byte".into()
            } else {
                format!("{bytes} bytes")
            };
        }
        let mut unit = 0;
        let mut scaled = bytes as u128 * 100 / 1024; // hundredths of the unit, cut off as Windows does
        while scaled >= 100_000 {
            scaled /= 1024;
            unit += 1;
        }
        let name = ["KB", "MB", "GB", "TB", "PB", "EB"][unit];
        match scaled {
            10_000.. => format!("{} {name}", scaled / 100),
            1000.. => format!("{}.{} {name}", scaled / 100, scaled / 10 % 10),
            _ => format!("{}.{:02} {name}", scaled / 100, scaled % 100),
        }
    }

    fn number(&self, number: u64) -> String {
        grouped(number)
    }

    fn date_time(&self, time: Time) -> String {
        if time.is_known() {
            format!("{} {}", self.date(time), self.time(time))
        } else {
            String::new()
        }
    }

    fn date(&self, time: Time) -> String {
        let Some(seconds) = time.unix_seconds() else {
            return String::new();
        };
        let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
        format!("{month}/{day}/{year}")
    }

    fn time(&self, time: Time) -> String {
        let Some(seconds) = time.unix_seconds() else {
            return String::new();
        };
        let minutes = seconds.rem_euclid(86_400) / 60;
        let (hour, half) = (minutes / 60, if minutes < 720 { "AM" } else { "PM" });
        format!("{}:{:02} {half}", (hour + 11) % 12 + 1, minutes % 60)
    }

    fn days(&self) -> Days {
        Days::in_utc(Time::now())
    }
}

/// Windows 11 as it comes: light, with the blue accent.
pub struct GenericSystem;

impl System for GenericSystem {
    fn look(&self) -> Look {
        Look {
            dark: false,
            accent: Accent {
                dark3: Rgb(0, 26, 104),
                dark2: Rgb(0, 62, 146),
                dark1: Rgb(0, 95, 184),
                base: Rgb(0, 120, 212),
                light1: Rgb(0, 145, 248),
                light2: Rgb(76, 194, 255),
                light3: Rgb(153, 235, 255),
            },
            contrast: None,
            animations: true,
            transparency: true,
            no_mica: None,
            text_scale: 1.0,
            caret_blink: Some(Duration::from_millis(530)),
        }
    }

    fn no_mica(&self) -> Option<&'static str> {
        None
    }

    fn battery_saver(&self) -> bool {
        false
    }

    fn on_change(&self, _: Changed) -> Result<Registration> {
        Err(Error::unsupported())
    }
}

/// Secrets that are gone when Bex ends. For tests and for the Mac.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, Secret>>);

impl Secrets for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<Secret>> {
        Ok(self.0.lock().get(key).cloned())
    }

    fn set(&self, key: &str, secret: &Secret) -> Result<()> {
        self.0.lock().insert(key.into(), secret.clone());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().remove(key);
        Ok(())
    }

    fn list(&self) -> Result<Vec<String>> {
        let mut keys: Vec<_> = self.0.lock().keys().cloned().collect();
        keys.sort();
        Ok(keys)
    }
}

/// A clipboard that no other program sees. For tests and for the Mac. Answers on the thread that asks.
#[derive(Clone, Default)]
pub struct MemoryClipboard(Arc<Mutex<Clip>>);

#[derive(Default)]
struct Clip {
    files: Option<FilesOnClipboard>,
    content: Option<Pasted>,
    /// Who wants to know about changes, by number.
    listeners: Vec<(u64, Changed)>,
    registered: u64,
}

impl MemoryClipboard {
    /// Puts a picture there, as another program would.
    pub fn set_picture(&self, png: Vec<u8>) {
        self.put(None, Some(Pasted::Picture(png)));
    }

    fn put(&self, files: Option<FilesOnClipboard>, content: Option<Pasted>) {
        let mut clip = self.0.lock();
        (clip.files, clip.content) = (files, content);
        let listeners: Vec<_> = clip.listeners.iter().map(|(_, c)| c.clone()).collect();
        drop(clip); // a listener may ask what is there now
        listeners.iter().for_each(|changed| changed());
    }
}

impl Clipboard for MemoryClipboard {
    fn has_files(&self) -> bool {
        self.0.lock().files.is_some()
    }

    fn set_files(&self, _: Owner, files: &FilesOnClipboard) -> Result<()> {
        self.put(Some(files.clone()), None);
        Ok(())
    }

    fn files(&self, reply: Reply<Option<FilesOnClipboard>>) {
        let files = self.0.lock().files.clone();
        reply(Ok(files));
    }

    fn cut_files(&self, reply: Reply<Option<FilesOnClipboard>>) {
        let files = self.0.lock().files.clone();
        reply(Ok(files.filter(|files| files.intent == FileIntent::Cut)));
    }

    fn files_were_moved(&self, files: FilesOnClipboard, reply: Reply<()>) {
        let same = self.0.lock().files.as_ref() == Some(&files);
        if same && files.intent == FileIntent::Cut {
            self.put(None, None);
        }
        reply(Ok(()));
    }

    fn take_back(&self, _: Owner) -> Result<()> {
        self.put(None, None);
        Ok(())
    }

    fn has_picture(&self) -> bool {
        matches!(self.0.lock().content, Some(Pasted::Picture(_)))
    }

    fn content(&self, reply: Reply<Option<Pasted>>) {
        let content = self.0.lock().content.clone();
        reply(Ok(content));
    }

    fn has_text(&self) -> bool {
        matches!(self.0.lock().content, Some(Pasted::Text(_)))
    }

    fn set_text(&self, _: Owner, text: &str) -> Result<()> {
        self.put(None, Some(Pasted::Text(text.into())));
        Ok(())
    }

    fn text(&self, reply: Reply<Option<String>>) {
        let content = self.0.lock().content.clone();
        reply(Ok(match content {
            Some(Pasted::Text(text)) => Some(text),
            _ => None,
        }));
    }

    fn on_change(&self, changed: Changed) -> Result<Registration> {
        let mut clip = self.0.lock();
        clip.registered += 1;
        let number = clip.registered;
        clip.listeners.push((number, changed));
        let clip: Weak<_> = Arc::downgrade(&self.0);
        Ok(Registration::new(move || {
            if let Some(clip) = clip.upgrade() {
                clip.lock().listeners.retain(|(n, _)| *n != number);
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[test]
    fn sizes() {
        let kb = |n| GenericFormat.size_in_kb(n);
        assert_eq!(
            [kb(0), kb(1), kb(1024), kb(1025), kb(1_234_567_890)],
            ["0 KB", "1 KB", "1 KB", "2 KB", "1,205,633 KB"]
        );
        let size = |n| GenericFormat.size(n);
        assert_eq!(
            [size(0), size(1), size(1023)],
            ["0 bytes", "1 byte", "1023 bytes"]
        );
        assert_eq!(
            [size(1024), size(1536), size(12_345), size(123_456)],
            ["1.00 KB", "1.50 KB", "12.0 KB", "120 KB"]
        );
        assert_eq!([size(1_234_567), size(u64::MAX)], ["1.17 MB", "15.9 EB"]);
        assert_eq!(
            [GenericFormat.number(7), GenericFormat.number(100_000)],
            ["7", "100,000"]
        );
    }

    #[test]
    fn dates() {
        let at = |seconds| Time::from_unix(seconds, 0);
        assert_eq!(
            GenericFormat.date_time(at(1_790_867_045)),
            "10/1/2026 3:04 PM"
        );
        assert_eq!(GenericFormat.date_time(at(0)), "1/1/1970 12:00 AM");
        assert_eq!(GenericFormat.date_time(at(-1)), "12/31/1969 11:59 PM");
        assert_eq!(GenericFormat.date_time(Time::UNKNOWN), "");
    }

    #[test]
    fn places() {
        let profile = StdPlaces.known_folder(KnownFolder::Profile).unwrap();
        assert_eq!(
            StdPlaces
                .known_folder(KnownFolder::Downloads)
                .unwrap()
                .parent(),
            Some(profile)
        );
        assert_eq!(StdPlaces.known_folder(KnownFolder::OneDrive), None);
        assert_eq!(StdPlaces.drives().len(), 1);
    }

    #[test]
    fn secrets_in_memory() {
        let secrets = MemorySecrets::default();
        assert_eq!(secrets.get("a").unwrap(), None);
        secrets.set("a", &Secret::new("x")).unwrap();
        assert_eq!(secrets.get("a").unwrap().unwrap().reveal(), "x");
        secrets.set("B", &Secret::new("y")).unwrap();
        assert_eq!(secrets.list().unwrap(), ["B", "a"]);
        secrets.delete("a").unwrap();
        secrets.delete("a").unwrap();
        assert_eq!(secrets.get("a").unwrap(), None);
    }

    #[test]
    fn clipboard_in_memory() {
        let clipboard = MemoryClipboard::default();
        let changes = Arc::new(AtomicUsize::new(0));
        let counted = changes.clone();
        let registration = clipboard
            .on_change(Arc::new(move || _ = counted.fetch_add(1, Relaxed)))
            .unwrap();
        let files = || {
            let (tx, rx) = std::sync::mpsc::channel();
            clipboard.files(Box::new(move |files| tx.send(files.unwrap()).unwrap()));
            rx.recv().unwrap()
        };
        let cut = FilesOnClipboard {
            paths: vec![LocalPath::parse(r"C:\a").unwrap()],
            intent: FileIntent::Cut,
        };
        clipboard.set_files(Owner::NONE, &cut).unwrap();
        assert!(clipboard.has_files() && !clipboard.has_text());
        assert_eq!(files(), Some(cut.clone()));

        // Something else was copied while the files were being moved: it stays.
        clipboard.set_text(Owner::NONE, "text").unwrap();
        clipboard.files_were_moved(cut.clone(), Box::new(|r| r.unwrap()));
        assert!(clipboard.has_text());

        clipboard.set_files(Owner::NONE, &cut).unwrap();
        clipboard.files_were_moved(cut.clone(), Box::new(|r| r.unwrap()));
        assert_eq!(files(), None);
        assert_eq!(changes.load(Relaxed), 4);
        drop(registration);
        clipboard.set_files(Owner::NONE, &cut).unwrap();
        clipboard.take_back(Owner::NONE).unwrap();
        assert_eq!((files(), changes.load(Relaxed)), (None, 4));
    }
}
