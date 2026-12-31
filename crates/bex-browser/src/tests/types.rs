//! What a list shows before Windows has answered: names of types, and icons.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use bex_core::{
    dir::{Sort, SortBy},
    error::Result,
    path::LocalPath,
};
use bex_platform::{
    App as Program, Changed, Drive, DriveKind, IconOf, Icons, Image, KnownFolder, MenuChoice,
    MenuTarget, NewContent, NewItem, OpenAs, Owner, Places, Registration, Reply, Shell, VolumeInfo,
};
use bex_ui::{IconName, IconSource};
use parking_lot::Mutex;

use super::*;
use crate::shared::Shared;

type Asked = Vec<(IconOf, Reply<Arc<Image>>)>;
type Opened = Vec<(String, Option<Sort>)>;

/// Windows, as far as types go. The test decides what it answers, and when.
#[derive(Clone, Default)]
struct Windows {
    /// Put before the extension: "Old TXT". Empty: nothing changed yet.
    word: Arc<Mutex<&'static str>>,
    types: Arc<Mutex<Vec<String>>>,
    changed: Arc<Mutex<Option<Changed>>>,
    icons: Arc<Mutex<Asked>>,
    /// Pictures differ in their size.
    pictures: Arc<AtomicUsize>,
    /// Which files were opened, and the order of the list around them.
    opened: Arc<Mutex<Opened>>,
    /// What the "New" menu offers.
    new: Arc<Mutex<Vec<NewItem>>>,
    /// The programs that every type can be opened with.
    apps: Arc<Mutex<Vec<Program>>>,
}

impl Shell for Windows {
    fn type_names(&self, asked: Vec<Arc<str>>, reply: Reply<Vec<(Arc<str>, Arc<str>)>>) {
        let word = *self.word.lock();
        self.types
            .lock()
            .extend(asked.iter().map(|e| e.to_string()));
        let name = |e: Arc<str>| (e.clone(), format!("{word} {e}").into());
        reply(Ok(asked.into_iter().map(name).collect()));
    }
    fn on_types_changed(&self, changed: Changed) -> Result<Registration> {
        *self.changed.lock() = Some(changed);
        Ok(Registration::new(|| {}))
    }
    fn new_items(&self, reply: Reply<Vec<NewItem>>) {
        reply(Ok(self.new.lock().clone()));
    }
    fn apps_for(&self, _: Arc<str>, reply: Reply<Vec<Program>>) {
        reply(Ok(self.apps.lock().clone()));
    }
    fn open(&self, _: Owner, path: LocalPath, _: OpenAs, _: Reply<()>) {
        self.opened.lock().push((path.display().to_string(), None));
    }
    fn open_in_list(&self, _: Owner, path: LocalPath, _: OpenAs, sort: Sort, _: Reply<()>) {
        let opened = (path.display().to_string(), Some(sort));
        self.opened.lock().push(opened);
    }
    fn shortcut_target(&self, _: LocalPath, _: Reply<LocalPath>) {}
    fn properties(&self, _: Owner, _: Vec<LocalPath>, _: Reply<()>) {}
    fn reveal_in_explorer(&self, _: LocalPath, _: Reply<()>) {}
    fn who_uses(&self, _: Vec<LocalPath>, _: Reply<Vec<String>>) {}
    fn prepare_menu(&self, _: MenuTarget) {}
    fn show_menu(&self, _: MenuTarget, _: i32, _: i32, _: bool, _: Reply<MenuChoice>) {}
}

impl Icons for Windows {
    fn icon(&self, of: IconOf, _: u32, reply: Reply<Arc<Image>>) {
        self.icons.lock().push((of, reply));
    }
    fn clear(&self) {}
}

/// `C:` in this computer and `Z:` on another one.
#[derive(Default)]
struct TwoDrives(Mutex<Option<Changed>>);

