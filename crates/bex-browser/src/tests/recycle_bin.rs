//! The row "Recycle Bin" in the navigation pane.

use std::sync::Arc;

use bex_core::{
    Location,
    error::{Error, Result},
    job::JobCtl,
    path::LocalPath,
};
use bex_platform::{
    App as Program, Changed, DragState, DropAnswer, DropEffects, DropEvent, MenuChoice, MenuTarget,
    OpenAs, Owner, Recyclable, RecycleBin, Recycled, Registration, Reply, Shell,
};
use parking_lot::Mutex;

use super::*;

/// Windows, as far as its Recycle Bin goes.
#[derive(Clone)]
struct Windows {
    disk: MemBackend,
    /// What it was asked for.
    asked: Arc<Mutex<Vec<String>>>,
    /// There is nothing in the bin.
    is_empty: bool,
}

impl Shell for Windows {
    fn open_recycle_bin(&self, reply: Reply<()>) {
        self.asked.lock().push("open".into());
        reply(Ok(()));
    }
    fn empty_recycle_bin(&self, _: Owner, reply: Reply<()>) {
        self.asked.lock().push("empty".into());
        reply(match self.is_empty {
            true => Err(ErrorKind::NotFound.into()),
            false => Ok(()),
        });
    }
    fn type_names(&self, _: Vec<Arc<str>>, _: Reply<Vec<(Arc<str>, Arc<str>)>>) {}
    fn on_types_changed(&self, _: Changed) -> Result<Registration> {
        Err(Error::unsupported())
    }
    fn apps_for(&self, _: Arc<str>, _: Reply<Vec<Program>>) {}
    fn open(&self, _: Owner, _: LocalPath, _: OpenAs, _: Reply<()>) {}
    fn shortcut_target(&self, _: LocalPath, _: Reply<LocalPath>) {}
    fn properties(&self, _: Owner, _: Vec<LocalPath>, _: Reply<()>) {}
    fn reveal_in_explorer(&self, _: LocalPath, _: Reply<()>) {}
    fn who_uses(&self, _: Vec<LocalPath>, _: Reply<Vec<String>>) {}
    fn prepare_menu(&self, _: MenuTarget) {}
    fn show_menu(&self, _: MenuTarget, _: i32, _: i32, _: bool, _: Reply<MenuChoice>) {}
}

impl RecycleBin for Windows {
    fn can_recycle(&self, _: &LocalPath) -> Result<Recyclable> {
        Ok(Recyclable::Yes)
    }
    fn recycle(&self, items: &[LocalPath], _: &JobCtl) -> Result<Vec<Recycled>> {
        let take = |item: &LocalPath| {
            self.asked.lock().push(item.display().into_owned());
            self.disk.delete(&Location::Local(item.clone()))?;
            Ok(item.clone())
        };
        let done = items.iter().map(|item| Recycled {
            from: item.clone(),
            result: take(item),
        });
        Ok(done.collect())
    }
    fn restore(&self, _: &[Recycled]) -> Result<Vec<Result<()>>> {
        Err(Error::unsupported())
    }
}

const ROW: &str = "nav.recyclebin";

impl Windows {
    fn fixture(cx: &mut TestAppContext, is_empty: bool) -> (Fixture, Self) {
        let disk = MemBackend::new();
        small(&disk);
        let windows = Self {
            disk: disk.clone(),
            asked: Arc::default(),
            is_empty,
        };
        let platform = Services {
            shell: Arc::new(windows.clone()),
            recycle_bin: Arc::new(windows.clone()),
            ..Services::fallback()
        };
        let f = Fixture::on(cx, r"C:\work", disk, platform, false);
        (f, windows)
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock())
    }
}

/// Drags files over the row and says what Windows hears. `drops`: and lets go.
fn drag(f: &mut Fixture, paths: &[&str], allowed: DropEffects, drops: bool) -> DropAnswer {
    let at = f.cx.debug_bounds(ROW).expect("the row").center();
    let scale = f.cx.update(|window, _| window.scale_factor());
    let state = DragState {
        x: f32::from(at.x * scale) as i32,
        y: f32::from(at.y * scale) as i32,
        ..DragState::default()
    };
    let paths = paths.iter().map(|path| LocalPath::parse(path).expect(path));
    let enter = DropEvent::Enter {
        paths: paths.collect(),
        allowed,
        state,
    };
    let last = match drops {
        true => DropEvent::Drop(state),
        false => DropEvent::Leave,
    };
    let mut tell = |event| {
        f.cx.update(|window, cx| crate::drops::dragged(event, window, cx))
    };
    let answer = tell(enter);
    tell(last);
    f.settle();
    answer
}

