//! Lists under group headers.

use bex_core::{
    dir::{GroupBy, SortBy},
    entry::Time,
    path::LocalPath,
};
use bex_settings::FolderView;
use bex_workbench::OverlayStack;
use gpui::Bounds;

use super::{places::Drives, *};
use crate::listing::Kept;

impl Fixture {
    fn view_now(&mut self) -> FolderView {
        self.tab.read_with(&self.cx, |tab, _| tab.view())
    }

    fn group(&mut self, by: Option<SortBy>) {
        let tab = self.tab.clone();
        self.cx.update(|_, cx| {
            tab.update(cx, |tab, cx| {
                let view = FolderView {
                    group: by,
                    ..tab.view()
                };
                tab.set_view(view, cx);
            });
        });
        self.until("it is grouped", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            // Another thread sorts. Until it has, the list may still be grouped by what it was grouped by before.
            let shown = listing.snapshot.view().group.map(|group| match group.by {
                GroupBy::Name => SortBy::Name,
                GroupBy::Modified(_) => SortBy::Modified,
                GroupBy::Type => SortBy::Type,
                GroupBy::Size => SortBy::Size,
            });
            shown == by && listing.plan.is_grouped() == by.is_some() && listing.is_finished()
        });
        self.settle();
    }

    /// Waits for these headers, see [`Self::groups`].
    fn until_groups(&mut self, headers: &[&str]) {
        self.until("it has these groups", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            let sections = listing.plan.sections().iter();
            let now = sections.map(|s| format!("{} {}", s.name, s.rows.len()));
            now.eq(headers.iter().copied())
        });
    }

    /// The headers from the top down, with how many items each has and a `>` if it is closed.
    fn groups(&mut self) -> Vec<String> {
        self.listing(|listing| {
            let sections = listing.plan.sections().iter();
            sections
                .map(|s| {
                    let mark = if s.closed { ">" } else { "" };
                    format!("{mark}{} {}", s.name, s.rows.len())
                })
                .collect()
        })
    }

    fn on_header(&mut self) -> Option<String> {
        self.listing(|listing| {
            let at = listing.focused_header()?;
            Some(listing.plan.sections()[at].name.to_string())
        })
    }

    fn header(&mut self, section: usize) -> Bounds<Pixels> {
        let bounds = self.tab.read_with(&self.cx, |tab, _| {
            tab.header_bounds(section).expect("the list is there")
        });
        let name = self.listing(|listing| listing.plan.sections()[section].name.clone());
        let id: &'static str = format!("files.group:{name}").leak();
        let drawn = self.cx.debug_bounds(id).expect("it is drawn");
        assert_eq!(
            (drawn.top(), drawn.bottom()),
            (bounds.top(), bounds.bottom())
        );
        drawn
    }

    fn press_header(&mut self, section: usize, modifiers: Modifiers) {
        let at = self.header(section).center();
        self.cx.simulate_click(at, modifiers);
        self.settle();
    }

    fn press_chevron(&mut self, section: usize) {
        let header = self.header(section);
        let at = point(header.left() + px(12.), header.center().y);
        self.cx.simulate_click(at, Modifiers::none());
        self.settle();
    }

    fn drag_over(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        let none = Modifiers::none();
        self.cx.simulate_mouse_down(from, MouseButton::Left, none);
        self.settle();
        self.cx.simulate_mouse_move(to, MouseButton::Left, none);
        self.settle();
    }
}

const BY_NAME: [&str; 3] = ["A – H 8", "I – P 2", "Q – Z 2"];

/// `a` to `h`, `i` and `j`, `sub` and `Zoo`.
fn by_name(cx: &mut TestAppContext) -> Fixture {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.group(Some(SortBy::Name));
    assert_eq!(f.groups(), BY_NAME);
    f
}

#[gpui::test]
fn headers_stand_above_their_rows(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    let names = f.names();
    assert_eq!(names[..2], ["a.txt", "b.txt"]);
    assert_eq!(names[8..], ["i.txt", "j.txt", "sub", "Zoo"]);
    let second = f.header(1);
    assert_eq!(f.cell_of(7).bottom(), second.top());
    assert_eq!(f.cell_of(8).top(), second.bottom());
    assert_eq!(
        f.cx.debug_bounds("files.row:8").map(|row| row.top()),
        Some(second.bottom())
    );
    assert_eq!(f.status(), ["12 items"]);
    f.group(None);
    assert_eq!(f.names()[..3], ["sub", "Zoo", "a.txt"]);
    assert!(f.cx.debug_bounds("files.group:A – H").is_none());
}

