//! Drives that come and go, folders that return, and Home.

use std::collections::HashMap;

use bex_core::{Location, dir::Notice, error::Result, path::LocalPath};
use bex_platform::{
    Changed, Drive, DriveKind, IconOf, KnownFolder, OutsidePins, PinSource, PinsVersion, Places,
    Registration, Reply, VolumeInfo, WatchEvent, Watcher,
};
use bex_ui::IconSource;
use parking_lot::Mutex;

use super::*;
use crate::{shared::Shared, tips::Part};

type OnEvent = Arc<dyn Fn(WatchEvent) + Send + Sync>;

/// Watches the disk in memory. The test says what has changed.
#[derive(Clone)]
pub(super) struct Watching {
    disk: MemBackend,
    folders: Arc<Mutex<Vec<(LocalPath, OnEvent)>>>,
}

impl Watcher for Watching {
    fn watch(
        &self,
        folder: &LocalPath,
        on_event: Box<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<Registration> {
        if self.disk.stat(&Location::Local(folder.clone())).is_err() {
            on_event(WatchEvent::Gone);
            return Ok(Registration::new(|| {}));
        }
        let on_event: OnEvent = on_event.into();
        self.folders.lock().push((folder.clone(), on_event.clone()));
        let folders = self.folders.clone();
        Ok(Registration::new(move || {
            folders
                .lock()
                .retain(|(_, other)| !Arc::ptr_eq(other, &on_event));
        }))
    }
}

impl Watching {
    pub(super) fn is_on(&self, folder: &str) -> bool {
        let folders = self.folders.lock();
        folders
            .iter()
            .any(|(watched, _)| watched.to_string() == folder)
    }

    fn tell(&self, folder: &str, event: WatchEvent) {
        let folders = self.folders.lock().clone();
        for (watched, on_event) in folders {
            if watched.to_string() == folder {
                on_event(event.clone());
            }
        }
    }

    fn added(&self, folder: &str, name: &str) {
        self.tell(
            folder,
            WatchEvent::Changed(vec![Notice::Added(name.into())]),
        );
    }
}

/// The drives that the test says there are.
#[derive(Clone, Default)]
pub(super) struct Drives {
    /// A small letter: Windows remembers the drive, and it is not connected.
    letters: Arc<Mutex<Vec<char>>>,
    /// Of 100 GB, on each of them. `None`: they don't answer.
    free: Arc<Mutex<Option<u64>>>,
    changed: Arc<Mutex<Option<Changed>>>,
    /// The folder of the person who is signed in. Windows always has one, and most tests don't care.
    pub(super) profile: Arc<Mutex<Option<LocalPath>>>,
    pub(super) downloads: Arc<Mutex<Option<LocalPath>>>,
    /// What File Explorer and Clover say. Neither is there without it.
    pub(super) outside: Arc<Mutex<HashMap<PinSource, Result<OutsidePins>>>>,
}

impl Drives {
    pub(super) fn set(&self, letters: &str) {
        *self.letters.lock() = letters.chars().collect();
        let changed = self.changed.lock().clone();
        if let Some(changed) = changed {
            changed();
        }
    }
}

impl Places for Drives {
    fn known_folder(&self, which: KnownFolder) -> Option<LocalPath> {
        if which == KnownFolder::Profile {
            return self.profile.lock().clone();
        }
        if which == KnownFolder::Downloads {
            return self.downloads.lock().clone();
        }
        (which == KnownFolder::Documents).then(|| LocalPath::parse(r"C:\work").expect("a path"))
    }

