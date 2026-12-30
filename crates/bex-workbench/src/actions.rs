//! The actions of the window itself, and those that several crates answer.
//!
//! A feature crate defines its own actions with `gpui::actions!` and registers a [`crate::Command`] for each. The
//! keys are in [`crate::keymap`].

use gpui::{Action, actions};

actions!(
    workbench,
    [
        /// Opens a new tab at the end of the strip and shows it.
        NewTab,
        /// Closes the current tab. On the last tab, closes the window.
        CloseTab,
        /// Opens the tab that was closed last, with its history.
        ReopenTab,
        /// Shows the next tab, going around at the end.
        NextTab,
        /// Shows the previous tab, going around at the start.
        PreviousTab,
        /// Shows the last tab.
        LastTab,
        /// Moves the focused tab one place towards the start.
        MoveTabBackward,
        /// Moves the focused tab one place towards the end.
        MoveTabForward,
        /// Puts the tabs down the side, or back along the top, in every window.
        ToggleSideTabs,
        /// Collapses the side tabs to icons, or expands them.
        ToggleTabsCollapsed,
        /// Opens another window at this location.
        NewWindow,
        /// Covers the whole screen, or goes back.
        ToggleFullScreen,
        /// Moves the keyboard to the next pane, in the order of ux-spec.md section 2.
        FocusNextPane,
        /// Moves the keyboard to the previous pane.
        FocusPreviousPane,
        /// The Tab key: the next stop, inside a dialog only within it.
        FocusNext,
        /// Shift+Tab.
        FocusPrevious,
        /// Alt+E: yes to the card of the first start, while it asks.
        AcceptOffer,
        /// Edits the address, all of it selected.
        EditAddress,
        /// Edits the address and lists recent locations.
        ShowRecentLocations,
        /// Enter in the address: goes there.
        GoToAddress,
        /// Ctrl+Enter in the address: goes there in a new tab.
        GoToAddressInNewTab,
        /// Tab in the address: takes over the highlighted suggestion, or the first one.
        CompleteAddress,
        /// Esc in the address: shows the current place again.
        LeaveAddress,
        /// Puts the keyboard in the search box.
        FocusSearch,
        /// Enter in the search box: to the first result, or to the next match in a tab that marks them in place.
        EnterResults,
        /// F3 in the search box: the next match.
        NextMatch,
        /// Shift+Enter or Shift+F3 in the search box: the match before.
        PreviousMatch,
        /// Esc in the search box: shows the folder again.
        ClearSearch,
        /// Opens the command palette.
        OpenPalette,
        /// Shows the settings, in a tab.
        OpenSettings,
        /// Shows this folder in File Explorer of Windows.
        OpenInFileExplorer,
        /// Shows or hides the preview pane, in every window. In a window without room for it, runs `files.quick_look`.
        TogglePreview,
        /// Goes back in the current tab's history.
        GoBack,
        /// Goes forward in the current tab's history.
        GoForward,
        /// Goes to what contains the current location.
        GoUp,
        /// Reads the current location again.
        Refresh,
        /// Esc in an overlay: closes the topmost one.
        Dismiss,
        /// Enter in a field of a dialog: presses the main button.
        ConfirmDialog,
        /// Opens the navigation pane at the current place.
        RevealInNavPane,
        /// Shift+F10 and the Menu key: the context menu of what has the keyboard.
        ///
        /// Open it at the focused element, not at the pointer, and with [`crate::MenuOptions::by_keyboard`] set.
        ShowContextMenu,
    ]
);

actions!(
    movement,
    [
        /// The Left arrow inside a bar, a strip, a tree, a menu or a map.
        MoveLeft,
        /// The Right arrow.
        MoveRight,
        /// The Up arrow.
        MoveUp,
        /// The Down arrow.
        MoveDown,
        /// Home.
        MoveFirst,
        /// End.
        MoveLast,
        /// Enter or Space on the item that has the keyboard.
        Activate,
        /// Ctrl+Enter: opens the item in a new tab.
        ActivateInNewTab,
        /// `+` on the number pad: opens the row of the tree.
        Expand,
        /// `-` on the number pad: closes it.
        Collapse,
        /// `*` on the number pad: opens it and everything below.
        ExpandAll,
        /// Alt+Shift+Up: puts the row of the tree one place up.
        MoveRowUp,
        /// Alt+Shift+Down: one place down.
        MoveRowDown,
    ]
);

/// Shows the tab at this place in the strip. Nothing happens when there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = workbench, no_json)]
pub struct ActivateTab {
    /// Counted from 0; the keys Ctrl+1 to Ctrl+8 are 0 to 7.
    pub index: usize,
}

/// An arrow key, Home, End, PageUp or PageDown in a list of files, with or without Shift and Ctrl.
///
/// One action, because one function answers all 32 keys: find the row [`MoveInList::to`] leads to, then do to the
/// selection what [`MoveInList::how`] says. `bex_core::dir::Selection` has a method for each.
///
/// ```
/// use bex_core::dir::{Selection, Snapshot};
/// use bex_workbench::actions::{ListMove, MoveInList};
///
/// fn apply(action: &MoveInList, row: usize, selection: &mut Selection, snapshot: &Snapshot) {
///     match action.how {
///         ListMove::Select => selection.select(snapshot, row),
///         ListMove::Extend => selection.extend_to(snapshot, row),
///         ListMove::FocusOnly => selection.focus_row(snapshot, row),
///         ListMove::AddRange => selection.add_range_to(snapshot, row),
///     }
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = list, no_json)]
pub struct MoveInList {
    /// Which way.
    pub to: ListStep,
    /// What it does to the selection.
    pub how: ListMove,
}

/// Where a key leads in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs, reason = "each is the key of the same name")]
pub enum ListStep {
    Up,
    Down,
    Left,
    Right,
    /// Home.
    First,
    /// End.
    Last,
    PageUp,
    PageDown,
}

impl ListStep {
    /// Every step, in the order of `keymap::LIST_KEYS`.
    pub(crate) const ALL: [Self; 8] = [
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::First,
        Self::Last,
        Self::PageUp,
        Self::PageDown,
    ];
}

/// What moving does to the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMove {
    /// The plain key: selects the new row and nothing else.
    Select,
    /// Shift: selects from the anchor to the new row.
    Extend,
    /// Ctrl: moves only the keyboard.
    FocusOnly,
    /// Ctrl+Shift: adds the range to what was already selected.
    AddRange,
}

impl ListMove {
    /// Every form, in the order of `keymap::LIST_KEYS`.
    pub(crate) const ALL: [Self; 4] = [Self::Select, Self::Extend, Self::FocusOnly, Self::AddRange];
}
