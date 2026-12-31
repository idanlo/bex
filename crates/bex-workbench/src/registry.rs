//! Where feature crates add themselves to the window.
//!
//! Each crate has an `init(cx)` that calls the functions here, and `bex-app` calls every `init` before it opens the first
//! window. Nothing in this crate knows the features by name.
//!
//! Every function that is registered here is called while no entity is borrowed. It can read and update the workbench it
//! is given.

use std::{collections::HashMap, rc::Rc};

use bex_core::{Location, path::LocalPath};
use gpui::{
    AnyView, App, AppContext as _, Div, DragMoveEvent, Entity, EntityId, ExternalPaths,
    FocusHandle, Focusable, Global, Render, SharedString, Stateful, Task, WeakEntity, Window,
};

use crate::{
    AddressResolver, CloseDecision, Command, Destination, NavGap, NavSection, NewTabEntry, TabKind,
    TabRequest, Workbench,
    address::PlainAddresses,
    addresses::AddressWords,
    command::Guard,
    keymap,
    navigation_pane::NavSectionHandle,
    tab::{ListEntries, TabHandle},
};

/// Everything that was registered.
pub(crate) struct Registry {
    pub(crate) commands: HashMap<&'static str, Command>,
    /// Their ids in the order they were registered. Where two have the same key, the later one gets it.
    pub(crate) command_order: Vec<&'static str>,
    /// The guards of the commands that can be disabled, by command.
    pub(crate) guards: Vec<(&'static str, Guard)>,
    pub(crate) tab_kinds: Vec<TabKind>,
    pub(crate) default_tab: Option<TabRequest>,
    pub(crate) new_tab_entries: Vec<NewTabEntries>,
    pub(crate) nav_sections: Vec<(i32, Rc<dyn NavSectionHandle>)>,
    pub(crate) pinned_places: Option<PinnedPlaces>,
    pub(crate) diagnostics: Vec<Diagnostics>,
    pub(crate) status_items: Vec<StatusItem>,
    pub(crate) preview: Option<PreviewFactory>,
    pub(crate) addresses: Rc<dyn AddressResolver>,
    pub(crate) address_words: Vec<AddressWords>,
    pub(crate) close_guards: Vec<(i32, CloseGuard)>,
    pub(crate) drop_targets: Option<DropTargets>,
    pub(crate) actions: Vec<AddActions>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            commands: HashMap::new(),
            command_order: Vec::new(),
            guards: Vec::new(),
            tab_kinds: Vec::new(),
            default_tab: None,
            new_tab_entries: Vec::new(),
            nav_sections: Vec::new(),
            pinned_places: None,
            diagnostics: Vec::new(),
            status_items: Vec::new(),
            preview: None,
            addresses: Rc::new(PlainAddresses),
            address_words: Vec::new(),
            close_guards: Vec::new(),
            drop_targets: None,
            actions: Vec::new(),
        }
    }
}

/// See [`register_pinned_places`].
type PinnedPlaces = Rc<dyn Fn(&App) -> Vec<(SharedString, Location)>>;

/// See [`register_diagnostics`].
type Diagnostics = Rc<dyn Fn(&App) -> String>;

impl Global for Registry {}

impl Registry {
    pub(crate) fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Entries of the new-tab menu, and whose they are when they came with a [`TabKind`].
#[derive(Clone)]
pub(crate) struct NewTabEntries {
    order: i32,
    kind: Option<&'static str>,
    pub(crate) list: ListEntries,
}

/// Adds the listeners of another crate to the root element of a window.
pub(crate) type AddActions = Rc<dyn Fn(Div, WeakEntity<Workbench>) -> Div>;

/// Makes a view for one window. Keep a weak handle of the workbench: the window owns the view.
pub type ViewFactory = Rc<dyn Fn(&Entity<Workbench>, &mut Window, &mut App) -> AnyView>;

/// Makes the preview of one window.
pub(crate) type PreviewFactory =
    Rc<dyn Fn(&Entity<Workbench>, &mut Window, &mut App) -> PreviewHandle>;

/// Asks the preview for [`PreviewView::tab`].
type TabInPreview = dyn Fn(&App) -> Option<Box<dyn TabHandle>>;

/// A [`PreviewView`] without its type.
#[derive(Clone)]
pub(crate) struct PreviewHandle {
    pub(crate) view: AnyView,
    pub(crate) focus: FocusHandle,
    pub(crate) name: Rc<dyn Fn(&App) -> SharedString>,
    pub(crate) tab: Rc<TabInPreview>,
}

/// What the preview pane shows. Register it with [`register_preview`].
///
/// It follows the current tab itself: it subscribes to the workbench it is given and asks for
/// [`crate::TabItem::selection`] after [`crate::WorkbenchEvent::ActiveTabChanged`] and
/// [`crate::TabEvent::Selection`].
pub trait PreviewView: Render + Focusable {
    /// What a screen reader calls the pane: "Preview of report.pdf".
    fn name(&self, _cx: &App) -> SharedString {
        "Preview".into()
    }