    fn drives(&self) -> Vec<Drive> {
        let drive = |letter: &char| Drive {
            root: LocalPath::parse(&format!(r"{}:\", letter.to_ascii_uppercase())).expect("a path"),
            kind: match letter.to_ascii_uppercase() {
                'E' => DriveKind::Removable,
                'N' | 'L' => DriveKind::Network,
                _ => DriveKind::Fixed,
            },
            remote: letter.eq_ignore_ascii_case(&'L').then(|| {
                let share =
                    r"\\fileserver.example.com\projects\2026\north\\u{5E6}\u{5D5}\u{5D5}\u{5EA}";
                LocalPath::parse(share).expect("a path")
            }),
            label: None,
            connected: letter.is_ascii_uppercase(),
        };
        self.letters.lock().iter().map(drive).collect()
    }

    fn volume_info(&self, _: &LocalPath) -> Result<VolumeInfo> {
        let free = (*self.free.lock()).ok_or(ErrorKind::Offline)?;
        Ok(VolumeInfo {
            total: 100 << 30,
            free: free << 30,
            ..VolumeInfo::default()
        })
    }

    fn on_drives_changed(&self, changed: Changed) -> Result<Registration> {
        *self.changed.lock() = Some(changed);
        Ok(Registration::new(|| {}))
    }

    fn outside_pins(
        &self,
        of: PinSource,
        _: Option<PinsVersion>,
        reply: Reply<Option<OutsidePins>>,
    ) {
        let pins = self.outside.lock().get(&of).cloned();
        reply(pins.unwrap_or(Err(ErrorKind::NotFound.into())).map(Some));
    }
}

/// A window with drives and a disk that is watched.
pub(super) fn world(
    cx: &mut TestAppContext,
    folder: &str,
    letters: &str,
    ahead: bool,
    fill: impl FnOnce(&MemBackend),
) -> (Fixture, Watching, Drives) {
    let disk = MemBackend::new();
    fill(&disk);
    let watching = Watching {
        disk: disk.clone(),
        folders: Arc::default(),
    };
    let drives = Drives::default();
    drives.set(letters);
    let mut platform = Services::fallback();
    platform.watcher = Arc::new(watching.clone());
    platform.places = Arc::new(drives.clone());
    let f = Fixture::on(cx, folder, disk, platform, ahead);
    (f, watching, drives)
}

fn says(tab: &FilesTab, cx: &gpui::App) -> Option<String> {
    let listing = tab.listing.as_ref()?;
    crate::messages::message(listing, tab.slow, None, cx).map(|message| message.text)
}

impl Fixture {
    fn message_text(&mut self) -> Option<String> {
        self.tab.read_with(&self.cx, says)
    }

    fn until_rows(&mut self, names: &[&str]) {
        for _ in 0..2000 {
            self.settle();
            if self.message_text().is_none() && self.names() == names {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{:?} never becomes {names:?}", self.names());
    }

    fn until_message(&mut self, text: &str) {
        for _ in 0..2000 {
            self.settle();
            if self.message_text().as_deref() == Some(text) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{:?} never becomes {text:?}", self.message_text());
    }

    /// The name of what is selected on Home or This PC.
    fn thing(&mut self) -> Option<String> {
        self.tab.read_with(&self.cx, |tab, cx| {
            let selection = tab.selection(cx);
            let item = selection.items().first().cloned()?;
            Some(item.location.to_string())
        })
    }

    pub(super) fn press(&mut self, id: &'static str, button: MouseButton) {
        let bounds = self.cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
        self.cx
            .simulate_mouse_down(bounds.center(), button, Modifiers::none());
        self.settle();
        self.cx
            .simulate_mouse_up(bounds.center(), button, Modifiers::none());
        self.settle();
    }

    pub(super) fn shows(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }
}

#[gpui::test]
fn a_folder_that_returns_is_followed_again(cx: &mut TestAppContext) {
    let sub = r"C:\work\sub";
    let (mut f, watching, _) = world(cx, sub, "C", false, |disk| {
        disk.add_file(&at(r"C:\work\sub\one"), vec![]);
    });
    assert_eq!(f.names(), ["one"]);
    f.disk.delete(&at(r"C:\work\sub\one")).expect("deleted");
    f.disk.delete(&at(sub)).expect("deleted");
    watching.tell(sub, WatchEvent::Gone);
    f.until_message("\u{201C}sub\u{201D} isn't here any more.");
    assert!(watching.is_on(r"C:\work"), "it is waited for");
    watching.added(r"C:\work", "other");
    f.settle();
    f.disk.add_file(&at(r"C:\work\sub\two"), vec![]);
    watching.added(r"C:\work", "sub");
    f.until_rows(&["two"]);
    assert!(!watching.is_on(r"C:\work"), "nobody waits any more");
    f.disk.add_file(&at(r"C:\work\sub\three"), vec![]);
    watching.added(sub, "three");
    f.until_rows(&["three", "two"]);
}

#[gpui::test]
fn a_stick_that_is_pulled_out(cx: &mut TestAppContext) {
    let photos = r"E:\photos";
    let (mut f, watching, drives) = world(cx, photos, "CE", false, |disk| {
        disk.add_dir(&at(r"C:\work"));
        disk.add_file(&at(r"E:\photos\beach.jpg"), vec![]);
    });
    assert_eq!(f.names(), ["beach.jpg"]);
    f.disk.refuse(&at(photos), Some(ErrorKind::NotFound));
    watching.tell(photos, WatchEvent::Gone);
    drives.set("C");
    f.until_message("USB Drive (E:) was removed.");
    assert!(f.shows("files.message.action:0"));
    f.disk.refuse(&at(photos), None);
    drives.set("CE");
    f.until_rows(&["beach.jpg"]);
    assert_eq!(f.message_text(), None);
    f.disk.add_file(&at(r"E:\photos\city.jpg"), vec![]);
    watching.added(photos, "city.jpg");
    f.until_rows(&["beach.jpg", "city.jpg"]);
    // Home takes its place when it is asked for.
    f.disk.refuse(&at(photos), Some(ErrorKind::NotFound));
    watching.tell(photos, WatchEvent::Gone);
    drives.set("C");
    f.until_message("USB Drive (E:) was removed.");
    f.press("files.message.action:0", MouseButton::Left);
    assert_eq!(f.place(), "Home");
}

/// Nothing may find rows that are not on the screen any more, and all of it is back with the share.
#[gpui::test]
fn a_share_that_goes_away_takes_its_rows_along(cx: &mut TestAppContext) {
    let team = r"N:\team";
    let (mut f, watching, _) = world(cx, team, "CN", false, |disk| {
        for name in ["plans", "photos"] {
            disk.add_dir(&at(&format!(r"N:\team\{name}")));
        }
        disk.add_file(&at(r"N:\team\notes.txt"), vec![0; 10]);
    });
    f.click(1, Modifiers::none());
    assert_eq!(f.selected(), ["plans"]);
    let was_there = f.row(0);
    f.keys("f2"); // a name that is being typed goes too
    assert!(f.shows("files.rename"));

    f.disk.refuse(&at(team), Some(ErrorKind::Offline));
    watching.tell(team, WatchEvent::Gone);
    f.until_message("Can't reach Network Drive (N:).");
    f.settle();
    let nothing = |f: &mut Fixture| {
        let (tab, cx) = (f.tab.clone(), &f.cx);
        let (selected, changeable, renames) = tab.read_with(cx, |tab, cx| {
            let changeable = tab.changeable().is_some();
            (tab.selection(cx).count, changeable, tab.renaming.is_some())
        });
        assert_eq!((selected, changeable, renames), (0, false, false));
        assert_eq!(f.place(), r"N:\team");
        assert!(f.status().is_empty());
    };
    nothing(&mut f);
    f.keys("down enter p space ctrl-a shift-end enter");
    nothing(&mut f);

    // It is read again when the tab hears of the network, or now and then for a while.
    f.disk.refuse(&at(team), None);
    f.tab.read_with(&f.cx, |tab, _| tab.seek_again());
    f.until_rows(&["photos", "plans", "notes.txt"]);
    assert_eq!(f.selected(), ["plans"], "as it was left");

    f.disk.refuse(&at(team), Some(ErrorKind::Offline));
    watching.tell(team, WatchEvent::Gone);
    f.until_message("Can't reach Network Drive (N:).");
    for count in 1..=2 {
        let down = MouseDownEvent {
            position: was_there,
            button: MouseButton::Left,
            click_count: count,
            ..Default::default()
        };
        f.cx.simulate_event(down);
        let up = MouseUpEvent {
            position: was_there,
            button: MouseButton::Left,
            click_count: count,
            ..Default::default()
        };
        f.cx.simulate_event(up);
        f.settle();
    }
    nothing(&mut f);
}

/// The folder behind a letter of `subst` is still there without the letter, and so is whoever watches it.
#[gpui::test]
fn a_letter_that_is_taken_away(cx: &mut TestAppContext) {
    let (mut f, _, drives) = world(cx, r"S:\", "CS", false, |disk| {
        disk.add_file(&at(r"S:\one"), vec![]);
        disk.add_file(&at(r"C:\two"), vec![]);
    });
    assert_eq!(f.names(), ["one"]);
    f.disk.refuse(&at(r"S:\"), Some(ErrorKind::NotFound));
    drives.set("C");
    f.until_message("Local Disk (S:) was removed.");
    f.disk.refuse(&at(r"S:\"), None);
    drives.set("CS");
    f.until_rows(&["one"]);
    drives.set("CSE");
    f.until_rows(&["one"]);
}

/// The scroll bars go with the rows.
#[gpui::test]
fn a_message_has_no_scroll_bar(cx: &mut TestAppContext) {
    let photos = r"E:\photos";
    let (mut f, watching, drives) = world(cx, photos, "CE", false, |disk| {
        for number in 0..200 {
            disk.add_file(&at(&format!(r"E:\photos\{number}.jpg")), vec![]);
        }
    });
    assert!(f.shows("files.scroll"));
    f.disk.refuse(&at(photos), Some(ErrorKind::NotFound));
    watching.tell(photos, WatchEvent::Gone);
    drives.set("C");
    f.until_message("USB Drive (E:) was removed.");
    f.settle();
    assert!(!f.shows("files.scroll"));
    f.disk.refuse(&at(photos), None);
    drives.set("CE");
    f.until("the photos are back", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.snapshot.len() == 200)
    });
    assert!(f.shows("files.scroll"));
    // Everything in it is deleted.
    for number in 0..200 {
        let photo = at(&format!(r"E:\photos\{number}.jpg"));
        f.disk.delete(&photo).expect("deleted");
    }
    watching.tell(photos, WatchEvent::Changed(vec![Notice::Rescan]));
    f.until_message("This folder is empty.");
    f.settle();
    assert!(!f.shows("files.scroll"));
}

#[gpui::test]
fn what_is_gone_is_named(cx: &mut TestAppContext) {
    let (mut f, ..) = world(cx, r"C:\work", "CN", false, small);
    f.until("the drives are known", |_| true);
    let says = |f: &mut Fixture, place: &str, code: u32| {
        f.cx.update(|_, cx| {
            let places = crate::shared::Shared::of(cx).places.read(cx);
            let error = bex_core::error::Error::from_windows(code);
            crate::messages::failed(&at(place), &error, places).text
        })
    };
    let drive = "Can't reach Network Drive (N:).";
    for (place, code) in [
        (r"N:\", 67),
        (r"N:\team", 67),
        (r"N:\", 3),
        (r"N:\team", 64),
    ] {
        assert_eq!(says(&mut f, place, code), drive, "{place} {code}");
    }
    let folder = "\u{201C}team\u{201D} isn't here any more.";
    for place in [r"N:\team", r"C:\team", r"\\files01\drops\team"] {
        assert_eq!(says(&mut f, place, 3), folder, "{place}");
    }
    let server = r"Can't reach \\files01.";
    assert_eq!(says(&mut f, r"\\files01\drops\team", 53), server);
    let share = r"Can't reach \\files01\drops.";
    assert_eq!(says(&mut f, r"\\files01\drops\team", 67), share);
}

#[gpui::test]
fn free_space_is_asked_for_again(cx: &mut TestAppContext) {
    let (mut f, _, drives) = world(cx, r"C:\work", "C", false, small);
    let free = |f: &mut Fixture, wanted: Option<&str>| {
        for _ in 0..2000 {
            f.settle();
            let free = f.cx.update(|_, cx| {
                let places = crate::shared::Shared::of(cx).places.read(cx);
                let space = places.drives().first()?.space.clone();
                space.map(|space| space.free.to_string())
            });
            if free.as_deref() == wanted {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("it never says {wanted:?}");
    };
    free(&mut f, None);
    // An operation has ended.
    *drives.free.lock() = Some(44);
    let tab = f.tab.clone();
    f.cx.update(|window, cx| tab.update(cx, |tab, cx| tab.new_folder(window, cx)));
    free(&mut f, Some("44.0 GB free"));
    // The window comes to the front.
    *drives.free.lock() = Some(45);
    f.cx.deactivate_window();
    f.settle();
    free(&mut f, Some("44.0 GB free"));
    f.cx.update(|window, _| window.activate_window());
    free(&mut f, Some("45.0 GB free"));
    // It doesn't answer any more, so nobody knows.
    *drives.free.lock() = None;
    f.cx.deactivate_window();
    f.cx.update(|window, _| window.activate_window());
    free(&mut f, None);
}

#[gpui::test]
fn the_first_folder_is_read_before_the_window(cx: &mut TestAppContext) {
    let (mut f, watching, _) = world(cx, r"C:\work", "C", true, small);
    assert_eq!(f.names().len(), 12);
    let lists = f.disk.calls(Op::List);
    assert_eq!(lists, 1, "and only once");
    f.disk.add_file(&at(r"C:\work\new"), vec![]);
    watching.added(r"C:\work", "new");
    f.until("the new file is there", |tab| {
        let listing = tab.listing.as_ref();
        listing.is_some_and(|listing| listing.snapshot.len() == 13)
    });
}

#[gpui::test]
fn a_name_that_is_cut_is_told_in_full(cx: &mut TestAppContext) {
    let long = "x".repeat(300);
    let (mut f, ..) = world(cx, r"C:\work", "C", false, |disk| {
        disk.add_file(&at(&format!(r"C:\work\{long}")), vec![0; 2000]);
        disk.add_file(&at(r"C:\work\short"), vec![]);
    });
    let tip = |f: &mut Fixture, row: usize, part: Part| {
        let tab = f.tab.clone();
        f.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| {
                let slot = tab.ready()?.snapshot.slot(row)?;
                let bounds = tab.row_bounds(row)?;
                let at = tab.part_at(bounds.origin + point(px(10.), px(5.)), window, cx);
                let bounds = at.map_or(bounds, |(_, _, bounds)| bounds);
                tab.tip_text(row, slot, part, bounds, window, cx)
            })
        })
    };
    let short = tip(&mut f, 0, Part::Name).expect("a tooltip");
    assert!(short.starts_with("Type: "), "{short}");
    let cut = tip(&mut f, 1, Part::Name).expect("a tooltip");
    assert!(
        cut.starts_with(&long) && cut.contains("Size: 1.95 KB"),
        "{cut}"
    );
    assert_eq!(tip(&mut f, 1, Part::Size).as_deref(), Some("2,000 bytes"));
    // It comes when the pointer has rested, and goes with the next move.
    let at = f.row(0);
    f.cx.simulate_mouse_move(at, None, Modifiers::none());
    f.settle();
    assert!(!f.shows("tooltip"));
    f.cx.scheduler().advance_clock(Duration::from_millis(1100));
    f.settle();
    assert!(f.shows("tooltip"));
    let away = at + point(px(500.), px(300.));
    f.cx.simulate_mouse_move(away, None, Modifiers::none());
    f.settle();
    f.cx.scheduler().advance_clock(Duration::from_millis(500));
    f.settle();
    assert!(!f.shows("tooltip"));
}

/// Home with the drives C:, D: and E:, and `C:\work` as Documents.
fn home(cx: &mut TestAppContext) -> (Fixture, Drives) {
    let (mut f, _, drives) = world(cx, r"C:\work", "CDE", false, |disk| {
        small(disk);
        disk.add_dir(&at(r"D:\"));
        disk.add_dir(&at(r"E:\"));
    });
    f.cx.update(|_, cx| {
        AppState::update(cx, |state| {
            state.file_opened(&at(r"C:\work\a.txt"), bex_core::entry::Time::now());
        });
    });
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(Location::Home, None, cx)));
    f.settle();
    (f, drives)
}

#[gpui::test]
fn home_keeps_what_is_selected(cx: &mut TestAppContext) {
    let (mut f, drives) = home(cx);
    assert_eq!(f.place(), "Home");
    assert_eq!(f.status(), ["3 drives", "1 pinned", "1 recent file"]);
    f.keys("down right");
    assert_eq!(f.thing().as_deref(), Some(r"D:\"));
    assert_eq!(f.status()[3], "1 item selected");
    f.keys("enter");
    f.loaded();
    assert_eq!(f.place(), r"D:\");
    f.navigate(NavigateTo::Back);
    assert_eq!(f.thing().as_deref(), Some(r"D:\"), "as it was left");
    // Another drive in front of it changes nothing.
    drives.set("ACDE");
    f.until("the drive is there", |_| true);
    assert_eq!(f.thing().as_deref(), Some(r"D:\"));
    // A click beside the tiles clears.
    let page = f.cx.debug_bounds("files").expect("a page");
    let empty = point(page.center().x, page.bottom() - px(10.));
    f.cx.simulate_click(empty, Modifiers::none());
    f.settle();
    assert_eq!(f.thing(), None);
    // The start of a name finds it, also of a recent file.
    f.keys("a . t");
    assert_eq!(f.thing().as_deref(), Some(r"C:\work\a.txt"));
}

#[gpui::test]
fn home_has_menus_and_sections_that_close(cx: &mut TestAppContext) {
    let (mut f, _) = home(cx);
    f.press("home.drive:D", MouseButton::Right);
    assert_eq!(f.thing().as_deref(), Some(r"D:\"));
    for id in ["menu", "menu.open", "menu.properties", "menu.pin"] {
        assert!(f.shows(id), "{id}");
    }
    f.keys("escape");
    assert!(!f.shows("menu"));
    f.keys("shift-f10");
    assert!(f.shows("menu"), "with the keyboard too");
    f.keys("escape");
    // Closed, a section is out of the way of the keyboard too, and stays closed.
    f.press("home.drives", MouseButton::Left);
    assert!(!f.shows("home.drive:D") && f.shows("home.drives"));
    assert_eq!(f.thing(), None);
    f.keys("down");
    assert_eq!(f.thing().as_deref(), Some(r"C:\work"));
    let state = f.cx.update(|_, cx| AppState::store(cx).get());
    assert_eq!(state.closed_sections, ["home.drives"]);
    f.press("home.drives", MouseButton::Left);
    assert!(f.shows("home.drive:D"));
}

/// Two items with one id share a press, and a click on either is lost: that was so for "Settings" beside "Open in File
/// Explorer".
#[gpui::test]
fn every_item_of_see_more_can_be_clicked(cx: &mut TestAppContext) {
    let (mut f, _) = home(cx);
    let window = f.workbench.clone();
    let entries = f.cx.update(|window, cx| {
        let scope = Workbench::of(window, cx).map(|w| w.read(cx).command_scope(window, cx));
        crate::commands::more_menu(&scope.expect("a workbench"), cx)
    });
    let ids: Vec<_> = entries
        .iter()
        .filter_map(|entry| match entry {
            MenuEntry::Item(item) => Some(item.id().to_string()),
            _ => None,
        })
        .collect();
    assert!(ids.iter().any(|id| id == "fileexplorer"), "{ids:?}");
    let different: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(different.len(), ids.len(), "{ids:?}");

    f.press("commands.more", MouseButton::Left);
    // Settings.
    f.press("menu.open", MouseButton::Left);
    assert!(!f.shows("menu"));
    let title = window.read_with(&f.cx, |workbench, cx| {
        workbench.active_tab().map(|tab| tab.title(cx).to_string())
    });
    assert_eq!(title.as_deref(), Some("Settings"));
}

/// The same as in the navigation pane.
#[gpui::test]
fn a_network_drive_on_home_can_be_disconnected(cx: &mut TestAppContext) {
    let (mut f, drives) = home(cx);
    drives.set("CDN");
    f.until("the drive is there", |_| true);
    f.press("home.drive:N", MouseButton::Right);
    assert!(f.shows("menu.disconnect"));
    // That is for what is in its folders.
    assert!(f.shows("menu.copypath") && !f.shows("menu.copynetworkpath"));
    f.keys("escape");
    f.press("home.drive:D", MouseButton::Right);
    assert!(f.shows("menu.open") && !f.shows("menu.disconnect"));
}

/// "Copy network path" is in every menu of such a drive and in no other, and needs nothing but the list of drives.
#[gpui::test]
fn what_is_on_a_network_drive_has_a_path_for_others(cx: &mut TestAppContext) {
    let (mut f, _, drives) = world(cx, r"L:\a b", "CLN", false, |disk| {
        for folder in [r"L:\a b", r"N:\x", r"C:\work", r"\\nas\team"] {
            disk.add_file(&at(&format!(r"{folder}\one.txt")), vec![]);
            disk.add_dir(&at(&format!(r"{folder}\sub")));
        }
    });
    let entry = "menu.copynetworkpath";
    let share = drives.drives().remove(1).remote.expect("a share");
    let share = format!(r"{}\a b", share.display());
    let copied = |f: &mut Fixture| {
        let (reply, text) = futures::channel::oneshot::channel();
        f.cx.update(|_, cx| {
            let clipboard = &Shared::of(cx).services.platform.clipboard;
            clipboard.text(Box::new(move |text| _ = reply.send(text)));
        });
        let text = futures::executor::block_on(text).expect("an answer");
        text.expect("no error").unwrap_or_default()
    };
    // The folder itself, one thing in it, and several.
    f.keys("shift-f10");
    f.press(entry, MouseButton::Left);
    assert_eq!(copied(&mut f), share);
    f.keys("down shift-f10");
    f.press(entry, MouseButton::Left);
    assert_eq!(copied(&mut f), format!(r"{share}\sub"));
    f.keys("ctrl-a shift-f10");
    f.press(entry, MouseButton::Left);
    // Without quotation marks: File Explorer's address bar opens no path that has them.
    let both = format!("{share}\\sub\n{share}\\one.txt");
    assert_eq!(copied(&mut f), both);

    // The drive goes while its menu is open.
    f.keys("shift-f10");
    drives.set("CN");
    f.settle();
    f.press(entry, MouseButton::Left);
    assert_eq!(copied(&mut f), both);
    assert!(f.shows("status.result"));

    for (folder, is_there) in [
        (r"N:\x", true),
        (r"L:\a b", false),
        (r"C:\work", false),
        (r"\\nas\team", false),
    ] {
        let tab = f.tab.clone();
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(folder), None, cx)));
        f.loaded();
        for keys in ["shift-f10", "ctrl-a shift-f10"] {
            f.keys(keys);
            assert!(f.shows("menu.copypath"), "{folder}");
            assert_eq!(f.shows(entry), is_there, "{folder}");
            f.keys("escape");
        }
    }
}

#[test]
fn a_refused_sign_in_is_told_in_plain_words() {
    let refused = |code, text| {
        crate::network::why(&bex_core::error::Error::from_windows(code).with_text(text))
    };
    assert_eq!(
        refused(1326, "The user name or password is incorrect."),
        "Windows says: The user name or password is incorrect. (0x8007052E)"
    );
    let other_user = refused(1219, "Multiple connections to a server");
    assert!(
        other_user
            .starts_with("This PC is already connected to that server with another user name"),
        "{other_user}"
    );
}

/// Which picture an icon shows.
fn id_of(icon: IconSource) -> gpui::ImageId {
    match icon {
        IconSource::Image(image) => image.id,
        IconSource::Glyph(name) => panic!("{name:?} instead of a picture"),
    }
}

#[gpui::test]
fn a_drive_that_is_connected_is_no_longer_crossed_out(cx: &mut TestAppContext) {
    let (mut f, drives) = home(cx);
    // Windows' picture of a network drive, and the one of a drive that is not connected.
    let picture = |f: &mut Fixture, connected| {
        let source = f.cx.update(|_, cx| {
            let shared = Shared::of(cx);
            let (icons, places) = (shared.icons.clone(), shared.places.clone());
            let size = (16. * places.read(cx).scale()).round() as u32;
            let of = IconOf::NetworkDrive { connected };
            icons.update(cx, |icons, _| icons.get(of, size)).source()
        });
        id_of(source)
    };
    let icon = |f: &mut Fixture| id_of(f.tab.read_with(&f.cx, |tab, cx| tab.icon(cx)));
    let nothing = picture(&mut f, true);
    let (mut plain, mut crossed_out) = (nothing, nothing);
    for _ in 0..4000 {
        (plain, crossed_out) = (picture(&mut f, true), picture(&mut f, false));
        if plain != nothing && crossed_out != nothing {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
        f.settle();
    }
    assert!(plain != nothing && crossed_out != nothing && plain != crossed_out);
    drives.set("CDl");
    f.until("the drive is there", |_| true);
    let tab = f.tab.clone();
    let go = |f: &mut Fixture, to: &str| {
        let to = at(to);
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(to, None, cx)));
        f.settle();
    };
    go(&mut f, r"L:\");
    assert_eq!(icon(&mut f), crossed_out);
    drives.set("CDL");
    f.until("the drive is connected", |_| true);
    assert_eq!(icon(&mut f), plain);
    // Its folders look like folders, whatever their server says.
    go(&mut f, r"L:\team");
    assert_ne!(icon(&mut f), plain);
}

#[gpui::test]
fn a_long_name_on_home_keeps_the_letter_of_its_drive(cx: &mut TestAppContext) {
    let (mut f, drives) = home(cx);
    drives.set("CDl");
    f.until("the drive is there", |_| true);
    let pinned = f.cx.update(|_, cx| {
        let drive = at(r"L:\");
        crate::pins::set_pinned(&drive, true, cx);
        let pins = Shared::of(cx).places.read(cx).pinned();
        let pin = pins.iter().find(|pin| pin.location.is_same(&drive));
        format!("home.pinned:{}", pin.expect("a pin").id)
    });
    let pinned_letter = format!("{pinned}.letter");
    // GPUI wants names that stay.
    let tiles: [(&'static str, &'static str); 2] = [
        ("home.drive:L", "home.drive:L.letter"),
        (pinned.leak(), pinned_letter.leak()),
    ];
    for scale in [1., 1.5, 2.25] {
        f.cx.update(|_, cx| {
            let look = bex_ui::SystemLook {
                text_scale: scale,
                ..bex_ui::SystemLook::default()
            };
            bex_ui::Theme::set_system(look, cx);
        });
        f.settle();
        f.settle();
        for (tile, letter) in tiles {
            let tile = f.cx.debug_bounds(tile).expect("a tile");
            let letter = f.cx.debug_bounds(letter).expect("a letter");
            assert!(letter.size.width > px(0.));
            assert_eq!(letter.intersect(&tile), letter, "text {scale}");
            assert!(letter.right() > tile.right() - px(20.), "it uses the room");
        }
    }
}

#[gpui::test]
fn home_can_be_searched(cx: &mut TestAppContext) {
    let (mut f, _) = home(cx);
    let hint = f.tab.read_with(&f.cx, |tab, cx| tab.search_hint(cx));
    assert_eq!(hint.as_deref(), Some("Search Home"));
    let search = |f: &mut Fixture, text: Option<&str>| {
        let tab = f.tab.clone();
        f.cx.update(|window, cx| tab.update(cx, |tab, cx| tab.search(text, window, cx)));
        f.settle();
    };
    search(&mut f, Some("WORK"));
    assert_eq!(f.status(), ["1 result"]);
    assert!(!f.shows("home.drive:D"));
    f.keys("down");
    assert_eq!(f.thing().as_deref(), Some(r"C:\work"));
    search(&mut f, None);
    assert!(f.shows("home.drive:D"));
}

/// Tab leads from the list to the buttons in front of it, and Enter and Space press them instead of opening a file.
#[gpui::test]
fn the_buttons_of_a_message_with_the_keyboard(cx: &mut TestAppContext) {
    let work = r"C:\work";
    let (mut f, watching, _) = world(cx, work, "C", false, |disk| {
        disk.add_file(&at(r"C:\work\notes.txt"), vec![0; 10]);
    });
    f.click(0, Modifiers::none());
    for key in ["enter", "space"] {
        f.disk.refuse(&at(work), Some(ErrorKind::AccessDenied));
        watching.tell(work, WatchEvent::Gone);
        f.until_message("You don't have permission to open this folder.");
        f.keys("tab");
        let on_button = |f: &mut Fixture| {
            let tab = f.tab.clone();
            f.cx.update(|window, cx| tab.read(cx).message_stops[0].is_focused(window))
        };
        assert!(on_button(&mut f), "{key}");
        f.disk.refuse(&at(work), None);
        f.keys(key);
        f.until_rows(&["notes.txt"]);
        // The keyboard is in the list again, and not nowhere.
        let tab = f.tab.clone();
        let is_in_list =
            f.cx.update(|window, cx| tab.read(cx).focus_handle.is_focused(window));
        assert!(is_in_list, "{key}");
    }
}
