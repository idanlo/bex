//! What is in an archive or a folder.

use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash as _, Hasher as _},
    sync::{Arc, Weak},
};

use bex_core::{Entry, Location, NameRef, entry::Kind};
use bex_preview::model::{TreeDoc, TreeNode};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, IconName, Label, Scrollbar, Shorten, TypeExt as _,
    metrics,
};
use bex_workbench::SelectedItem;
use gpui::{
    AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Role,
    ScrollStrategy, StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window,
    accesskit, canvas, div, prelude::FluentBuilder as _, px, uniform_list,
};

use super::{
    Stage, card,
    picked::{Behind, is_named},
};
use crate::{
    previews::{Place, Previews},
    words,
};

/// How far the pointer moves before a press becomes a drag: Windows' own distance.
const DRAG_DISTANCE: Pixels = px(4.);

/// Around the rows.
pub(super) const PADDING: Pixels = px(4.);

#[derive(Default)]
pub(super) struct TreeView {
    pub scroll: UniformListScrollHandle,
    /// Folders the person opened or closed, by their [`way`](Self::way). The others are as `starts_open` says. Not by their
    /// ids: when something in the folder changes the list is made anew, and those are others then.
    changed: HashMap<u64, bool>,
    pub rows: Arc<[(u32, TreeNode)]>,
    /// What `rows` was made from: the list, what is in it, and how many folders were changed. `Weak` keeps no archive in
    /// memory, but another one can't get its address: the same file is another list once it has changed.
    made_for: Option<(Weak<dyn TreeDoc>, u64, usize)>,
    /// The folder that `rows` is the inside of, or the inside of the archive. `None` if nothing in it can be opened.
    top: Option<Location>,
    /// What was clicked last, if it can be opened, and `top` at that time. Not its id, which is another item's once the
    /// list was made anew.
    clicked: Option<(SelectedItem, Option<Location>)>,
    /// Where the left button went down, and on what: the start of a drag, if the pointer moves.
    pressed: Option<(Point<Pixels>, SelectedItem)>,
    /// The press has become a drag, and its end is no click.
    dragged: bool,
    /// The row that looks selected: a place, since rows come and go.
    pub selected: Option<SelectedItem>,
    /// Which row that is in `rows`. `None` while it has to be looked for.
    selected_at: Option<Option<usize>>,
    /// The next frame scrolls to it.
    pub shows_selected: bool,
    /// The tab that knows what can be done with it.
    pub behind: Option<Behind>,
    /// The right button went down on it.
    right_button: bool,
    /// The press that is on its way was on a row, not beside them.
    on_row: bool,
}

impl TreeView {
    pub fn select(&mut self, item: Option<SelectedItem>) {
        (self.selected, self.selected_at) = (item, None);
    }

    pub fn selected_row(&self) -> Option<usize> {
        self.selected_at.flatten()
    }

