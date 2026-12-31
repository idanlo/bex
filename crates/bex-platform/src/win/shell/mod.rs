//! Icons, thumbnails, and everything else that the shell of Windows does (windows-shell.md, sections 4 to 7).
//!
//! | Thread | Does | Ends |
//! | --- | --- | --- |
//! | `bex-shell` | Icons, type names, lists of programs; hears about changes | With Bex |
//! | `bex-shell-far` | Icons of what is on other computers; the pins of other programs | With Bex |
//! | `bex-thumbs`, two | Thumbnails | With Bex |
//! | `bex-thumbs-far`, two | Thumbnails of what is on other computers | With Bex |
//! | `bex-menu`, one per menu | The native context menu | After the command, or 30 s after it was prepared |
//! | `bex-open`, one per request | Opening, properties, showing in Explorer, the list of new items | When the last window on it is closed |
//!
//! Nothing here is ever called on the thread of the caller except to put a request in a queue, and no answer is given on
//! it. Icons and thumbnails have a time limit: a thread that takes longer than five seconds is left behind, its request
//! is answered, and what it hung on isn't asked again for a while ([`hangs`](crate::hangs)).

pub mod apartment;
mod bin;
mod bitmap;
mod choose;
mod connect;
pub mod events;
mod icons;
mod items;
mod launch;
mod menu;
mod neighbours;
mod quick_access;
mod reach;
mod templates;
mod thumbs;

use std::{
    fs::File,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
    vec::IntoIter,
};

use bex_core::{
    dir::Sort,
    error::{ErrorKind, Result},
    path::LocalPath,
};
use parking_lot::Mutex;

pub use thumbs::WindowsThumbnails;

use super::places::WindowsPlaces;
use crate::{
    App, Changed, ChosenFolder, FolderQuestion, IconOf, Icons, Image, KnownFolder, MenuChoice,
    MenuItem, MenuTarget, NewItem, OpenAs, OutsidePin, OutsidePins, Owner, PinSource, PinsVersion,
    Places, Registration, Reply, Shell,
    hangs::WaitsFor,
    pins,
    pool::{Answer, Lost, Pool, Turn},
    process,
};
use apartment::on_own_thread;
use icons::IconCache;

/// `bex-shell`. There is one, as there is one shell. An icon that takes longer than this comes from code that hangs.
static THREAD: LazyLock<Pool> = LazyLock::new(|| {
    Pool::with_idle_hook(
        "bex-shell",
        1,
        Duration::from_secs(5),
        Some(events::Window::open),
    )
});

/// `bex-shell-far`, for the icons of what is on other computers. While one of those doesn't answer, everything on this
/// one still gets its icon. Discs are treated the same, since they can take seconds to spin up.
static FAR: LazyLock<Pool> =
    LazyLock::new(|| Pool::new("bex-shell-far", 1, Duration::from_secs(5)));

static ICONS: LazyLock<IconCache> = LazyLock::new(IconCache::default);

static TEMPLATES: Mutex<Templates> = Mutex::new(Templates {
    all: None,
    round: 0,
});

struct Templates {
    all: Option<Vec<NewItem>>,
    /// Goes up when they are forgotten: what was being read then is out of date.
    round: u32,
}

/// Forgets what was learned about file types.
fn forget() {
    ICONS.clear();
    let mut templates = TEMPLATES.lock();
    templates.all = None;
    templates.round += 1;
}

/// Runs something on `bex-shell` and answers with what comes out.
fn ask<T: 'static>(
    turn: Turn,
    reply: Reply<T>,
    question: impl FnOnce() -> Result<T> + Send + 'static,
) {
    let answer = Answer::new(reply);
    let none = answer.clone();
    THREAD.post_or(
        turn,
        move || answer.send(question()),
        move |why| none.send(Err(why.error())),
    );
}

/// The pins of File Explorer or Clover ([`Places::outside_pins`]). Not on `bex-shell`, where the icons of the first folder
/// would wait: the first look at Quick access loads parts of the shell.
pub fn outside_pins(of: PinSource, known: Option<PinsVersion>, reply: Reply<Option<OutsidePins>>) {
    let answer = Answer::new(reply);
    let none = answer.clone();
    let read = move || match of {
        PinSource::Explorer => explorer_pins(known),
        PinSource::Clover => {
            let folder = WindowsPlaces
                .known_folder(KnownFolder::LocalAppData)
                .ok_or(ErrorKind::NotFound)?;
            pins::read_clover(&folder.to_path_buf(), known)
        }
    };
    FAR.post_or(
        Turn::First,
        move || answer.send(read()),
        move |why| none.send(Err(why.error())),
    );
}