impl Fixture {
    fn cell_of(&mut self, row: usize) -> Bounds<Pixels> {
        let bounds = self.tab.read_with(&self.cx, |tab, _| tab.row_bounds(row));
        bounds.expect("the list is there")
    }
}

#[gpui::test]
fn cells_begin_a_new_line_in_each_group(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.keys("ctrl-shift-2");
    let per_line = f.listing(|list| list.lines.per_line);
    assert!((5..8).contains(&per_line), "{per_line}");
    let (first, second) = (f.header(0), f.header(1));
    assert_eq!(f.cell_of(0).left(), f.cell_of(8).left());
    let gap = f.cell_of(per_line).top() - f.cell_of(0).bottom();
    assert_eq!(f.cell_of(per_line).bottom() + gap, second.top());
    assert_eq!(first.size, second.size, "it spans the width");
    for row in [0, per_line, 8, 9, 10] {
        let id: &'static str = format!("files.row:{row}").leak();
        let cell = f.cell_of(row);
        assert_eq!(f.cx.debug_bounds(id), Some(cell), "{row}");
    }
    // Down from beyond the end of a short line, and through the headers.
    let mut goes = |keys: &str, to: &str| {
        f.keys(keys);
        let now = f.on_header().unwrap_or_else(|| f.focused());
        assert_eq!(now, to, "{keys}");
    };
    goes("home", "a.txt");
    goes("right", "b.txt");
    goes("down", "h.txt");
    goes("down", "I – P");
    goes("down", "i.txt");
    goes("right", "j.txt");
    goes("right", "Q – Z");
    goes("left", "Q – Z"); // closes it
    goes("up", "i.txt");
    goes("end", "Q – Z");
    assert_eq!(f.groups()[2], ">Q – Z 2");
}

#[gpui::test]
fn the_keyboard_walks_through_headers(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.keys("home");
    assert_eq!((f.on_header(), f.selected()), (None, vec!["a.txt".into()]));
    f.keys("up");
    assert_eq!(f.on_header().as_deref(), Some("A – H"));
    assert_eq!(f.selected().len(), 8, "a header stands for its items");
    f.keys("left");
    assert_eq!(f.groups()[0], ">A – H 8");
    assert_eq!(f.selected().len(), 8);
    f.keys("down");
    assert_eq!(f.on_header().as_deref(), Some("I – P"));
    assert_eq!(f.selected(), ["i.txt", "j.txt"]);
    f.keys("right");
    assert_eq!(f.selected(), ["i.txt"]);
    f.keys("up up");
    assert_eq!(f.on_header().as_deref(), Some("A – H"));
    f.keys("right");
    assert_eq!(f.groups(), BY_NAME);
    assert_eq!(f.on_header().as_deref(), Some("A – H"), "it only opens");
    f.keys("enter");
    assert_eq!(f.groups()[0], ">A – H 8");
    f.keys("enter");
    assert_eq!(f.groups(), BY_NAME);
    assert_eq!(f.place(), r"C:\work");
    f.keys("right");
    assert_eq!((f.on_header(), f.selected()), (None, vec!["a.txt".into()]));
}

#[gpui::test]
fn headers_answer_the_mouse(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.press_chevron(0);
    assert_eq!(f.groups()[0], ">A – H 8");
    assert!(f.selected().is_empty(), "the chevron selects nothing");
    f.press_chevron(0);
    assert_eq!(f.groups(), BY_NAME);
    f.press_header(1, Modifiers::none());
    assert_eq!(f.selected(), ["i.txt", "j.txt"]);
    f.press_header(2, ctrl());
    assert_eq!(f.selected(), ["i.txt", "j.txt", "sub", "Zoo"]);
    f.press_header(1, ctrl());
    assert_eq!(f.selected(), ["sub", "Zoo"]);
    // A second click opens and closes.
    let at = f.header(1).center();
    f.cx.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..MouseDownEvent::default()
    });
    f.settle();
    assert_eq!(f.groups()[1], ">I – P 2");
}

#[gpui::test]
fn ranges_go_across_groups(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.click(6, Modifiers::none());
    f.click(9, shift());
    assert_eq!(f.selected(), ["g.txt", "h.txt", "i.txt", "j.txt"]);
    // What is in a closed group between them is in the range, too.
    f.press_chevron(1);
    f.click(7, Modifiers::none());
    f.click(10, shift());
    assert_eq!(f.selected(), ["h.txt", "i.txt", "j.txt", "sub"]);
    f.click(7, Modifiers::none());
    f.keys("shift-down");
    assert_eq!(f.selected(), ["h.txt", "i.txt", "j.txt"]);
    f.keys("shift-down shift-down");
    assert_eq!(f.selected(), ["h.txt", "i.txt", "j.txt", "sub"]);
    f.keys("shift-up shift-up shift-up");
    assert_eq!(f.selected(), ["h.txt"]);
}

