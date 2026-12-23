//! Where feature crates add themselves to the window.
//!
//! Each crate has an `init(cx)` that calls the functions here, and `bex-app` calls every `init` before it opens the first
//! window. Nothing in this crate knows the features by name.

use std::{collections::HashMap, rc::Rc};

use gpui::{AnyView, App, AppContext as _, FocusHandle, Focusable, Global, WeakEntity, Window};

use crate::{
    Command, CommandScope, MenuBuilder, MenuEntry, NavSection, TabKind, TabRequest, Workbench,
    keymap, navigation_pane::NavSectionHandle,
};

/// Everything that was registered.
#[derive(Default)]
pub(crate) struct Registry {
    pub(crate) commands: HashMap<&'static str, Command>,
    pub(crate) tab_kinds: Vec<TabKind>,
    pub(crate) default_tab: Option<TabRequest>,
    pub(crate) nav_sections: Vec<(i32, Rc<dyn NavSectionHandle>)>,
    pub(crate) status_items: Vec<StatusItem>,
    pub(crate) preview: Option<PreviewFactory>,
    pub(crate) recent_locations: Option<MenuBuilder>,
    pub(crate) actions: Vec<AddActions>,
}

impl Global for Registry {}

impl Registry {
    pub(crate) fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Adds the listeners of another crate to the root element of a window.
pub(crate) type AddActions = Rc<dyn Fn(gpui::Div, WeakEntity<Workbench>) -> gpui::Div>;

/// Makes a view for one window.
pub type ViewFactory = Rc<dyn Fn(WeakEntity<Workbench>, &mut Window, &mut App) -> AnyView>;

/// Makes the preview of one window, and tells what in it takes the keyboard.
pub(crate) type PreviewFactory =
    Rc<dyn Fn(WeakEntity<Workbench>, &mut Window, &mut App) -> (AnyView, FocusHandle)>;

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

/// Adds a command and binds its default keys from [`crate::keymap`].
///
/// A second command with the same id replaces the first one; the keys then belong to the new action.
pub fn register_command(command: Command, cx: &mut App) {
    let bindings = keymap::bindings(command.id, command.action(), cx);
    cx.bind_keys(bindings);
    cx.global_mut::<Registry>()
        .commands
        .insert(command.id, command);
}

/// Adds a kind of tab.
pub fn register_tab_kind(kind: TabKind, cx: &mut App) {
    let kinds = &mut cx.global_mut::<Registry>().tab_kinds;
    kinds.retain(|existing| existing.id != kind.id);
    let position = kinds.partition_point(|existing| existing.order <= kind.order);
    kinds.insert(position, kind);
}

/// Sets what a new tab and the first window show: Home, unless Settings say otherwise.
pub fn set_default_tab(request: TabRequest, cx: &mut App) {
    cx.global_mut::<Registry>().default_tab = Some(request);
}

/// Adds a section to the navigation pane of every window. Lower `order` is higher up: Home 0, Pinned 100, This PC 200,
/// S3 300, Network 400.
///
/// The section is one entity shared by all windows, so a folder that is pinned in one appears in the others.
pub fn register_nav_section<S: NavSection>(order: i32, section: gpui::Entity<S>, cx: &mut App) {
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
pub fn register_preview<V: gpui::Render + Focusable>(
    create: impl Fn(WeakEntity<Workbench>, &mut Window, &mut gpui::Context<V>) -> V + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Registry>().preview = Some(Rc::new(move |workbench, window, cx| {
        let view = cx.new(|cx| create(workbench, window, cx));
        let focus = view.focus_handle(cx);
        (view.into(), focus)
    }));
}

/// Sets the list that the chevron at the end of the address and F4 open: the last places that were visited or typed.
pub fn register_recent_locations(
    entries: impl Fn(&CommandScope, &App) -> Vec<MenuEntry> + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Registry>().recent_locations = Some(Rc::new(entries));
}

/// Handles an action that belongs to the window rather than to a tab: opening the palette, a new terminal tab.
///
/// The handler runs when nothing closer to the keyboard handled the action. It gets the window's workbench.
pub fn register_action<A: gpui::Action>(
    handler: impl Fn(&A, &gpui::Entity<Workbench>, &mut Window, &mut App) + 'static,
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
