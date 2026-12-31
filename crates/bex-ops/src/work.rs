//! What is done to one item, step by step.

use std::{
    collections::{HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    ops::ControlFlow,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, Caps, Meta},
    entry::{Attrs, Entry, Kind},
    error::{Error, ErrorKind, Reason},
    location::{Location, Scheme},
    name::Name,
};
use bex_platform::{AdminTask, FastOps, Program, Recycled, ZoneMark, partial_name};
use parking_lot::Mutex;

use crate::{
    job::Inner,
    journal::{self, Content, Facts, Key, Step},
    names,
    pool::{LARGE, Work},
    request::{
        Ask, Conflict, OnConflict, OnError, Problem, ProblemKind, is_whole_drive, same_date,
    },
    transfer,
    turns::FolderId,
};

/// What the person wants for an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Goal {
    Copy,
    Move,
    Rename,
    Delete,
    NewFolder,
    NewFile,
}

/// How that is done. Items in a folder take it from the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    Copy,
    /// To another volume: each source goes once its copy is complete.
    MoveByCopy,
    /// Within a volume, in one step.
    Rename,
    Delete,
}

/// What comes next for an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    /// Look at the item and decide how.
    Start,
    /// Make the folder and look through it.
    Walk,
    /// Copy a file or a link.
    Copy,
    Rename,
    /// Delete a file or a link.
    Remove,
    /// Let the backend delete an item with everything in it.
    RemoveTree,
    New,
    Recycle,
    /// Take it out of the Recycle Bin. `from` is where it is in there.
    Restore,
    /// Undo: make a folder that a move had emptied and removed.
    MakeFolder,
    /// Undo: remove a folder if nothing is in it.
    DropFolder,
    /// Undo: give a folder its date back.
    DateFolder,
}

/// Which name an item gets where it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Naming {
    AsIs,
    /// `report - Copy.pdf`
    Copy(u32),
    /// `report (2).pdf`
    Number(u32),
}

/// The two places an item is between.
pub(crate) struct Sides {
    pub from: Arc<dyn Backend>,
    pub to: Option<Arc<dyn Backend>>,
    pub from_caps: Caps,
    pub to_caps: Caps,
    /// Both are paths Windows knows, so it can do the work.
    pub real: bool,
    /// Folders exist by having something in them. S3 only.
    pub implied_folders: bool,
    /// What Windows should know about where new files came from.
    pub mark: Option<ZoneMark>,
    /// Whether files can have more than one stream of data at the target. Asked when the first one is moved there.
    pub keeps_streams: OnceLock<bool>,
}

pub(crate) struct Item {
    /// The folder of the same job it is in.
    pub folder: Option<Arc<Folder>>,
    /// Its number among the chosen items.
    pub root: Option<usize>,
    pub sides: Option<Arc<Sides>>,
    pub goal: Goal,
    pub how: How,
    pub act: Act,
    pub from: Location,
    pub into: Option<Location>,
    pub wanted: Name,
    /// `None` if the name can't exist there.
    pub to: Option<Location>,
    pub entry: Entry,
    /// The entry is from a listing or from the caller.
    pub known: bool,
    pub naming: Naming,
    /// What is at the target may go. The rule of the job or the person has said so, about the one in `old`.
    pub replace: bool,
    pub old: Option<Entry>,
    /// The person was shown `old`, so a rule for all conflicts is about that file, and about no other one.
    shown: bool,
    /// They are asked once more, because it is another file now.
    pub again: bool,
    /// Nothing has happened since `old` was looked at.
    fresh: bool,
    /// An attempt broke off after something was written. It can have been complete, and only the answer was lost.
    begun: bool,
    /// The connection broke during an attempt. Before anything was written there can be an empty file, which nobody has
    /// told us about.
    broke_off: bool,
    /// What is at the target is of such an attempt.
    leftover: bool,
    /// It has its name in [`Placed`].
    claimed: bool,
    /// What has the name is from the same job. For a folder: it goes into one that this job has made.
    pub twin: bool,
    /// Change read-only files.
    pub force: bool,
    /// Move it although the target can't hold all of its data.
    pub loses_data: bool,
    /// The folder exists already: put things into it.
    pub merge: bool,
    /// A copy of it is at the target. What remains of a move is to delete the original.
    pub copied: bool,
    /// How often the original changed while it was copied.
    pub changes: u8,
    /// It was looked for in what is known of the folder it goes into, see [`there`](crate::there).
    pub looked: bool,
    pub tries: u8,
    /// See [`Problem::goes_later`]. As the last attempt has found it.
    pub goes_later: bool,
}

impl Item {
    pub fn new(goal: Goal, act: Act, from: Location, into: Option<Location>, wanted: Name) -> Self {
        Self {
            folder: None,
            root: None,
            sides: None,
            goal,
            how: How::Copy,
            act,
            from,
            into,
            wanted,
            to: None,
            entry: Entry::default(),
            known: false,
            naming: Naming::AsIs,
            replace: false,
            old: None,
            shown: false,
            again: false,
            fresh: false,
            begun: false,
            broke_off: false,
            leftover: false,
            claimed: false,
            twin: false,
            force: false,
            loses_data: false,
            merge: false,
            copied: false,
            changes: 0,
            looked: false,
            tries: 0,
            goes_later: false,
        }
    }

    /// Whether what is at the target may go: the person said so, or it is our own.
    pub fn may_replace(&self) -> bool {
        self.replace || self.copied || self.leftover
    }

    pub fn finds(&self) -> bool {
        matches!(self.act, Act::Start | Act::Walk)
    }

    pub fn is_large_copy(&self) -> bool {
        self.act == Act::Copy && self.entry.size >= LARGE
    }

    pub fn is_rename(&self) -> bool {
        self.act == Act::Rename
    }

    /// Whether this would delete, move or rename a whole drive or share.
    fn takes_whole_drive(&self) -> bool {
        !matches!(self.goal, Goal::Copy | Goal::NewFolder | Goal::NewFile)
            && is_whole_drive(&self.from)
    }

    fn is_folder(&self) -> bool {
        self.entry.kind.is_container() && !self.entry.attrs.is_link()
    }

    fn is_link(&self) -> bool {
        self.entry.attrs.is_link()
    }

    /// Works out the target after the name or the number has changed.
    pub fn rename_target(&mut self) {
        // What was known is about another name.
        (self.replace, self.old, self.twin) = (false, None, false);
        (self.shown, self.again) = (false, false);
        (self.begun, self.broke_off, self.leftover) = (false, false, false);
        let is_folder = self.is_folder();
        let name = match self.naming {
            Naming::AsIs => self.wanted.clone(),
            Naming::Copy(attempt) => names::copy_of(&self.wanted, is_folder, attempt),
            Naming::Number(attempt) => names::numbered(&self.wanted, is_folder, attempt),
        };
        let kind = match self.goal {
            Goal::NewFolder => Kind::Folder,
            Goal::NewFile => Kind::File,
            _ => self.entry.kind,
        };
        let into = self.into.as_ref();
        self.to = into.and_then(|folder| folder.child(&name, kind));
        if into.is_some_and(|folder| folder.local().is_some()) {
            // A file on a disk may have an odd name and keeps it. Names from S3, from archives and from people are
            // checked.
            let path = self.from.local();
            let keeps = path.is_some_and(|path| path.file_name() == Some(name.as_ref()));
            if !keeps && name.as_ref().problem().is_some() {
                self.to = None;
            }
        } else if name.as_bytes().contains(&b'/') {
            self.to = None;
        }
    }

    fn target(&self) -> Result<&Location, Fault> {
        self.to.as_ref().ok_or_else(|| Fault {
            to: self.into.clone(),
            ..Fault::of(ProblemKind::BadName, Error::from_windows(123)) // ERROR_INVALID_NAME
        })
    }

    fn sides(&self) -> Result<&Arc<Sides>, Fault> {
        self.sides
            .as_ref()
            .ok_or_else(|| Error::unsupported().into())
    }

    /// Whether the job has put something at the target.
    fn arrived(&self, end: End) -> bool {
        match self.how {
            How::Copy | How::Rename => end == End::Done,
            How::MoveByCopy => end == End::Done || self.copied,
            How::Delete => false,
        }
    }
}

/// The names that a job has taken in folders which were there before, as hashes of their keys.
///
/// Two of its items can want the same name: they were chosen in different folders, or come from S3, where `A` and `a` are
/// two names. "Replace all" is not about those. The first one would be lost, and in a move its original is gone.
#[derive(Default)]
pub(crate) struct Placed {
    /// Somebody works on it.
    busy: HashSet<u64>,
    there: HashSet<u64>,
}

/// Whether a file is still the one that `known` is about.
fn is_as(known: &Entry, now: &Entry) -> bool {
    let facts = |e: &Entry| (e.size, e.modified, e.kind);
    facts(known) == facts(now)
}

fn hash_of(what: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    hasher.finish()
}

/// A folder that is being worked on. Lives as long as something in it does.
pub(crate) struct Folder {
    pub item: Item,
    /// Where its files arrive, or are deleted. Two chosen folders of the same name go into one.
    pub place: FolderId,
    pub state: Mutex<FolderState>,
}

#[derive(Default)]
pub(crate) struct FolderState {
    /// Things in it that are not finished, and one for the listing itself.
    left: usize,
    /// Something stays in the source, so that folder stays too.
    kept: bool,
    /// The target wasn't there before.
    created: bool,
    /// The source folder is gone.
    removed: bool,
    has: Content,
    has_any: bool,
    /// Hashes of what the listing has given so far. Gone when the listing is complete.
    seen: Vec<u64>,
    pub tries: u8,
    /// See [`Problem::goes_later`]. As the last attempt has found it.
    pub goes_later: bool,
}

impl Drop for Folder {
    /// A chain of ten thousand folders would overflow the stack if each dropped the one above it.
    fn drop(&mut self) {
        let mut above = self.item.folder.take();
        while let Some(folder) = above {
            above = Arc::into_inner(folder).and_then(|mut folder| folder.item.folder.take());
        }
    }
}