    /// What commands are about while the keyboard is in the preview, or in a menu that was opened there: a tab that stands
    /// behind an item in it, in no tab strip. `None` leaves them to the current tab.
    ///
    /// Emit [`crate::WorkbenchEvent::ActiveTabUpdated`] with [`crate::TabEvent::Commands`] when it changes.
    fn tab(&self, _cx: &App) -> Option<Box<dyn TabHandle>> {
        None
    }
}

/// Which end of the status bar an item is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusSide {
    /// After the current tab's texts: "Moved 12 items" and "Undo".
    Left,
    /// At the right end: the operations button, free space, the view buttons.
    Right,
}

/// Something in the status bar besides the texts of the current tab.
#[derive(Clone)]
pub struct StatusItem {
    /// Which end it is at.
    pub side: StatusSide,
    /// Lower is further left. Operations 0, free space 100, view buttons 200.
    pub order: i32,
    /// Makes the item's view for a window. The view follows the current tab itself: it subscribes to the workbench it
    /// is given. An item with nothing to show renders an empty `div`.
    pub create: ViewFactory,
}

/// Something that files can be dropped on.
#[derive(Clone, Debug)]
pub struct DropTarget {
    /// Where the files would go.
    pub location: Location,
    /// Which part of the window it is.
    pub part: DropPart,
}

/// A part of the window that files can be dropped on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPart {
    /// A tab. Resting on it brings it to the front.
    Tab(EntityId),
    /// A folder of the address.
    Crumb,
    /// A row of the navigation pane.
    NavPane,
}

/// Puts the drop handlers of the crate that moves files on an element.
pub(crate) type DropTargets =
    Rc<dyn Fn(Stateful<Div>, DropTarget, &WeakEntity<Workbench>) -> Stateful<Div>>;

/// Asked before a window closes.
pub(crate) type CloseGuard = Rc<dyn Fn(&Entity<Workbench>, &mut Window, &mut App) -> CloseDecision>;

/// Adds a command and binds its default keys from [`crate::keymap`] and from [`Command::key`].
///
/// A second command with the same id replaces the first one; the keys then belong to the new action.
pub fn register_command(command: Command, cx: &mut App) {
    let bindings = keymap::bindings(&command, cx);
    cx.bind_keys(bindings);
    let registry = cx.global_mut::<Registry>();
    registry.guards.retain(|(id, _)| *id != command.id);
    if command.has_condition() {
        registry.guards.push((command.id, command.guard.clone()));
    }
    registry.command_order.retain(|id| *id != command.id);
    registry.command_order.push(command.id);
    registry.commands.insert(command.id, command);
}

/// Whether tabs of this kind can be opened: the crate that makes them is part of this program.
pub fn has_tab_kind(id: &str, cx: &App) -> bool {
    Registry::get(cx).tab_kinds.iter().any(|kind| kind.id == id)
}

/// Adds a kind of tab.
pub fn register_tab_kind(kind: TabKind, cx: &mut App) {
    let registry = cx.global_mut::<Registry>();
    registry.tab_kinds.retain(|existing| existing.id != kind.id);
    registry
        .new_tab_entries
        .retain(|entries| entries.kind != Some(kind.id));
    if let Some(list) = kind.entries.clone() {
        insert_new_tab_entries(kind.order, Some(kind.id), list, cx);
    }
    let kinds = &mut cx.global_mut::<Registry>().tab_kinds;
    let position = kinds.partition_point(|existing| existing.order <= kind.order);
    kinds.insert(position, kind);
}

/// Adds entries to the menu beside "New tab" that belong to no tab kind of their own: every saved S3 location, a pinned
/// folder. The list is asked for each time the menu opens.
///
/// Lower `order` is higher up, on the same scale as [`TabKind::order`]: S3 locations are at 300.
pub fn register_new_tab_entries(
    order: i32,
    entries: impl Fn(&App) -> Vec<NewTabEntry> + 'static,
    cx: &mut App,
) {
    insert_new_tab_entries(order, None, Rc::new(entries), cx);
}

