//! Commands: one record for everything a person can make Bex do, and the layout of the command bar.

use std::rc::Rc;

use bex_ui::{IconName, IconSource};
use gpui::{Action, App, SharedString};

use crate::{MenuEntry, TabHandle, keymap, registry::Registry};

/// Answers a question about a command from what is in memory.
type Condition = Rc<dyn Fn(&CommandScope, &App) -> bool>;

/// Everything the window needs to offer an action: in the command bar, in a menu, in the palette, on a key.
///
/// The action does the work; whoever can do it has an `on_action` listener on its element. The record says what the action
/// is called, how it looks and whether it is possible right now. Because every place builds itself from the record, a
/// command cannot have two names or be missing from the palette.
///
/// Register it from the crate's `init`; the crate documentation has an example.
///
/// Its keys are in [`crate::keymap`], under the same id.
#[derive(Clone)]
pub struct Command {
    /// `files.rename`. The palette remembers it and the keymap names it, so never change it.
    pub id: &'static str,
    /// "Rename": a verb, in sentence case, as in the UX spec.
    pub name: SharedString,
    /// The word on its button in the command bar, when that is not `name`.
    pub short_name: Option<SharedString>,
    /// Its glyph.
    pub icon: Option<IconName>,
    /// The id of its button in the command bar. In a menu it is `menu.` and the part after the last dot.
    pub automation_id: SharedString,
    pub(crate) action: Rc<dyn Action>,
    pub(crate) enabled: Option<Condition>,
    pub(crate) toggled: Option<Condition>,
    /// Left out of the palette: arrow keys and the like.
    pub(crate) internal: bool,
}

impl Command {
    /// A command that is always possible.
    pub fn new(id: &'static str, name: impl Into<SharedString>, action: impl Action) -> Self {
        let last = id.rsplit('.').next().unwrap_or(id).replace('_', "");
        Self {
            id,
            name: name.into(),
            short_name: None,
            icon: None,
            automation_id: format!("commands.{last}").into(),
            action: Rc::new(action),
            enabled: None,
            toggled: None,
            internal: false,
        }
    }

    /// Sets the glyph.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Sets a shorter word for its button in the command bar. Menus, the palette and accessibility tools keep the name.
    pub fn short_name(mut self, name: impl Into<SharedString>) -> Self {
        self.short_name = Some(name.into());
        self
    }

    /// Sets the automation id, when it is not `commands.` and the last part of the id.
    pub fn automation_id(mut self, id: impl Into<SharedString>) -> Self {
        self.automation_id = id.into();
        self
    }

    /// Says when the command is possible. It runs while drawing, so it must answer from memory.
    pub fn enabled(mut self, enabled: impl Fn(&CommandScope, &App) -> bool + 'static) -> Self {
        self.enabled = Some(Rc::new(enabled));
        self
    }

    /// Makes the command a switch and says whether it is on.
    pub fn toggled(mut self, toggled: impl Fn(&CommandScope, &App) -> bool + 'static) -> Self {
        self.toggled = Some(Rc::new(toggled));
        self
    }

    /// Hides the command from the palette. For movements inside a control, which are commands only to have keys.
    pub fn internal(mut self) -> Self {
        self.internal = true;
        self
    }

    /// The action to dispatch.
    pub fn action(&self) -> &dyn Action {
        &*self.action
    }

    /// Whether the command is possible now.
    pub fn is_enabled(&self, scope: &CommandScope, cx: &App) -> bool {
        self.enabled
            .as_ref()
            .is_none_or(|enabled| enabled(scope, cx))
    }

    /// Whether the switch is on. `None` when the command is no switch.
    pub fn is_toggled(&self, scope: &CommandScope, cx: &App) -> Option<bool> {
        self.toggled.as_ref().map(|toggled| toggled(scope, cx))
    }

    /// Whether the palette lists it.
    pub fn is_internal(&self) -> bool {
        self.internal
    }

    /// The key to show beside it: "F2".
    pub fn shortcut(&self) -> Option<SharedString> {
        keymap::shortcut(self.id)
    }

    /// The registered command with this id.
    pub fn find(id: &str, cx: &App) -> Option<Command> {
        Registry::get(cx).commands.get(id).cloned()
    }

    /// Every registered command that a person can choose by name, sorted by id. For the palette.
    pub fn all(cx: &App) -> Vec<Command> {
        let mut commands: Vec<Command> = Registry::get(cx)
            .commands
            .values()
            .filter(|command| !command.internal)
            .cloned()
            .collect();
        commands.sort_by_key(|command| command.id);
        commands
    }
}

/// What a command's `enabled` function can look at.
pub struct CommandScope {
    /// The current tab of the window the command would run in.
    pub tab: Option<Box<dyn TabHandle>>,
}

impl CommandScope {
    /// The current tab, if it is of this type.
    pub fn tab_as<T: 'static + gpui::Render>(&self) -> Option<gpui::Entity<T>> {
        self.tab.as_ref()?.view().downcast::<T>().ok()
    }
}

/// What the command bar shows for a tab, from left to right.
///
/// When the window is too narrow, labels disappear first and then items move from the right end of `items` into "See
/// more", in front of what is in `more`. `end` always stays.
#[derive(Clone, Default)]
pub struct CommandBarLayout {
    /// Buttons, menus and dividers from the left.
    pub items: Vec<BarItem>,
    /// Entries of the "See more" menu, made when it opens. `None` shows the button only when items had to move.
    pub more: Option<MenuBuilder>,
    /// Commands at the right end, such as the preview toggle.
    pub end: Vec<BarItem>,
}

impl CommandBarLayout {
    /// Whether there is nothing to show. The bar is then hidden.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.more.is_none() && self.end.is_empty()
    }
}

/// Makes the entries of a menu at the moment it opens.
pub type MenuBuilder = Rc<dyn Fn(&CommandScope, &App) -> Vec<MenuEntry>>;

/// One thing in the command bar.
#[derive(Clone)]
pub enum BarItem {
    /// A registered command.
    Command {
        /// Its id. An id that nobody registered shows nothing.
        id: &'static str,
        /// Shows the name beside the icon where there is room.
        show_name: bool,
    },
    /// A button that opens a menu.
    Menu(BarMenu),
    /// A line between groups.
    Divider,
}

impl BarItem {
    /// A command that shows only its icon.
    pub fn icon(id: &'static str) -> Self {
        Self::Command {
            id,
            show_name: false,
        }
    }

    /// A command that shows its name too.
    pub fn labelled(id: &'static str) -> Self {
        Self::Command {
            id,
            show_name: true,
        }
    }
}

/// A button of the command bar with a menu: New, Sort, View.
#[derive(Clone)]
pub struct BarMenu {
    /// `commands.sort`.
    pub automation_id: SharedString,
    /// "Sort".
    pub name: SharedString,
    /// Its icon.
    pub icon: IconSource,
    /// Whether it can be opened.
    pub enabled: bool,
    /// Its entries.
    pub entries: MenuBuilder,
}
