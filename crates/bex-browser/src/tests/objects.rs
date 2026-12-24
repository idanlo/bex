//! Places in S3, where a folder is only the start of a name.

use std::{io::Read, ops::ControlFlow};

use bex_core::{
    Error, Location,
    backend::{Backend, Caps, Sink, VolumeKey, WriteOpts},
    error::Result,
    job::Cancel,
};
use bex_platform::{DragState, DropEffects, DropEvent};

use super::*;

/// The disk in memory, with the ways of S3: nothing can be renamed, an object needs no folder, and what isn't there is
/// an empty folder.
pub(super) struct Bucket(pub MemBackend);

impl Backend for Bucket {
    fn caps(&self) -> Caps {
        Caps {
            case_sensitive: true,
            remote: true,
            write: true,
            ..Caps::default()
        }
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        self.0.volume(at)
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        match self.0.stat(at) {
            Ok(entry) if entry.kind.is_container() => self.0.list(at, cancel, sink),
            _ => Ok(()),
        }
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        let entry = self.0.stat(at)?;
        // The disk in memory doesn't tell a folder from a file by the slash.
        let asks_for_folder = matches!(at, Location::S3 { key, .. } if key.ends_with('/'));
        if asks_for_folder && !entry.kind.is_container() {
            return Err(Error::new(ErrorKind::NotFound));
        }
        Ok(entry)
    }

    fn open_read(
        &self,
        at: &Location,
        range: Option<std::ops::Range<u64>>,
    ) -> Result<Box<dyn Read + Send>> {
        self.0.open_read(at, range)
    }

    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.0.add_dir(&at.parent().expect("a bucket"));
        self.0.open_write(at, opt)
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        self.0.create_dir(at)
    }

    fn delete(&self, at: &Location) -> Result<()> {
        self.0.delete(at)
    }

    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        self.0.delete_many(items, cancel, progress)
    }
}

/// Folders `flat`, with 1,200 objects in two folders, and `spare`, with nothing, and an object.
fn reports(disk: &MemBackend) {
    for number in 0..1200 {
        let folder = if number < 1000 { "flat" } else { "flat/deeper" };
        let object = at(&format!("s3://reports/{folder}/{number:04}.log"));
        disk.add_file(&object, vec![0; 10]);
    }
    disk.add_dir(&at("s3://reports/spare/"));
    disk.add_file(&at("s3://reports/readme.txt"), vec![0; 100]);
}

impl Fixture {
    /// Waits for the question before renaming, and until it has done its counting.
    fn asked(&mut self) {
        for _ in 0..500 {
            if self.is_open("dialog.rename") {
                return self.counted();
            }
            self.counted();
        }
        panic!("nobody asks");
    }

    fn is_open(&mut self, dialog: &'static str) -> bool {
        self.cx.debug_bounds(dialog).is_some()
    }

    fn name_is(&mut self, name: &str) {
        self.until("the name is edited", |tab| {
            tab.renaming.as_ref().is_some_and(|r| !r.is_busy())
        });
        self.keys("ctrl-a");
        self.cx.simulate_input(name);
        self.keys("enter");
    }

    /// Waits until a question has done its counting.
    fn counted(&mut self) {
        for _ in 0..50 {
            self.settle();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn holds(&self, place: &str) -> bool {
        self.disk.stat(&at(place)).is_ok()
    }
}

#[gpui::test]
fn a_new_folder_in_s3_wants_a_name(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "s3://reports/", reports);
    f.keys("ctrl-shift-n");
    f.name_is("invoices");
    f.until("the new name shows", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let name = bex_core::NameRef::new("invoices");
        tab.renaming.is_none() && listing.snapshot.find(name).is_some()
    });
    assert_eq!(f.names(), ["flat", "invoices", "spare", "readme.txt"]);
    assert_eq!(f.selected(), ["invoices"]);
    assert!(f.holds("s3://reports/invoices/"));
    assert!(!f.holds("s3://reports/New folder/"));
    assert!(!f.is_open("dialog.rename"), "nothing is in it");
}

#[gpui::test]
fn a_full_folder_in_s3_is_asked_about(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "s3://reports/", reports);
    f.click(0, Modifiers::none());
    f.keys("f2");
    f.name_is("logs");
    f.asked();
    // Cancel goes back to the name.
    f.keys("escape");
    assert!(f.holds("s3://reports/flat/0001.log"));
    f.name_is("spare");
    f.until("the name is taken", |tab| {
        tab.renaming.as_ref().is_some_and(|r| r.problem.is_some())
    });
    f.name_is("logs");
    f.asked();
    f.keys("enter");
    f.until("it has the new name", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let find = |name| listing.snapshot.find(bex_core::NameRef::new(name));
        find("logs").is_some() && find("flat").is_none()
    });
    assert!(f.holds("s3://reports/logs/0001.log"));
    assert!(f.holds("s3://reports/logs/deeper/1100.log"));
    assert!(!f.holds("s3://reports/flat/0001.log"));
}