fn insert_new_tab_entries(order: i32, kind: Option<&'static str>, list: ListEntries, cx: &mut App) {
    let all = &mut cx.global_mut::<Registry>().new_tab_entries;
    let position = all.partition_point(|existing| existing.order <= order);
    all.insert(position, NewTabEntries { order, kind, list });
}

/// Sets what a new tab and the first window show: Home, unless Settings say otherwise.
pub fn set_default_tab(request: TabRequest, cx: &mut App) {
    cx.global_mut::<Registry>().default_tab = Some(request);
}

/// Adds a section to the navigation pane of every window. Lower `order` is higher up: Home 0, Recycle Bin 50, Pinned 100,
/// This PC 200, S3 300, Network 400.
///
/// The section is one entity shared by all windows, so a folder that is pinned in one appears in the others.
pub fn register_nav_section<S: NavSection>(order: i32, section: Entity<S>, cx: &mut App) {
    let sections = &mut cx.global_mut::<Registry>().nav_sections;
    let position = sections.partition_point(|(existing, _)| *existing <= order);
    sections.insert(position, (order, Rc::new(section)));
}

/// Adds an item to the status bar of every window that is opened from now on.
pub fn register_status_item(item: StatusItem, cx: &mut App) {
    let items = &mut cx.global_mut::<Registry>().status_items;
    let position = items.partition_point(|existing| existing.order <= item.order);
    items.insert(position, item);
}

/// Sets what the preview pane shows. The view is made when the pane is first opened in a window. F6 focuses it.
///
/// `create` can read the workbench, for example to show at once what is selected. Keep only a weak handle of it.
pub fn register_preview<V: PreviewView>(
    create: impl Fn(&Entity<Workbench>, &mut Window, &mut gpui::Context<V>) -> V + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Registry>().preview = Some(Rc::new(move |workbench, window, cx| {
        let view = cx.new(|cx| create(workbench, window, cx));
        let named = view.downgrade();
        let asked = view.downgrade();
        PreviewHandle {
            focus: view.focus_handle(cx),
            view: view.into(),
            name: Rc::new(move |cx| {
                named
                    .upgrade()
                    .map(|view| view.read(cx).name(cx))
                    .unwrap_or_default()
            }),
            tab: Rc::new(move |cx| asked.upgrade()?.read(cx).tab(cx)),
        }
    }));
}

/// Sets what turns text in the address bar into places. Without one only full paths work, and nothing is suggested.
pub fn register_address_resolver(resolver: impl AddressResolver, cx: &mut App) {
    cx.global_mut::<Registry>().addresses = Rc::new(resolver);
}

/// Says which folders are pinned, with the names the person knows them by, for the command palette. Called while somebody
/// types: from memory only. Without it, the palette knows those in [`State::pinned`](bex_settings::State::pinned).
pub fn register_pinned_places(
    places: impl Fn(&App) -> Vec<(SharedString, Location)> + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Registry>().pinned_places = Some(Rc::new(places));
}

/// Adds lines to "Copy diagnostic info", each with its end. They say what helps to explain a problem, and nothing about who
/// the person is or what files there are.
pub fn register_diagnostics(lines: impl Fn(&App) -> String + 'static, cx: &mut App) {
    cx.global_mut::<Registry>().diagnostics.push(Rc::new(lines));
}

/// Gives text in the address bar a meaning that [`crate::init_addresses`] doesn't know. For the crate that owns `s3://`, or
/// the names of the shells that are installed.
///
/// `words` is asked on the main thread when Enter is pressed: at once for text with `://` in it, web addresses too, for other text after it
/// turned out to be no file and no folder. Return `None` for text that isn't yours. The error is a whole sentence for the
/// person.
pub fn register_address_words(
    words: impl Fn(&str, Option<&Location>, &mut App) -> Option<Task<Result<Destination, SharedString>>>
    + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Registry>()
        .address_words
        .push(Rc::new(words));
}

/// Adds a question to ask before a window closes: "2 file operations are still running."
///
/// It is asked after the tabs, for the close button, Alt+F4 and Ctrl+W on the last tab alike, and lower `order` is
/// first. Answer [`CloseDecision::Close`] when there is nothing to ask. It can be asked more than once, and the window can
/// stay in the end, so do no more in it than answer. Whether other windows are open is `Workbench::all(cx).len()`.
///
/// This is the only way. `Window::on_window_should_close` belongs to the workbench: a second one replaces it.
pub fn register_close_guard(
    order: i32,
    guard: impl Fn(&Entity<Workbench>, &mut Window, &mut App) -> CloseDecision + 'static,
    cx: &mut App,
) {
    let guards = &mut cx.global_mut::<Registry>().close_guards;
    let position = guards.partition_point(|(existing, _)| *existing <= order);
    guards.insert(position, (order, Rc::new(guard)));
}

