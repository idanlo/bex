//! Commands: one record for everything a person can make Bex do, and the layout of the command bar.

use std::rc::Rc;

use bex_core::Location;
use bex_ui::{IconName, IconSource};
use gpui::{Action, App, Div, InteractiveElement as _, SharedString, WeakEntity};

use crate::{
    MenuEntry, TabHandle, TabSelection, Workbench,
    keymap::{self, Keys},
    registry::Registry,
};

/// The tab that gives most keys to the program in it. `bex-terminal-ui` registers it under this id.
const TERMINAL_KIND: &str = "terminal";

/// Answers a question about a command from what is in memory.
type Ask<T> = Rc<dyn Fn(&CommandScope, &App) -> T>;

/// Puts a listener on the root of a window that stops the command's action while the command is disabled.
pub(crate) type Guard = Rc<dyn Fn(Div, WeakEntity<Workbench>) -> Div>;

/// Whether a command is possible now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    /// Yes.
    Enabled,
    /// No, and anybody can see why: nothing is selected.
    Disabled,
    /// No, for a reason that is said in the tooltip of its button and in its menu: "This folder is read-only."
    DisabledBecause(SharedString),
}

impl Availability {
    /// Whether it is [`Availability::Enabled`].
    pub fn is_enabled(&self) -> bool {
        *self == Self::Enabled
    }

    /// The reason, if one is given.
    pub fn reason(&self) -> Option<SharedString> {
        match self {
            Self::DisabledBecause(reason) => Some(reason.clone()),
            _ => None,
        }
    }
}