/// Where Explorer keeps the folders and the recent files of Quick access, below `%APPDATA%`. The format is Explorer's own
/// business: only the dates are of interest here, to know when to ask Explorer again.
const QUICK_ACCESS_FILES: [&str; 2] = [
    r"Microsoft\Windows\Recent\AutomaticDestinations\f01b4d95cf55d32a.automaticDestinations-ms",
    r"Microsoft\Windows\Recent\AutomaticDestinations\5f7b5f1e01b83767.automaticDestinations-ms",
];

fn explorer_pins(known: Option<PinsVersion>) -> Result<Option<OutsidePins>> {
    // Before the question: what changes meanwhile then counts as new the next time.
    let version = WindowsPlaces
        .known_folder(KnownFolder::RoamingAppData)
        .and_then(|folder| {
            let version = |name| {
                let file = File::open(folder.to_path_buf().join(name)).ok()?;
                PinsVersion::of(&file).ok()
            };
            let versions = QUICK_ACCESS_FILES.iter().filter_map(version);
            versions.reduce(PinsVersion::with)
        });
    if version.is_some() && version == known {
        return Ok(None);
    }
    let start = Instant::now();
    let (folders, recents, tally) = quick_access::read()?;
    log::debug!(
        "{} pins in Explorer, {} recent files, {} frequent folders, {:?}",
        folders.len(),
        recents.files.len(),
        recents.folders.len(),
        start.elapsed()
    );
    let pin = |folder| OutsidePin {
        folder,
        name: None,
        group: None,
    };
    Ok(Some(OutsidePins {
        pins: folders.into_iter().map(pin).collect(),
        recents,
        version,
        note: tally.note(),
    }))
}

/// Runs something that may show a window, on a thread of its own.
fn act<T: 'static>(reply: Reply<T>, action: impl FnOnce() -> Result<T> + Send + 'static) {
    let answer = Answer::new(reply);
    on_own_thread("bex-open", move |_| answer.send(action()));
}

/// Drops something that may answer a request, which must not happen on the thread that asked.
fn drop_elsewhere(what: impl Send + 'static) {
    THREAD.post(Turn::First, move || drop(what));
}

/// How long naming types may keep icons waiting.
const SLICE: Duration = Duration::from_millis(10);

/// Finds the names of `left`, a few at a time. A folder of old logs can have thousands of "types", one per day.
fn name_types(
    turn: Turn,
    mut left: IntoIter<Arc<str>>,
    mut named: launch::TypeNames,
    answer: Answer<launch::TypeNames>,
) {
    let none = answer.clone();
    THREAD.post_or(
        turn,
        move || {
            let start = Instant::now();
            while start.elapsed() < SLICE {
                let Some(extension) = left.next() else {
                    return answer.send(Ok(named));
                };
                let name = ICONS.type_name(&extension);
                named.push((extension, name));
            }
            name_types(Turn::Last, left, named, answer);
        },
        move |why| none.send(Err(why.error())),
    );
}

/// Icons from the system image list.
pub struct WindowsIcons;

/// A request for an icon.
#[derive(Clone)]
struct Wanted {
    of: IconOf,
    size: u32,
    answer: Answer<Arc<Image>>,
}

impl Wanted {
    fn look_up(self) {
        let turn = match self.of {
            IconOf::Item(_) | IconOf::Program { .. } => Turn::Next,
            _ => Turn::First, // for many rows
        };
        let this = self.clone();
        THREAD.post_or(
            turn,
            move || {
                process::wait_for_first_frame();
                match ICONS.icon(&this.of, this.size, None) {
                    Some(icon) => this.answer.send(icon),
                    None => this.look_up_far(),
                }
            },
            move |why| self.give_up(why, None),
        );
    }

    fn look_up_far(self) {
        let this = self.clone();
        let waits = WaitsFor::default();
        let seen = waits.clone();
        FAR.post_or(
            Turn::Next,
            move || {
                if let Some(icon) = ICONS.icon(&this.of, this.size, Some(&waits)) {
                    this.answer.send(icon);
                }
            },
            move |why| self.give_up(why, seen.who()),
        );
    }

    /// An item that takes too long gets the icon of its type. `server` is who it waits for, if that is a server.
    fn give_up(self, why: Lost, server: Option<Arc<str>>) {
        match (&self.of, server) {
            (IconOf::Item(_), Some(server)) if why == Lost::Hangs => reach::SERVERS.add(server),
            (IconOf::Item(path), None) if why == Lost::Hangs && !ICONS.stuck.contains(path) => {
                ICONS.stuck.add(path);
            }
            _ => return self.answer.send(Err(why.error())),
        }
        self.look_up(); // which now leaves it alone
    }
}

