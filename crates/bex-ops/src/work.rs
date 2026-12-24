//! What is done to one item, step by step.

use std::{collections::HashSet, ops::ControlFlow, sync::Arc};

use bex_core::{
    backend::{Backend, Caps, Meta},
    entry::{Attrs, Entry, Kind},
    error::{Error, ErrorKind, Reason},
    location::{Location, Scheme},
    name::Name,
};
use bex_platform::{AdminTask, FastOps, PARTIAL_SUFFIX, Recycled, ZoneMark};
use parking_lot::Mutex;

use crate::{
    job::Inner,
    journal::{self, Content, Facts, Key, Step},
    names,
    pool::{LARGE, Work},
    request::{Ask, Conflict, OnConflict, OnError, Problem, ProblemKind, same_date},
    transfer,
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
    /// Instead of the rule of the job.
    pub rule: Option<OnConflict>,
    pub replace: bool,
    /// Change read-only files.
    pub force: bool,
    /// The folder exists already: put things into it.
    pub merge: bool,
    /// A copy of it is at the target. What remains of a move is to delete the original.
    pub copied: bool,
    /// How often the original changed while it was copied.
    pub changes: u8,
    pub tries: u8,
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
            rule: None,
            replace: false,
            force: false,
            merge: false,
            copied: false,
            changes: 0,
            tries: 0,
        }
    }

    /// Whether what is at the target may go: the person said so, or it is our own.
    pub fn may_replace(&self) -> bool {
        self.replace || self.copied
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

    fn is_folder(&self) -> bool {
        self.entry.kind.is_container() && !self.entry.attrs.is_link()
    }

    fn is_link(&self) -> bool {
        self.entry.attrs.is_link()
    }

    /// Works out the target after the name or the number has changed.
    pub fn rename_target(&mut self) {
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

/// A folder that is being worked on. Lives as long as something in it does.
pub(crate) struct Folder {
    pub item: Item,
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
    listed: usize,
    pub tries: u8,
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
}

/// How it ended for an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    /// The Recycle Bin has counted it already.
    Counted,
    Skipped,
    /// The job was cancelled before.
    Dropped,
}

type Stepped = Result<Next, Fault>;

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

/// "Change it anyway": takes the read-only attribute away.
fn make_writable(backend: &dyn Backend, at: &Location) -> Result<(), Error> {
    let attrs = backend.stat(at)?.attrs - Attrs::READ_ONLY;
    let meta = Meta {
        attrs: Some(attrs),
        ..Meta::default()
    };
    backend.set_meta(at, &meta)
}

/// What a new folder takes over from its original. It was created today all the same, as in Explorer.
fn look_of_folder(entry: &Entry) -> Meta {
    Meta {
        created: None,
        ..Meta::of(entry)
    }
}

/// ERROR_DIR_NOT_EMPTY
const NOT_EMPTY: u32 = 145;

impl Inner {
    fn fast(&self) -> &dyn FastOps {
        &*self.tools.fast
    }

    pub fn perform(self: &Arc<Self>, work: Work, is_lead: bool) {
        match work {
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
                return self.end(&item, End::Dropped);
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
                Ok(Next::Done) => return self.end(&item, End::Done),
                Ok(Next::Skip) => return self.end(&item, End::Skipped),
                Ok(Next::Ask(conflict)) => {
                    let ask = Ask::Conflict(*conflict);
                    self.state.lock().ask(ask, Work::Item(item), false);
                    return self.changed();
                }
                Err(_) if self.ctl.is_cancelled() => return self.end(&item, End::Dropped),
                Err(fault) => return self.trouble(Work::Item(item), fault),
            }
        }
    }

    fn step(&self, item: &mut Item) -> Stepped {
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
            item.sides = Some(Arc::new(Sides {
                real: from_caps.real_paths && item.from.local().is_some(),
                from,
                to: None,
                from_caps,
                to_caps: Caps::default(),
                implied_folders: false,
                mark: None,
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
        let both_local = item.from.local().is_some() && into.local().is_some();
        let sides = Sides {
            real: both_local && from_caps.real_paths && to_caps.real_paths,
            implied_folders: into.scheme() == Scheme::S3,
            mark: into.local().and_then(|_| mark_of(&item.from)),
            from,
            to: Some(to),
            from_caps,
            to_caps,
        };
        let same_volume = item.from.scheme() == into.scheme()
            && sides.from_caps.rename
            && sides.to_caps.rename
            && sides.from.volume(&item.from) == sides.from.volume(&into);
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
        if item.merge {
            return Ok(Next::Enter);
        }
        let target = item.target()?;
        let to = sides.to.as_ref().ok_or_else(Error::unsupported)?;
        if sides.implied_folders {
            if item.naming != Naming::AsIs && to.stat(target).is_ok() {
                return Err(Error::new(ErrorKind::AlreadyExists).at(target).into());
            }
        } else {
            to.create_dir(target)?;
        }
        Ok(Next::Enter)
    }

    /// Something has the name. Follows the rule, or asks.
    fn taken(&self, item: &mut Item) -> Stepped {
        match &mut item.naming {
            Naming::AsIs => {}
            Naming::Copy(attempt) | Naming::Number(attempt) => {
                *attempt += 1;
                item.rename_target();
                return Ok(Next::Again);
            }
        }
        let target = item.target()?.clone();
        let sides = item.sides.clone();
        let to = match sides.as_ref().and_then(|sides| sides.to.clone()) {
            Some(to) => to,
            None => self.tools.backends.for_location(&target)?,
        };
        let old = match to.stat(&target) {
            Err(e) if e.kind() == ErrorKind::NotFound && item.tries < 3 => {
                item.tries += 1; // gone again: the name is free
                return Ok(Next::Again);
            }
            other => other?,
        };
        let (rule, renaming) = (
            item.rule.unwrap_or(self.state.lock().on_conflict),
            item.goal == Goal::Rename && item.root.is_some(),
        );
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
            item.merge = true;
            item.act = Act::Walk;
            return Ok(Next::Again);
        }
        if rule == OnConflict::KeepBoth {
            item.naming = Naming::Number(1);
            item.rename_target();
            return Ok(Next::Again);
        }
        if rule == OnConflict::Skip {
            return Ok(Next::Skip);
        }
        // A link counts as what it leads to, or a folder of links could be replaced by a file.
        if folders.1 || item.entry.kind.is_container() {
            return fail(ProblemKind::FolderAndFile);
        }
        if self.is_same_item(item, &target) {
            return fail(ProblemKind::IntoItself);
        }
        let conflict = Conflict {
            from: item.from.clone(),
            to: target.clone(),
            new: item.entry.clone(),
            old,
        };
        match rule {
            OnConflict::Replace => item.replace = true,
            OnConflict::ReplaceOlder if conflict.age() == crate::Age::Newer => item.replace = true,
            OnConflict::ReplaceOlder => return Ok(Next::Skip),
            _ => return Ok(Next::Ask(Box::new(conflict))),
        }
        Ok(Next::Again)
    }

    /// Whether source and target are one item with two paths. Replacing it by itself and then deleting the source
    /// would lose it.
    fn is_same_item(&self, item: &Item, target: &Location) -> bool {
        let (Some(from), Some(to)) = (item.from.local(), target.local()) else {
            return item.from.is_same(target);
        };
        from.is_same(to) || self.fast().is_same(from, to).unwrap_or(false)
    }

    fn copy(&self, item: &mut Item) -> Stepped {
        let sides = item.sides()?.clone();
        let target = item.target()?.clone();
        if item.force
            && let Some(to) = &sides.to
        {
            make_writable(&**to, &target)?;
        }
        if item.is_link() {
            self.copy_link(item, &sides, &target)?;
        } else {
            transfer::copy(self, item, &sides, &target)?;
        }
        item.copied = true;
        if item.how == How::MoveByCopy {
            item.act = Act::Remove;
            return Ok(Next::Again);
        }
        Ok(Next::Done)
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
        if !item.replace {
            return copy(to);
        }
        let name = target.file_name().unwrap_or_default();
        let name = [name.as_bytes(), PARTIAL_SUFFIX.as_bytes()].concat();
        let partial = Name::from_wtf8(&name)
            .and_then(|name| to.parent()?.join(&name))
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
        if item.force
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
            other => Ok(other.map(|()| Next::Done)?),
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
            return self.fast().delete_original(from, &item.entry, to);
        }
        let to = sides.to.as_ref().ok_or_else(Error::unsupported)?;
        let (now, copy) = (sides.from.stat(&item.from)?, to.stat(target));
        let version = |entry: &Entry| entry.extra.as_ref().and_then(|e| e.version.clone());
        let unchanged = match (version(&now), version(&item.entry)) {
            (Some(now), Some(known)) => now == known,
            // S3 lists dates in more detail than it tells them for one object.
            _ => same_date(now.modified, item.entry.modified),
        };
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
        item.entry = match to.stat(target) {
            Ok(entry) => entry,
            Err(e) => {
                log::debug!("a new item can't be looked at: {e}");
                Entry::new(item.wanted.clone(), Kind::File)
            }
        };
        Ok(Next::Done)
    }

    fn undo_step(&self, item: &mut Item) -> Stepped {
        let backend = self.tools.backends.for_location(&item.from)?;
        match item.act {
            Act::MakeFolder => match backend.create_dir(&item.from) {
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
                Err(_) => {}
                Ok(()) => self.record(Step::Refilled {
                    at: Key(item.from.clone()),
                }),
            },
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
                if let Err(e) = backend.set_meta(&item.from, &look_of_folder(&item.entry)) {
                    log::debug!("a folder keeps today's date: {e}");
                }
            }
        }
        Ok(Next::Done)
    }

    // Folders

    fn enter(self: &Arc<Self>, item: Item, is_lead: bool) {
        let created = item.how != How::Delete && !item.merge;
        let folder = Arc::new(Folder {
            item,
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
        // After an interruption: what was handed out already comes first again, as long as it wasn't deleted.
        let skip = match item.how {
            How::Delete => 0,
            _ => folder.state.lock().listed,
        };
        let mut seen = 0;
        let listed = match &item.sides {
            Some(sides) => sides
                .from
                .list(&item.from, self.cancel_flag(), &mut |batch| {
                    let mut works = Vec::with_capacity(batch.len());
                    for entry in batch {
                        seen += 1;
                        if seen > skip {
                            works.push(Work::Item(Box::new(self.child(&folder, entry))));
                        }
                    }
                    {
                        let mut state = folder.state.lock();
                        state.left += works.len();
                        state.listed = state.listed.max(seen);
                        state.has_any |= seen > 0;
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
        let next = self.child_ended(folder, |_| {});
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
                // Somebody has put something in while it was moving. That stays, and so does the folder.
                Err(e) if e.code() == Some(NOT_EMPTY) && item.how != How::Delete => {
                    folder.state.lock().kept = true;
                }
                Err(e) => {
                    self.trouble(Work::Close(folder), e.into());
                    return None;
                }
            }
        }
        let kept = item.how != How::Copy && keeps(&folder);

        let inside_new = self.is_inside_new(item);
        let local = item.to.as_ref().is_some_and(|to| to.local().is_some());
        let from_disk = item.from.local().is_some();
        if let Some(target) = item.to.clone()
            && created
            && local
        {
            self.record(if item.how == How::MoveByCopy && !from_disk {
                Step::Lost { at: Key(target) } // taking it back would be an upload
            } else {
                Step::Tree {
                    at: Key(target),
                    from: (item.how == How::MoveByCopy).then(|| Key(item.from.clone())),
                    top: !inside_new,
                    whole: item.how == How::MoveByCopy && !kept,
                    has,
                }
            });
        } else if !created
            && !kept
            && matches!(item.how, How::MoveByCopy | How::Rename)
            && local
            && from_disk
        {
            self.record(journal::emptied(item.from.clone(), &item.entry));
        } else if item.how == How::Delete && item.folder.is_none() {
            self.record(Step::Lost {
                at: Key(item.from.clone()),
            });
        }
        let end = if cancelled {
            End::Dropped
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
                if created && let Some(name) = item.to.as_ref().and_then(Location::file_name) {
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
            Some(to) if sides.to_caps.set_times => {
                to.set_meta(target, &look_of_folder(&item.entry))
            }
            _ => Ok(()),
        }
    }

    // The end of an item

    fn is_inside_new(&self, item: &Item) -> bool {
        item.folder
            .as_ref()
            .is_some_and(|folder| folder.state.lock().created)
    }

    pub fn record(&self, step: Step) {
        if let Some(journal) = &*self.journal.lock() {
            journal.add(step);
        }
    }

    fn count_end(&self, item: &Item, end: End) {
        match end {
            End::Done => self.ctl.stats.add_items(1),
            End::Counted | End::Dropped => {}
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
    fn end(self: &Arc<Self>, item: &Item, end: End) {
        let arrived = item.arrived(end);
        let inside_new = self.is_inside_new(item);
        if !inside_new {
            self.record_end(item, end, arrived);
        }
        self.count_end(item, end);
        self.keep_result(item, arrived);
        let next = item.folder.clone().and_then(|folder| {
            self.child_ended(folder, |state| {
                state.kept |= end != End::Done && item.how != How::Copy;
                if arrived
                    && inside_new
                    && let Some(name) = item.to.as_ref().and_then(Location::file_name)
                {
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
            Some(to) if arrived && to.local().is_some() => {
                let at = Key(to.clone());
                let made = matches!(item.goal, Goal::Copy | Goal::NewFolder | Goal::NewFile)
                    || end != End::Done;
                self.record(if item.replace || !made && !from_disk {
                    Step::Lost { at }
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
            _ if item.how == How::Delete && end == End::Done && item.folder.is_none() => {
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
            Work::Item(item) => self.end(&item, End::Skipped),
            Work::Batch(items) => items.iter().for_each(|item| self.end(item, End::Skipped)),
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
            Work::Item(item) => self.end(&item, End::Dropped),
            Work::Batch(items) => items.iter().for_each(|item| self.end(item, End::Dropped)),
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
            deletes = item.goal == Goal::Delete || item.act == Act::Recycle;
            let delay = match problem.kind {
                ProblemKind::InUse => [150, 350, 500].get(tries as usize),
                _ if problem.error.code() == Some(NOT_EMPTY) => [150, 350, 500].get(tries as usize),
                ProblemKind::ConnectionLost => [1000, 3000, 6000].get(tries as usize),
                _ => None,
            };
            if let Some(delay) = delay {
                let delay = std::time::Duration::from_millis(*delay);
                let work = self.tried(work);
                return self.state.lock().push_later(work, delay);
            }
            problem
        };
        if problem.kind == ProblemKind::InUse
            && let Some(path) = problem.at.local()
        {
            problem.used_by = self.fast().used_by(path);
            if problem.used_by.is_empty()
                && let Some(to) = problem.to.as_ref().and_then(Location::local)
            {
                problem.used_by = self.fast().used_by(to);
            }
        }
        let read = self.ctl.stats.read();
        problem.needs = read.bytes_total.saturating_sub(read.bytes_done);

        let mut state = self.state.lock();
        let stops = problem.kind.stops_the_job();
        let quiet = match problem.kind {
            ProblemKind::NameTaken | ProblemKind::Changed => true,
            // Somebody else has deleted it. That is no reason to ask, but not something this job did either.
            ProblemKind::SourceGone => deletes,
            _ => false,
        };
        if state.on_error == OnError::Skip || quiet {
            state.note(problem);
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
        let kind = kind.unwrap_or_else(|| self.classify(item, &error));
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
            _ => error,
        };
        let can_elevate = kind == ProblemKind::NoPermission
            && !hopeless
            && item.from.local().is_some()
            && item.to.as_ref().is_none_or(|to| to.local().is_some())
            && self.admin_task(item).is_some();
        let at = match (item.goal, &to) {
            (Goal::NewFolder | Goal::NewFile, Some(to)) => to,
            _ => &item.from,
        };
        Problem {
            can_elevate,
            to: to.clone(),
            ..Problem::new(kind, at.clone(), error)
        }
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
        let backends = &self.tools.backends;
        let stat = |at: &Location| backends.for_location(at).and_then(|b| b.stat(at));
        match error.reason() {
            Some(Reason::ReadOnly) if !item.force => return ProblemKind::ReadOnly,
            Some(Reason::TooLarge) => return ProblemKind::TooLarge,
            Some(Reason::BadName) => return ProblemKind::BadName,
            _ => {}
        }
        match error.kind() {
            ErrorKind::InUse => ProblemKind::InUse,
            ErrorKind::NoSpace => ProblemKind::DiskFull,
            ErrorKind::Offline => ProblemKind::ConnectionLost,
            ErrorKind::Auth => ProblemKind::SignIn,
            ErrorKind::TooLong => ProblemKind::BadName,
            ErrorKind::AlreadyExists => ProblemKind::NameTaken,
            ErrorKind::Changed => ProblemKind::Changed,
            ErrorKind::AccessDenied => ProblemKind::NoPermission,
            ErrorKind::NotFound
                if !matches!(item.goal, Goal::NewFolder | Goal::NewFile)
                    && stat(&item.from).is_err_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                ProblemKind::SourceGone
            }
            _ => ProblemKind::Other,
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
                return items.iter().for_each(|item| self.end(item, End::Dropped));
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
        for item in items {
            // The answers are in the order of the questions. One that is missing was not reached before the cancel.
            let is_this = |one: &Recycled| Some(&one.from) == item.from.local();
            match done.next_if(is_this).map(|one| one.result) {
                None => self.end(&item, End::Dropped),
                Some(Ok(bin)) => {
                    self.record(Step::Recycled {
                        from: Key(item.from.clone()),
                        bin: Key(Location::Local(bin)),
                    });
                    self.end(&item, End::Counted);
                }
                Some(Err(e))
                    if e.kind() == ErrorKind::Unsupported
                        || e.reason() == Some(Reason::TooLarge) =>
                {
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
                chunk.iter().for_each(|item| self.end(item, End::Dropped));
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
            let mut back = HashSet::new();
            for (item, result) in chunk.into_iter().zip(restored) {
                if let Err(e) = result {
                    self.trouble(Work::Batch(vec![item]), e.into());
                    continue;
                }
                if let Some(at) = item.to.clone()
                    && let Ok(entry) = self.look(&at)
                {
                    let is = Facts::of(&entry);
                    back.insert(at.folder_key());
                    self.record(Step::Restored { at: Key(at), is });
                }
                self.keep_result(&item, true);
                self.end(&item, End::Done);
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
                self.record(Step::Tree {
                    at: Key(at),
                    from: None,
                    top: false,
                    whole: false,
                    has,
                });
            }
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
                return items.iter().for_each(|item| self.end(item, End::Dropped));
            }
            Err(e) => places.into_iter().map(|at| (at, e.clone())).collect(),
        };
        for item in items {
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
                _ => self.end(&item, done),
            }
        }
    }

    // As an administrator

    /// The rest of an item as one task for Windows.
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

    fn elevated(self: &Arc<Self>, works: Vec<Work>, owner: bex_platform::Owner) {
        let task = |work: &Work| match work {
            Work::Item(item) => self.admin_task(item),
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
        let results = match self.fast().as_administrator(owner, &tasks) {
            Ok(results) => results,
            // "No" to Windows' question. Then ours stays open.
            Err(_) => vec![Err(Error::new(ErrorKind::AccessDenied)); tasks.len()],
        };
        for (work, result) in with_task.into_iter().zip(results) {
            match (result, work) {
                (Ok(()), Work::Item(mut item)) => {
                    item.copied = true;
                    if item.how == How::Copy || item.how == How::MoveByCopy {
                        self.ctl.stats.add_bytes(item.entry.size);
                    }
                    self.end(&item, End::Done);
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
