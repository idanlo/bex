//! The data folder, and files in it that are kept in memory and written behind the scenes.

use std::{
    cell::Cell,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process,
    sync::Arc,
    time::{Duration, SystemTime},
};

use bex_core::worker::Worker;
use parking_lot::Mutex;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;

/// Changes are written this long after the first one that isn't on disk yet, all in one go.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// When writing failed, for example because a virus scanner had the file open, it is tried again after this, so often.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(2);
const TRIES: u32 = 5;

/// The folder Bex keeps its files in.
#[derive(Clone)]
pub struct DataFolder {
    path: PathBuf,
    writer: Worker,
}

impl DataFolder {
    /// `BEX_DATA_DIR` if it is set, or `%LOCALAPPDATA%\Bex`. Touches no disk: the folder is made on the first write.
    pub fn open() -> Self {
        let own = env::var_os("BEX_DATA_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        let local = || {
            env::var_os("LOCALAPPDATA")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        };
        let mac = || env::home_dir().map(|home| home.join("Library").join("Application Support"));
        let path = own.or_else(|| local().or_else(mac).map(|dir| dir.join("Bex")));
        Self::at(path.unwrap_or_else(|| env::temp_dir().join("Bex")))
    }

    /// A certain folder, for tests.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            writer: Worker::new("bex-settings"),
        }
    }

    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `logs/`.
    pub fn logs(&self) -> PathBuf {
        self.path.join("logs")
    }

    /// `journal/`, for undoing file operations.
    pub fn journal(&self) -> PathBuf {
        self.path.join("journal")
    }

    /// `cache/`, for things that can be worked out again.
    pub fn cache(&self) -> PathBuf {
        self.path.join("cache")
    }

    /// Reads a file and keeps it. Blocks for the time of reading one small file; the only thing of this crate that does,
    /// apart from [`Store::flush`]. Make one store per file and pass clones around.
    pub fn store<T: Document>(&self) -> Store<T> {
        let path = self.path.join(T::FILE);
        let stamp = stamp(&path); // before reading: if it changes in between, it is read again
        let (value, unread) = load::<T>(&path);
        let value = Arc::new(value);
        let state = Mutex::new(Saved {
            value: value.clone(),
            unsaved: false,
            planned: false,
        });
        Store(Arc::new(Shared {
            path,
            // It is still there, and may be fine. Better to lose the changes of this run than what is in it.
            writable: !matches!(unread, Some(Unread::StillAt(_))),
            unread,
            state,
            on_disk: Mutex::new(OnDisk { stamp, value }),
            writer: self.writer.clone(),
        }))
    }
}

/// What is in one of the files.
pub trait Document:
    Serialize + DeserializeOwned + Default + Clone + PartialEq + Send + Sync + 'static
{
    /// The file's name.
    const FILE: &'static str;

    /// Whether people may want to read the file.
    const READABLE: bool = true;

    /// `theirs`, which another process wrote, with everything that differs between `base` and `ours`. `None`: by the top
    /// level of the file.
    fn merge(_base: &Self, _ours: &Self, _theirs: &Self) -> Option<Self> {
        None
    }
}

/// A file of the data folder, in memory. Clones are the same file.
///
/// Reading and changing it never waits for the disk. If it can't be written, because the disk is full or the folder
/// read-only, everything works until Bex ends, and the log says why.
///
/// Normally one Bex runs at a time, but a second one can, as administrator for example. When the other one has written
/// the file, this one takes over what it changed the next time it saves, and keeps its own changes. That goes by the
/// top level of the file: of a list that both changed, such as the folders in [`FolderViews`](crate::FolderViews), the
/// one saved last stays. [`Connections`](crate::Connections) go by the location, and by each of its certificates.
pub struct Store<T>(Arc<Shared<T>>);

impl<T> Clone for Store<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// What became of a file that is there, and of which nothing could be read. See [`Store::unread`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// It is damaged, and was moved here. What is changed from now on goes into a new one.
    MovedTo(PathBuf),
    /// It is where it was. Nothing is written over it, so changes are gone when Bex ends.
    StillAt(PathBuf),
}

struct Shared<T> {
    path: PathBuf,
    writable: bool,
    unread: Option<Unread>,
    state: Mutex<Saved<T>>,
    /// Locked while writing, so that `flush` and the writer thread don't meet. Before `state`, if both are needed.
    on_disk: Mutex<OnDisk<T>>,
    writer: Worker,
}

