//! What is in a folder that things are copied into, from one listing of it.
//!
//! To learn that a name is taken, an item tries to create its file, asks what is there, and whether that is the item
//! itself. On a disk that is nothing. On a share it is several questions to the server for each file, and fifteen thousand
//! of them took a minute before anybody was asked anything. So when a few names in one folder were taken, the folder is
//! listed once, and the others are compared with that.
//!
//! It only makes the question come sooner. Before a file is replaced, [`check_old`](Inner::check_old) looks at that file
//! again, and a name that the listing doesn't have is tried like any other.

use std::{
    collections::HashMap,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use bex_core::{entry::Entry, location::Location, name::Name};
use parking_lot::Mutex;

use crate::{
    job::Inner,
    request::OnConflict,
    work::{Act, Goal, Item, Naming},
};

/// So many names have to be taken in a folder before it is listed. Mostly none is.
const CLASHES: usize = 4;
/// A listing is believed for so long, or for [`LONGER`] times what it took. After that others may have changed the folder.
const FRESH: Duration = Duration::from_secs(10);
const LONGER: u32 = 5;
/// One answer of a server lists about this many names, and one file costs several answers. A folder with more names than
/// this for each item of the job takes longer to list than it saves.
const NAMES_PER_ITEM: u64 = 1000;
/// The least and the most names that are listed, whatever the job is.
const NAMES: (usize, usize) = (20_000, 500_000);

/// The folders of one job in which names were taken, by [`Location::folder_key`].
pub(crate) type There = Mutex<HashMap<String, Arc<Folder>>>;

#[derive(Default)]
pub(crate) struct Folder {
    clashes: AtomicUsize,
    /// Whoever needs it while it is being listed waits.
    listed: Mutex<Option<Listed>>,
}

struct Listed {
    until: Instant,
    /// By [`case_key`](bex_core::name::NameRef::case_key). `None` where two names differ in nothing else. Empty if the
    /// folder couldn't be listed, or has too many names.
    names: HashMap<Name, Option<Entry>>,
    /// Folders that things come from, and whether each is another one than this. Then nothing in it is the same item as
    /// something here.
    others: HashMap<String, bool>,
}

impl Inner {
    /// Notes that a name was taken in the folder an item goes into.
    pub(crate) fn clashed(&self, item: &Item) {
        if let Some(into) = item.into.as_ref().filter(|into| into.local().is_some()) {
            let mut there = self.there.lock();
            let folder = there.entry(into.folder_key()).or_default();
            folder.clashes.fetch_add(1, Relaxed);
        }
    }

    /// Everything in this folder is done.
    pub(crate) fn forget_there(&self, folder: &Location) {
        self.there.lock().remove(&folder.folder_key());
    }

    /// The file that has the name of an item, if that is known without asking about this one file. Once for each item:
    /// what is done after that depends on what is there now.
    pub(crate) fn known_there(&self, item: &mut Item, target: &Location) -> Option<Entry> {
        let is_plain = matches!(item.goal, Goal::Copy | Goal::Move)
            && matches!(item.act, Act::Copy | Act::Rename)
            && item.naming == Naming::AsIs
            && !item.may_replace()
            && !item.twin
            && !item.entry.attrs.is_link()
            && !item.entry.kind.is_container();
        if std::mem::replace(&mut item.looked, true) || !is_plain {
            return None;
        }
        let into = item.into.as_ref()?;
        let folder = self.there.lock().get(&into.folder_key())?.clone();
        // Whether a file is left out because of its date is not for a listing to say: for a file with several names it
        // can be an old date.
        if self.state.lock().on_conflict == OnConflict::ReplaceOlder {
            return None;
        }
        let mut listed = folder.listed.lock();
        if listed.as_ref().is_some_and(|it| it.until < Instant::now()) {
            *listed = None;
            folder.clashes.store(0, Relaxed);
        }
        if folder.clashes.load(Relaxed) < CLASHES {
            return None;
        }
        let listed = listed.get_or_insert_with(|| self.list_there(item, into));
        let name = target.file_name()?;
        let old = listed.names.get(&name.as_ref().case_key())?.clone()?;
        if old.attrs.is_link() || old.kind.is_container() {
            return None;
        }
        let (from, to) = (item.from.parent()?, into.local()?);
        let is_other = || {
            let from = from.local()?;
            let same = from.is_same(to) || self.tools.fast.is_same(from, to).ok()?;
            Some(!same)
        };
        // S3 and archives are somewhere else in any case.
        let is_other = from.local().is_none()
            || *(listed.others.entry(from.folder_key()))
                .or_insert_with(|| is_other().unwrap_or(false));
        is_other.then_some(old)
    }

    fn list_there(&self, item: &Item, into: &Location) -> Listed {
        let began = Instant::now();
        let most = {
            let mut state = self.state.lock();
            state.lists_names = true;
            let items = self.ctl.stats.read().items_total;
            let items = items.max(state.results.len() as u64);
            (items.saturating_mul(NAMES_PER_ITEM) as usize).clamp(NAMES.0, NAMES.1)
        };
        let mut names = HashMap::new();
        let mut is_complete = false;
        if let Some(to) = item.sides.as_ref().and_then(|sides| sides.to.as_ref()) {
            let listed = to.list(into, self.cancel_flag(), &mut |batch| {
                for entry in batch {
                    let key = entry.name.as_ref().case_key();
                    let twice = names.contains_key(&key);
                    names.insert(key, (!twice).then_some(entry));
                }
                match names.len() > most || self.ctl.is_cancelled() {
                    true => ControlFlow::Break(()),
                    false => ControlFlow::Continue(()),
                }
            });
            is_complete = listed.is_ok() && names.len() <= most;
        }
        if !is_complete {
            names = HashMap::new();
        }
        self.state.lock().lists_names = false;
        let took = began.elapsed();
        log::debug!("listed {} names in {took:?} to compare with", names.len());
        Listed {
            until: Instant::now() + FRESH.max(took * LONGER),
            names,
            others: HashMap::new(),
        }
    }
}