impl Places for TwoDrives {
    fn known_folder(&self, _: KnownFolder) -> Option<LocalPath> {
        None
    }
    fn drives(&self) -> Vec<Drive> {
        let drive = |root, kind| Drive {
            root: LocalPath::parse(root).expect("a path"),
            kind,
            remote: None,
            label: None,
            connected: true,
        };
        vec![
            drive(r"C:\", DriveKind::Fixed),
            drive(r"Z:\", DriveKind::Network),
        ]
    }
    fn volume_info(&self, _: &LocalPath) -> Result<VolumeInfo> {
        Err(ErrorKind::Offline.into())
    }
    fn on_drives_changed(&self, changed: Changed) -> Result<Registration> {
        *self.0.lock() = Some(changed);
        Ok(Registration::new(|| {}))
    }
}

impl Windows {
    fn fixture(cx: &mut TestAppContext, folder: &str, disk: MemBackend) -> (Fixture, Self) {
        Self::with_places(cx, folder, disk, Services::fallback().places)
    }

    fn with_places(
        cx: &mut TestAppContext,
        folder: &str,
        disk: MemBackend,
        places: Arc<dyn Places>,
    ) -> (Fixture, Self) {
        let windows = Self::default();
        *windows.word.lock() = "Old";
        let platform = Services {
            shell: Arc::new(windows.clone()),
            icons: Arc::new(windows.clone()),
            places,
            ..Services::fallback()
        };
        (Fixture::on(cx, folder, disk, platform, false), windows)
    }

    /// The single files whose icons were asked for and have not come.
    fn files(&self) -> Vec<String> {
        let icons = self.icons.lock();
        let files = icons.iter().filter(|(of, _)| is_file(of));
        let name = |(of, _): &(IconOf, _)| match of {
            IconOf::Item(path) => path.file_name().map(|name| name.display().into_owned()),
            _ => None,
        };
        files.filter_map(name).collect()
    }

    /// Answers what was asked for, each with another picture.
    fn answer(&self, which: impl Fn(&IconOf) -> bool) {
        let all = std::mem::take(&mut *self.icons.lock());
        let (now, later): (Asked, Asked) = all.into_iter().partition(|(of, _)| which(of));
        self.icons.lock().extend(later);
        for (_, reply) in now {
            let width = self.pictures.fetch_add(1, Relaxed) as u32 + 2;
            let pixels = vec![9; width as usize * 4];
            reply(Ok(Arc::new(Image {
                width,
                height: 1,
                pixels,
            })));
        }
    }
}

/// A file in the list, and none of the places at the side.
fn is_file(of: &IconOf) -> bool {
    let IconOf::Item(path) = of else {
        return false;
    };
    path.file_name()
        .is_some_and(|name| !name.extension().is_empty())
}

impl Fixture {
    fn type_names(&mut self) -> Vec<String> {
        self.listing(|listing| {
            let rows = listing.snapshot.rows(0..listing.snapshot.len());
            rows.map(|item| item.file_type.name.to_string()).collect()
        })
    }

    /// The pictures of the rows, by their width.
    fn pictures(&mut self) -> Vec<i32> {
        let tab = self.tab.clone();
        let rows = self.cx.update(|_, cx| {
            tab.update(cx, |tab, cx| {
                let listing = tab.listing.as_ref().expect("a folder");
                let (first, last) = crate::keys::visible_rows(listing);
                let end = listing.snapshot.len().min(last + 1);
                tab.prepare(std::slice::from_ref(&(first..end)), cx)
            })
        });
        let width = |icon| match icon {
            IconSource::Image(image) => image.size(0).width.0,
            IconSource::Glyph(name) => panic!("{name:?} instead of a picture"),
        };
        rows.iter().map(|row| width(row.icon.source())).collect()
    }

    fn let_pass(&mut self, time: Duration) {
        self.cx.scheduler().advance_clock(time);
        self.settle();
    }
}

#[gpui::test]
fn names_of_types_stay_until_windows_changes_them(cx: &mut TestAppContext) {
    let disk = MemBackend::new();
    small(&disk);
    disk.add_file(&at(r"C:\work\sub\b.txt"), "");
    disk.add_file(&at(r"C:\work\sub\c.pdf"), "");
    let (mut f, windows) = Windows::fixture(cx, r"C:\work", disk);
    f.until("the type has its name", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let row = listing.snapshot.row(2);
        row.is_some_and(|item| &*item.file_type.name == "Old txt")
    });
    assert_eq!(*windows.types.lock(), ["txt"]);
    let go = |f: &mut Fixture, to: &str| {
        let (tab, to) = (f.tab.clone(), at(to));
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(to, None, cx)));
        f.loaded();
    };
    go(&mut f, r"C:\work\sub");
    assert_eq!(f.type_names()[0], "Old txt", "from the first moment");
    f.until("the new one too", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let row = listing.snapshot.row(1);
        row.is_some_and(|item| &*item.file_type.name == "Old pdf")
    });
    assert_eq!(*windows.types.lock(), ["txt", "pdf"], "only what is new");

    // Another program is there for all of them. The open folder follows, and so does the next one.
    let kept = |f: &mut Fixture| f.tab.read_with(&f.cx, |tab, _| tab.shelf.items());
    assert!(kept(&mut f) > 0, "C:\\work is there for Back");
    *windows.word.lock() = "New";
    let changed = windows.changed.lock().clone().expect("somebody listens");
    changed();
    f.settle();
    assert_eq!(kept(&mut f), 0, "it has the old names");
    f.until("the open folder has the new names", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let mut rows = listing.snapshot.rows(0..2);
        rows.all(|item| item.file_type.name.starts_with("New "))
    });
    go(&mut f, r"C:\work");
    assert_eq!(f.type_names()[2], "New txt");
    assert_eq!(windows.types.lock()[2..], ["txt", "pdf"]);
}

