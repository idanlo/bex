//! Taking a job back, by its journal.
//!
//! First everything is checked. If anything has changed since, nothing is done: half an undo is worse than none. Then
//! it runs like any other job, with progress and a journal of its own, which is what redo goes by.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use bex_core::{
    backend::Backend,
    entry::{Entry, Kind},
    error::{Error, ErrorKind, Reason, Result},
    location::Location,
};

use crate::{
    job::Inner,
    journal::{self, Content, Facts, Key, Record, Step, emptied_entry},
    pool::{Stage, Work},
    request::{JobKind, NoUndo, Problem, ProblemKind},
    work::{Act, Goal, Item},
};

impl Inner {
    /// Checks a journal and plans the way back.
    pub fn plan_undo(self: &Arc<Self>, record: Record) {
        if let Some(why) = record.has_no_steps() {
            return self.cannot_undo(why);
        }
        let steps = match record.read() {
            Ok(steps) => {
                let direction = self.about.lock().direction;
                if let Some(why) = journal::no_undo(&steps, record.kind, direction) {
                    return self.cannot_undo(why);
                }
                without_lost(steps)
            }
            Err(e) => {
                // It will never work, so it isn't kept for another try.
                if let Some(record) = self.undoes.lock().take() {
                    record.remove();
                }
                let problem = Problem::new(ProblemKind::Other, Location::Home, e.into());
                self.state.lock().note(problem);
                return self.changed();
            }
        };
        self.about.lock().items = steps.len();
        // Only renaming can use a name twice: `a` becomes `b`, then `c` becomes `a`.
        let in_order = record.kind == JobKind::Rename;
        if let Err((at, error)) = self.check(&steps, in_order) {
            if !self.ctl.is_cancelled() {
                self.give_up(at, error);
            }
            return;
        }
        let mut had = Vec::new();
        for step in &steps {
            match step {
                Step::Tree {
                    at,
                    from: None,
                    has,
                    ..
                } => self.record(Step::Had {
                    at: at.clone(),
                    has: *has,
                }),
                Step::Had { at, has } => had.push((at.0.clone(), *has)),
                _ => {}
            }
        }
        *self.had.lock() = had;
        let folders = folders(&steps);
        let stages = plan(steps, in_order);
        let totals = stages
            .iter()
            .flat_map(|stage| &stage.works)
            .map(|work| match work {
                Work::Batch(items) => items.len() as u64,
                // The others count themselves when they start.
                Work::Item(item) if item.act != Act::Start => 1,
                _ => 0,
            });
        self.ctl.stats.add_total(totals.sum(), 0);
        let mut state = self.state.lock();
        state.stages.extend(stages);
        state.folders = folders;
    }

    /// Nothing was undone, and nothing of it ever can be. The record goes, so that the next one is about the step before.
    fn cannot_undo(self: &Arc<Self>, why: NoUndo) {
        self.state.lock().no_undo = Some(why);
        self.changed();
    }

    /// Nothing was undone. When something has changed it never will be, and the record goes. Everything else can be over
    /// in a minute: a server that is away, a file that is open.
    fn give_up(self: &Arc<Self>, at: Location, error: Error) {
        let kind = match error.kind() {
            ErrorKind::Changed => ProblemKind::Changed,
            ErrorKind::NotFound if self.has_its_disk(&at) => ProblemKind::Changed,
            ErrorKind::NotFound | ErrorKind::Offline => ProblemKind::ConnectionLost,
            ErrorKind::AccessDenied if error.reason() == Some(Reason::BeingDeleted) => {
                ProblemKind::BeingDeleted
            }
            ErrorKind::AccessDenied => ProblemKind::NoPermission,
            ErrorKind::InUse => ProblemKind::InUse,
            _ => ProblemKind::Other,
        };
        self.state.lock().note(Problem::new(kind, at, error));
        self.changed();
    }

    /// Whether the disk of a place can be reached. Without it nothing on it is found, and nothing has changed.
    fn has_its_disk(&self, at: &Location) -> bool {
        at.local()
            .is_none_or(|path| self.look(&Location::Local(path.root())).is_ok())
    }

