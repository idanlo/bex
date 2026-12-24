//! Taking a job back, by its journal.
//!
//! First everything is checked. If anything has changed since, nothing is done: half an undo is worse than none. Then
//! it runs like any other job, with progress and a journal of its own, which is what redo goes by.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use bex_core::{
    backend::Backend,
    entry::Entry,
    error::{Error, ErrorKind, Result},
    location::Location,
};

use crate::{
    job::Inner,
    journal::{Content, Facts, Key, Record, Step, emptied_entry},
    pool::{Stage, Work},
    request::{JobKind, Problem, ProblemKind},
    work::{Act, Goal, Item},
};

impl Inner {
    /// Checks a journal and plans the way back.
    pub fn plan_undo(self: &Arc<Self>, record: Record) {
        let steps = match record.read() {
            Ok(steps) => steps,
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

    /// Nothing was undone. When something has changed it never will be, and the record goes. Everything else can be over
    /// in a minute: a server that is away, a file that is open.
    fn give_up(self: &Arc<Self>, at: Location, error: Error) {
        let kind = match error.kind() {
            ErrorKind::Changed => ProblemKind::Changed,
            ErrorKind::NotFound if self.has_its_disk(&at) => ProblemKind::Changed,
            ErrorKind::NotFound | ErrorKind::Offline => ProblemKind::ConnectionLost,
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
                    if self.content(&at.0).map_err(|e| (at.0.clone(), e))? != *has {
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
                | Step::Lost { .. } => {}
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

    fn content(&self, at: &Location) -> Result<Content> {
        let mut content = Content::default();
        let backend = self.backend(at)?;
        backend.list(at, self.cancel_flag(), &mut |batch| {
            for entry in batch {
                content.add(entry.name.as_bytes(), Facts::of(&entry));
            }
            std::ops::ControlFlow::Continue(())
        })?;
        Ok(content)
    }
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
            Step::Tree { .. } | Step::Had { .. } | Step::Lost { .. } => [None, None],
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
    let mut make = Vec::new();
    let mut moves = Vec::new();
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
            } => recycle.push(to_bin(at)),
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
                let mut item = Item::new(Goal::Move, Act::Start, at, Some(folder), name);
                item.root = Some(moves.len());
                moves.push(Work::Item(Box::new(item)));
            }
            Step::Tree { .. } | Step::Had { .. } | Step::Lost { .. } => {}
            Step::Emptied {
                at,
                modified,
                attrs,
            } => {
                let entry = emptied_entry(modified, attrs);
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
    [
        (make, true),
        (moves, in_order),
        (batch(recycle), false),
        (batch(restore), false),
        (drop, true),
        (dates, true),
    ]
    .into_iter()
    .filter(|(works, _)| !works.is_empty())
    .map(|(works, in_order)| Stage { works, in_order })
    .collect()
}