/// The file when we read or wrote it last.
struct OnDisk<T> {
    stamp: Option<Stamp>,
    value: Arc<T>,
}

/// Tells whether somebody else wrote the file.
type Stamp = (SystemTime, u64);

struct Saved<T> {
    value: Arc<T>,
    unsaved: bool,
    planned: bool,
}

impl<T: Document> Store<T> {
    /// Values that are kept only while Bex runs. For tests, and until the data folder has been read.
    pub fn in_memory(value: T) -> Self {
        let value = Arc::new(value);
        Self(Arc::new(Shared {
            path: PathBuf::new(),
            writable: false,
            unread: None,
            state: Mutex::new(Saved {
                value: value.clone(),
                unsaved: false,
                planned: false,
            }),
            on_disk: Mutex::new(OnDisk { stamp: None, value }),
            writer: Worker::new("bex-settings"),
        }))
    }

    /// Why this began with defaults although there is a file: nothing in it could be read. `None` also for one of which
    /// only some values made no sense.
    pub fn unread(&self) -> Option<&Unread> {
        self.0.unread.as_ref()
    }

    /// The values now. Cheap.
    pub fn get(&self) -> Arc<T> {
        self.0.state.lock().value.clone()
    }

    /// Changes values. They are written half a second later, on a thread of their own. Returns whether anything is
    /// different now.
    pub fn update(&self, change: impl FnOnce(&mut T)) -> bool {
        let mut state = self.0.state.lock();
        let mut value = (*state.value).clone();
        change(&mut value);
        if value == *state.value {
            return false;
        }
        state.value = Arc::new(value);
        state.unsaved = true;
        if self.0.writable && !std::mem::replace(&mut state.planned, true) {
            self.0.clone().plan(SAVE_AFTER, TRIES);
        }
        true
    }

    /// Takes over what another process has written since, before something is decided by it. Blocks like reading one small
    /// file, and hardly at all if there is nothing new.
    pub fn read_again(&self) {
        if self.0.writable {
            self.0.read_again();
        }
    }

    /// Writes what isn't on disk yet, and waits for it. Call it when Bex ends.
    pub fn flush(&self) {
        if self.0.writable
            && let Err(e) = self.0.save()
        {
            log::error!("can't save {}: {e}", self.0.path.display());
        }
    }
}

impl<T: Document> Shared<T> {
    fn plan(self: Arc<Self>, delay: Duration, tries: u32) {
        let writer = self.writer.clone();
        writer.post_after(delay, move || {
            self.state.lock().planned = false;
            let Err(e) = self.save() else { return };
            log::warn!("can't save {}: {e}", self.path.display());
            let mut state = self.state.lock();
            if tries > 1 && !std::mem::replace(&mut state.planned, true) {
                drop(state);
                self.plan(TRY_AGAIN_AFTER, tries - 1);
            }
        });
    }

    fn read_again(&self) {
        let mut on_disk = self.on_disk.lock();
        let stamp = stamp(&self.path); // before reading, as in `store`
        if stamp == on_disk.stamp {
            return;
        }
        let Some(theirs) = read_again::<T>(&self.path) else {
            return;
        };
        let mut state = self.state.lock();
        state.value = Arc::new(merge(&on_disk.value, &state.value, &theirs));
        drop(state);
        *on_disk = OnDisk {
            stamp,
            value: Arc::new(theirs),
        };
    }

    fn save(&self) -> io::Result<()> {
        let mut on_disk = self.on_disk.lock();
        let ours = {
            let mut state = self.state.lock();
            if !std::mem::take(&mut state.unsaved) {
                return Ok(());
            }
            state.value.clone()
        };
        let mut value = ours.clone();
        if stamp(&self.path) != on_disk.stamp
            && let Some(theirs) = read_again(&self.path)
        {
            log::info!("{} was changed by another process", self.path.display());
            value = Arc::new(merge(&on_disk.value, &ours, &theirs));
        }
        let result = to_bytes(&*value).and_then(|bytes| replace(&self.path, &bytes));
        let mut state = self.state.lock();
        if result.is_err() {
            state.unsaved = true;
            return result;
        }
        if !Arc::ptr_eq(&value, &ours) {
            state.value = Arc::new(merge(&ours, &state.value, &value)); // it may have changed since
        }
        drop(state);
        *on_disk = OnDisk {
            stamp: stamp(&self.path),
            value,
        };
        Ok(())
    }
}