    /// Finds the selected item in the rows, after either has changed.
    fn find_selected(&mut self) {
        if self.selected_at.is_some() {
            return;
        }
        let found = self.selected.as_ref().and_then(|item| {
            let name = item.location.file_name()?;
            let named = |(_, node): &(u32, TreeNode)| is_named(&node.name, name.as_ref());
            let mut rows = (0..self.rows.len()).filter(|&row| named(&self.rows[row]));
            rows.find(|&row| {
                self.item_at(row)
                    .is_some_and(|at| at.location == item.location)
            })
        });
        self.selected_at = Some(found);
        if std::mem::take(&mut self.shows_selected)
            && let Some(row) = found
        {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub fn can_expand(&self, row: usize) -> bool {
        (self.rows.get(row)).is_some_and(|(_, node)| node.folder && node.children > 0)
    }

    pub fn is_open(&self, row: usize) -> bool {
        let depth = |row: usize| self.rows.get(row).map(|(depth, _)| *depth);
        depth(row + 1) > depth(row)
    }

    /// The row of the folder that a row is in.
    pub fn row_around(&self, row: usize) -> Option<usize> {
        let depth = self.rows.get(row)?.0;
        (0..row).rev().find(|&at| self.rows[at].0 < depth)
    }

    /// Opens or closes a folder.
    pub fn toggle(&mut self, row: usize) {
        let (way, is_open) = (self.way(row), self.is_open(row));
        self.changed.insert(way, !is_open);
        (self.made_for, self.selected_at) = (None, None);
    }

    /// Stands for the names that lead to a row.
    fn way(&self, row: usize) -> u64 {
        let mut rows = vec![row];
        while let Some(around) = rows.last().and_then(|&row| self.row_around(row)) {
            rows.push(around);
        }
        let names = rows.into_iter().rev().map(|row| &self.rows[row].1.name);
        names.fold(0, |way, name| step(way, name))
    }

    /// A click on a row. Returns what is to be opened.
    ///
    /// That is what the first click of the two was on: closing a long folder can move another row under the pointer.
    fn click(&mut self, id: u32, can_expand: bool, count: usize) -> Option<SelectedItem> {
        match count {
            1 => {
                self.clicked = self.item(id).map(|item| (item, self.top.clone()));
                if can_expand && let Some(row) = self.row_of(id) {
                    self.toggle(row);
                }
                None
            }
            2 => {
                let (item, top) = self.clicked.take()?;
                (top == self.top).then_some(item)
            }
            _ => None,
        }
    }

    /// The left button goes down on a row. `can_drag`: also what isn't a file in an archive.
    fn press(&mut self, id: u32, at: Point<Pixels>, can_drag: bool) {
        self.dragged = false;
        self.pressed = self.item(id).map(|item| (at, item)).filter(|(_, item)| {
            if matches!(item.location, Location::Archive { .. }) {
                // A folder would need a report of what is missing from it.
                !item.entry.kind.is_container()
            } else {
                can_drag
            }
        });
    }

    /// The pointer moves. Returns what is dragged from now on.
    fn moved(&mut self, at: Point<Pixels>, is_down: bool) -> Option<SelectedItem> {
        let (from, _) = self.pressed.as_ref()?;
        let distance = at - *from;
        if is_down && distance.x.abs().max(distance.y.abs()) < DRAG_DISTANCE {
            return None;
        }
        // Up again without a word: it came up outside of the window.
        let (_, item) = self.pressed.take().filter(|_| is_down)?;
        (self.dragged, self.clicked) = (true, None);
        Some(item)
    }

    /// The item of a row. `None` where its place can't be told for certain.
    fn item(&self, id: u32) -> Option<SelectedItem> {
        self.item_at(self.row_of(id)?)
    }

    fn row_of(&self, id: u32) -> Option<usize> {
        self.rows.iter().position(|(_, node)| node.id == id)
    }

    pub fn item_at(&self, row: usize) -> Option<SelectedItem> {
        let mut way = vec![row];
        let mut depth = self.rows.get(row)?.0;
        for at in (0..row).rev() {
            if self.rows[at].0 < depth {
                depth = self.rows[at].0;
                way.push(at);
            }
        }
        let mut location = self.top.clone()?;
        let mut from = 0;
        for at in way.into_iter().rev() {
            let (depth, node) = &self.rows[at];
            let in_archive = matches!(location, Location::Archive { .. });
            let beside = self.rows[from..]
                .iter()
                .take_while(|(other, _)| other >= depth)
                .filter(|(other, _)| other == depth)
                .map(|(_, node)| &*node.name);
            // The replacement stands for something that isn't text, and so for another name.
            if node.name.contains('\u{FFFD}') || in_archive && !keeps_name(&node.name, beside) {
                return None;
            }
            let kind = if node.folder {
                Kind::Folder
            } else {
                Kind::File
            };
            location = location.child(&*node.name, kind)?;
            from = at + 1;
        }
        let node = &self.rows[row].1;
        Some(SelectedItem {
            location,
            entry: entry(node),
        })
    }
}

/// Whether an item in an archive has the same name once the archive is opened, and no other item gets it.
///
/// `bex-archive` replaces names that Windows refuses, and numbers those that are there twice. This list has the names as
/// they were written, so in these cases the same path could lead to another file.
fn keeps_name<'a>(name: &str, beside: impl Iterator<Item = &'a str> + Clone) -> bool {
    let upper = |name: &'a str| name.chars().flat_map(char::to_uppercase);
    let is_fine = |name: &str| NameRef::new(name).problem().is_none();
    let own: String = name.chars().flat_map(char::to_uppercase).collect();
    let same = beside.clone().filter(|other| upper(other).eq(own.chars()));
    // A drive in front of a path is left out, and what is in it moves up to here.
    if !is_fine(name) || same.count() != 1 || beside.clone().any(|other| other.contains(':')) {
        return false;
    }
    // `a_b` can stand for `a?b`, `a (2)` for a second `a`, and a very long name for one that was cut.
    let can_be_made_up = name.contains(['_', '(']) || name.len() > 200;
    let mut seen = HashSet::new();
    !can_be_made_up
        || beside
            .into_iter()
            .all(|other| is_fine(other) && seen.insert(upper(other).collect::<String>()))
}

fn entry(node: &TreeNode) -> Entry {
    match node.folder {
        true => Entry::folder(node.name.as_ref()),
        false => Entry::file(node.name.as_ref(), node.size),
    }
}

/// An archive with one folder in it shows what is in that.
fn starts_open(depth: u32, siblings: usize) -> bool {
    depth == 0 && siblings == 1
}

/// The way to an item from the one to the folder it is in.
fn step(way: u64, name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (way, name).hash(&mut hasher);
    hasher.finish()
}

fn flatten(doc: &dyn TreeDoc, changed: &HashMap<u64, bool>) -> Vec<(u32, TreeNode)> {
    let mut rows = Vec::new();
    let mut open = vec![(0, doc.children(None), 0, 0)];
    while let Some((depth, nodes, at, way)) = open.pop() {
        let Some(node) = nodes.get(at).cloned() else {
            continue;
        };
        let siblings = nodes.len();
        open.push((depth, nodes, at + 1, way));
        if node.folder && depth < 64 {
            // Most folders are closed, and nobody has touched any.
            let way = step(way, &node.name);
            let is_open = changed.get(&way).copied();
            if is_open.unwrap_or_else(|| starts_open(depth, siblings)) {
                open.push((depth + 1, doc.children(Some(node.id)), 0, way));
            }
        }
        rows.push((depth, node));
    }
    rows
}

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn TreeDoc>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let summary = doc.summary();
    let (count, changed) = (summary.files + summary.folders, stage.tree.changed.len());
    let is_made = |(of, had, were): &(Weak<dyn TreeDoc>, u64, usize)| {
        std::ptr::addr_eq(of.as_ptr(), Arc::as_ptr(&doc)) && (*had, *were) == (count, changed)
    };
    if !stage.tree.made_for.as_ref().is_some_and(is_made) {
        stage.tree.made_for = Some((Arc::downgrade(&doc), count, changed));
        stage.tree.rows = flatten(doc.as_ref(), &stage.tree.changed).into();
        stage.tree.selected_at = None;
    }
    let previews = stage.previews.read(cx);
    // Not what is selected: until that is loaded, the list is still the one before.
    let shown = previews.view().preview_of;
    stage.tree.top = shown.filter(|_| !summary.same_paths).map(|item| {
        if item.entry.kind.is_container() {
            item.location.clone()
        } else {
            item.location.enter_archive()
        }
    });
    stage.tree.find_selected();
    let is_active = stage
        .picked_focus(cx)
        .is_some_and(|focus| focus.contains_focused(window, cx) && window.is_window_active());
    let rows = stage.tree.rows.clone();
    let this = cx.entity().downgrade();
    let list = uniform_list(stage.id("tree"), rows.len(), move |range, window, cx| {
        let Some(this) = this.upgrade() else {
            return Vec::new();
        };
        this.update(cx, |stage, cx| {
            range
                .filter_map(|at| rows.get(at).map(|(depth, node)| (at, *depth, node.clone())))
                .map(|(at, depth, node)| row(stage, at, depth, node, is_active, window, cx))
                .collect()
        })
    })
    .track_scroll(&stage.tree.scroll)
    .size_full()
    .p(PADDING)
    // The rows have heard of a press before.
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(|stage, _: &MouseDownEvent, window, cx| {
            if !std::mem::take(&mut stage.tree.on_row) {
                stage.press_beside(window, cx);
            }
        }),
    );
    // Quick Look says it at its bottom.
    let total = (stage.place == Place::Pane).then(|| {
        let theme = cx.theme();
        let format = &Previews::environment(cx).services.format;
        let total = words::total(&summary, format.as_ref());
        div()
            .flex_none()
            .px(px(12.))
            .pt(px(8.))
            .type_list(&theme.fonts)
            .tabular_digits()
            .text_color(theme.colors.text_fill_color_secondary)
            .child(total.clone())
            .control(stage.id("total"), Role::Label, total)
    });
    let tree =
        div()
            .size_full()
            .flex()
            .flex_col()
            .control(stage.id("entries"), Role::List, "Contents");
    stage
        .with_keys(tree, cx)
        .children(total)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(list)
                .child(follow(cx))
                .child(Scrollbar::for_list(stage.id("scroll"), &stage.tree.scroll)),
        )
        .into_any_element()
}