#[gpui::test]
fn programs_never_look_like_folders(cx: &mut TestAppContext) {
    let disk = MemBackend::new();
    disk.add_dir(&at(r"C:\tools\sub"));
    for name in ["a.exe", "b.lnk", "c.txt", "d.exe"] {
        disk.add_file(&at(&format!(r"C:\tools\{name}")), "");
    }
    disk.add_dir(&at(r"C:\more\sub"));
    for name in ["e.exe", "f.lnk"] {
        disk.add_file(&at(&format!(r"C:\more\{name}")), "");
    }
    let (mut f, windows) = Windows::fixture(cx, r"C:\tools", disk);
    let tab = f.tab.clone();
    windows.answer(|of| *of == IconOf::Folder);
    f.settle();
    let folder = f.pictures()[0];
    assert!(folder > 1);
    assert_eq!(f.pictures(), [folder, 1, 1, 1, 1], "nothing yet");
    // Rows that are made now, when the icon of folders is known.
    let to_more = at(r"C:\more");
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(to_more, None, cx)));
    f.loaded();
    assert_eq!(f.pictures(), [folder, 1, 1], "still nothing");
    f.navigate(NavigateTo::Back);
    // The icons of their types take the place, also of rows that are drawn already.
    windows.answer(|of| !is_file(of));
    f.settle();
    let stand_ins = f.pictures();
    assert_eq!(stand_ins[1], stand_ins[4], "both are programs");
    assert!(stand_ins[1..].iter().all(|&own| own > 1 && own != folder));
    // Here nobody waits for anything.
    assert_eq!(windows.files().len(), 5);
    windows.answer(is_file);
    f.settle();
    let own = f.pictures();
    assert_ne!(own[1], own[4]);
    assert_eq!((own[0], own[3]), (stand_ins[0], stand_ins[3]));
}