fn stamp(path: &Path) -> Option<Stamp> {
    let about = fs::metadata(path).ok()?;
    Some((about.modified().ok()?, about.len()))
}

/// What another process wrote. `None` if it is gone or makes no sense: then ours is the better one.
fn read_again<T: Document>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// `theirs`, with everything that differs between `base` and `ours`.
fn merge<T: Document>(base: &T, ours: &T, theirs: &T) -> T {
    let merged = || {
        let object = |value: &T| match serde_json::to_value(value) {
            Ok(Value::Object(object)) => Some(object),
            _ => None,
        };
        let (base, mut theirs) = (object(base)?, object(theirs)?);
        let changed = object(ours)?.into_iter();
        theirs.extend(changed.filter(|(name, value)| base.get(name) != Some(value)));
        serde_json::from_value(Value::Object(theirs)).ok()
    };
    T::merge(base, ours, theirs)
        .or_else(merged)
        .unwrap_or_else(|| ours.clone())
}

fn to_bytes<T: Document>(value: &T) -> io::Result<Vec<u8>> {
    let mut bytes = if T::READABLE {
        serde_json::to_vec_pretty(value)
    } else {
        serde_json::to_vec(value)
    }?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Puts a file in place in one step: whoever reads it, and whenever the power fails, it is the old one or the new one.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = path.with_extension(format!("{}.tmp", process::id())); // two processes must not write into one
    let write = || {
        let mut file = fs::File::create(&new)?;
        file.write_all(bytes)?;
        file.sync_all()?; // or the name could reach the disk before the content
        drop(file);
        fs::rename(&new, path)
    };
    write().inspect_err(|_| _ = fs::remove_file(&new))
}

thread_local! {
    /// Set when [`skip_bad`] left something out.
    static SKIPPED: Cell<bool> = const { Cell::new(false) };
}

/// Reads a list and leaves out the items that make no sense, so that one of them doesn't cost the others.
pub(crate) fn skip_bad<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    from: D,
) -> Result<Vec<T>, D::Error> {
    Ok(mark_bad(from)?.into_iter().flatten().collect())
}

/// Like [`skip_bad`], with a `None` in the place of an item that makes no sense, for lists whose items are counted.
pub(crate) fn mark_bad<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    from: D,
) -> Result<Vec<Option<T>>, D::Error> {
    let items = Vec::<Value>::deserialize(from)?;
    Ok(items.into_iter().map(good).collect())
}

/// Reads one item, or leaves it out.
pub(crate) fn good<T: DeserializeOwned>(item: Value) -> Option<T> {
    let read = serde_json::from_value(item).inspect_err(|e| {
        log::warn!("left out an item: {e}");
        SKIPPED.set(true);
    });
    read.ok()
}

/// The content of a file, or defaults and what became of it.
fn load<T: Document>(path: &Path) -> (T, Option<Unread>) {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (T::default(), None),
        Err(e) => {
            log::error!(
                "can't read {}, so changes won't be saved: {e}",
                path.display()
            );
            return (T::default(), Some(Unread::StillAt(path.into())));
        }
    };
    let aside = path.with_extension("corrupt.json");
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes); // Notepad used to add that
    SKIPPED.set(false);
    // serde would also take a list, and give its items to the fields in order.
    let is_object = bytes.trim_ascii_start().first() == Some(&b'{');
    if is_object && let Ok(value) = serde_json::from_slice::<T>(bytes) {
        if SKIPPED.get() {
            keep_copy(path, &aside);
        }
        return (value, None);
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(values)) => {
            let (value, bad) = salvage(values);
            log::warn!(
                "{} has values that make no sense, replaced by defaults: {}",
                path.display(),
                bad.join(", ")
            );
            keep_copy(path, &aside);
            (value, None)
        }
        result => {
            let why = result
                .err()
                .map_or_else(|| "not an object".into(), |e| e.to_string());
            log::error!(
                "{} is damaged, starting with defaults: {why}",
                path.display()
            );
            if let Err(e) = fs::rename(path, &aside) {
                log::error!("can't move it aside either, so changes won't be saved: {e}");
                return (T::default(), Some(Unread::StillAt(path.into())));
            }
            (T::default(), Some(Unread::MovedTo(aside)))
        }
    }
}

fn keep_copy(path: &Path, aside: &Path) {
    if let Err(e) = fs::copy(path, aside) {
        log::error!("can't keep a copy of {}: {e}", path.display());
    }
}