fn row(
    stage: &mut Stage,
    at: usize,
    depth: u32,
    node: TreeNode,
    is_active: bool,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let editor = stage.name_editor(at, cx);
    let theme = cx.theme();
    let colors = theme.colors;
    let selected = stage.tree.selected_row() == Some(at);
    // As in the list.
    let (fill, hover) = match (selected, is_active) {
        (false, _) => (None, colors.subtle_fill_color_secondary),
        (true, true) => (
            Some(colors.bex_selection_fill),
            colors.bex_selection_fill_hover,
        ),
        (true, false) => {
            let fill = colors.bex_selection_fill_inactive;
            (Some(fill), fill)
        }
    };
    let siblings_open = stage
        .tree
        .rows
        .get(at + 1)
        .is_some_and(|(below, _)| *below > depth);
    let size = (!node.folder && !node.size_unknown)
        .then(|| Previews::environment(cx).services.format.size(node.size));
    let icon = card::icon(stage, Some(&entry(&node)), metrics::ICON_SIZE, window, cx);
    let id = node.id;
    let can_expand = node.folder && node.children > 0;
    let name = match &size {
        Some(size) => format!("{}, {size}", node.name),
        None => node.name.to_string(),
    };
    div()
        .h(theme.sizes.row_height)
        .w_full()
        .pl(px(4.) + metrics::NAVPANE_INDENT * depth as f32)
        .pr(px(16.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .type_list(&theme.fonts)
        .text_color(theme.colors.text_fill_color_primary)
        .child(div().flex_none().w(px(12.)).when(can_expand, |chevron| {
            let icon = if siblings_open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            chevron.child(
                Icon::new(icon)
                    .size(px(10.))
                    .color(theme.colors.text_fill_color_secondary),
            )
        }))
        .child(icon)
        .child(div().flex_1().min_w_0().map(|name| match editor {
            Some(editor) => name.flex().child(editor),
            None => name.child(Label::new(node.name.to_string()).shorten(Shorten::Middle)),
        }))
        .children(size.map(|size| {
            div()
                .flex_none()
                .tabular_digits()
                .text_color(theme.colors.text_fill_color_secondary)
                .child(size)
        }))
        .control(stage.id(&format!("entry:{at}")), Role::ListItem, name)
        .aria_selected(selected)
        .when(selected, |row| row.aria_active_descendant())
        .when_some(fill, |row, fill| row.bg(fill))
        .hover(move |style| style.bg(hover))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |stage, event: &MouseDownEvent, window, cx| {
                stage.tree.on_row = true;
                // What is around the row would give the keyboard to the tab of the row before.
                window.prevent_default();
                stage.tree.press(id, event.position, stage.picks(cx));
                if let Some(item) = stage.tree.item(id) {
                    stage.pick(item, window, cx);
                }
            }),
        )
        // The right button selects when it goes down. The menu opens when it comes up.
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |stage, _: &MouseDownEvent, window, cx| {
                window.prevent_default();
                if let Some(item) = stage.tree.item(id) {
                    stage.pick(item, window, cx);
                    stage.tree.right_button = true;
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|stage, event: &MouseUpEvent, window, cx| {
                if std::mem::take(&mut stage.tree.right_button) {
                    let extended = event.modifiers.shift;
                    stage.show_menu(event.position, false, extended, window, cx);
                }
            }),
        )
        .on_click(cx.listener(move |stage, event: &ClickEvent, _, cx| {
            stage.tree.pressed = None;
            if std::mem::take(&mut stage.tree.dragged) {
                return;
            }
            let item = stage.tree.click(id, can_expand, event.click_count());
            open(stage, item, cx);
            cx.notify();
        }))
        // A program that presses a row has only one click, and here that would do nothing.
        .when(!can_expand, |row| {
            let this = cx.entity().downgrade();
            row.on_a11y_action(accesskit::Action::Click, move |_, _, cx| {
                this.update(cx, |stage, cx| open(stage, stage.tree.item(id), cx))
                    .ok();
            })
        })
        .into_any_element()
}

