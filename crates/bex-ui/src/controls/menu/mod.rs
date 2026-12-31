//! Menus: what is in one, and the view that shows it.

mod aim;
mod lines;
#[cfg(test)]
pub(super) mod tests;
mod view;

pub use view::Menu;
pub(super) use view::{opens_choices, starts_with};

use std::rc::Rc;

use gpui::{Action, App, Bounds, Pixels, Point, SharedString, Task, Window};

use crate::{IconName, IconSource, Sizes, metrics};

/// What a menu item does when it is chosen.
pub(super) type Choose = Rc<dyn Fn(&mut Window, &mut App)>;

/// Says what the icon of an item is at the moment.
type IconNow = Rc<dyn Fn() -> IconSource>;

/// A line of a menu.
///
/// Separators may be put in freely: one at the start, at the end or behind another one is not drawn. So a menu can leave
/// out what does not apply without counting what is left around it.
#[derive(Clone)]
pub enum MenuEntry {
    /// Something to choose.
    Item(MenuItem),
    /// Items side by side, each with its icon above its name: Cut, Copy, Rename, Share and Delete at the top of a file's
    /// menu. Each needs an icon.
    IconRow(Vec<MenuItem>),
    /// A line between groups.
    Separator,
}

impl MenuEntry {
    /// The items of the line.
    pub(super) fn items(&self) -> &[MenuItem] {
        match self {
            Self::Item(item) => std::slice::from_ref(item),
            Self::IconRow(items) => items,
            Self::Separator => &[],
        }
    }
}

/// Reads the entries of a submenu. It runs when the submenu opens, or a moment before.
pub type LazyEntries = Rc<dyn Fn(&mut Window, &mut App) -> Task<Vec<MenuEntry>>>;

/// What kind of thing a [`MenuItem`] is.
#[derive(Clone)]
pub enum MenuItemKind {
    /// Does something.
    Action,
    /// Is on or off.
    Check(bool),
    /// Is one choice of several; `true` is the current one.
    Radio(bool),
    /// Opens more items.
    Submenu(Vec<MenuEntry>),
    /// Opens items that have to be looked up first, such as "Open with". The submenu shows when they are there, and says
    /// "Loading…" when that takes long. They are asked for when a key or a click opens it, or once the pointer is still
    /// on the item.
    LazySubmenu(LazyEntries),
}

impl MenuItemKind {
    fn is_submenu(&self) -> bool {
        matches!(self, Self::Submenu(_) | Self::LazySubmenu(_))
    }
}

/// Something to choose in a menu.
#[derive(Clone)]
pub struct MenuItem {
    id: SharedString,
    name: SharedString,
    icon: Option<IconNow>,
    icon_size: Pixels,
    shortcut: Option<SharedString>,
    disabled: bool,
    disabled_reason: Option<SharedString>,
    danger: bool,
    kind: MenuItemKind,
    choose: Option<Choose>,
}

/// Makes menu items from the ids of commands. `bex_workbench::CommandScope` is one.
///
/// It is what [`MenuItem::command`] asks. This crate knows menus but not commands.
pub trait MenuCommands {
    /// The command as a menu item, or `None` when nobody registered it.
    fn menu_item(&self, id: &str, cx: &App) -> Option<MenuItem>;
}

impl<T: MenuCommands + ?Sized> MenuCommands for &T {
    fn menu_item(&self, id: &str, cx: &App) -> Option<MenuItem> {
        (**self).menu_item(id, cx)
    }
}

