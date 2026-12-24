//! Icons, thumbnails, and everything else that the shell of Windows does (windows-shell.md, sections 4 to 7).
//!
//! | Thread | Does | Ends |
//! | --- | --- | --- |
//! | `bex-shell` | Icons, type names, lists of programs; hears about changes | With Bex |
//! | `bex-shell-far` | Icons of what is on other computers | With Bex |
//! | `bex-thumbs`, two | Thumbnails | With Bex |
//! | `bex-menu`, one per menu | The native context menu | After the command, or 30 s after it was prepared |
//! | `bex-open`, one per request | Opening, properties, showing in Explorer, the list of new items | When the last window on it is closed |
//!
//! Nothing here is ever called on the thread of the caller except to put a request in a queue.

pub mod apartment;
mod bitmap;
mod choose;
mod connect;
pub mod events;
mod icons;
mod items;
mod launch;
mod menu;
mod templates;
mod thumbs;

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use bex_core::{error::Result, path::LocalPath};
use parking_lot::Mutex;

pub use thumbs::WindowsThumbnails;

use crate::{
    App, Changed, ChosenFolder, FolderQuestion, IconOf, Icons, Image, MenuChoice, MenuItem,
    MenuTarget, NewItem, OpenAs, Owner, Registration, Reply, Shell,
    pool::{Answer, Pool, Turn},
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
/// one still gets its icon.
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
    THREAD.post(turn, move || answer.send(question()));
}

/// Runs something that may show a window, on a thread of its own.
fn act<T: 'static>(reply: Reply<T>, action: impl FnOnce() -> Result<T> + Send + 'static) {
    let answer = Answer::new(reply);
    on_own_thread("bex-open", move |_| answer.send(action()));
}

/// Icons from the system image list.
pub struct WindowsIcons;

impl Icons for WindowsIcons {
    fn icon(&self, of: IconOf, size: u32, reply: Reply<Arc<Image>>) {
        let turn = match of {
            IconOf::Item(_) => Turn::Next,
            _ => Turn::First, // for many rows
        };
        let answer = Answer::new(reply);
        THREAD.post(turn, move || match ICONS.icon(&of, size, false) {
            Some(icon) => answer.send(icon),
            None => FAR.post(Turn::Next, move || {
                if let Some(icon) = ICONS.icon(&of, size, true) {
                    answer.send(icon);
                }
            }),
        });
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
        ask(Turn::First, reply, move || {
            let name = |extension: Arc<str>| {
                let name = ICONS.type_name(&extension);
                (extension, name)
            };
            Ok(extensions.into_iter().map(name).collect())
        });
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
        act(reply, move || launch::open(owner, &path, how));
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

    fn who_uses(&self, files: Vec<LocalPath>, reply: Reply<Vec<String>>) {
        act(reply, move || {
            let mut programs = Vec::new();
            for file in &files {
                for program in crate::FastOps::used_by(&super::file_ops::WindowsFileOps, file) {
                    if !programs.contains(&program) {
                        programs.push(program);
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
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn answer<T: Send + 'static>(ask: impl FnOnce(Reply<T>)) -> Result<T> {
        let (tx, rx) = channel();
        ask(Box::new(move |result| {
            let _ = tx.send(result);
        }));
        rx.recv_timeout(Duration::from_secs(30)).expect("no answer")
    }

    #[test]
    fn icons_have_the_size_that_was_asked_for() {
        for size in [16, 20, 24, 32, 48, 256] {
            for of in [
                IconOf::Extension("txt".into()),
                IconOf::Folder,
                IconOf::Item(LocalPath::parse(r"C:\Windows\explorer.exe").unwrap()),
            ] {
                let icon = answer(|reply| WindowsIcons.icon(of.clone(), size, reply)).unwrap();
                assert_eq!((icon.width, icon.height), (size, size), "{of:?}");
                assert_eq!(icon.pixels.len() as u32, size * size * 4);
                assert!(icon.pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
                let again = answer(|reply| WindowsIcons.icon(of.clone(), size, reply)).unwrap();
                assert!(Arc::ptr_eq(&icon, &again), "{of:?}");
            }
        }
    }

    #[test]
    fn an_item_that_is_gone_gets_the_icon_of_its_type() {
        let gone = IconOf::Item(LocalPath::parse(r"C:\no such folder\a.exe").unwrap());
        let gone = answer(|reply| WindowsIcons.icon(gone, 16, reply)).unwrap();
        let class = IconOf::Extension("exe".into());
        let class = answer(|reply| WindowsIcons.icon(class, 16, reply)).unwrap();
        assert!(Arc::ptr_eq(&gone, &class));
    }

    #[test]
    fn the_menu_of_a_file_and_what_can_be_made() {
        let shell = WindowsShell::new();
        let file = LocalPath::parse(r"C:\Windows\win.ini").unwrap();
        let target = MenuTarget::Items(vec![file]);
        let items = answer(|reply| shell.menu_items(target, false, reply)).unwrap();
        for verb in ["copy", "properties"] {
            assert!(
                items.iter().any(|item| item.verb.as_deref() == Some(verb)),
                "{verb}"
            );
        }
        let new = answer(|reply| shell.new_items(reply)).unwrap();
        assert!(new.iter().any(|item| &*item.extension == "zip"));
        assert!(new.iter().all(|item| &*item.extension != "lnk"));
    }
}