#[gpui::test]
fn the_row_opens_the_bin_and_stands_above_the_pins(cx: &mut TestAppContext) {
    let (mut f, windows) = Windows::fixture(cx, false);
    let mut top = |id| f.cx.debug_bounds(id).expect(id).top();
    assert!(top("nav.home") < top(ROW) && top(ROW) < top("nav.pinned"));
    f.press(ROW, MouseButton::Left);
    f.press(ROW, MouseButton::Middle);
    assert_eq!(windows.asked(), ["open", "open"]);
    assert_eq!(f.place(), r"C:\work", "the tab stays where it is");
    // With the keyboard. Nothing moves the row, and its menu has what a click does.
    f.click(3, Modifiers::none());
    f.keys("shift-f6 home down alt-shift-down enter");
    assert_eq!(windows.asked(), ["open"]);
    f.press(ROW, MouseButton::Right);
    assert!(!f.shows("menu.unpin") && !f.shows("menu.moveup"));
    f.press("menu.open", MouseButton::Left);
    assert_eq!(windows.asked(), ["open"]);
}

#[gpui::test]
fn words_open_it_too(cx: &mut TestAppContext) {
    let (mut f, windows) = Windows::fixture(cx, false);
    f.keys("ctrl-l");
    f.cx.simulate_input("recycle bin");
    f.keys("enter");
    for _ in 0..1000 {
        f.settle();
        if !windows.asked.lock().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(windows.asked(), ["open"]);
    f.keys("escape ctrl-shift-p");
    f.cx.simulate_input("recycle bin");
    f.keys("enter");
    assert_eq!(windows.asked(), ["open"]);
}

#[gpui::test]
fn windows_empties_it(cx: &mut TestAppContext) {
    for is_empty in [false, true] {
        let (mut f, windows) = Windows::fixture(cx, is_empty);
        f.press(ROW, MouseButton::Right);
        f.press("menu.emptyrecyclebin", MouseButton::Left);
        assert_eq!(windows.asked(), ["empty"]);
        assert_eq!(f.shows("status.result"), is_empty, "it says so");
        assert!(!f.shows("dialog.primary"));
    }
}

#[gpui::test]
fn files_dropped_on_it_are_deleted_as_with_the_key(cx: &mut TestAppContext) {
    let (mut f, windows) = Windows::fixture(cx, false);
    let (b, all) = (r"C:\work\b.txt", DropEffects::all());
    let to_bin = DropAnswer::new(DropEffects::MOVE, "Move to %1", "Recycle Bin");
    assert_eq!(drag(&mut f, &[b], all, false), to_bin);
    // Files that have to stay, a drive, nothing, and what is in the bin already.
    let stays = DropEffects::COPY | DropEffects::LINK;
    assert_eq!(drag(&mut f, &[b], stays, true), DropAnswer::NO);
    for paths in [&[r"C:\"][..], &[], &[r"C:\$RECYCLE.BIN\S-1-5\$RABCDEF.txt"]] {
        assert_eq!(drag(&mut f, paths, all, true), DropAnswer::NO);
    }
    assert!(windows.asked().is_empty());

    // Out of the list: it goes on at the next item.
    f.click(3, Modifiers::none());
    assert_eq!(f.selected(), ["b.txt"]);
    drag(&mut f, &[b], all, true);
    f.until("it is gone", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.snapshot.len() == 11 && listing.selection.len() == 1
    });
    assert_eq!(windows.asked(), [b]);
    assert_eq!(f.selected(), ["c.txt"]);

    // From elsewhere, with the question that Settings ask for.
    f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.confirm_recycle = true));
    f.settle();
    let two = [r"C:\work\d.txt", r"C:\work\e.txt"];
    drag(&mut f, &two, all, true);
    assert!(windows.asked().is_empty() && f.shows("dialog.primary"));
    f.keys("escape");
    assert!(!f.shows("dialog.primary") && windows.asked().is_empty());
    drag(&mut f, &two, all, true);
    f.press("dialog.primary", MouseButton::Left);
    f.until("they are gone", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.snapshot.len() == 9
    });
    assert_eq!(windows.asked(), two);
}