#[gpui::test]
fn everything_is_also_what_is_behind_headers(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.press_chevron(0);
    f.keys("ctrl-a");
    assert_eq!(f.selected().len(), 12);
    assert!(f.status()[1].starts_with("12 items selected"));
}

#[gpui::test]
fn a_rectangle_goes_over_headers(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    let from = f.cell_of(11).bottom_left() + point(px(400.), px(40.));
    let to = f.cell_of(7).center();
    f.drag_over(from, to);
    assert_eq!(f.selected(), ["h.txt", "i.txt", "j.txt", "sub", "Zoo"]);
    // On a header alone it touches nothing.
    f.keys("escape");
    f.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    f.press_chevron(1);
    let to = f.header(1).center();
    f.drag_over(from, to);
    assert_eq!(f.selected(), ["sub", "Zoo"], "a closed group has no rows");
}

#[gpui::test]
fn letters_pass_over_closed_groups(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.press_chevron(1);
    f.cx.simulate_input("j");
    f.settle();
    assert_eq!(f.groups()[1], ">I – P 2");
    assert_ne!(f.focused(), "j.txt");
    f.cx.executor().advance_clock(Duration::from_secs(5));
    f.cx.simulate_input("z");
    f.settle();
    assert_eq!(f.selected(), ["Zoo"]);
}

#[gpui::test]
fn files_come_to_their_group_and_empty_groups_go(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.click(8, Modifiers::none());
    f.disk.add_file(&at(r"C:\work\k.txt"), vec![0; 10]);
    f.disk.add_file(&at(r"C:\work\7.txt"), vec![0; 10]);
    f.act_refresh();
    f.until("they are there", |tab| {
        tab.listing.as_ref().is_some_and(|l| l.snapshot.len() == 14)
    });
    f.settle();
    assert_eq!(f.groups(), ["0 – 9 1", "A – H 8", "I – P 3", "Q – Z 2"]);
    assert_eq!(f.selected(), ["i.txt"]);
    f.disk.delete(&at(r"C:\work\7.txt")).expect("it is deleted");
    f.act_refresh();
    f.until("it is gone", |tab| {
        tab.listing.as_ref().is_some_and(|l| l.snapshot.len() == 13)
    });
    f.settle();
    assert_eq!(f.groups(), ["A – H 8", "I – P 3", "Q – Z 2"]);
}

#[gpui::test]
fn a_name_is_edited_among_groups(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.click(8, Modifiers::none());
    f.keys("f2");
    assert!(f.cx.debug_bounds("files.rename").is_some());
    f.cx.simulate_input("z");
    f.keys("enter");
    f.until("the new name shows", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        let snapshot = &listing.snapshot;
        snapshot.find(bex_core::NameRef::new("z.txt")).is_some()
    });
    f.settle();
    // It keeps its row and with it its group until the folder is sorted again, as without groups.
    assert_eq!(f.groups(), BY_NAME);
    assert_eq!(
        (f.names()[8].as_str(), f.selected()),
        ("z.txt", vec!["z.txt".into()])
    );
    f.group(None);
    f.group(Some(SortBy::Name));
    assert_eq!(f.groups(), ["A – H 8", "I – P 1", "Q – Z 3"]);
    assert_eq!(f.selected(), ["z.txt"]);
    // Behind a closed header there is no field to type in, so the group opens.
    f.press_chevron(1);
    f.keys("ctrl-shift-n");
    f.until("the folder is there", |tab| {
        tab.renaming.is_some() && tab.listing.as_ref().is_some_and(|l| l.snapshot.len() == 13)
    });
    f.settle();
    assert!(f.groups()[1].starts_with("I – P"));
    assert!(f.cx.debug_bounds("files.rename").is_some());
}

#[gpui::test]
fn the_selection_stays_when_the_grouping_changes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(5, Modifiers::none());
    f.keys("shift-down");
    let selected = f.selected();
    for by in [SortBy::Name, SortBy::Size, SortBy::Type, SortBy::Modified] {
        f.group(Some(by));
        assert_eq!(f.selected(), selected, "{by:?}");
    }
    f.group(None);
    assert_eq!(f.selected(), selected);
    f.keys("shift-down");
    assert_eq!(f.selected().len(), 3, "and so does its anchor");
}