    fn check(&self, steps: &[Step], in_order: bool) -> Result<(), (Location, Error)> {
        let changed = |at: &Location| (at.clone(), Error::new(ErrorKind::Changed));
        let more = put_into_new(steps);
        // Where things will be after the steps that are taken back first.
        let mut then: HashMap<String, Option<Entry>> = HashMap::new();
        for step in steps.iter().rev() {
            if let Err(e) = self.ctl.checkpoint() {
                return Err((Location::Home, e));
            }
            let look = |at: &Location| match then.get(&at.folder_key()) {
                Some(Some(entry)) => Ok(entry.clone()),
                Some(None) => Err(ErrorKind::NotFound.into()),
                None => self.look(at),
            };
            let is = |at: &Location, facts: Facts| match look(at) {
                Ok(entry) if facts.fit(&entry) => Ok(()),
                Ok(_) => Err(changed(at)),
                Err(e) => Err((at.clone(), e)),
            };
            let is_free = |at: &Location| match look(at) {
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err((at.clone(), e)),
                Ok(_) => Err(changed(at)),
            };
            match step {
                Step::Made { at, is: facts } | Step::Restored { at, is: facts } => {
                    is(&at.0, *facts)?
                }
                Step::Moved {
                    from,
                    to,
                    is: facts,
                } => {
                    is(&to.0, *facts)?;
                    // A new case of the same name is no other file.
                    if !from.0.is_same(&to.0) {
                        is_free(&from.0)?;
                    }
                    if in_order {
                        let entry = look(&to.0).ok();
                        then.insert(to.0.folder_key(), None);
                        then.insert(from.0.folder_key(), entry);
                    }
                }
                Step::Tree {
                    at,
                    from,
                    whole,
                    has,
                    ..
                } => {
                    let more = more.get(&at.0.folder_key()).copied();
                    let has = has.plus(more.unwrap_or_default());
                    let now = self.content(&at.0, |_| {});
                    if now.map_err(|e| (at.0.clone(), e))? != has {
                        return Err(changed(&at.0));
                    }
                    if let Some(from) = from
                        && *whole
                    {
                        is_free(&from.0)?;
                    }
                }
                Step::Recycled { from, bin } => {
                    self.look(&bin.0).map_err(|e| (from.0.clone(), e))?;
                    is_free(&from.0)?;
                }
                Step::Emptied { .. }
                | Step::Refilled { .. }
                | Step::Had { .. }
                | Step::Lost { .. }
                | Step::InS3 => {}
            }
        }
        Ok(())
    }

    fn backend(&self, at: &Location) -> Result<Arc<dyn Backend>> {
        self.tools.backends.for_location(at)
    }

    pub fn look(&self, at: &Location) -> Result<Entry> {
        self.backend(at)?.stat(at)
    }

    /// Writes down a folder that something else has made, like one that the engine made. When it can't be looked at or
    /// the job was cancelled, only that it is there.
    pub fn record_tree(&self, top: &Location) {
        let mut folders = vec![top.clone()];
        while let Some(at) = folders.pop() {
            let is_top = at == *top;
            let content = self.content(&at, |entry| {
                if entry.kind.is_container() && !entry.attrs.is_link() {
                    folders.extend(at.child(&entry.name, entry.kind));
                }
            });
            match content {
                Ok(has) => self.record(journal::tree(Key(at), has, is_top)),
                Err(_) if is_top => self.record(Step::Made {
                    at: Key(at),
                    is: Facts::Folder,
                }),
                Err(e) => log::debug!("a new folder isn't written down: {e}"),
            }
        }
    }

    fn content(&self, at: &Location, mut found: impl FnMut(&Entry)) -> Result<Content> {
        let mut content = Content::default();
        let backend = self.backend(at)?;
        backend.list(at, self.cancel_flag(), &mut |batch| {
            for entry in batch {
                content.add(entry.name.as_bytes(), Facts::of(&entry));
                found(&entry);
            }
            std::ops::ControlFlow::Continue(())
        })?;
        Ok(content)
    }
}

/// Leaves out what the same job has replaced again. That is gone, and the rest can still be taken back.
fn without_lost(mut steps: Vec<Step>) -> Vec<Step> {
    let mut lost = HashSet::new();
    let mut later = steps.len();
    let mut gone = vec![false; steps.len()];
    for step in steps.iter().rev() {
        later -= 1;
        match step {
            Step::Lost { at } => {
                lost.insert(at.0.folder_key());
            }
            Step::Made { at, .. } | Step::Moved { to: at, .. } | Step::Restored { at, .. } => {
                gone[later] = !lost.is_empty() && lost.contains(&at.0.folder_key());
            }
            _ => {}
        }
    }
    let mut gone = gone.into_iter();
    steps.retain(|_| gone.next() != Some(true));
    steps
}