impl From<bool> for Availability {
    fn from(enabled: bool) -> Self {
        if enabled {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}

/// Everything the window needs to offer an action: in the command bar, in a menu, in the palette, on a key.
///
/// The action does the work; whoever can do it has an `on_action` listener on its element. The record says what the action
/// is called, how it looks and whether it is possible right now. Because every place builds itself from the record, a
/// command cannot have two names or be missing from the palette.
///
/// Register it from the crate's `init`; the crate documentation has an example.
///
/// # Keys
///
/// The keys of `docs/design/ux-spec.md` are in [`crate::keymap`], under the id of the command. A key that is in no table
/// yet can be added with [`Command::key`]. Both appear in tooltips and menus, and both respect a terminal.
///
/// # Disabled means disabled
///
/// While [`Command::enabled`] says no, the action does not run, wherever it comes from: the button is grey, the menu item
/// is grey, and its key does nothing. The `on_action` listener need not check again. The one exception is an action that is
/// dispatched inside an overlay, where the listener is the overlay's own.
#[derive(Clone)]
pub struct Command {
    /// `files.rename`. The palette remembers it and the keymap names it, so never change it.
    pub id: &'static str,
    /// "Rename": a verb, in sentence case, as in the UX spec. [`Command::name_now`] is what to show.
    pub name: SharedString,
    /// The word on its button in the command bar, when that is not `name`.
    pub short_name: Option<SharedString>,
    /// Its glyph.
    pub icon: Option<IconName>,
    /// The id of its button in the command bar. In a menu it is `menu.` and the part after the last dot.
    pub automation_id: SharedString,
    pub(crate) action: Rc<dyn Action>,
    pub(crate) guard: Guard,
    pub(crate) keys: Vec<Keys>,
    name_when: Option<Ask<SharedString>>,
    enabled: Option<Ask<Availability>>,
    toggled: Option<Ask<bool>>,
    /// Left out of the palette: arrow keys and the like.
    internal: bool,
}

impl Command {
    /// A command that is always possible.
    pub fn new<A: Action>(id: &'static str, name: impl Into<SharedString>, action: A) -> Self {
        let last = id.rsplit('.').next().unwrap_or(id).replace('_', "");
        Self {
            id,
            name: name.into(),
            short_name: None,
            icon: None,
            automation_id: format!("commands.{last}").into(),
            action: Rc::new(action),
            guard: guard::<A>(id),
            keys: Vec::new(),
            name_when: None,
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

    /// For a name that depends on what it would do: "Undo move", "Undo rename". It runs while drawing, so it must answer
    /// from memory. The name given to [`Command::new`] is for where there is no window to ask about.
    pub fn name_when(
        mut self,
        name: impl Fn(&CommandScope, &App) -> SharedString + 'static,
    ) -> Self {
        self.name_when = Some(Rc::new(name));
        self
    }

    /// Sets the automation id, when it is not `commands.` and the last part of the id.
    pub fn automation_id(mut self, id: impl Into<SharedString>) -> Self {
        self.automation_id = id.into();
        self
    }

    /// Says when the command is possible: `true`, `false`, or an [`Availability`] with the reason. It runs while drawing,
    /// so it must answer from memory.
    pub fn enabled<A: Into<Availability>>(
        mut self,
        enabled: impl Fn(&CommandScope, &App) -> A + 'static,
    ) -> Self {
        self.enabled = Some(Rc::new(move |scope, cx| enabled(scope, cx).into()));
        self
    }

    /// Makes the command a switch and says whether it is on.
    pub fn toggled(mut self, toggled: impl Fn(&CommandScope, &App) -> bool + 'static) -> Self {
        self.toggled = Some(Rc::new(toggled));
        self
    }

    /// Adds a key that is not in [`keymap::DEFAULT_KEYS`]: `.key("ctrl-k", context::FILE_LIST)`. Call it again for more.
    ///
    /// The first key of a command is the one that tooltips show. A key of [`crate::context::WORKBENCH`] does not reach the
    /// command while a terminal has the keyboard. To keep it there, add it a second time with
    /// [`crate::context::TERMINAL`].
    pub fn key(mut self, keys: &'static str, context: &'static str) -> Self {
        self.keys.push(Keys {
            command: self.id,
            keys,
            context,
            in_terminal: false,
        });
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

    /// What it is called now.
    pub fn name_now(&self, scope: &CommandScope, cx: &App) -> SharedString {
        self.name_when
            .as_ref()
            .map_or_else(|| self.name.clone(), |name| name(scope, cx))
    }

    /// Whether the command is possible now, and why not. A command with a condition is also impossible when the tab says
    /// so: [`TabItem::refusal`](crate::TabItem::refusal).
    pub fn availability(&self, scope: &CommandScope, cx: &App) -> Availability {
        let Some(enabled) = &self.enabled else {
            return Availability::Enabled;
        };
        let refusal = || scope.tab.as_ref()?.refusal(self.id, cx);
        match enabled(scope, cx) {
            Availability::Enabled => {
                refusal().map_or(Availability::Enabled, Availability::DisabledBecause)
            }
            no => no,
        }
    }

    /// Whether the command is possible now.
    pub fn is_enabled(&self, scope: &CommandScope, cx: &App) -> bool {
        self.availability(scope, cx).is_enabled()
    }

    /// Whether anything can make the command impossible.
    pub(crate) fn has_condition(&self) -> bool {
        self.enabled.is_some()
    }

    /// Whether the switch is on. `None` when the command is no switch.
    pub fn is_toggled(&self, scope: &CommandScope, cx: &App) -> Option<bool> {
        self.toggled.as_ref().map(|toggled| toggled(scope, cx))
    }

    /// Whether the palette leaves it out.
    pub fn is_internal(&self) -> bool {
        self.internal
    }

    /// The key to show beside it: "F2".
    pub fn shortcut(&self) -> Option<SharedString> {
        keymap::shortcut_of(self.id, &self.keys)
    }

    /// The key that does it in the tab that is in front, if any does: "Ctrl+Shift+W" and not "Ctrl+W" in a terminal.
    pub fn shortcut_now(&self, scope: &CommandScope, cx: &App) -> Option<SharedString> {
        let in_front = scope.tab.as_ref().map(|tab| tab.kind(cx));
        match in_front {
            Some(TERMINAL_KIND) => keymap::shortcut_in_terminal(self.id, &self.keys),
            _ => self.shortcut(),
        }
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

/// The action is caught on its way down, before the tab or a pane hears of it. Only here its type is known.
fn guard<A: Action>(id: &'static str) -> Guard {
    Rc::new(move |element, workbench| {
        element.capture_action(move |action: &A, window, cx| {
            // Several commands can share a type of action and differ in what it carries.
            let Some(command) =
                Command::find(id, cx).filter(|command| command.action.partial_eq(action))
            else {
                return;
            };
            let Some(workbench) = workbench.upgrade() else {
                return;
            };
            let scope = workbench.read(cx).command_scope(window, cx);
            if !command.is_enabled(&scope, cx) {
                cx.stop_propagation();
            }
        })
    })
}

/// What a command's `enabled` function can look at.
#[derive(Default)]
pub struct CommandScope {
    /// The current tab of the window the command would run in.
    pub tab: Option<Box<dyn TabHandle>>,
    /// The preview pane is on the screen: it is switched on and the window has room for it.
    pub preview_shown: bool,
}

impl CommandScope {
    /// The current tab, if it is of this type.
    pub fn tab_as<T: 'static + gpui::Render>(&self) -> Option<gpui::Entity<T>> {
        self.tab.as_ref()?.view().downcast::<T>().ok()
    }

    /// Where the current tab is.
    pub fn location(&self, cx: &App) -> Option<Location> {
        self.tab.as_ref()?.location(cx)
    }

    /// What is selected in the current tab.
    pub fn selection(&self, cx: &App) -> TabSelection {
        self.tab
            .as_ref()
            .map(|tab| tab.selection(cx))
            .unwrap_or_default()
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
    /// A command with a menu of variants beside it: "New terminal", and a chevron with the other shells.
    ///
    /// The chevron's automation id is the command's with `.menu` behind it.
    Split {
        /// The id of the command that the button runs.
        id: &'static str,
        /// Shows the name beside the icon where there is room.
        show_name: bool,
        /// The entries behind the chevron.
        menu: MenuBuilder,
    },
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