impl MenuItem {
    /// An item that does something. Its automation id is `menu.` and `id`.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            icon: None,
            icon_size: metrics::ICON_SIZE,
            shortcut: None,
            disabled: false,
            disabled_reason: None,
            danger: false,
            kind: MenuItemKind::Action,
            choose: None,
        }
    }

    /// A registered command as a menu item: name, icon, key, whether it is possible, and what it does.
    ///
    /// `None` when nobody registered the id.
    pub fn command(id: &str, scope: &impl MenuCommands, cx: &App) -> Option<Self> {
        scope.menu_item(id, cx)
    }

    /// Sets the icon.
    pub fn icon(mut self, icon: impl Into<IconSource>) -> Self {
        let icon = icon.into();
        // Its drawing fills the whole glyph, where others have air around them. At the size of its neighbours it would
        // look like the most important item of the menu.
        self.icon_size = match icon {
            IconSource::Glyph(IconName::Close) => metrics::DISMISS_GLYPH_SIZE,
            _ => metrics::ICON_SIZE,
        };
        self.icon = Some(Rc::new(move || icon.clone()));
        self
    }

    /// Sets an icon that may still be on its way. It is asked for each time the menu is drawn, and has its place from the
    /// first frame on, so that no name moves when it arrives. Whoever fetches it has to have the window drawn then.
    pub fn icon_later(mut self, icon: impl Fn() -> IconSource + 'static) -> Self {
        self.icon = Some(Rc::new(icon));
        self
    }

    /// Shows a key at the right, as it is written on the keyboard: "Ctrl+Z".
    pub fn shortcut(mut self, shortcut: Option<impl Into<SharedString>>) -> Self {
        self.shortcut = shortcut.map(Into::into);
        self
    }

    /// Greys the item out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Says in a sentence why the item is greyed out, in its tooltip and to a screen reader: "Windows uses this file."
    pub fn disabled_because(mut self, reason: impl Into<SharedString>) -> Self {
        self.disabled = true;
        self.disabled_reason = Some(reason.into());
        self
    }

    /// Writes the item in the critical colour. For what can't be undone, such as "Delete permanently"; Delete itself goes
    /// to the Recycle Bin and is an item like the others.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Makes it a check, a choice or a submenu.
    pub fn kind(mut self, kind: MenuItemKind) -> Self {
        self.kind = kind;
        self
    }

    /// Makes it open these items.
    pub fn submenu(self, entries: Vec<MenuEntry>) -> Self {
        self.kind(MenuItemKind::Submenu(entries))
    }

    /// What it does. It runs after the menu is gone and the keyboard is back where it was.
    pub fn on_choose(mut self, choose: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.choose = Some(Rc::new(choose));
        self
    }

    /// The part of the automation id after `menu.`.
    pub fn id(&self) -> &SharedString {
        &self.id
    }

    /// The text.
    pub fn name(&self) -> &SharedString {
        &self.name
    }
}

impl From<MenuItem> for MenuEntry {
    fn from(item: MenuItem) -> Self {
        Self::Item(item)
    }
}

/// What the keys do in an open menu. The keys themselves are in the table of `bex-workbench`, with all others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = menu, no_json)]
pub enum MenuKey {
    /// To the item above, going around at the top.
    Up,
    /// To the item below, going around at the bottom.
    Down,
    /// Out of a submenu, or to the left in a row of icons.
    Left,
    /// Into a submenu, or to the right in a row of icons.
    Right,
    /// To the first item.
    First,
    /// To the last item.
    Last,
    /// Does what the highlighted item says.
    Choose,
    /// Closes the submenu, or the menu when there is none.
    Dismiss,
}

/// Where a menu opens. It moves inwards when it would leave the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuPlace {
    /// Under a button, left edges aligned. Above it when there is no room below.
    Below(Bounds<Pixels>),
    /// At the pointer, to the lower right of it. To the other side where there is no room.
    At(Point<Pixels>),
    /// With its top left corner exactly here: the choices of a dropdown lie over its box.
    Over(Point<Pixels>),
}

/// What a menu looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MenuLook {
    /// Commands: icons, names and shortcuts.
    #[default]
    Commands,
    /// The choices of a dropdown. They are as high as its box, and a bar in the accent colour marks the current one.
    Choices,
}

impl MenuLook {
    /// With the space above and below the item's shape.
    fn item_height(self, sizes: &Sizes) -> Pixels {
        match self {
            Self::Commands => sizes.menu_item_height,
            Self::Choices => sizes.control_height + metrics::MENU_ITEM_MARGIN_Y * 2.,
        }
    }
}

/// Leaves out separators that separate nothing, and rows of icons without icons.
fn tidy(entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
    let mut tidied: Vec<MenuEntry> = Vec::with_capacity(entries.len());
    let mut separator = false;
    for entry in entries {
        match entry {
            MenuEntry::Separator => separator = !tidied.is_empty(),
            MenuEntry::IconRow(items) if items.is_empty() => {}
            entry => {
                if std::mem::take(&mut separator) {
                    tidied.push(MenuEntry::Separator);
                }
                tidied.push(entry);
            }
        }
    }
    tidied
}