/// What was put into the new folders of a job one by one, because it came with another folder of the same name or got
/// another name than it had.
fn put_into_new(steps: &[Step]) -> HashMap<String, Content> {
    let folders: HashSet<String> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Tree { at, .. } => Some(at.0.folder_key()),
            _ => None,
        })
        .collect();
    let mut more: HashMap<String, Content> = HashMap::new();
    if folders.is_empty() {
        return more;
    }
    for step in steps {
        // An undo gives what had to take another name its own one back.
        if let Step::Moved { from, is, .. } = step
            && let Some(folder) = from.0.parent().map(|folder| folder.folder_key())
            && folders.contains(&folder)
            && let Some(name) = from.0.file_name()
        {
            more.entry(folder).or_default().remove(name.as_bytes(), *is);
        }
        let (at, is) = match step {
            Step::Made { at, is } | Step::Moved { to: at, is, .. } => (at, *is),
            Step::Tree { at, top: true, .. } => (at, Facts::Folder),
            _ => continue,
        };
        if let Some(folder) = at.0.parent().map(|folder| folder.folder_key())
            && folders.contains(&folder)
            && let Some(name) = at.0.file_name()
        {
            more.entry(folder).or_default().add(name.as_bytes(), is);
        }
    }
    more
}

/// Where something will come back or go away, for [`Outcome::folders`](crate::Outcome::folders).
fn folders(steps: &[Step]) -> Vec<Location> {
    let mut folders = Vec::new();
    let mut known = HashSet::new();
    for step in steps {
        let places = match step {
            Step::Made { at, .. }
            | Step::Restored { at, .. }
            | Step::Emptied { at, .. }
            | Step::Refilled { at } => [Some(at), None],
            Step::Tree {
                at,
                from,
                top: true,
                ..
            } => [Some(at), from.as_ref()],
            Step::Moved { from, to, .. } => [Some(to), Some(from)],
            Step::Recycled { from, .. } => [Some(from), None],
            Step::Tree { .. } | Step::Had { .. } | Step::Lost { .. } | Step::InS3 => [None, None],
        };
        for folder in places.into_iter().flatten().filter_map(|at| at.0.parent()) {
            if known.insert(folder.clone()) {
                folders.push(folder);
            }
        }
    }
    folders
}