#[gpui::test]
fn icons_on_a_server_are_fetched_for_rows_that_stay(cx: &mut TestAppContext) {
    let disk = MemBackend::new();
    for number in 0..200 {
        disk.add_file(&at(&format!(r"\\nas\tools\{number}.exe")), "");
    }
    let (mut f, windows) = Windows::fixture(cx, r"\\nas\tools", disk);
    windows.answer(|of| !is_file(of));
    f.settle();
    assert!(windows.files().is_empty(), "the server is not asked");
    let of_type = f.pictures()[0];
    assert!(of_type > 1, "the icon of all programs");

    // Passing by costs nothing.
    f.let_pass(Duration::from_millis(100));
    f.keys("end");
    f.let_pass(Duration::from_millis(150));
    assert!(windows.files().is_empty());
    f.let_pass(Duration::from_millis(60));
    let first = windows.files();
    assert_eq!(first.len(), 2, "a few at a time");
    assert!(first.iter().all(|name| name.starts_with('1')), "{first:?}");

    // What comes is drawn together.
    let drawn = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = drawn.clone();
    let _follow = f.cx.update(|_, cx| {
        let icons = Shared::of(cx).icons.clone();
        cx.observe(&icons, move |_, _| count.set(count.get() + 1))
    });
    let rows = f.pictures().len();
    for _ in 0..4 {
        windows.answer(is_file);
        f.settle();
    }
    assert_eq!(drawn.get(), 0);
    f.let_pass(Duration::from_millis(100));
    assert_eq!(drawn.get(), 1);
    let own = f.pictures().iter().filter(|&&own| own != of_type).count();
    // One of the eight is in the row that is cut off at the top.
    assert_eq!(own, 7);

    // The person has gone on: what was still to be fetched is not.
    f.keys("home");
    windows.answer(is_file);
    f.settle();
    assert!(windows.files().is_empty());
    f.let_pass(Duration::from_millis(250));
    for _ in 0..rows {
        windows.answer(is_file);
        f.settle();
    }
    assert!(f.pictures().iter().all(|&own| own != of_type), "all came");

    // And those at the end as well, when it is back there.
    f.keys("end");
    f.let_pass(Duration::from_millis(250));
    for _ in 0..rows {
        windows.answer(is_file);
        f.settle();
    }
    assert!(f.pictures().iter().all(|&own| own != of_type), "all came");
    assert!(drawn.get() <= 6, "drawn {} times", drawn.get());
    f.let_pass(Duration::from_secs(10));
    assert!(windows.files().is_empty(), "nothing goes on by itself");
}

/// Bex starts in a folder with a letter, and Windows says only later which letters are network drives.
#[gpui::test]
fn a_letter_may_be_a_server_until_the_drives_are_known(cx: &mut TestAppContext) {
    for (folder, is_far) in [(r"Z:\tools", true), (r"C:\tools", false)] {
        let disk = MemBackend::new();
        for number in 0..10 {
            disk.add_file(&at(&format!(r"{folder}\{number}.exe")), "");
        }
        small(&disk);
        let drives = Arc::new(TwoDrives::default());
        let (mut f, windows) = Windows::with_places(cx, r"C:\work", disk, drives.clone());
        let tab = f.tab.clone();
        f.cx.update(|_, cx| {
            let places = Shared::of(cx).places.clone();
            places.update(cx, |places, _| places.forget_drives());
            tab.update(cx, |tab, cx| tab.go(at(folder), None, cx));
        });
        f.loaded();
        assert_eq!(f.pictures().len(), 10);
        assert!(windows.files().is_empty(), "{folder} may be on a server");
        let changed = drives.0.lock().clone().expect("somebody listens");
        changed();
        f.settle();
        // Here they are asked for at once, and there only for rows that stay.
        assert_eq!(windows.files().len(), if is_far { 0 } else { 10 });
        f.let_pass(Duration::from_millis(210));
        assert_eq!(windows.files().len(), if is_far { 2 } else { 10 });
    }
}

/// `%TEMP%` can be written like that. What Bex makes there is found only if tab and list are in one place.
#[gpui::test]
fn a_short_name_leaves_the_tab_and_its_list_in_one_place(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        for folder in [r"C:\LONGFO~1", r"C:\Long Folder Name"] {
            disk.add_file(&at(&format!(r"{folder}\sub\thing.txt")), "");
        }
        disk.edit(&at(r"C:\LONGFO~1"), |entry| {
            entry.name = "Long Folder Name".into();
        });
    });
    let backends =
        f.cx.update(|_, cx| Shared::of(cx).services.backends.clone());
    let places = Services::fallback().places;
    f.cx.update(|_, cx| bex_workbench::init_addresses(backends, places, cx));
    f.keys("ctrl-l");
    f.cx.simulate_input(r"C:\LONGFO~1\sub");
    f.keys("enter");
    f.until("the folder is open", |tab| {
        *tab.place() != at(r"C:\work") && tab.listing.is_some()
    });
    f.loaded();
    for _ in 0..100 {
        f.let_pass(Duration::from_millis(10));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(f.place(), r"C:\Long Folder Name\sub");
    let listed = f.listing(|listing| listing.location().to_string());
    assert_eq!(listed, r"C:\Long Folder Name\sub");
}