/// Makes tabs, breadcrumbs and rows of the navigation pane take files. For the crate that moves them.
///
/// `add` puts GPUI's `.on_drop` and `.drag_over` on the element, for whatever it drags: files from other programs
/// arrive as [`gpui::ExternalPaths`]. It is called while drawing, for every one of them that has a location.
pub fn register_drop_targets(
    add: impl Fn(Stateful<Div>, DropTarget, &WeakEntity<Workbench>) -> Stateful<Div> + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Registry>().drop_targets = Some(Rc::new(add));
}

/// Lets files be dropped on an element that stands for a place.
pub(crate) fn accept_drops(
    element: Stateful<Div>,
    location: Option<Location>,
    part: DropPart,
    workbench: &WeakEntity<Workbench>,
    cx: &App,
) -> Stateful<Div> {
    match (location, &Registry::get(cx).drop_targets) {
        (Some(location), Some(add)) => add(element, DropTarget { location, part }, workbench),
        _ => element,
    }
}

/// Takes the paths of dropped files.
type TakePaths = Rc<dyn Fn(&[LocalPath], &mut Window, &mut App)>;

/// An element under the pointer that takes files by their names. See [`take_dropped_paths`].
#[derive(Clone)]
pub struct PathTaker {
    /// The tag beside the pointer: "Paste path". With `moves` only where they go: "Recycle Bin".
    pub tag: SharedString,
    /// The files don't stay where they are.
    pub moves: bool,
    /// Takes them.
    pub take: TakePaths,
}

#[derive(Default)]
struct UnderPointer(Option<PathTaker>);

impl Global for UnderPointer {}

/// Lets an element take the paths of files that are dropped on it, as a terminal does, which types them. Nothing is
/// copied or moved.
pub fn take_dropped_paths(
    element: Stateful<Div>,
    tag: impl Into<SharedString>,
    take: impl Fn(&[LocalPath], &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let taker = PathTaker {
        tag: tag.into(),
        moves: false,
        take: Rc::new(take),
    };
    accept_paths(element, taker)
}

/// Lets an element take the paths of files that are dropped on it.
pub(crate) fn accept_paths(element: Stateful<Div>, taker: PathTaker) -> Stateful<Div> {
    use gpui::InteractiveElement as _;
    let take = taker.take.clone();
    element
        .on_drag_move(move |event: &DragMoveEvent<ExternalPaths>, _, cx| {
            if event.bounds.contains(&event.event.position) {
                cx.set_global(UnderPointer(Some(taker.clone())));
            }
        })
        // Where nobody has taken GPUI's place, it says itself what was dropped.
        .on_drop(move |files: &ExternalPaths, window, cx| {
            let paths: Vec<LocalPath> = (files.paths().iter())
                .filter_map(|path| LocalPath::from_path(path))
                .collect();
            take(&paths, window, cx);
        })
}

/// The element that takes paths where a drag has just moved to, for the crate that receives the drags of a window. It
/// is told only once, so ask after every move.
pub fn path_taker(cx: &mut App) -> Option<PathTaker> {
    cx.default_global::<UnderPointer>().0.take()
}

#[derive(Default)]
struct GapUnderPointer(Option<NavGap>);

impl Global for GapUnderPointer {}

pub(crate) fn set_nav_gap(gap: NavGap, cx: &mut App) {
    cx.set_global(GapUnderPointer(Some(gap)));
}

/// The place between two rows of the navigation pane where a drag has just moved to, where the section takes folders. Like
/// [`path_taker`], it is told only once. It comes before the row that the pointer is on as well. Answer with
/// [`NavGap::show`].
pub fn nav_gap(cx: &mut App) -> Option<NavGap> {
    cx.default_global::<GapUnderPointer>().0.take()
}

/// Handles an action that belongs to the window rather than to a tab: opening the palette, a new terminal tab.
///
/// The handler runs when nothing closer to the keyboard handled the action. It gets the window's workbench.
pub fn register_action<A: gpui::Action>(
    handler: impl Fn(&A, &Entity<Workbench>, &mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    use gpui::InteractiveElement as _;
    let handler = Rc::new(handler);
    cx.global_mut::<Registry>()
        .actions
        .push(Rc::new(move |element, workbench| {
            let handler = handler.clone();
            element.on_action(move |action: &A, window, cx| {
                if let Some(workbench) = workbench.upgrade() {
                    handler(action, &workbench, window, cx);
                }
            })
        }));
}