/// The way back: what has to be there first, then the moves, then what is left over.
fn plan(steps: Vec<Step>, in_order: bool) -> Vec<Stage> {
    let places = Places::of(if in_order { &[] } else { &steps });
    let mut make = Vec::new();
    let mut inner: BTreeMap<usize, (Vec<Work>, Vec<Item>)> = BTreeMap::new();
    let mut moves = Vec::new();
    let mut outer: BTreeMap<usize, Vec<Work>> = BTreeMap::new();
    let mut names = Vec::new();
    let mut recycle = Vec::new();
    let mut restore = Vec::new();
    let mut drop = Vec::new();
    let mut dates = Vec::new();

    let folder = |act, Key(at): Key, entry: Entry| {
        let mut item = Item::new(Goal::Move, act, at, None, entry.name.clone());
        item.entry = entry;
        Work::Item(Box::new(item))
    };
    let to_bin = |Key(at): Key| {
        let name = at.file_name().unwrap_or_default();
        Item::new(Goal::Delete, Act::Recycle, at, None, name)
    };
    // Backwards: folders that went last have to be there first.
    for step in steps.into_iter().rev() {
        match step {
            Step::Made { at, .. }
            | Step::Restored { at, .. }
            | Step::Tree {
                at,
                from: None,
                top: true,
                ..
            } => {
                if is_below(&at.0, &places.copied) {
                    // It goes along with the folder.
                } else if is_below(&at.0, &places.moved) {
                    inner.entry(depth(&at.0)).or_default().1.push(to_bin(at));
                } else {
                    recycle.push(to_bin(at));
                }
            }
            Step::Tree {
                at: Key(at),
                from: Some(Key(from)),
                top: true,
                ..
            }
            | Step::Moved {
                from: Key(from),
                to: Key(at),
                ..
            } => {
                let (Some(folder), Some(name)) = (from.parent(), from.file_name()) else {
                    continue;
                };
                let work = |at: Location| {
                    let item = Item::new(Goal::Move, Act::Start, at, Some(folder.clone()), name);
                    Work::Item(Box::new(item))
                };
                if places.goes_back_with_its_folder(&at, &folder) {
                    // Only S3 needs to know the kind, and nothing there is undone.
                    let there = at.file_name();
                    let there = there.and_then(|name| folder.child(&name, Kind::File));
                    names.extend(there.map(work));
                } else if is_below(&at, &places.moved) {
                    inner.entry(depth(&at)).or_default().0.push(work(at));
                } else if is_below(&from, &places.homes) {
                    outer.entry(depth(&from)).or_default().push(work(at));
                } else {
                    moves.push(work(at));
                }
            }
            Step::Tree { .. } | Step::Had { .. } | Step::Lost { .. } | Step::InS3 => {}
            Step::Emptied {
                at,
                modified,
                created,
                attrs,
            } => {
                let entry = emptied_entry(modified, created, attrs);
                dates.push(folder(Act::DateFolder, at.clone(), entry.clone()));
                make.push(folder(Act::MakeFolder, at, entry));
            }
            Step::Refilled { at } => drop.push(folder(Act::DropFolder, at, Entry::folder(""))),
            Step::Recycled {
                from: Key(from),
                bin: Key(bin),
            } => {
                let name = from.file_name().unwrap_or_default();
                let mut item = Item::new(Goal::Move, Act::Restore, bin, None, name);
                item.root = Some(restore.len());
                item.to = Some(from);
                restore.push(item);
            }
        }
    }
    let batch = |items: Vec<Item>| match items.is_empty() {
        true => Vec::new(),
        false => vec![Work::Batch(items)],
    };
    let inner = inner.into_values().rev().map(|(mut works, items)| {
        works.extend(batch(items));
        (works, false)
    });
    let outer = outer.into_values().map(|works| (works, false));
    std::iter::once((make, true))
        .chain(inner)
        .chain([(moves, in_order)])
        .chain(outer)
        .chain([
            (names, true),
            (batch(recycle), false),
            (batch(restore), false),
            (drop, true),
            (dates, true),
        ])
        .filter(|(works, _)| !works.is_empty())
        .map(|(works, in_order)| Stage { works, in_order })
        .collect()
}

/// The folders that are taken back in one piece. When two chosen folders had the same name, the content of one is inside
/// the other, and has to come out before that goes or along with it.
#[derive(Default)]
struct Places {
    /// Copied, so they go to the bin.
    copied: HashSet<String>,
    /// Moved.
    moved: HashSet<String>,
    /// Where those came from.
    homes: HashSet<String>,
    /// Where each folder that the job made came from.
    origins: HashMap<String, String>,
}

impl Places {
    fn of(steps: &[Step]) -> Self {
        let mut places = Self::default();
        for step in steps {
            let (at, from, top) = match step {
                Step::Tree { at, from, top, .. } => (at, from.as_ref(), *top),
                Step::Moved {
                    from,
                    to,
                    is: Facts::Folder,
                } => (to, Some(from), true),
                _ => continue,
            };
            let at = at.0.folder_key();
            let from = from.map(|from| from.0.folder_key());
            match (&from, top) {
                (Some(from), true) => {
                    places.homes.insert(from.clone());
                    places.moved.insert(at.clone());
                }
                (None, true) => {
                    places.copied.insert(at.clone());
                }
                _ => {}
            }
            if let Some(from) = from {
                places.origins.insert(at, from);
            }
        }
        places
    }

    /// Whether something that got another name goes back to `home` anyway, with the folder it is in. Then only the name
    /// is left to do.
    fn goes_back_with_its_folder(&self, at: &Location, home: &Location) -> bool {
        at.parent()
            .and_then(|folder| self.origins.get(&folder.folder_key()))
            .is_some_and(|origin| *origin == home.folder_key())
    }
}

fn above(at: &Location) -> impl Iterator<Item = Location> {
    std::iter::successors(at.parent(), Location::parent)
}

fn depth(at: &Location) -> usize {
    above(at).count()
}

fn is_below(at: &Location, folders: &HashSet<String>) -> bool {
    !folders.is_empty() && above(at).any(|above| folders.contains(&above.folder_key()))
}