/// The window tells it, whichever crate shows the folder.
#[gpui::test]
fn a_typed_path_gets_the_names_of_the_disk(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.add_dir(&at(r"C:\Team\Plans\Next"));
        disk.add_file(&at(r"C:\Team\Plans\Next\a.txt"), "");
    });
    let backends =
        f.cx.update(|_, cx| Shared::of(cx).services.backends.clone());
    let places = Services::fallback().places;
    f.cx.update(|_, cx| bex_workbench::init_addresses(backends, places, cx));
    f.keys("ctrl-l");
    f.cx.simulate_input(r"c:\TEAM\plans\next");
    f.keys("enter");
    for _ in 0..2000 {
        f.let_pass(Duration::from_millis(10));
        std::thread::sleep(Duration::from_millis(1));
        if f.place() == r"C:\Team\Plans\Next" {
            break;
        }
    }
    assert_eq!(f.place(), r"C:\Team\Plans\Next");
    f.until("the items have it too", |tab| {
        let snapshot = &tab.listing.as_ref().expect("a folder").snapshot;
        let first = snapshot.slot(0).and_then(|slot| snapshot.location_of(slot));
        first == Some(at(r"C:\Team\Plans\Next\a.txt"))
    });
    f.navigate(NavigateTo::Back);
    assert_eq!(f.place(), r"C:\work");
    f.navigate(NavigateTo::Forward);
    assert_eq!(f.place(), r"C:\Team\Plans\Next");
}

#[gpui::test]
fn the_new_menu_has_the_icons_of_windows_before_it_opens(cx: &mut TestAppContext) {
    let disk = MemBackend::new();
    small(&disk);
    let (mut f, windows) = Windows::fixture(cx, r"C:\work", disk);
    let item = |extension: &str| NewItem {
        extension: extension.into(),
        type_name: extension.into(),
        file_name: format!("New.{extension}"),
        content: NewContent::Empty,
    };
    *windows.new.lock() = vec![item("docx"), item("zip")];
    windows.answer(|_| true); // the icon of any file is here, and must not stand in for the others
    let of = |extension: &str| IconOf::Extension(extension.into());
    let shown = |f: &mut Fixture, of: IconOf| {
        let tab = f.tab.clone();
        f.cx.update(|_, cx| {
            let scale = tab.read(cx).scale;
            crate::context_menu::new_icon(&of, IconName::Appearance, scale, cx)
        })
    };
    let drawn = IconSource::from(IconName::Appearance);
    let asked = |windows: &Windows| {
        let icons = windows.icons.lock();
        let types = icons.iter().filter_map(|(of, _)| match of {
            IconOf::Extension(extension) => Some(extension.to_string()),
            _ => None,
        });
        let mut types: Vec<_> = types.filter(|e| e == "docx" || e == "zip").collect();
        types.sort();
        types
    };
    assert!(shown(&mut f, of("docx")) == drawn);
    assert!(asked(&windows).is_empty());

    f.let_pass(Duration::from_secs(2));
    assert_eq!(asked(&windows), ["docx", "zip"], "without opening the menu");
    assert!(shown(&mut f, of("docx")) == drawn, "not that of any file");
    windows.answer(|icon| *icon == of("docx"));
    f.settle();
    assert!(matches!(shown(&mut f, of("docx")), IconSource::Image(_)));
    assert!(matches!(
        shown(&mut f, IconOf::Folder),
        IconSource::Image(_)
    ));

    // Windows has none, or had too much to do.
    let refuse = |error: ErrorKind| {
        let all = std::mem::take(&mut *windows.icons.lock());
        for (_, reply) in all {
            reply(Err(error.into()));
        }
    };
    refuse(ErrorKind::Cancelled);
    f.settle();
    assert_eq!(asked(&windows), ["zip"], "once more");
    refuse(ErrorKind::NotFound);
    f.settle();
    assert!(shown(&mut f, of("zip")) == drawn);
    assert!(asked(&windows).is_empty());

    // Another program opens them now.
    let changed = windows.changed.lock().clone().expect("somebody listens");
    changed();
    f.settle();
    assert_eq!(asked(&windows), ["docx", "zip"]);
}