#[gpui::test]
fn closed_groups_are_closed_after_coming_back(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.press_chevron(0);
    f.click(11, Modifiers::none());
    f.keys("enter");
    f.loaded();
    assert_eq!(f.place(), r"C:\work\Zoo");
    f.navigate(NavigateTo::Back);
    f.settle();
    assert_eq!(f.groups(), [">A – H 8", "I – P 2", "Q – Z 2"]);
    f.act_refresh();
    f.loaded();
    assert_eq!(f.groups()[0], ">A – H 8");
    f.group(Some(SortBy::Size));
    f.group(Some(SortBy::Name));
    assert_eq!(f.groups(), BY_NAME, "other groups are open");
    assert!(!Kept::default().is_something());
}

#[gpui::test]
fn all_groups_close_and_open(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    let at = f.header(1).center();
    let none = Modifiers::none();
    let open = |f: &mut Fixture| {
        f.cx.update(|window, cx| !OverlayStack::of(window, cx).read(cx).is_empty())
    };
    f.cx.simulate_mouse_down(at, MouseButton::Right, none);
    f.cx.simulate_mouse_up(at, MouseButton::Right, none);
    f.settle();
    assert!(open(&mut f));
    assert_eq!(f.selected(), ["i.txt", "j.txt"]);
    f.keys("down enter");
    assert_eq!(f.groups(), [">A – H 8", ">I – P 2", ">Q – Z 2"]);
    f.keys("shift-f10 down enter");
    assert_eq!(f.groups(), BY_NAME);
}

#[gpui::test]
fn quick_look_passes_over_headers(cx: &mut TestAppContext) {
    let mut f = by_name(cx);
    f.press_chevron(1);
    f.click(7, Modifiers::none());
    let beside = |f: &mut Fixture, offset| {
        f.tab.read_with(&f.cx, |tab, _| {
            tab.neighbour(offset)
                .map(|item| item.entry.name.display().into_owned())
        })
    };
    assert_eq!(beside(&mut f, 1).as_deref(), Some("sub"));
    assert_eq!(beside(&mut f, -1).as_deref(), Some("g.txt"));
    f.click(11, Modifiers::none());
    assert_eq!(beside(&mut f, 1), None);
}

/// Grouped by date from the first start, with the newest on top, until somebody wants it otherwise.
fn downloads(cx: &mut TestAppContext, ahead: bool) {
    let path = r"C:\Users\sam\Downloads";
    let disk = MemBackend::new();
    for name in ["old.zip", "new.zip"] {
        disk.add_file(&at(&format!("{path}\\{name}")), vec![0; 10]);
    }
    disk.edit(&at(&format!("{path}\\old.zip")), |entry| {
        entry.modified = Time::from_unix(1_000_000_000, 0);
    });
    let mut platform = Services::fallback();
    let places = Drives::default();
    *places.downloads.lock() = LocalPath::parse(path);
    platform.places = Arc::new(places);
    let mut f = Fixture::on(cx, path, disk, platform, ahead);
    f.until("it is known to be Downloads", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.plan.is_grouped() && listing.is_finished()
    });
    f.settle();
    assert_eq!(f.focused(), "new.zip");
    assert_eq!(f.groups(), ["Today 1", "A long time ago 1"]);
    f.group(None);
    f.navigate(NavigateTo::Up);
    f.navigate(NavigateTo::Back);
    assert_eq!(f.view_now().group, None, "\"None\" is a choice, too");
    assert_eq!(f.names(), ["new.zip", "old.zip"]);
}

#[gpui::test]
fn downloads_are_grouped_by_date(cx: &mut TestAppContext) {
    downloads(cx, true);
}

/// The tab is there before Windows has said which folder that is.
#[gpui::test]
fn downloads_are_found_out_later(cx: &mut TestAppContext) {
    downloads(cx, false);
}

#[gpui::test]
fn the_menus_have_the_groupings(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let choose = |f: &mut Fixture, id: &str| {
        for id in ["commands.sort", "menu.group", id] {
            let id: &'static str = id.to_owned().leak();
            let item = f.cx.debug_bounds(id).expect("it is drawn");
            f.cx.simulate_click(item.center(), Modifiers::none());
            f.settle();
        }
        f.loaded();
        f.settle();
    };
    choose(&mut f, "menu.group.name");
    f.until_groups(&BY_NAME);
    choose(&mut f, "menu.group.descending");
    f.until_groups(&["Q – Z 2", "I – P 2", "A – H 8"]);
    assert_eq!(
        f.names()[2..5],
        ["i.txt", "j.txt", "a.txt"],
        "the rows keep their order"
    );
    choose(&mut f, "menu.group.size");
    f.until_groups(&["Unspecified 2", "Tiny (0 - 16 KB) 10"]);
    choose(&mut f, "menu.group.none");
    assert_eq!(f.view_now().group, None);
}