/// Takes over every value that fits its place. Returns the names of the others.
fn salvage<T: Document>(values: serde_json::Map<String, Value>) -> (T, Vec<String>) {
    let mut bad = Vec::new();
    // What is missing means the same as in a file without damage, which is not always the default.
    let nothing = Value::Object(serde_json::Map::new());
    let empty = serde_json::from_value::<T>(nothing).unwrap_or_default();
    let Ok(mut all) = serde_json::to_value(empty) else {
        return (T::default(), bad);
    };
    let fits = |all: &Value| T::deserialize(all).is_ok();
    for (name, value) in values {
        let Some(old) = all.get(&name).cloned() else {
            continue;
        }; // from a newer Bex
        all[&name] = value.clone();
        if fits(&all) {
            continue;
        }
        all[&name] = old;
        let (Value::Object(parts), Some(true)) = (value, all.get(&name).map(Value::is_object))
        else {
            bad.push(name);
            continue;
        };
        for (part, value) in parts {
            let old = all[&name].get(&part).cloned();
            all[&name][&part] = value;
            if fits(&all) {
                continue;
            }
            bad.push(format!("{name}.{part}"));
            match (old, all[&name].as_object_mut()) {
                (Some(old), Some(group)) => _ = group.insert(part, old),
                (None, Some(group)) => _ = group.remove(&part),
                _ => {}
            }
        }
    }
    (serde_json::from_value(all).unwrap_or_default(), bad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{thread::sleep, time::Instant};

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Test {
        number: u32,
        on: bool,
        #[serde(deserialize_with = "skip_bad")]
        list: Vec<u8>,
        group: Group,
    }

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Group {
        a: Option<u8>,
        b: String,
    }

    impl Default for Test {
        fn default() -> Self {
            Self {
                number: 7,
                on: true,
                list: Vec::new(),
                group: Group {
                    a: None,
                    b: "b".into(),
                },
            }
        }
    }

    impl Document for Test {
        const FILE: &'static str = "test.json";
    }

    struct Folder(tempfile::TempDir);

    impl Folder {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }
        fn data(&self) -> DataFolder {
            DataFolder::at(self.0.path().join("Bex"))
        }
        fn write(&self, text: &str) {
            fs::create_dir_all(self.data().path()).unwrap();
            fs::write(self.data().path().join("test.json"), text).unwrap();
        }
        fn files(&self) -> Vec<String> {
            let files = fs::read_dir(self.data().path()).unwrap();
            files
                .map(|f| f.unwrap().file_name().into_string().unwrap())
                .collect()
        }
        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.data().path().join(name)).ok()
        }
    }

    #[test]
    fn saves_once_half_a_second_after_the_first_change() {
        let folder = Folder::new();
        let store = folder.data().store::<Test>();
        assert_eq!(*store.get(), Test::default());
        assert!(!store.update(|t| t.number = 7), "nothing changed");
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(350) {
            store.update(|t| t.number += 1);
            assert_eq!(folder.read("test.json"), None);
            sleep(Duration::from_millis(10));
        }
        // Later changes don't push the date back.
        while folder.read("test.json").is_none() {
            assert!(start.elapsed() < Duration::from_secs(3));
            sleep(Duration::from_millis(10));
        }
        assert!(
            start.elapsed() < Duration::from_millis(900),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(*folder.data().store::<Test>().get(), *store.get());
        assert_eq!(folder.files(), ["test.json"], "nothing is left over");
    }

    #[test]
    fn flush_writes_at_once() {
        let folder = Folder::new();
        let store = folder.data().store::<Test>();
        store.flush();
        assert_eq!(folder.read("test.json"), None, "nothing to say");
        store.clone().update(|t| t.on = false);
        store.flush();
        assert!(folder.read("test.json").unwrap().contains("\"on\": false"));
    }

    #[test]
    fn two_processes_keep_each_others_changes() {
        let folder = Folder::new();
        folder.write("{}");
        let stores = [(); 2].map(|()| folder.data().store::<Test>());
        let [ours, theirs] = &stores;
        theirs.update(|t| t.number = 1);
        theirs.update(|t| t.list = vec![1]);
        theirs.flush();
        ours.update(|t| t.on = false);
        ours.update(|t| t.list = vec![2, 3]);
        ours.flush();
        let both = Test {
            number: 1,
            on: false,
            list: vec![2, 3],
            ..Default::default()
        };
        assert_eq!(*folder.data().store::<Test>().get(), both);
        assert_eq!(*ours.get(), both, "and it knows what the other one did");
        // Back and forth. One that has nothing to save leaves the file alone.
        theirs.flush();
        assert_eq!(*folder.data().store::<Test>().get(), both);
        theirs.update(|t| t.group.b = "x".into());
        theirs.flush();
        assert_eq!((theirs.get().on, theirs.get().list.len()), (false, 2));
        // A file that somebody broke, or deleted, is written anew.
        folder.write("{ \"number\": ");
        ours.update(|t| t.number = 5);
        ours.flush();
        assert_eq!(folder.data().store::<Test>().get().number, 5);
        fs::remove_file(folder.data().path().join("test.json")).unwrap();
        ours.update(|t| t.number = 6);
        ours.flush();
        assert_eq!(*folder.data().store::<Test>().get(), *ours.get());
        assert_eq!(folder.files(), ["test.json"]);
    }

    #[test]
    fn a_damaged_file_is_moved_aside() {
        for text in ["{ \"number\": 9, ", "", "[1]", "\0\0\0\0"] {
            let folder = Folder::new();
            folder.write(text);
            let store = folder.data().store::<Test>();
            assert_eq!(*store.get(), Test::default());
            assert_eq!(folder.read("test.corrupt.json").as_deref(), Some(text));
            assert_eq!(folder.read("test.json"), None);
            let aside = folder.data().path().join("test.corrupt.json");
            assert_eq!(store.unread(), Some(&Unread::MovedTo(aside)));
            store.update(|t| t.number = 1);
            store.flush();
            assert!(folder.read("test.json").is_some());
            // Said once: the next start finds a good file.
            assert_eq!(folder.data().store::<Test>().unread(), None);
        }
    }

    #[test]
    fn a_damaged_file_that_cannot_be_moved_is_not_written_over() {
        let folder = Folder::new();
        folder.write("{ \"number\": 9, ");
        // Something is in the way.
        fs::create_dir_all(folder.data().path().join("test.corrupt.json/x")).unwrap();
        let store = folder.data().store::<Test>();
        let path = folder.data().path().join("test.json");
        assert_eq!(store.unread(), Some(&Unread::StillAt(path)));
        store.update(|t| t.number = 1);
        store.flush();
        assert_eq!(store.get().number, 1);
        assert_eq!(
            folder.read("test.json").as_deref(),
            Some("{ \"number\": 9, ")
        );
    }

    #[test]
    fn a_bad_value_costs_only_itself() {
        let folder = Folder::new();
        let text = r#"{"number": "nine", "on": false, "new": 1, "list": [1, "x", 3], "group": {"a": "?", "b": "kept"}}"#;
        folder.write(text);
        let got = folder.data().store::<Test>().get();
        let want = Test {
            number: 7,
            on: false,
            list: vec![1, 3],
            group: Group {
                a: None,
                b: "kept".into(),
            },
        };
        assert_eq!(*got, want);
        assert_eq!(folder.data().store::<Test>().unread(), None);
        assert_eq!(folder.read("test.corrupt.json").as_deref(), Some(text));

        // Also when that was the only problem.
        let folder = Folder::new();
        folder.write("\u{FEFF}{\"list\": [1, 300]}");
        assert_eq!(folder.data().store::<Test>().get().list, [1]);
        assert!(folder.read("test.corrupt.json").is_some());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_left_alone() {
        let folder = Folder::new();
        fs::create_dir_all(folder.data().path().join("test.json")).unwrap(); // reading a folder fails
        let store = folder.data().store::<Test>();
        assert!(matches!(store.unread(), Some(Unread::StillAt(_))));
        store.update(|t| t.number = 1);
        store.flush();
        assert_eq!(store.get().number, 1);
        assert!(folder.data().path().join("test.json").is_dir());
    }

    #[test]
    fn keeps_working_when_it_cannot_save() {
        let folder = Folder::new();
        let store = folder.data().store::<Test>();
        fs::write(folder.data().path(), "a file where the folder should be").unwrap();
        store.update(|t| t.number = 1);
        store.flush();
        assert_eq!(store.get().number, 1);
        // Once the reason is gone, the change is still there to be saved.
        fs::remove_file(folder.data().path()).unwrap();
        store.flush();
        assert!(folder.read("test.json").unwrap().contains("\"number\": 1"));
    }
}