/// Why a step didn't work.
#[derive(Debug)]
pub(crate) struct Fault {
    kind: Option<ProblemKind>,
    error: Error,
    to: Option<Location>,
}

impl Fault {
    fn of(kind: ProblemKind, error: Error) -> Self {
        Self {
            kind: Some(kind),
            error,
            to: None,
        }
    }
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Self {
            kind: None,
            error,
            to: None,
        }
    }
}

enum Next {
    /// Do what [`Item::act`] says now.
    Again,
    /// It is a folder, and its target is ready.
    Enter,
    Done,
    Skip,
    Ask(Box<Conflict>),
    /// Another item of this job has the name and isn't finished.
    Wait,
}

/// How it ended for an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    /// The Recycle Bin has counted it already.
    Counted,
    Skipped,
    /// It is deleted, and goes when the last who has it open closes it.
    Going,
    /// The job was cancelled before.
    Dropped,
}

type Stepped = Result<Next, Fault>;

/// Whether this is what the bin says of an item that it can't take.
fn no_bin_for(error: &Error) -> bool {
    error.kind() == ErrorKind::Unsupported || error.reason() == Some(Reason::TooLarge)
}

/// The mark for files that are made of something from elsewhere. What is copied by Windows keeps its own.
fn mark_of(from: &Location) -> Option<ZoneMark> {
    match from {
        Location::S3 { .. } => Some(ZoneMark::internet()),
        Location::Archive { file, .. } => match &**file {
            Location::Local(path) => ZoneMark::read(path).unwrap_or_else(|e| {
                log::debug!("can't tell where an archive is from: {e}");
                None
            }),
            file => mark_of(file),
        },
        _ => None,
    }
}

/// Which of the two places of an item can't be reached. Windows says nothing about that, but a drive in this PC isn't it.
fn failed_side<'a>(item: &'a Item, error: &'a Error) -> &'a Location {
    let to = item.to.as_ref().or(item.into.as_ref());
    let sides = item.sides.as_ref();
    let is_remote = |at: &Location, caps: Option<Caps>| {
        let is_share = at.local().is_some_and(|path| path.is_unc());
        at.scheme() == Scheme::S3 || is_share || caps.is_some_and(|caps| caps.remote)
    };
    let from_is = is_remote(&item.from, sides.map(|sides| sides.from_caps));
    let to = to.map(|to| (to, is_remote(to, sides.map(|sides| sides.to_caps))));
    match (from_is, to) {
        (true, None | Some((_, false))) => &item.from,
        (false, Some((to, true))) => to,
        // Both or none.
        (_, to) => {
            let known = error.location();
            known.unwrap_or_else(|| to.map_or(&item.from, |(to, _)| to))
        }
    }
}

/// Two saved connections can lead to one server, and nothing says whether they do. Then a copy that replaces the object
/// at the same place replaces the original: with the same content, so that only its date tells.
fn is_one_object_perhaps(a: &Location, b: &Location) -> bool {
    match (a, b) {
        (
            Location::S3 { bucket, key, .. },
            Location::S3 {
                bucket: other_bucket,
                key: other_key,
                ..
            },
        ) => bucket == other_bucket && key == other_key,
        _ => false,
    }
}

/// "Change it anyway": takes the read-only attribute away.
fn make_writable(backend: &dyn Backend, at: &Location) -> Result<(), Error> {
    let attrs = backend.stat(at)?.attrs - Attrs::READ_ONLY;
    let meta = Meta {
        attrs: Some(attrs),
        ..Meta::default()
    };
    backend.set_meta(at, &meta)
}

/// What a new folder takes over from its original. A copy was created today all the same, as in Explorer.
fn look_of_folder(item: &Item) -> Meta {
    let look = Meta::of(&item.entry);
    match item.how {
        How::MoveByCopy => look,
        _ => Meta {
            created: None,
            ..look
        },
    }
}

/// ERROR_DIR_NOT_EMPTY
const NOT_EMPTY: u32 = 145;

/// How often an item looks whether another one is finished.
const WAIT: Duration = Duration::from_millis(200);

impl Inner {
    fn fast(&self) -> &dyn FastOps {
        &*self.tools.fast
    }

    pub fn perform(self: &Arc<Self>, work: Work, is_lead: bool) {
        match work {
            // `prepare` refuses these. Whatever else makes work, also an undo by an old journal, ends here.
            Work::Item(item) if item.takes_whole_drive() => {
                let error = Error::unsupported().at(&item.from);
                let fault = Fault::of(ProblemKind::WholeDrive, error);
                self.trouble(Work::Item(item), fault);
            }
            Work::Batch(items) if items.iter().any(Item::takes_whole_drive) => {
                let fault = || Fault::of(ProblemKind::WholeDrive, Error::unsupported());
                for item in items {
                    self.trouble(Work::Batch(vec![item]), fault());
                }
            }
            Work::Item(item) => self.item(item, is_lead),
            Work::Batch(items) => self.batch(items),
            Work::List(folder) => self.list(folder, is_lead),
            Work::Close(folder) => {
                let next = self.close(folder);
                self.close_all(next);
            }
            Work::Skip(work) => self.skip(*work),
            Work::Elevated(works, owner) => self.elevated(works, owner),
            Work::Undo(record) => self.plan_undo(record),
            Work::External(run) => self.external(run),
        }
    }

    fn item(self: &Arc<Self>, mut item: Box<Item>, is_lead: bool) {
        loop {
            // Once a file has arrived, its source goes as well, also after a cancel. Or it would be in both places.
            if !(item.copied && item.act == Act::Remove) && self.ctl.checkpoint().is_err() {
                return self.end(&mut item, End::Dropped);
            }
            if matches!(item.act, Act::RemoveTree | Act::Recycle | Act::Restore) {
                return self.batch(vec![*item]);
            }
            let before = item.act;
            let next = match self.step(&mut item) {
                Err(fault)
                    if fault.kind.is_none() && fault.error.kind() == ErrorKind::AlreadyExists =>
                {
                    self.taken(&mut item)
                }
                other => other,
            };
            match next {
                // Now it is known what it takes, and it takes its place in the lanes like what is found in folders.
                Ok(Next::Again)
                    if before != item.act
                        && matches!(before, Act::Start | Act::Rename)
                        && matches!(item.act, Act::Copy | Act::Rename) =>
                {
                    return self.state.lock().push(Work::Item(item));
                }
                Ok(Next::Again) => {}
                Ok(Next::Enter) => return self.enter(*item, is_lead),
                Ok(Next::Done) => return self.end(&mut item, End::Done),
                Ok(Next::Skip) => return self.end(&mut item, End::Skipped),
                Ok(Next::Wait) => {
                    return self.state.lock().push_later(Work::Item(item), WAIT);
                }
                Ok(Next::Ask(conflict)) => {
                    let ask = Ask::Conflict(*conflict);
                    self.state.lock().ask(ask, Work::Item(item), false);
                    return self.changed();
                }
                Err(_) if self.ctl.is_cancelled() => return self.end(&mut item, End::Dropped),
                Err(fault) => return self.trouble(Work::Item(item), fault),
            }
        }
    }

    fn step(self: &Arc<Self>, item: &mut Item) -> Stepped {
        match item.act {
            Act::Start => self.start(item),
            Act::Walk => self.make_target(item),
            Act::Copy => self.copy(item),
            Act::Rename => self.rename(item),
            Act::Remove => self.remove(item),
            Act::New => self.make_new(item),
            Act::MakeFolder | Act::DropFolder | Act::DateFolder => self.undo_step(item),
            // Done in batches: see `item`.
            Act::RemoveTree | Act::Recycle | Act::Restore => Err(Error::unsupported().into()),
        }
    }

    /// Looks at an item the person chose and decides what to do with it.
    fn start(&self, item: &mut Item) -> Stepped {
        let backends = &self.tools.backends;
        if matches!(item.goal, Goal::NewFolder | Goal::NewFile) {
            item.rename_target();
            item.act = Act::New;
            self.ctl.stats.add_total(1, 0);
            return Ok(Next::Again);
        }
        let from = backends.for_location(&item.from)?;
        let from_caps = from.caps();
        if !item.known || item.from.local().is_some() {
            item.entry = from.stat(&item.from)?;
            item.known = true;
        }
        if item.goal == Goal::Delete {
            item.how = How::Delete;
            item.act = if !from_caps.real_paths {
                Act::RemoveTree
            } else if item.is_folder() {
                Act::Walk
            } else {
                Act::Remove
            };
            self.state.lock().use_server(&item.from, &from);
            item.sides = Some(Arc::new(Sides {
                real: from_caps.real_paths && item.from.local().is_some(),
                from,
                to: None,
                from_caps,
                to_caps: Caps::default(),
                implied_folders: false,
                mark: None,
                keeps_streams: OnceLock::new(),
            }));
            self.ctl.stats.add_total(1, 0);
            return Ok(Next::Again);
        }

        let into = item.into.clone().ok_or_else(Error::unsupported)?;
        let to = backends.for_location(&into)?;
        let to_caps = to.caps();
        let is_folder = item.is_folder();
        let in_place = item.from.parent().is_some_and(|p| p.is_same(&into));
        if in_place && item.goal == Goal::Copy {
            item.naming = Naming::Copy(0);
        }
        item.rename_target();
        if in_place && item.goal != Goal::Copy && item.to.as_ref() == Some(&item.from) {
            self.ctl.stats.add_total(1, 0);
            return Ok(Next::Done); // it is there already
        }
        if is_folder && !in_place && self.is_inside(&into, &item.from) {
            let error = Error::unsupported().at(&item.from);
            return Err(Fault::of(ProblemKind::IntoItself, error));
        }
        {
            let mut state = self.state.lock();
            state.use_server(&item.from, &from);
            state.use_server(&into, &to);
        }
        let both_local = item.from.local().is_some() && into.local().is_some();
        let sides = Sides {
            real: both_local && from_caps.real_paths && to_caps.real_paths,
            implied_folders: into.scheme() == Scheme::S3,
            mark: into.local().and_then(|_| mark_of(&item.from)),
            keeps_streams: OnceLock::new(),
            from,
            to: Some(to),
            from_caps,
            to_caps,
        };
        let same_volume = item.from.scheme() == into.scheme()
            && sides.from_caps.rename
            && sides.to_caps.rename
            && self.is_one_volume(item, &into, &*sides.from);
        item.sides = Some(Arc::new(sides));
        if item.goal == Goal::Copy {
            item.how = How::Copy;
        } else if same_volume {
            item.how = How::Rename;
        } else {
            item.how = How::MoveByCopy;
        }
        item.act = match item.how {
            How::Rename => Act::Rename,
            _ if is_folder => Act::Walk,
            _ => Act::Copy,
        };
        self.count_found(item);
        Ok(Next::Again)
    }

