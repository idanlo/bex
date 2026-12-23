//! The actions of the window itself.
//!
//! A feature crate defines its own actions with `gpui::actions!` and registers a [`crate::Command`] for each. The
//! keys are all in [`crate::keymap`].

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
        /// Edits the address.
        EditAddress,
        /// Edits the address and lists recent locations.
        ShowRecentLocations,
        /// Puts the keyboard in the search box.
        FocusSearch,
        /// Opens the command palette. Reserved: the palette is not built yet, and a crate that builds it
        /// registers the handler with [`crate::register_action`].
        OpenPalette,
        /// Shows or hides the preview pane, in every window.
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
    ]
);

actions!(
    movement,
    [
        /// The Left arrow inside a bar, a strip, a tree or a menu.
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
    ]
);

/// Shows the tab at this place in the strip. Nothing happens when there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = workbench, no_json)]
pub struct ActivateTab {
    /// Counted from 0; the keys Ctrl+1 to Ctrl+8 are 0 to 7.
    pub index: usize,
}