/// Folders of S3 merge when they get the same name, and the list doesn't know about one that somebody made since.
#[gpui::test]
fn a_folder_that_came_meanwhile_is_no_target(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "s3://reports/", reports);
    f.disk
        .add_file(&at("s3://reports/archive/x.log"), vec![0; 10]);
    f.click(1, Modifiers::none()); // spare
    f.keys("f2");
    f.name_is("archive");
    f.until("the name is taken", |tab| {
        tab.renaming.as_ref().is_some_and(|r| r.problem.is_some())
    });
    assert!(f.holds("s3://reports/spare/"));
}

/// Several get numbers after the name, and none of them may lead to a folder that is there.
#[gpui::test]
fn several_folders_go_to_free_names_only(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "s3://reports/", reports);
    f.disk
        .add_file(&at("s3://reports/logs (2)/x.log"), vec![0; 10]);
    f.click(0, Modifiers::none());
    f.click(1, Modifiers::shift()); // flat and spare
    f.keys("f2");
    f.name_is("logs");
    f.until("a name is taken", |tab| {
        tab.renaming.as_ref().is_some_and(|r| r.problem.is_some())
    });
    assert!(f.holds("s3://reports/flat/0001.log"));
    f.name_is("old");
    f.asked();
    f.keys("enter");
    f.until("they have the new names", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let find = |name| listing.snapshot.find(bex_core::NameRef::new(name));
        find("old (2)").is_some() && find("spare").is_none() && find("flat").is_none()
    });
    let either = ["old (1)", "old (2)"].map(|name| format!("s3://reports/{name}/0001.log"));
    assert!(either.iter().any(|object| f.holds(object)));
    assert!(!f.holds("s3://reports/flat/0001.log"));
}

#[gpui::test]
fn an_address_of_an_object_leads_to_it(cx: &mut TestAppContext) {
    for address in ["s3://reports/readme.txt", "s3://reports/readme.txt/"] {
        let mut f = Fixture::new(cx, address, reports);
        f.until("it is selected", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.selection.len() == 1
        });
        assert_eq!(f.place(), "s3://reports/");
        assert_eq!(f.selected(), ["readme.txt"]);
        let back = f.tab.read_with(&f.cx, |tab, cx| tab.navigation(cx).back);
        assert!(!back, "there is nothing to go back to");
    }
}

#[gpui::test]
fn an_address_of_nothing_says_so(cx: &mut TestAppContext) {
    let message = |f: &mut Fixture| {
        f.tab.read_with(&f.cx, |tab, cx| {
            let listing = tab.listing.as_ref().expect("a folder");
            crate::messages::message(listing, tab.slow, None, cx).map(|message| message.text)
        })
    };
    let mut f = Fixture::new(cx, "s3://reports/reprots/", reports);
    f.until("it is known", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.nothing_there)
    });
    let text = message(&mut f).expect("it says so");
    assert_eq!(text, "There's nothing in S3 at “reprots”.");
    let mut f = Fixture::new(cx, "s3://reports/spare/", reports);
    f.counted();
    assert_eq!(message(&mut f).as_deref(), Some("This folder is empty."));
}

#[gpui::test]
fn things_in_s3_are_dragged_as_copies(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, "s3://reports/", reports);
    let scale = f.cx.update(|window, _| window.scale_factor());
    let state = |at: Point<Pixels>| DragState {
        x: f32::from(at.x * scale) as i32,
        y: f32::from(at.y * scale) as i32,
        ..DragState::default()
    };
    let enter = |at| DropEvent::Enter {
        paths: Vec::new(),
        allowed: DropEffects::COPY,
        state: state(at),
    };
    let tag = |f: &mut Fixture, event| {
        let answer =
            f.cx.update(|window, cx| crate::drops::dragged(event, window, cx));
        f.settle();
        let tag = answer.tag.unwrap_or_default();
        tag.text.replace("%1", &tag.name)
    };
    let (flat, spare, empty) = (f.row(0), f.row(1), f.row(10));
    assert_eq!(
        tag(&mut f, enter(spare)),
        "",
        "somebody else drags no files"
    );
    tag(&mut f, DropEvent::Leave);
    f.cx.update(|_, cx| crate::drops::set_outgoing(vec![at("s3://reports/flat/")], cx));
    assert_eq!(tag(&mut f, enter(flat)), "Can't copy here");
    assert_eq!(tag(&mut f, DropEvent::Over(state(empty))), "");
    assert_eq!(tag(&mut f, DropEvent::Over(state(spare))), "Copy to spare");
    assert_eq!(tag(&mut f, DropEvent::Drop(state(spare))), "Copy to spare");
    for _ in 0..500 {
        if f.holds("s3://reports/spare/flat/deeper/1199.log") {
            break;
        }
        f.counted();
    }
    assert!(f.holds("s3://reports/spare/flat/deeper/1199.log"));
    assert!(f.holds("s3://reports/flat/0001.log"), "a copy, not a move");
}