    /// Whether a move stays within a volume. Windows takes a millisecond to say on which one something is, and thousands
    /// of files that are moved are mostly in one folder.
    fn is_one_volume(&self, item: &Item, into: &Location, backend: &dyn Backend) -> bool {
        let ask = |folder: &Location, at: &Location| {
            let key = folder.folder_key();
            let known = self.volumes.lock().get(&key).cloned();
            known.unwrap_or_else(|| {
                let volume = backend.volume(at);
                self.volumes.lock().insert(key, volume.clone());
                volume
            })
        };
        let from = match item.from.parent() {
            // Files are on the volume of their folder, all of them.
            Some(folder) if !item.entry.kind.is_container() && !item.is_link() => {
                ask(&folder, &item.from)
            }
            _ => backend.volume(&item.from),
        };
        from == ask(into, into)
    }

    fn count_found(&self, item: &Item) {
        let copies = matches!(item.how, How::Copy | How::MoveByCopy) && item.act == Act::Copy;
        self.ctl
            .stats
            .add_total(1, if copies { item.entry.size } else { 0 });
    }

    /// Whether a folder is another one, or somewhere below it, also through links and mapped drives.
    fn is_inside(&self, place: &Location, folder: &Location) -> bool {
        let mut above = Some(place.clone());
        while let Some(at) = above {
            if at.is_same(folder) {
                return true;
            }
            above = at.parent();
        }
        let (Some(place), Some(folder)) = (place.local(), folder.local()) else {
            return false;
        };
        self.fast().is_inside(place, folder).unwrap_or(false)
    }

    /// Makes sure that the target of a folder exists. Then its content can follow.
    fn make_target(&self, item: &mut Item) -> Stepped {
        let sides = item.sides()?.clone();
        if item.how != How::Copy
            && let Some(path) = item.from.local()
            && sides.from_caps.real_paths
            && self.fast().is_link(path).unwrap_or(false)
        {
            // It was a folder when it was listed. Going in now would empty something else.
            item.entry = sides.from.stat(&item.from)?;
            item.act = match item.how {
                How::Delete => Act::Remove,
                How::Rename => Act::Rename,
                _ => Act::Copy,
            };
            return Ok(Next::Again);
        }
        if item.how == How::Delete {
            // One question for the folder, and not one for each file in it.
            if let Some(path) = item.from.local()
                && sides.from_caps.real_paths
                && let Err(e) = self.fast().may_delete(path)
                && e.kind() == ErrorKind::AccessDenied
            {
                return Err(e.into());
            }
            return Ok(Next::Enter);
        }
        // Also before a merge: a move goes into a folder that is there without having been here before.
        if self.is_own_target(item) {
            return Err(Fault::of(ProblemKind::IntoItself, Error::unsupported()));
        }
        if item.merge {
            return Ok(Next::Enter);
        }
        let target = item.target()?.clone();
        let to = sides.to.as_ref().ok_or_else(Error::unsupported)?;
        if sides.implied_folders {
            if item.naming != Naming::AsIs && to.stat(&target).is_ok() {
                return Err(Error::new(ErrorKind::AlreadyExists).at(&target).into());
            }
        } else {
            self.claim(item)?;
            to.create_dir(&target)?;
            // Now others with this name can go into it.
            self.let_go(item, true);
        }
        Ok(Next::Enter)
    }

    // Names

    /// Whether everything in the folder that an item goes into is from this job.
    fn is_among_own(&self, item: &Item) -> bool {
        // In S3 nobody can say whether a folder was there before.
        let implied = item.sides.as_ref().is_some_and(|s| s.implied_folders);
        !implied
            && item
                .folder
                .as_ref()
                .is_some_and(|above| above.item.twin || above.state.lock().created)
    }

    /// Takes the name for an item, so that no other one of this job gets it. Fails if one has.
    fn claim(&self, item: &mut Item) -> Result<(), Error> {
        let Some(to) = &item.to else {
            return Ok(());
        };
        // A folder that was just made needs no such list, and it would be a long one.
        if item.claimed || !matches!(item.goal, Goal::Copy | Goal::Move) || self.is_among_own(item)
        {
            return Ok(());
        }
        let key = hash_of(to.folder_key());
        let mut placed = self.placed.lock();
        if placed.there.contains(&key) || !placed.busy.insert(key) {
            // The person was asked about these two and wants the later one.
            if item.replace && item.twin {
                return Ok(());
            }
            (item.replace, item.twin) = (false, true);
            return Err(ErrorKind::AlreadyExists.into());
        }
        item.claimed = true;
        Ok(())
    }

    /// Ends what [`claim`](Self::claim) has begun. The name stays taken if the item has it now.
    fn let_go(&self, item: &mut Item, has_arrived: bool) {
        if std::mem::take(&mut item.claimed)
            && let Some(to) = &item.to
        {
            let key = hash_of(to.folder_key());
            let mut placed = self.placed.lock();
            placed.busy.remove(&key);
            if has_arrived {
                placed.there.insert(key);
            }
        }
    }

    fn take_number(&self, item: &mut Item, naming: Naming) -> Stepped {
        self.let_go(item, false);
        item.naming = naming;
        item.rename_target();
        Ok(Next::Again)
    }

    /// The person has decided about what was at the target then. If it is another file now, they are asked again.
    fn check_old(&self, item: &mut Item, sides: &Sides, target: &Location) -> Result<(), Error> {
        if !item.replace || item.copied || std::mem::take(&mut item.fresh) {
            return Ok(());
        }
        let to = sides.to.as_ref().ok_or_else(Error::unsupported)?;
        let now = match to.stat(target) {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            other => Some(other?),
        };
        item.replace = now.is_some_and(|now| item.old.as_ref().is_some_and(|old| is_as(old, &now)));
        Ok(())
    }

    /// Something has the name. Follows the rule, or asks.
    fn taken(&self, item: &mut Item) -> Stepped {
        self.taken_by(item, None)
    }

    /// The same when a listing has said what has the name.
    fn taken_by(&self, item: &mut Item, listed: Option<Entry>) -> Stepped {
        let is_listed = listed.is_some();
        match item.naming {
            Naming::AsIs => {}
            Naming::Copy(attempt) => return self.take_number(item, Naming::Copy(attempt + 1)),
            Naming::Number(attempt) => return self.take_number(item, Naming::Number(attempt + 1)),
        }
        let target = item.target()?.clone();
        let sides = item.sides.clone();
        let to = match sides.as_ref().and_then(|sides| sides.to.clone()) {
            Some(to) => to,
            None => self.tools.backends.for_location(&target)?,
        };
        let rule = self.state.lock().on_conflict;
        let numbers = matches!(
            rule,
            OnConflict::KeepBoth | OnConflict::Replace | OnConflict::ReplaceOlder
        );
        if item.twin && numbers && !item.is_folder() {
            return self.take_number(item, Naming::Number(1));
        }
        let old = match listed.map_or_else(|| to.stat(&target), Ok) {
            Err(_) if item.twin && self.is_busy(&target) => {
                item.twin = false; // the next attempt finds out again
                return Ok(Next::Wait);
            }
            Err(e) if e.kind() == ErrorKind::NotFound && item.tries < 3 => {
                // Gone again: the name is free.
                item.tries += 1;
                item.twin = false;
                self.placed
                    .lock()
                    .there
                    .remove(&hash_of(target.folder_key()));
                return Ok(Next::Again);
            }
            other => other?,
        };
        let is_ours = item.twin || self.is_among_own(item);
        let renaming = item.goal == Goal::Rename && item.root.is_some();
        let fail = |kind| {
            Err(Fault {
                to: Some(target.clone()),
                ..Fault::of(kind, Error::new(ErrorKind::AlreadyExists).at(&item.from))
            })
        };
        let making = item.act == Act::New;
        if rule == OnConflict::Fail || making && rule != OnConflict::KeepBoth {
            return fail(ProblemKind::NameTaken);
        }
        let folders = (item.is_folder(), old.kind.is_container());
        if !making && folders == (true, true) && (!renaming || rule == OnConflict::Replace) {
            if self.is_same_item(item, &target) {
                return fail(ProblemKind::IntoItself);
            }
            // The next one with this name finds a folder that was there before, or one of ours.
            self.let_go(item, false);
            item.twin = is_ours;
            item.merge = true;
            item.act = Act::Walk;
            return Ok(Next::Again);
        }
        if !making && !is_listed {
            self.clashed(item);
        }
        let is_leftover = match old.size {
            0 => item.begun || item.broke_off,
            size => item.begun && size == item.entry.size,
        };
        if is_leftover && folders == (false, false) {
            // Our own, of an attempt whose answer was lost. It isn't somebody's newer file.
            if item.old.is_some() {
                (item.replace, item.old, item.fresh) = (true, Some(old), true);
            } else {
                item.leftover = true;
            }
            return Ok(Next::Again);
        }
        if is_ours && numbers {
            return self.take_number(item, Naming::Number(1));
        }
        // "Replace all" was said about the file that was shown. This is another one, and nobody has seen it.
        item.again = item.shown && item.old.as_ref().is_some_and(|shown| !is_as(shown, &old));
        let rule = if item.again { OnConflict::Ask } else { rule };
        if rule == OnConflict::KeepBoth {
            return self.take_number(item, Naming::Number(1));
        }
        if rule == OnConflict::Skip {
            self.state.lock().compared();
            return Ok(Next::Skip);
        }
        // A link counts as what it leads to, or a folder of links could be replaced by a file.
        if folders.1 || item.entry.kind.is_container() {
            return fail(ProblemKind::FolderAndFile);
        }
        // What is listed is in another folder than the item.
        if !is_listed && self.is_same_item(item, &target) {
            return fail(ProblemKind::IntoItself);
        }
        self.state.lock().compared();
        let conflict = Conflict {
            from: item.from.clone(),
            to: target.clone(),
            new: item.entry.clone(),
            old,
            from_this_job: is_ours,
        };
        item.old = Some(conflict.old.clone());
        match rule {
            OnConflict::Replace => {}
            OnConflict::ReplaceOlder if conflict.is_worth_replacing() => {}
            OnConflict::ReplaceOlder => return Ok(Next::Skip),
            _ => {
                (item.twin, item.shown) = (is_ours, true);
                // Whoever wants this name as well doesn't wait for the answer.
                self.let_go(item, false);
                return Ok(Next::Ask(Box::new(conflict)));
            }
        }
        // What was listed can be another file by now.
        (item.replace, item.fresh) = (true, !is_listed);
        Ok(Next::Again)
    }