fn moved(stage: &mut Stage, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Stage>) {
    let is_down = event.pressed_button == Some(MouseButton::Left);
    let from = stage.tree.pressed.as_ref().map(|(from, _)| *from);
    if let (Some(item), Some(from)) = (stage.tree.moved(event.position, is_down), from) {
        if !matches!(item.location, Location::Archive { .. }) {
            if !stage.drag_picked(&item, window, cx) {
                // Its folder is still being read. The next move tries again.
                (stage.tree.pressed, stage.tree.dragged) = (Some((from, item)), false);
            }
            return cx.notify();
        }
        stage
            .previews
            .update(cx, |previews, cx| previews.drag(item, cx));
        cx.notify();
    }
}

/// Follows the pointer outside of the list too. It is there before a press, not from the next frame on: a quick drag
/// is out of the window with a single move before that.
fn follow(cx: &Context<Stage>) -> impl IntoElement + use<> {
    let stage = cx.weak_entity();
    let listen = move |_, (), window: &mut Window, _: &mut App| {
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() {
                stage
                    .update(cx, |stage, cx| moved(stage, event, window, cx))
                    .ok();
            }
        });
    };
    canvas(|_, _, _| {}, listen).absolute().size_0()
}

fn open(stage: &Stage, item: Option<SelectedItem>, cx: &mut Context<Stage>) {
    if let Some(item) = item {
        stage
            .previews
            .update(cx, |previews, cx| previews.open(item, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `folder/` or `file`, with the depth before it. The ids are the places in the list.
    fn view(top: Location, rows: &[(u32, &str)]) -> TreeView {
        let row = |(id, (depth, name)): (usize, &(u32, &str))| {
            let node = TreeNode {
                id: id as u32,
                name: name.trim_end_matches('/').into(),
                folder: name.ends_with('/'),
                size: 0,
                size_unknown: false,
                packed: None,
                modified: bex_core::Time::UNKNOWN,
                children: 0,
            };
            (*depth, node)
        };
        TreeView {
            rows: rows.iter().enumerate().map(row).collect(),
            top: Some(top),
            ..TreeView::default()
        }
    }

    fn at(text: &str) -> Location {
        Location::parse(text).unwrap()
    }

    fn place(view: &TreeView, id: u32) -> Option<String> {
        view.item(id).map(|item| item.location.to_string())
    }

    const ROWS: [(u32, &str); 7] = [
        (0, "a/"),
        (1, "b/"),
        (2, "deep.txt"),
        (1, "c/"),
        (2, "דוח שנתי.txt"),
        (0, "d/"),
        (0, "top_1.txt"),
    ];

    #[test]
    fn a_row_has_the_path_of_the_folders_it_is_in() {
        let disk = view(at(r"C:\work"), &ROWS);
        assert_eq!(place(&disk, 1).unwrap(), r"C:\work\a\b");
        assert_eq!(place(&disk, 4).unwrap(), r"C:\work\a\c\דוח שנתי.txt");
        assert_eq!(place(&disk, 6).unwrap(), r"C:\work\top_1.txt");
        assert!(disk.item(1).unwrap().entry.kind.is_container());
        assert!(!disk.item(2).unwrap().entry.kind.is_container());
        assert_eq!(place(&disk, 99), None);

        let zip = view(at(r"C:\work\x.zip").enter_archive(), &ROWS);
        let Location::Archive { file, inner } = zip.item(4).unwrap().location else {
            panic!("not in the archive");
        };
        assert_eq!(*file, at(r"C:\work\x.zip"));
        assert_eq!(&*inner, "a/c/דוח שנתי.txt");

        let bucket = view(at("s3://bucket/x/"), &ROWS);
        assert_eq!(place(&bucket, 1).unwrap(), "s3://bucket/x/a/b/");
        assert_eq!(place(&bucket, 2).unwrap(), "s3://bucket/x/a/b/deep.txt");
    }

    #[test]
    fn a_name_that_could_be_another_item_opens_nothing() {
        let zip = |rows: &[(u32, &str)], id| {
            let view = view(at(r"C:\x.zip").enter_archive(), rows);
            view.item(id).is_some()
        };
        for name in [
            "../",
            "a:b",
            "a?",
            "dot.",
            "end ",
            "nul.txt",
            "a\u{FFFD}",
            r"a\b",
        ] {
            assert!(!zip(&[(0, name)], 0), "{name}");
        }
        assert!(!zip(&[(0, "../"), (1, "in.txt")], 1));
        // Twice, also in another case, and as a folder and a file.
        assert!(!zip(&[(0, "a.txt"), (0, "A.txt")], 0));
        assert!(!zip(&[(0, "Docs/"), (1, "x"), (0, "docs")], 1));
        // The same name in another folder is another file.
        assert!(zip(&[(0, "d/"), (1, "x"), (0, "e/"), (1, "x")], 3));
        // Names that `bex-archive` could have given to the other one.
        assert!(!zip(&[(0, "a?b"), (0, "a_b")], 1));
        assert!(!zip(&[(0, "a"), (0, "a"), (0, "a (2)")], 2));
        assert!(!zip(&[(0, "C:/"), (1, "x"), (0, "x")], 2));
        assert!(zip(&[(0, "a?b"), (0, "other")], 1));

        // On a disk the names are the real ones.
        let disk = view(
            at(r"C:\work"),
            &[(0, "end "), (0, "A"), (0, "a"), (0, "\u{FFFD}")],
        );
        assert_eq!(disk.item(0).unwrap().entry.name.display(), "end ");
        assert_eq!(place(&disk, 2).unwrap(), r"C:\work\a");
        assert_eq!(place(&disk, 3), None);
    }

    #[test]
    fn a_press_that_moves_drags_the_file_it_was_on() {
        let zip = at(r"C:\work\x.zip").enter_archive();
        let mut view = view(zip, &ROWS);
        let spot = |x: f32| gpui::point(px(x), px(10.));
        view.click(4, false, 1);
        view.press(4, spot(10.), false);
        assert!(
            view.moved(spot(13.), true).is_none(),
            "a hand that trembles"
        );
        let item = view.moved(spot(14.), true).unwrap();
        let Location::Archive { inner, .. } = item.location else {
            panic!("not in the archive");
        };
        assert_eq!(&*inner, "a/c/דוח שנתי.txt");
        assert!(view.dragged && view.clicked.is_none());
        assert!(view.moved(spot(40.), true).is_none(), "once");

        // The next press is a new one. Its button came up outside.
        view.press(6, spot(10.), false);
        assert!(!view.dragged);
        assert!(view.moved(spot(40.), false).is_none());
        assert!(view.moved(spot(80.), true).is_none() && !view.dragged);

        view.press(1, spot(10.), false);
        assert!(view.moved(spot(40.), true).is_none(), "a folder");
        view.top = None;
        view.press(6, spot(10.), false);
        assert!(view.moved(spot(40.), true).is_none(), "nobody knows which");
        view.top = Some(at(r"C:\work"));
        view.press(6, spot(10.), false);
        assert!(view.moved(spot(40.), true).is_none(), "not in an archive");
        view.press(1, spot(10.), true);
        let folder = view.moved(spot(40.), true).unwrap();
        assert_eq!(folder.location, at(r"C:\work\a\b"));
    }

    #[test]
    fn one_click_expands_and_two_open() {
        let mut view = view(at(r"C:\work"), &ROWS);
        assert!(view.click(0, true, 1).is_none());
        assert_eq!(view.changed.get(&view.way(0)), Some(&false));
        // Another row came under the pointer.
        let opened = view.click(5, true, 2).unwrap();
        assert_eq!(opened.location, at(r"C:\work\a"));
        assert_eq!(view.changed.len(), 1);
        assert!(view.click(5, true, 3).is_none());

        assert!(view.click(6, false, 1).is_none());
        assert_eq!(view.changed.len(), 1);
        assert_eq!(
            view.click(6, false, 2).unwrap().location,
            at(r"C:\work\top_1.txt")
        );

        // The list was made anew in between, and the id is another item's.
        view.click(6, false, 1);
        let rows = view.rows.iter().cloned();
        view.rows = rows
            .map(|(depth, mut node)| {
                node.id = (node.id + 1) % 7;
                (depth, node)
            })
            .collect();
        assert_eq!(
            view.click(6, false, 2).unwrap().location,
            at(r"C:\work\top_1.txt")
        );

        // Another folder is shown by now.
        view.click(6, false, 1);
        view.top = Some(at(r"C:\other"));
        assert!(view.click(6, false, 2).is_none());
    }

    #[test]
    fn the_selected_row_is_found_again() {
        let mut view = view(at(r"C:\work"), &ROWS);
        view.select(view.item(4));
        view.find_selected();
        assert_eq!(view.selected_row(), Some(4));
        // Something above it was deleted, and all ids are others.
        let mut rows = view.rows.to_vec();
        rows.remove(2);
        for (id, (_, node)) in rows.iter_mut().enumerate() {
            node.id = 90 - id as u32;
        }
        (view.rows, view.selected_at) = (rows.into(), None);
        view.find_selected();
        assert_eq!(view.selected_row(), Some(3));
        // The same name in another folder is another file.
        let mut other = view.selected.clone().unwrap();
        other.location = at(r"C:\work\a\b\דוח שנתי.txt");
        view.select(Some(other));
        view.find_selected();
        assert_eq!(view.selected_row(), None);
    }

    #[test]
    fn rows_know_what_is_around_them() {
        let view = view(at(r"C:\work"), &ROWS);
        assert_eq!(view.row_around(4), Some(3));
        assert_eq!(view.row_around(3), Some(0));
        assert_eq!(view.row_around(5), None);
        assert!(view.is_open(0) && view.is_open(3));
        assert!(!view.is_open(4) && !view.is_open(6));
        assert_ne!(view.way(1), view.way(3));
    }
}