impl Icons for WindowsIcons {
    fn icon(&self, of: IconOf, size: u32, reply: Reply<Arc<Image>>) {
        let answer = Answer::new(reply);
        Wanted { of, size, answer }.look_up();
    }

    fn clear(&self) {
        forget();
    }
}

/// The shell of Windows.
pub struct WindowsShell(menu::Menus);

impl WindowsShell {
    pub fn new() -> Self {
        Self(menu::Menus::new())
    }
}

impl Shell for WindowsShell {
    fn type_names(&self, extensions: Vec<Arc<str>>, reply: Reply<launch::TypeNames>) {
        let named = Vec::with_capacity(extensions.len());
        name_types(
            Turn::First,
            extensions.into_iter(),
            named,
            Answer::new(reply),
        );
    }

    fn apps_for(&self, extension: Arc<str>, reply: Reply<Vec<App>>) {
        ask(Turn::First, reply, move || launch::apps_for(&extension));
    }

    fn default_app(&self, extension: Arc<str>, reply: Reply<Option<String>>) {
        ask(Turn::First, reply, move || {
            Ok(launch::default_app(&extension))
        });
    }

    fn new_items(&self, reply: Reply<Vec<NewItem>>) {
        // Not on `bex-shell`: reading the registry and manifests takes a while, and icons would have to wait.
        act(reply, || {
            let round = {
                let templates = TEMPLATES.lock();
                if let Some(known) = &templates.all {
                    return Ok(known.clone());
                }
                templates.round
            };
            let all = templates::all(&ICONS);
            let mut templates = TEMPLATES.lock();
            if templates.round == round {
                templates.all = Some(all.clone());
            }
            Ok(all)
        });
    }

    fn open(&self, owner: Owner, path: LocalPath, how: OpenAs, reply: Reply<()>) {
        act(reply, move || launch::open(owner, &path, how, None));
    }

    fn open_in_list(
        &self,
        owner: Owner,
        path: LocalPath,
        how: OpenAs,
        sort: Sort,
        reply: Reply<()>,
    ) {
        act(reply, move || launch::open(owner, &path, how, Some(sort)));
    }

    fn shortcut_target(&self, shortcut: LocalPath, reply: Reply<LocalPath>) {
        act(reply, move || launch::shortcut_target(&shortcut));
    }

    fn properties(&self, owner: Owner, items: Vec<LocalPath>, reply: Reply<()>) {
        act(reply, move || launch::properties(owner, &items));
    }

    fn reveal_in_explorer(&self, path: LocalPath, reply: Reply<()>) {
        act(reply, move || launch::reveal(&path));
    }

    fn choose_folder(&self, owner: Owner, question: FolderQuestion, reply: Reply<ChosenFolder>) {
        act(reply, move || choose::choose_folder(owner, &question));
    }

    fn sign_in(&self, owner: Owner, place: LocalPath, reply: Reply<()>) {
        act(reply, move || connect::sign_in(owner, &place));
    }

    fn map_drive(&self, owner: Owner, reply: Reply<()>) {
        act(reply, move || connect::map_drive(owner));
    }

    fn disconnect(&self, drive: LocalPath, anyway: bool, reply: Reply<()>) {
        act(reply, move || connect::disconnect(&drive, anyway));
    }

    fn open_recycle_bin(&self, reply: Reply<()>) {
        act(reply, bin::open);
    }

    fn empty_recycle_bin(&self, owner: Owner, reply: Reply<()>) {
        act(reply, move || bin::empty(owner));
    }

    fn who_uses(&self, files: Vec<LocalPath>, reply: Reply<Vec<String>>) {
        act(reply, move || {
            let mut programs = Vec::new();
            for file in &files {
                for program in crate::FastOps::used_by(&super::file_ops::WindowsFileOps, file) {
                    if !programs.contains(&program.name) {
                        programs.push(program.name);
                    }
                }
            }
            Ok(programs)
        });
    }

    fn prepare_menu(&self, target: MenuTarget) {
        self.0.prepare(target);
    }

    fn show_menu(
        &self,
        target: MenuTarget,
        x: i32,
        y: i32,
        extended: bool,
        reply: Reply<MenuChoice>,
    ) {
        self.0.show(target, x, y, extended, reply);
    }

    fn menu_items(&self, target: MenuTarget, extended: bool, reply: Reply<Vec<MenuItem>>) {
        menu::list(target, extended, reply);
    }

    fn on_types_changed(&self, changed: Changed) -> Result<Registration> {
        let registration = events::listen(changed);
        THREAD.post(Turn::Last, || {}); // starts the thread, which then listens
        Ok(registration)
    }
}

#[cfg(test)]
mod tests;