    fn is_busy(&self, target: &Location) -> bool {
        let key = hash_of(target.folder_key());
        self.placed.lock().busy.contains(&key)
    }

    /// Whether source and target are one item with two paths. Replacing it by itself and then deleting the source
    /// would lose it.
    fn is_same_item(&self, item: &Item, target: &Location) -> bool {
        let (Some(from), Some(to)) = (item.from.local(), target.local()) else {
            return item.from.is_same(target);
        };
        from.is_same(to) || self.fast().is_same(from, to).unwrap_or(false)
    }

    /// Whether an item is to be moved into the folder it is in, by another path: a letter made with `subst`, or a link.
    /// Windows renames a file to itself without a word, and that would be called moved.
    fn is_there_already(&self, item: &Item, target: &Location) -> bool {
        if item.goal != Goal::Move || item.from.file_name() != target.file_name() {
            return false;
        }
        let (Some(from), Some(into)) = (item.from.parent(), target.parent()) else {
            return false;
        };
        let (Some(from_path), Some(into_path)) = (from.local(), into.local()) else {
            return false;
        };
        // Asked once for thousands of files from one folder.
        let key = (from.folder_key(), into.folder_key());
        let known = self.same_folders.lock().get(&key).copied();
        known.unwrap_or_else(|| {
            let is_same = self.fast().is_same(from_path, into_path);
            let is_same = is_same.unwrap_or(false);
            self.same_folders.lock().insert(key, is_same);
            is_same
        })
    }

    /// Whether a folder that was found is the one its content is being copied to. A share can lead to a place below the
    /// folder that is copied, and its path doesn't tell. Then the copy would copy itself until no path is long enough.
    fn is_own_target(&self, item: &Item) -> bool {
        let above = std::iter::successors(item.folder.as_ref(), |above| above.item.folder.as_ref());
        let Some(target) = above.last().and_then(|chosen| chosen.item.to.as_ref()) else {
            return false;
        };
        let same_name = target
            .file_name()
            .is_some_and(|name| name.as_ref().eq_ignore_case(item.entry.name.as_ref()));
        match (item.from.local(), target.local()) {
            (Some(at), Some(target)) if same_name => {
                self.fast().is_same(at, target).unwrap_or(false)
            }
            _ => false,
        }
    }

    fn copy(self: &Arc<Self>, item: &mut Item) -> Stepped {
        let sides = item.sides()?.clone();
        let target = item.target()?.clone();
        self.check_streams(item, &sides, &target)?;
        self.check_old(item, &sides, &target)?;
        self.claim(item)?;
        if let Some(old) = self.known_there(item, &target) {
            return self.taken_by(item, Some(old));
        }
        // Not when it is another file by now: that one is still to be asked about.
        if item.force
            && item.may_replace()
            && let Some(to) = &sides.to
        {
            make_writable(&**to, &target)?;
        }
        if item.is_link() {
            self.copy_link(item, &sides, &target)?;
        } else {
            let mut begun = false;
            let copied = transfer::copy(self, item, &sides, &target, &mut begun);
            let is_offline = |e: &Error| e.kind() == ErrorKind::Offline;
            item.broke_off |= copied.as_ref().is_err_and(is_offline);
            item.begun |= begun
                && copied
                    .as_ref()
                    .is_err_and(|e| e.kind() != ErrorKind::AlreadyExists);
            if copied
                .as_ref()
                .is_err_and(|e| e.kind() == ErrorKind::Changed)
                && !sides.real
                && item.changes < 2
            {
                // Replaced while it was read. Half of each would be neither.
                item.changes += 1;
                let before = item.entry.size;
                item.entry = sides.from.stat(&item.from)?;
                let more = item.entry.size.saturating_sub(before);
                self.ctl.stats.add_total(0, more);
                return Ok(Next::Again);
            }
            copied?;
        }
        item.copied = true;
        if item.how == How::MoveByCopy {
            item.act = Act::Remove;
            return Ok(Next::Again);
        }
        Ok(Next::Done)
    }

    /// A copy without the other streams of a file is still a copy. A move would lose them.
    fn check_streams(&self, item: &Item, sides: &Sides, target: &Location) -> Result<(), Fault> {
        let Some(from) = item.from.local() else {
            return Ok(());
        };
        if item.how != How::MoveByCopy
            || item.loses_data
            || item.is_link()
            || !sides.from_caps.real_paths
        {
            return Ok(());
        }
        let keeps = sides.keeps_streams.get_or_init(|| {
            let into = target.parent();
            match into.as_ref().and_then(Location::local) {
                Some(folder) if sides.real => {
                    // Every chosen item has sides of its own, and thousands of them go into one folder.
                    let key = into.as_ref().map(Location::folder_key).unwrap_or_default();
                    let known = self.keeps_streams.lock().get(&key).copied();
                    known.unwrap_or_else(|| {
                        let keeps = self.fast().keeps_streams(folder).unwrap_or(true);
                        self.keeps_streams.lock().insert(key, keeps);
                        keeps
                    })
                }
                _ => false,
            }
        });
        if !keeps && self.fast().has_streams(from)? {
            let error = Error::unsupported().at(&item.from);
            return Err(Fault::of(ProblemKind::LosesData, error));
        }
        Ok(())
    }

    fn copy_link(&self, item: &Item, sides: &Sides, target: &Location) -> Result<(), Fault> {
        let (Some(from), Some(to)) = (item.from.local(), target.local()) else {
            return Err(Fault::of(ProblemKind::Link, Error::unsupported()));
        };
        if !sides.real {
            return Err(Fault::of(ProblemKind::Link, Error::unsupported()));
        }
        let copy = |to| {
            self.fast().copy_link(from, to).map_err(|e| match e.kind() {
                ErrorKind::Unsupported => Fault::of(ProblemKind::Link, e),
                _ => e.into(),
            })
        };
        if !item.may_replace() {
            return copy(to);
        }
        let name = target.file_name().unwrap_or_default();
        let partial = to
            .parent()
            .and_then(|folder| folder.join(&partial_name(name.as_ref())))
            .ok_or_else(|| Error::new(ErrorKind::TooLong))?;
        copy(&partial)?;
        self.fast()
            .rename(&partial, to, true)
            .inspect_err(|_| {
                let _ = self.fast().delete(&partial);
            })
            .map_err(Fault::from)
    }

    fn rename(&self, item: &mut Item) -> Stepped {
        let sides = item.sides()?.clone();
        let target = item.target()?.clone();
        if self.is_there_already(item, &target) {
            let error = Error::new(ErrorKind::AlreadyExists).at(&item.from);
            return Err(Fault::of(ProblemKind::IntoItself, error));
        }
        self.check_old(item, &sides, &target)?;
        self.claim(item)?;
        if let Some(old) = self.known_there(item, &target) {
            return self.taken_by(item, Some(old));
        }
        if item.force
            && item.may_replace()
            && let Some(to) = &sides.to
        {
            make_writable(&**to, &target)?;
        }
        let renamed = match (item.from.local(), target.local()) {
            (Some(from), Some(to)) if sides.real => self.fast().rename(from, to, item.replace),
            _ => sides.from.rename(&item.from, &target, item.replace),
        };
        match renamed {
            Err(e) if e.kind() == ErrorKind::Unsupported => {
                // Another volume after all, for example one that is mounted in a folder.
                item.how = How::MoveByCopy;
                item.act = if item.is_folder() {
                    Act::Walk
                } else {
                    self.ctl.stats.add_total(0, item.entry.size);
                    Act::Copy
                };
                Ok(Next::Again)
            }
            // The answer to the attempt before was lost, but that one has moved it.
            Err(e) if e.kind() == ErrorKind::NotFound && item.begun => {
                let there = sides.to.as_ref().and_then(|to| to.stat(&target).ok());
                match there {
                    Some(entry) if Facts::of(&item.entry).fit(&entry) => Ok(Next::Done),
                    _ => Err(e.into()),
                }
            }
            other => {
                item.begun |= other
                    .as_ref()
                    .is_err_and(|e| e.kind() == ErrorKind::Offline);
                Ok(other.map(|()| Next::Done)?)
            }
        }
    }