#[gpui::test]
fn programs_come_with_their_icons_which_are_kept(cx: &mut TestAppContext) {
    let disk = MemBackend::new();
    small(&disk);
    let (mut f, windows) = Windows::fixture(cx, r"C:\work", disk);
    let of = |name: &str| IconOf::Program {
        place: format!(r"C:\{name}.exe").into(),
        number: 0,
    };
    let app = |name: &str| Program {
        name: name.into(),
        id: name.into(),
        icon: of(name),
    };
    *windows.apps.lock() = vec![app("Paint"), app("Photos")];
    let ask = |f: &mut Fixture| {
        let asked =
            f.cx.update(|_, cx| crate::context_menu::programs("jpg".into(), 16, cx));
        f.settle();
        use futures::FutureExt as _;
        asked.now_or_never().expect("the list waits for no icon")
    };
    let asked = |windows: &Windows| {
        let icons = windows.icons.lock();
        let program = |(of, _): &&(IconOf, _)| matches!(of, IconOf::Program { .. });
        icons.iter().filter(program).count()
    };
    let empty = |source: IconSource| match source {
        IconSource::Image(image) => image.size(0).width.0 == 1,
        IconSource::Glyph(_) => false,
    };
    windows.answer(|_| true); // the icon of any file is here, and must not stand in for a program

    let apps = ask(&mut f);
    let names: Vec<_> = apps.iter().map(|(app, _)| app.name.as_str()).collect();
    assert_eq!(names, ["Paint", "Photos"]);
    assert_eq!(asked(&windows), 2);
    assert!(apps.iter().all(|(_, icon)| empty(icon.source())));
    windows.answer(|icon| *icon == of("Paint"));
    f.settle();
    assert!(!empty(apps[0].1.source()), "in the menu that is open");
    assert!(empty(apps[1].1.source()));
    drop(apps);

    windows.answer(|_| true);
    f.settle();
    let again = ask(&mut f);
    assert_eq!(asked(&windows), 0, "kept, though no menu had them");
    assert!(!empty(again[0].1.source()));

    let changed = windows.changed.lock().clone().expect("somebody listens");
    changed();
    f.settle();
    assert!(empty(ask(&mut f)[0].1.source()));
    assert_eq!(asked(&windows), 2, "programs have changed");
}

/// A viewer for pictures goes on to the next one of the list, so it has to know its order.
#[gpui::test]
fn a_file_is_opened_with_the_order_of_its_list(cx: &mut TestAppContext) {
    let disk = MemBackend::new();
    disk.add_file(&at(r"C:\work\a.jpg"), "");
    disk.add_file(&at(r"C:\work\sub\b.jpg"), "");
    let (mut f, windows) = Windows::fixture(cx, r"C:\work", disk);
    let open = |f: &mut Fixture, file: &str| {
        let (tab, file) = (f.tab.clone(), at(file));
        f.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| {
                tab.open_file(file, OpenAs::Default, window, cx)
            });
        });
        f.settle();
        windows.opened.lock().pop().expect("it was opened").1
    };
    assert_eq!(open(&mut f, r"C:\work\a.jpg"), Some(Sort::default()));
    let newest = Sort::new(SortBy::Modified);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| {
        tab.update(cx, |tab, cx| {
            let mut view = tab.view();
            view.sort = newest;
            tab.set_view(view, cx);
        });
    });
    // Another thread sorts. Until it has, the list is in the order before, and that is the one a viewer is told.
    f.until("it is sorted", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.snapshot.view().sort == newest && listing.is_finished()
    });
    f.settle();
    assert_eq!(open(&mut f, r"C:\work\a.jpg"), Some(newest));
    let elsewhere = open(&mut f, r"C:\work\sub\b.jpg");
    assert_eq!(elsewhere, None, "not in this list");
}