    fn remove(&self, item: &mut Item) -> Stepped {
        let deleted = if item.copied && !item.is_link() {
            self.delete_original(item)
        } else {
            self.delete_one(item)
        };
        match deleted {
            Ok(()) => Ok(Next::Done),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Next::Done),
            Err(e) if e.kind() == ErrorKind::Changed && item.changes < 2 => {
                // Somebody wrote to it while it was copied. They would lose that.
                item.changes += 1;
                item.entry = item.sides()?.from.stat(&item.from)?;
                item.act = Act::Copy;
                self.ctl.stats.add_total(0, item.entry.size);
                Ok(Next::Again)
            }
            Err(e) => Err(match e.kind() {
                ErrorKind::Changed => Fault::of(ProblemKind::Changed, e),
                // One file with two paths.
                ErrorKind::AlreadyExists => Fault::of(ProblemKind::IntoItself, e),
                _ => e.into(),
            }),
        }
    }

    /// The last step of a move to another volume. The original goes if it still is what was copied, and if the copy is
    /// there.
    fn delete_original(&self, item: &Item) -> Result<(), Error> {
        let sides = item.sides.as_ref().ok_or_else(Error::unsupported)?;
        let target = item.to.as_ref().ok_or_else(Error::unsupported)?;
        if let (Some(from), Some(to), true) = (item.from.local(), target.local(), sides.real) {
            let fast = self.fast();
            return fast.delete_original(from, &item.entry, to, &self.ctl);
        }
        let to = sides.to.as_ref().ok_or_else(Error::unsupported)?;
        let (now, copy) = (sides.from.stat(&item.from)?, to.stat(target));
        let version = |entry: &Entry| entry.extra.as_ref().and_then(|e| e.version.clone());
        let unchanged = match (version(&now), version(&item.entry)) {
            (Some(now), Some(known)) => now == known,
            // S3 lists dates in more detail than it tells them for one object.
            _ => same_date(now.modified, item.entry.modified),
        };
        if is_one_object_perhaps(&item.from, target)
            && !same_date(now.modified, item.entry.modified)
        {
            return Err(ErrorKind::AlreadyExists.into()); // our copy has replaced its own original
        }
        let is_there = copy.is_ok_and(|copy| copy.size == now.size);
        if !unchanged || !is_there || now.size != item.entry.size {
            return Err(ErrorKind::Changed.into());
        }
        self.delete_one(item)
    }

    /// Deletes a file, a link or an empty folder.
    fn delete_one(&self, item: &Item) -> Result<(), Error> {
        let sides = item.sides.as_ref().ok_or_else(Error::unsupported)?;
        match item.from.local() {
            Some(path) if sides.from_caps.real_paths => self.fast().delete(path),
            _ => {
                if item.force {
                    make_writable(&*sides.from, &item.from)?;
                }
                sides.from.delete(&item.from)
            }
        }
    }

    fn make_new(&self, item: &mut Item) -> Stepped {
        let target = item.target()?;
        let to = self.tools.backends.for_location(target)?;
        if item.goal == Goal::NewFolder {
            if target.scheme() == Scheme::S3 && to.stat(target).is_ok() {
                return Err(Error::new(ErrorKind::AlreadyExists).at(target).into());
            }
            to.create_dir(target)?;
        } else {
            to.open_write(target, &Default::default())?.commit()?;
        }
        self.look_at_new(item);
        Ok(Next::Done)
    }

    /// For the journal: what a new item is like, so that an undo can tell whether it was used since.
    fn look_at_new(&self, item: &mut Item) {
        let kind = match item.goal {
            Goal::NewFolder => Kind::Folder,
            _ => Kind::File,
        };
        let entry = match &item.to {
            Some(to) => self.look(to),
            None => Err(Error::unsupported()),
        };
        item.entry = entry.unwrap_or_else(|e| {
            log::debug!("a new item can't be looked at: {e}");
            Entry::new(item.wanted.clone(), kind)
        });
    }

    fn undo_step(&self, item: &mut Item) -> Stepped {
        let backend = self.tools.backends.for_location(&item.from)?;
        match item.act {
            Act::MakeFolder => {
                // The ones above it can be missing too: those that were moved in one piece come back later.
                let missing = |at: &Location| {
                    self.look(at)
                        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
                };
                let above = std::iter::successors(item.from.parent(), Location::parent);
                let mut new: Vec<_> = above.take_while(missing).collect();
                new.reverse();
                new.push(item.from.clone());
                for at in new {
                    match backend.create_dir(&at) {
                        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
                        Err(_) => {}
                        Ok(()) => self.record(Step::Refilled { at: Key(at) }),
                    }
                }
            }
            Act::DropFolder => {
                let entry = backend.stat(&item.from);
                let deleted = match item.from.local() {
                    Some(path) if backend.caps().real_paths => self.fast().delete(path),
                    _ => backend.delete(&item.from),
                };
                match deleted {
                    Ok(()) => {
                        let entry = entry.unwrap_or_else(|_| Entry::folder(""));
                        self.record(journal::emptied(item.from.clone(), &entry));
                    }
                    // Something else is in it now, or it is gone. Both are fine.
                    Err(e) => log::debug!("a folder stays: {e}"),
                }
            }
            _ => {
                if let Err(e) = backend.set_meta(&item.from, &Meta::of(&item.entry)) {
                    log::debug!("a folder keeps today's date: {e}");
                }
            }
        }
        Ok(Next::Done)
    }

    // Folders

    fn enter(self: &Arc<Self>, item: Item, is_lead: bool) {
        let created = item.how != How::Delete && !item.merge;
        let place = hash_of(item.to.as_ref().unwrap_or(&item.from).folder_key());
        let folder = Arc::new(Folder {
            item,
            place,
            state: Mutex::new(FolderState {
                left: 1,
                created,
                ..FolderState::default()
            }),
        });
        self.list(folder, is_lead);
    }

    fn list(self: &Arc<Self>, folder: Arc<Folder>, is_lead: bool) {
        let item = &folder.item;
        // After an interruption the listing starts again, and not everything it gave before is still there. So it goes
        // by name. S3 can have a file and a folder with the same one.
        let before: HashSet<u64> = folder.state.lock().seen.iter().copied().collect();
        let listed = match &item.sides {
            Some(sides) => sides
                .from
                .list(&item.from, self.cancel_flag(), &mut |batch| {
                    let mut works = Vec::with_capacity(batch.len());
                    let mut seen = Vec::with_capacity(batch.len());
                    let has_any = !batch.is_empty();
                    for entry in batch {
                        let key = hash_of((entry.name.as_bytes(), entry.kind.is_container()));
                        if before.is_empty() || !before.contains(&key) {
                            seen.push(key);
                            works.push(Work::Item(Box::new(self.child(&folder, entry))));
                        }
                    }
                    {
                        let mut state = folder.state.lock();
                        state.left += works.len();
                        state.seen.append(&mut seen);
                        state.has_any |= has_any;
                    }
                    self.found(works, is_lead);
                    match self.ctl.checkpoint() {
                        Ok(()) => ControlFlow::Continue(()),
                        Err(_) => ControlFlow::Break(()),
                    }
                }),
            None => Err(Error::unsupported()),
        };
        match listed {
            _ if self.ctl.is_cancelled() => {}
            Ok(()) => {}
            Err(e) => return self.trouble(Work::List(folder), e.into()),
        }
        let next = self.child_ended(folder, |state| state.seen = Vec::new());
        self.close_all(next);
    }

    /// What to do with something in a folder.
    fn child(&self, folder: &Arc<Folder>, entry: Entry) -> Item {
        let above = &folder.item;
        let from = above.from.child(&entry.name, entry.kind);
        let wanted = entry.name.clone();
        let mut item = Item::new(
            above.goal,
            Act::Start,
            from.unwrap_or_else(|| above.from.clone()),
            above.to.clone(),
            wanted,
        );
        item.folder = Some(folder.clone());
        item.sides = above.sides.clone();
        item.how = above.how;
        item.entry = entry;
        item.known = true;
        if item.how != How::Delete {
            item.rename_target();
        }
        item.act = match item.how {
            How::Rename => Act::Rename,
            How::Delete if !item.is_folder() => Act::Remove,
            _ if item.is_folder() => Act::Walk,
            _ => Act::Copy,
        };
        self.count_found(&item);
        item
    }

    /// Takes note that one thing in a folder is finished. Returns the folder if that was the last.
    fn child_ended(
        &self,
        folder: Arc<Folder>,
        note: impl FnOnce(&mut FolderState),
    ) -> Option<Arc<Folder>> {
        let mut state = folder.state.lock();
        note(&mut state);
        state.left -= 1;
        let is_last = state.left == 0;
        drop(state);
        is_last.then_some(folder)
    }

    /// Closes a folder, and the ones above it if they were only waiting for this one.
    fn close_all(self: &Arc<Self>, mut next: Option<Arc<Folder>>) {
        while let Some(folder) = next {
            next = self.close(folder);
        }
    }

    fn close(self: &Arc<Self>, folder: Arc<Folder>) -> Option<Arc<Folder>> {
        let item = &folder.item;
        let (created, has_any, has) = {
            let state = folder.state.lock();
            (state.created, state.has_any, state.has)
        };
        let cancelled = self.ctl.is_cancelled();
        if let Some(target) = &item.to {
            self.forget_there(target);
        }
        if created
            && !cancelled
            && let (Some(sides), Some(target)) = (&item.sides, &item.to)
            && let Err(e) = self.finish_target(item, sides, target, has_any)
        {
            log::debug!("a folder keeps today's date: {e}");
        }
        if cancelled {
            folder.state.lock().kept = true;
        }
        let keeps = |folder: &Folder| {
            let state = folder.state.lock();
            state.kept && !state.removed
        };
        if item.how != How::Copy && !keeps(&folder) && !folder.state.lock().removed {
            match self.delete_one(item) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => {
                    // Somebody has put something in while it was moving. That stays, and so does the folder. The person
                    // is told, because what they moved is now in two places.
                    let is_new = e.code() == Some(NOT_EMPTY) && item.how != How::Delete;
                    let fault = match is_new {
                        true => Fault::of(ProblemKind::Changed, e),
                        false => e.into(),
                    };
                    self.trouble(Work::Close(folder), fault);
                    return None;
                }
            }
        }
        let kept = item.how != How::Copy && keeps(&folder);
        let goes_later = kept && folder.state.lock().goes_later;

        let with_folder = self.goes_with_folder(item);
        let local = item.to.as_ref().is_some_and(|to| to.local().is_some());
        let from_disk = item.from.local().is_some();
        if let Some(target) = item.to.clone()
            && created
            && local
        {
            self.record(if item.how == How::MoveByCopy && !from_disk {
                Step::InS3 // taking it back would be an upload
            } else {
                Step::Tree {
                    at: Key(target),
                    from: (item.how == How::MoveByCopy).then(|| Key(item.from.clone())),
                    top: !with_folder,
                    whole: item.how == How::MoveByCopy && !kept,
                    has,
                }
            });
        } else if created && !local && !has_any && !cancelled {
            self.record(Step::InS3); // what is in others says it itself
        } else if !created
            && !kept
            && matches!(item.how, How::MoveByCopy | How::Rename)
            && local
            && from_disk
        {
            self.record(journal::emptied(item.from.clone(), &item.entry));
        } else if item.how == How::Delete
            && item.folder.is_none()
            // Stopped before anything in it was deleted, or everything was left out: then nothing has happened.
            && (!kept
                || goes_later
                || self.ctl.stats.read().items_done > 0
                || !self.state.lock().going.is_empty())
        {
            self.record(Step::Lost {
                at: Key(item.from.clone()),
            });
        }
        let end = if cancelled {
            End::Dropped
        } else if goes_later {
            End::Going
        } else if kept && item.how == How::Delete {
            End::Skipped
        } else {
            End::Done
        };
        self.count_end(item, end);
        self.keep_result(item, created || end == End::Done);
        item.folder.clone().and_then(|above| {
            self.child_ended(above, |state| {
                state.kept |= kept || cancelled;
                if created
                    && with_folder
                    && let Some(name) = item.to.as_ref().and_then(Location::file_name)
                {
                    state.has.add(name.as_bytes(), Facts::Folder);
                }
            })
        })
    }

    /// The date of a folder changes with everything that is put in, so it is set at the end.
    fn finish_target(
        &self,
        item: &Item,
        sides: &Sides,
        target: &Location,
        has_any: bool,
    ) -> Result<(), Error> {
        if sides.implied_folders {
            // Without anything in it, the folder would not exist.
            return match &sides.to {
                Some(to) if !has_any => to.create_dir(target),
                _ => Ok(()),
            };
        }
        match &sides.to {
            Some(to) if sides.to_caps.set_times => to.set_meta(target, &look_of_folder(item)),
            _ => Ok(()),
        }
    }

    // The end of an item

    fn is_inside_new(&self, item: &Item) -> bool {
        item.folder
            .as_ref()
            .is_some_and(|folder| folder.state.lock().created)
    }

    /// Whether an undo takes an item back along with the new folder it went into. Not what was moved and had to take another
    /// name there, because it gets its own one back.
    fn goes_with_folder(&self, item: &Item) -> bool {
        let same_name = || {
            let name = item.to.as_ref().and_then(Location::file_name);
            name.is_none_or(|name| name == item.entry.name)
        };
        self.is_inside_new(item)
            && (item.goal != Goal::Move || item.from.local().is_none() || same_name())
    }

    pub fn record(&self, step: Step) {
        if let Some(journal) = &*self.journal.lock() {
            journal.add(step);
        }
    }

    fn count_end(&self, item: &Item, end: End) {
        match end {
            End::Done => {
                self.ctl.stats.add_items(1);
                self.state.lock().done_at = Some(Instant::now());
            }
            End::Counted | End::Dropped => {}
            End::Going => self.state.lock().going.push(item.from.clone()),
            End::Skipped => {
                let mut state = self.state.lock();
                state.skipped += 1;
                if item.act == Act::Copy && !item.copied {
                    state.skipped_bytes += item.entry.size;
                }
            }
        }
    }

    fn keep_result(&self, item: &Item, arrived: bool) {
        if let (Some(root), Some(to), true) = (item.root, &item.to, arrived)
            && let Some(result) = self.state.lock().results.get_mut(root)
        {
            *result = Some(to.clone());
        }
    }

    /// Writes down and counts what became of an item, then closes the folders that were waiting for it.
    fn end(self: &Arc<Self>, item: &mut Item, end: End) {
        let arrived = item.arrived(end);
        self.let_go(item, arrived);
        let with_folder = match end {
            End::Done => self.goes_with_folder(item),
            _ => self.is_inside_new(item),
        };
        // Nobody can tell whether a folder in S3 is new, so none is written down with what is in it.
        let is_elsewhere = |to: &Location| to.local().is_none();
        if !with_folder || item.to.as_ref().is_some_and(is_elsewhere) {
            self.record_end(item, end, arrived);
        }
        self.count_end(item, end);
        self.keep_result(item, arrived);
        let next = item.folder.clone().and_then(|folder| {
            self.child_ended(folder, |state| {
                state.kept |= end != End::Done && item.how != How::Copy;
                if arrived
                    && with_folder
                    && let Some(name) = item.to.as_ref().and_then(Location::file_name)
                {
                    // One of ours that the person didn't want after all.
                    if item.replace
                        && item.twin
                        && let Some(old) = &item.old
                    {
                        state.has.remove(name.as_bytes(), Facts::of(old));
                    }
                    state.has.add(name.as_bytes(), Facts::of(&item.entry));
                }
            })
        });
        self.close_all(next);
    }

    fn record_end(&self, item: &Item, end: End, arrived: bool) {
        if matches!(
            item.act,
            Act::MakeFolder | Act::DropFolder | Act::DateFolder | Act::Recycle | Act::Restore
        ) {
            return; // written down where it was done
        }
        let is = Facts::of(&item.entry);
        let from_disk = item.from.local().is_some();
        if let Some(to) = &item.to
            && item.replace
            && !matches!(item.goal, Goal::Copy | Goal::NewFolder | Goal::NewFile)
            && (arrived, end) == (true, End::Done)
            && from_disk
            && to.local().is_some()
            && item.from != *to
        {
            // What it replaced is gone. But what was moved can go back to where it came from. A copy stays, because without
            // it nothing at all would have the name.
            self.record(Step::Lost {
                at: Key(to.clone()),
            });
            return self.record(Step::Moved {
                from: Key(item.from.clone()),
                to: Key(to.clone()),
                is,
            });
        }
        match &item.to {
            Some(to) if arrived && to.local().is_none() => {
                if item.from == *to {
                    return; // it was there already
                }
                if item.replace {
                    self.record(Step::Lost {
                        at: Key(to.clone()),
                    });
                }
                self.record(Step::InS3);
            }
            Some(to) if arrived => {
                let at = Key(to.clone());
                let made = matches!(item.goal, Goal::Copy | Goal::NewFolder | Goal::NewFile)
                    || end != End::Done;
                if !made && !from_disk {
                    self.record(Step::InS3); // it is gone there
                }
                self.record(if item.replace {
                    Step::Lost { at }
                } else if !made && !from_disk {
                    return;
                } else if item.goal == Goal::NewFolder {
                    // Empty. If something was put in since, an undo must not take that along.
                    journal::tree(at, Content::default(), true)
                } else if made {
                    Step::Made { at, is }
                } else if item.from == *to {
                    return; // it was there already
                } else {
                    Step::Moved {
                        from: Key(item.from.clone()),
                        to: at,
                        is,
                    }
                })
            }
            _ if item.how == How::Delete
                && matches!(end, End::Done | End::Counted | End::Going)
                && item.folder.is_none() =>
            {
                self.record(Step::Lost {
                    at: Key(item.from.clone()),
                });
            }
            _ => {}
        }
    }

    /// Goes on without something, because of an answer or a rule.
    fn skip(self: &Arc<Self>, work: Work) {
        match work {
            Work::Item(mut item) => {
                let end = match item.goes_later {
                    true => End::Going,
                    false => End::Skipped,
                };
                self.end(&mut item, end);
            }
            Work::Batch(items) => items
                .into_iter()
                .for_each(|mut item| self.end(&mut item, End::Skipped)),
            Work::List(folder) => {
                self.state.lock().skipped += 1;
                let next = self.child_ended(folder, |state| state.kept = true);
                self.close_all(next);
            }
            Work::Close(folder) => {
                folder.state.lock().kept = true;
                let next = self.close(folder);
                self.close_all(next);
            }
            Work::Skip(work) => self.skip(*work),
            Work::Elevated(works, _) => works.into_iter().for_each(|work| self.skip(work)),
            Work::Undo(_) | Work::External(_) => {}
        }
    }

    /// Lets go of something because the job was cancelled. Only the journal and the folders above hear of it.
    pub fn drop_work(self: &Arc<Self>, work: Work) {
        match work {
            Work::Item(mut item) => self.end(&mut item, End::Dropped),
            Work::Batch(items) => items
                .into_iter()
                .for_each(|mut item| self.end(&mut item, End::Dropped)),
            Work::List(folder) => {
                let next = self.child_ended(folder, |state| state.kept = true);
                self.close_all(next);
            }
            Work::Close(folder) => {
                let next = self.close(folder);
                self.close_all(next);
            }
            Work::Skip(work) => self.drop_work(*work),
            Work::Elevated(works, _) => works.into_iter().for_each(|work| self.drop_work(work)),
            Work::Undo(_) | Work::External(_) => {}
        }
    }

    // Problems

    /// Tries again by itself where that helps. Otherwise asks, or follows the rule not to.
    fn trouble(self: &Arc<Self>, work: Work, fault: Fault) {
        let deletes;
        let mut problem = {
            let (item, tries) = match &work {
                Work::Item(item) => (&**item, item.tries),
                Work::Batch(items) if !items.is_empty() => (&items[0], items[0].tries),
                Work::List(folder) | Work::Close(folder) => {
                    (&folder.item, folder.state.lock().tries)
                }
                _ => return self.skip(work),
            };
            let mut problem = self.problem(item, fault);
            // An administrator gets a whole item. There is no task for the rest of a folder that was begun, so that
            // answer would only bring the same question again.
            problem.can_elevate &= !matches!(work, Work::List(_));
            // A folder that is deleted is closed when nothing is left in it.
            if let Work::Close(folder) = &work {
                problem.emptied = item.how == How::Delete && folder.state.lock().has_any;
            }
            problem.goes_later =
                problem.kind == ProblemKind::BeingDeleted && item.how == How::Delete;
            deletes = item.goal == Goal::Delete || item.act == Act::Recycle;
            let delay = match problem.kind {
                ProblemKind::InUse | ProblemKind::BeingDeleted => {
                    [150, 350, 500].get(tries as usize)
                }
                _ if problem.error.code() == Some(NOT_EMPTY) => [150, 350, 500].get(tries as usize),
                ProblemKind::ConnectionLost => [1000, 3000, 6000].get(tries as usize),
                _ => None,
            };
            if let Some(delay) = delay {
                let delay = std::time::Duration::from_millis(*delay);
                let lost = match problem.kind {
                    ProblemKind::ConnectionLost => problem.error.location().cloned(),
                    _ => None,
                };
                let work = self.tried(work);
                let mut state = self.state.lock();
                if let Some(lost) = lost {
                    log::debug!("lost the connection to {lost}: {}", problem.error);
                    state.lose(lost, &problem.error, self.progress());
                }
                return state.push_later(work, delay);
            }
            problem
        };
        if problem.kind == ProblemKind::InUse {
            problem.used_by = self.holders(&problem);
        }
        let read = self.ctl.stats.read();
        problem.needs = read.bytes_total.saturating_sub(read.bytes_done);

        let work = match work {
            Work::Item(mut item) => {
                // While it waits for an answer, another item can have the name. Not if its copy is there already.
                let is_there = item.copied;
                self.let_go(&mut item, is_there);
                item.goes_later = problem.goes_later;
                Work::Item(item)
            }
            Work::Close(folder) => {
                folder.state.lock().goes_later = problem.goes_later;
                Work::Close(folder)
            }
            work => work,
        };
        let mut state = self.state.lock();
        let stops = problem.kind.stops_the_job();
        let quiet = match problem.kind {
            ProblemKind::NameTaken | ProblemKind::Changed | ProblemKind::WholeDrive => true,
            // Somebody else has deleted it. That is no reason to ask, but not something this job did either.
            ProblemKind::SourceGone => deletes,
            _ => false,
        };
        if state.on_error == OnError::Skip || quiet {
            // What has only to wait is no problem.
            if !problem.goes_later {
                state.note(problem);
            }
            state.push(Work::Skip(Box::new(work)));
            drop(state);
            if stops {
                self.ctl.cancel();
            }
        } else {
            state.ask(Ask::Problem(problem), work, stops);
            drop(state);
        }
        self.changed();
    }

    /// Who has open what a problem is about, or what is in its place where it was to go.
    pub fn holders(&self, problem: &Problem) -> Vec<Program> {
        let sides = [Some(&problem.at), problem.to.as_ref()].into_iter();
        sides
            .flatten()
            .filter_map(Location::local)
            .map(|path| self.fast().used_by(path))
            .find(|programs| !programs.is_empty())
            .unwrap_or_default()
    }

    fn tried(&self, mut work: Work) -> Work {
        match &mut work {
            Work::Item(item) => item.tries += 1,
            Work::Batch(items) => items.iter_mut().for_each(|item| item.tries += 1),
            Work::List(folder) | Work::Close(folder) => folder.state.lock().tries += 1,
            _ => {}
        }
        work
    }

    fn problem(&self, item: &Item, fault: Fault) -> Problem {
        let Fault { kind, error, to } = fault;
        let to = to.or_else(|| item.to.clone());
        let mut kind = kind.unwrap_or_else(|| self.classify(item, &error));
        // An administrator can't write to a disc or to a drive that is locked either.
        let hopeless = matches!(
            error.reason(),
            Some(Reason::WriteProtected | Reason::Locked | Reason::Archived)
        );
        let error = match kind {
            ProblemKind::NoPermission => match self.locked(item) {
                Some(place) => error.at(&place),
                None => error,
            },
            ProblemKind::ConnectionLost | ProblemKind::SignIn => {
                let place = failed_side(item, &error).clone();
                error.at(&place)
            }
            _ => error,
        };
        let on_server = kind == ProblemKind::NoPermission
            && error
                .location()
                .and_then(Location::local)
                .is_some_and(|place| self.fast().is_on_server(place));
        let error = match &to {
            Some(old) if on_server && self.may_not_replace(item, &error, old) => {
                kind = ProblemKind::MayNotReplace;
                error.at(old)
            }
            _ => error,
        };
        let can_elevate = kind == ProblemKind::NoPermission
            && !hopeless
            && !on_server
            && item.from.local().is_some()
            && item.to.as_ref().is_none_or(|to| to.local().is_some())
            && (matches!(item.act, Act::Recycle | Act::Restore) || self.admin_task(item).is_some());
        let at = match (item.goal, &to) {
            (Goal::NewFolder | Goal::NewFile, Some(to)) => to,
            _ => &item.from,
        };
        Problem {
            can_elevate,
            on_server,
            to: to.clone(),
            ..Problem::new(kind, at.clone(), error)
        }
    }

    /// Whether it is the old file that can't be changed, and not the item or the whole folder: `error` names what is locked
    /// already. Then another file can go beside it.
    fn may_not_replace(&self, item: &Item, error: &Error, old: &Location) -> bool {
        let refused = |path| {
            let answer = self.fast().may_delete(path);
            answer.is_err_and(|e| e.kind() == ErrorKind::AccessDenied)
        };
        item.replace
            && !item.copied
            && error
                .location()
                .is_some_and(|place| !place.is_same(&item.from))
            && old.local().is_some_and(refused)
            && (old.parent().as_ref())
                .and_then(Location::local)
                .is_some_and(|folder| self.fast().may_add_to(folder))
    }

    /// What the permission is missing for: the folder an item goes into, unless it is the item itself that can't be read
    /// or taken away. Windows only says that something was refused. `None` for what isn't on a disk.
    fn locked(&self, item: &Item) -> Option<Location> {
        let from = item.from.local()?;
        let folder = item.to.as_ref().and_then(Location::parent);
        let into = folder.filter(|folder| folder.local().is_some() && item.act != Act::Remove);
        let Some(into) = into else {
            return Some(item.from.clone());
        };
        let is_free = match item.goal {
            Goal::NewFolder | Goal::NewFile => true,
            // It stays in its folder.
            Goal::Rename => false,
            // Windows asks for an administrator to make a link, wherever it goes.
            Goal::Copy if item.is_link() => false,
            Goal::Copy if item.is_folder() => true,
            Goal::Copy => self.can_read(&item.from),
            _ => self.fast().may_delete(from).is_ok(),
        };
        Some(if is_free { into } else { item.from.clone() })
    }

    fn can_read(&self, at: &Location) -> bool {
        let backend = self.tools.backends.for_location(at);
        backend.is_ok_and(|backend| backend.open_read(at, None).is_ok())
    }

    fn classify(&self, item: &Item, error: &Error) -> ProblemKind {
        let is_gone = |at| {
            self.look(at)
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        };
        match ProblemKind::of(error) {
            ProblemKind::ReadOnly if item.force => ProblemKind::NoPermission,
            // What wasn't found can also be the folder it goes into.
            ProblemKind::SourceGone
                if matches!(item.goal, Goal::NewFolder | Goal::NewFile) || !is_gone(&item.from) =>
            {
                ProblemKind::Other
            }
            kind => kind,
        }
    }

    // Many at once

    fn batch(self: &Arc<Self>, items: Vec<Item>) {
        match items.first().map(|item| item.act) {
            Some(Act::Recycle) => self.recycle(items),
            Some(Act::Restore) => self.restore(items),
            Some(_) => self.remove_trees(items),
            None => {}
        }
    }

    fn recycle(self: &Arc<Self>, items: Vec<Item>) {
        let (items, elsewhere): (Vec<_>, Vec<_>) = items
            .into_iter()
            .partition(|item| item.from.local().is_some());
        let no_bin = |e| Fault::of(ProblemKind::NoRecycleBin, e);
        for item in elsewhere {
            self.trouble(Work::Batch(vec![item]), no_bin(Error::unsupported()));
        }
        if items.is_empty() {
            return;
        }
        let paths: Vec<_> = items
            .iter()
            .filter_map(|item| item.from.local().cloned())
            .collect();
        let done = match self.tools.bin.recycle(&paths, &self.ctl) {
            Ok(done) => done,
            Err(_) if self.ctl.is_cancelled() => {
                return items
                    .into_iter()
                    .for_each(|mut item| self.end(&mut item, End::Dropped));
            }
            Err(e) => {
                let results = paths.iter().map(|path| Recycled {
                    from: path.clone(),
                    result: Err(e.clone()),
                });
                results.collect()
            }
        };
        let mut done = done.into_iter().peekable();
        for mut item in items {
            // The answers are in the order of the questions. One that is missing was not reached before the cancel.
            let is_this = |one: &Recycled| Some(&one.from) == item.from.local();
            match done.next_if(is_this).map(|one| one.result) {
                None => self.end(&mut item, End::Dropped),
                Some(Ok(bin)) => {
                    self.record(Step::Recycled {
                        from: Key(item.from.clone()),
                        bin: Key(Location::Local(bin)),
                    });
                    self.end(&mut item, End::Counted);
                }
                Some(Err(e)) if no_bin_for(&e) => {
                    self.trouble(Work::Batch(vec![item]), no_bin(e));
                }
                Some(Err(e)) => self.trouble(Work::Batch(vec![item]), e.into()),
            }
        }
    }

    fn restore(self: &Arc<Self>, mut items: Vec<Item>) {
        while !items.is_empty() {
            let rest = items.split_off(items.len().min(64));
            let chunk = std::mem::replace(&mut items, rest);
            if self.ctl.checkpoint().is_err() {
                chunk
                    .into_iter()
                    .for_each(|mut item| self.end(&mut item, End::Dropped));
                continue;
            }
            let recycled: Vec<_> = chunk
                .iter()
                .filter_map(|item| {
                    Some(Recycled {
                        from: item.to.as_ref()?.local()?.clone(),
                        result: Ok(item.from.local()?.clone()),
                    })
                })
                .collect();
            let restored = match self.tools.bin.restore(&recycled) {
                Ok(results) => results,
                Err(e) => vec![Err(e); chunk.len()],
            };
            let mut back = Vec::new();
            for (item, result) in chunk.into_iter().zip(restored) {
                match result {
                    Ok(()) => back.push(item),
                    Err(e) => self.trouble(Work::Batch(vec![item]), e.into()),
                }
            }
            self.came_back(back);
        }
    }

    /// These are out of the bin and where they were before.
    fn came_back(self: &Arc<Self>, items: Vec<Item>) {
        let mut back = HashSet::new();
        for mut item in items {
            if let Some(at) = item.to.clone()
                && let Ok(entry) = self.look(&at)
            {
                let is = Facts::of(&entry);
                back.insert(at.folder_key());
                self.record(Step::Restored { at: Key(at), is });
            }
            self.keep_result(&item, true);
            self.end(&mut item, End::Done);
        }
        let came_back = |(at, _): &mut (Location, Content)| {
            let mut place = Some(at.clone());
            while let Some(at) = place {
                if back.contains(&at.folder_key()) {
                    return true;
                }
                place = at.parent();
            }
            false
        };
        for (at, has) in self.had.lock().extract_if(.., came_back) {
            self.record(journal::tree(Key(at), has, false));
        }
    }

    fn remove_trees(self: &Arc<Self>, items: Vec<Item>) {
        let places: Vec<_> = items.iter().map(|item| item.from.clone()).collect();
        let stats = &self.ctl.stats;
        // Nobody has counted what is in them. The chosen ones are in the total.
        let (mut gone, mut expected) = (0, items.len() as u64);
        let mut progress = |count: u64, _: &Location| {
            let more = (gone + count).saturating_sub(expected);
            stats.add_total(more, 0);
            stats.add_items(count);
            (gone, expected) = (gone + count, expected + more);
            match self.ctl.checkpoint() {
                Ok(()) => ControlFlow::Continue(()),
                Err(_) => ControlFlow::Break(()),
            }
        };
        let backend = self.tools.backends.for_location(&places[0]);
        let deleted =
            backend.and_then(|b| b.delete_many(&places, self.cancel_flag(), &mut progress));
        let done = if gone > 0 { End::Counted } else { End::Done };
        let failed = match deleted {
            Ok(failed) => failed,
            Err(_) if self.ctl.is_cancelled() => {
                if gone > 0
                    && let Some(at) = places.into_iter().next()
                {
                    self.record(Step::Lost { at: Key(at) }); // nobody knows which of them
                }
                return items
                    .into_iter()
                    .for_each(|mut item| self.end(&mut item, End::Dropped));
            }
            Err(e) => places.into_iter().map(|at| (at, e.clone())).collect(),
        };
        for mut item in items {
            // An error can be about something deep inside the item.
            let error = failed.iter().find(|(at, _)| {
                at.is_same(&item.from) || {
                    let mut above = at.parent();
                    std::iter::from_fn(|| {
                        let at = above.take()?;
                        above = at.parent();
                        Some(at)
                    })
                    .any(|at| at.is_same(&item.from))
                }
            });
            match error {
                // Something inside that has gone is as good as deleted.
                Some((at, e)) if e.kind() != ErrorKind::NotFound || at.is_same(&item.from) => {
                    self.trouble(Work::Batch(vec![item]), e.clone().into());
                }
                _ => self.end(&mut item, done),
            }
        }
    }

    // As an administrator

    /// The rest of an item as one task for Windows. For one that goes to the bin, `item.to` is its place there.
    fn admin_task(&self, item: &Item) -> Option<AdminTask> {
        let from = item.from.local().cloned();
        let place = || {
            let to = item.to.as_ref()?.local()?;
            Some((to.parent()?, to.file_name()?.to_name()))
        };
        Some(match item.act {
            Act::Remove => AdminTask::Delete(from?),
            Act::Walk if item.how == How::Delete => AdminTask::Delete(from?),
            Act::New if item.goal == Goal::NewFolder => {
                let (into, name) = place()?;
                AdminTask::NewFolder { into, name }
            }
            Act::New => {
                let (into, name) = place()?;
                AdminTask::NewFile { into, name }
            }
            Act::Recycle | Act::Restore => {
                let ((into, name), from) = (place()?, from?);
                AdminTask::Move {
                    from,
                    into,
                    name,
                    replace: false,
                }
            }
            // Into a folder that exists, one item at a time: Windows would need the answers to all conflicts.
            Act::Walk if item.merge => return None,
            Act::Walk | Act::Copy | Act::Rename => {
                let ((into, name), from, replace) = (place()?, from?, item.replace);
                if item.how == How::Copy {
                    AdminTask::Copy {
                        from,
                        into,
                        name,
                        replace,
                    }
                } else {
                    AdminTask::Move {
                        from,
                        into,
                        name,
                        replace,
                    }
                }
            }
            _ => return None,
        })
    }

    /// Finds a place in the bin for each item that goes there. An administrator only moves it: Windows' own delete would
    /// put it into the bin of that administrator, or delete it for good.
    fn find_room(self: &Arc<Self>, works: Vec<Work>) -> Vec<Work> {
        let goes_to_bin = |work: &Work| match work {
            Work::Batch(items) => items.iter().all(|item| item.act == Act::Recycle),
            _ => false,
        };
        let (to_bin, mut works): (Vec<_>, Vec<_>) = works.into_iter().partition(goes_to_bin);
        let items: Vec<Item> = to_bin
            .into_iter()
            .flat_map(|work| match work {
                Work::Batch(items) => items,
                _ => Vec::new(),
            })
            .collect();
        if items.is_empty() {
            return works;
        }
        let paths: Vec<_> = items
            .iter()
            .filter_map(|item| item.from.local().cloned())
            .collect();
        let places = match self.tools.bin.make_room(&paths, &self.ctl) {
            Ok(places) if paths.len() == items.len() => places,
            Ok(_) => vec![Err(Error::unsupported()); items.len()],
            Err(e) => vec![Err(e); items.len()],
        };
        for (mut item, place) in items.into_iter().zip(places) {
            match place {
                Ok(place) => {
                    item.to = Some(Location::Local(place));
                    works.push(Work::Batch(vec![item]));
                }
                Err(e) if no_bin_for(&e) => self.trouble(
                    Work::Batch(vec![item]),
                    Fault::of(ProblemKind::NoRecycleBin, e),
                ),
                Err(e) => self.trouble(Work::Batch(vec![item]), e.into()),
            }
        }
        works
    }

    /// An administrator was asked to put an item into the bin or to take one out.
    fn moved_for_the_bin(self: &Arc<Self>, mut item: Item, result: bex_core::error::Result<()>) {
        let bin = &self.tools.bin;
        // What counts is where it is, and not only what Windows says of it.
        let is_gone = |at: &Location| {
            self.look(at)
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        };
        let why_not = result.err();
        let why_not = why_not.unwrap_or_else(|| ErrorKind::AccessDenied.into());
        if item.act == Act::Restore {
            let is_back = is_gone(&item.from) && item.to.as_ref().is_some_and(|to| !is_gone(to));
            if !is_back {
                return self.trouble(Work::Batch(vec![item]), why_not.into());
            }
            if let Some(place) = item.from.local() {
                bin.forget(place);
            }
            return self.came_back(vec![item]);
        }
        let Some(place) = item.to.take() else {
            return self.trouble(Work::Batch(vec![item]), why_not.into());
        };
        // In the bin without a record, nobody would ever find it again.
        if !is_gone(&place) {
            self.record(Step::Recycled {
                from: Key(item.from.clone()),
                bin: Key(place),
            });
            return self.end(&mut item, End::Done);
        }
        if let Some(place) = place.local() {
            bin.forget(place);
        }
        self.trouble(Work::Batch(vec![item]), why_not.into());
    }

    fn elevated(self: &Arc<Self>, works: Vec<Work>, owner: bex_platform::Owner) {
        let mut works = self.find_room(works);
        // This question can have been open for an hour as well.
        let changed = works.extract_if(.., |work| match work {
            Work::Item(item) if item.replace => {
                let (sides, target) = (item.sides.clone(), item.to.clone());
                let (Some(sides), Some(target)) = (sides, target) else {
                    return false;
                };
                // What can't be looked at is left to Windows, as before.
                self.check_old(item, &sides, &target).is_ok() && !item.replace
            }
            _ => false,
        });
        for work in changed.collect::<Vec<_>>() {
            self.state.lock().push(work);
        }
        let task = |work: &Work| match work {
            Work::Item(item) => self.admin_task(item),
            Work::Batch(items) => match items.as_slice() {
                [item] if matches!(item.act, Act::Recycle | Act::Restore) => self.admin_task(item),
                _ => None,
            },
            Work::Close(folder) => folder.item.from.local().cloned().map(AdminTask::Delete),
            _ => None,
        };
        let (mut tasks, mut with_task) = (Vec::new(), Vec::new());
        for work in works {
            match task(&work) {
                Some(task) => {
                    tasks.push(task);
                    with_task.push(work);
                }
                None => self.trouble(work, Error::new(ErrorKind::AccessDenied).into()),
            }
        }
        if tasks.is_empty() {
            return;
        }
        let asked = self.while_waiting(|| self.fast().as_administrator(owner, &tasks));
        let results = match asked {
            Ok(results) => results,
            // "No" to Windows' question. Then ours stays open.
            Err(_) => vec![Err(Error::new(ErrorKind::AccessDenied)); tasks.len()],
        };
        for (work, result) in with_task.into_iter().zip(results) {
            match (result, work) {
                (result, Work::Batch(items)) => {
                    for item in items {
                        self.moved_for_the_bin(item, result.clone());
                    }
                }
                (Ok(()), Work::Item(mut item)) => {
                    item.copied = true;
                    if item.act == Act::New {
                        self.look_at_new(&mut item);
                    } else if item.how == How::Copy || item.how == How::MoveByCopy {
                        self.ctl.stats.add_bytes(item.entry.size);
                    }
                    self.end(&mut item, End::Done);
                }
                (Ok(()), Work::Close(folder)) => {
                    folder.state.lock().removed = true;
                    let next = self.close(folder);
                    self.close_all(next);
                }
                (Ok(()), work) => self.skip(work),
                (Err(e), work) => self.trouble(work, e.into()),
            }
        }
    }
}
