//! Quick Look's commands. Their keys are in the table of `bex-workbench`; those of the pane, which only work while it has
//! the keyboard, are here.

use bex_ui::IconName;
use bex_workbench::{
    Command,
    actions::{FocusNext, FocusPrevious},
    register_command,
};
use gpui::{App, actions};

actions!(
    preview,
    [
        /// Opens Quick Look for the selection, or closes it.
        ToggleQuickLook,
        /// Fills the window with Quick Look, or goes back.
        ToggleFullScreen,
        /// The previous of several selected items, or the previous page.
        Previous,
        /// The next of several selected items, or the next page.
        Next,
        /// Up by a page or a screenful.
        PageUp,
        /// Down by a page or a screenful.
        PageDown,
        /// To the start.
        First,
        /// To the end.
        Last,
        /// Up by three lines.
        LineUp,
        /// Down by three lines.
        LineDown,
        /// Larger.
        ZoomIn,
        /// Smaller.
        ZoomOut,
        /// As large as fits.
        ZoomToFit,
        /// Copies the selected text.
        CopyText,
        /// Selects all of the text.
        SelectAllText,
        /// Gives the keyboard back to the list.
        LeavePane,
        /// Space in Quick Look: plays a sound or pauses it, and closes everything else.
        PlayOrClose,
        /// Plays the sound, or pauses it.
        TogglePlay,
        /// No sound, or sound again.
        ToggleMute,
        /// Writes the changed tags into the file.
        SaveTags,
        /// Enter in a field of the form: another artist after the last one, and everywhere else it saves.
        EnterInTags,
        /// Leaves the form for the tags.
        LeaveTags,
        /// Takes the picture on the clipboard as the cover.
        PastePicture,
    ]
);

/// Around the pane.
pub(crate) const PANE: &str = "Preview";
/// In the pane, but not in its password field.
const IN_PANE: &str = "Preview && !TextField";

/// The pane while it shows a player.
pub(crate) const PLAYER: &str = "Preview Player";
const IN_PLAYER: &str = "Player && !TextField";
/// Around the form for the tags.
pub(crate) const TAGS: &str = "TagsForm";

pub(crate) fn register(cx: &mut App) {
    let commands = [
        Command::new("files.quick_look", "Quick Look", ToggleQuickLook)
            .icon(IconName::QuickLook)
            .enabled(|scope, cx| !scope.selection(cx).is_empty()),
        Command::new("quicklook.full_screen", "Full screen", ToggleFullScreen).internal(),
        // While a password is typed Quick Look's other keys are for the field.
        Command::new("quicklook.close", "Close", ToggleQuickLook)
            .key("escape", "QuickLookField")
            .internal(),
        Command::new("quicklook.previous", "Previous item", Previous)
            .key("left", IN_PANE)
            .internal(),
        Command::new("quicklook.next", "Next item", Next)
            .key("right", IN_PANE)
            .internal(),
        Command::new("quicklook.page_up", "Page up", PageUp)
            .key("pageup", IN_PANE)
            .internal(),
        Command::new("quicklook.page_down", "Page down", PageDown)
            .key("pagedown", IN_PANE)
            .internal(),
        Command::new("quicklook.first", "Start", First)
            .key("home", IN_PANE)
            .internal(),
        Command::new("quicklook.last", "End", Last)
            .key("end", IN_PANE)
            .internal(),
        Command::new("quicklook.zoom_in", "Zoom in", ZoomIn)
            .key("ctrl-+", IN_PANE)
            .key("ctrl-=", IN_PANE)
            .internal(),
        Command::new("quicklook.zoom_out", "Zoom out", ZoomOut)
            .key("ctrl--", IN_PANE)
            .internal(),
        Command::new("quicklook.zoom_to_fit", "Fit", ZoomToFit)
            .key("ctrl-0", IN_PANE)
            .internal(),
        Command::new("quicklook.copy", "Copy", CopyText)
            .key("ctrl-c", IN_PANE)
            .internal(),
        Command::new("preview.line_up", "Up", LineUp)
            .key("up", IN_PANE)
            .internal(),
        Command::new("preview.line_down", "Down", LineDown)
            .key("down", IN_PANE)
            .internal(),
        Command::new("preview.select_all", "Select all", SelectAllText)
            .key("ctrl-a", IN_PANE)
            .internal(),
        Command::new("preview.leave", "Back to the list", LeavePane)
            .key("escape", IN_PANE)
            .internal(),
        Command::new("quicklook.play_or_close", "Play or close", PlayOrClose).internal(),
        Command::new("player.toggle", "Play or pause", TogglePlay)
            .key("k", IN_PLAYER)
            .key("space", IN_PLAYER)
            .internal(),
        Command::new("player.toggle_mute", "Mute", ToggleMute)
            .key("m", IN_PLAYER)
            .internal(),
        Command::new("tags.save_now", "Save", SaveTags)
            .key("ctrl-s", TAGS)
            .internal(),
        Command::new("tags.enter", "Enter", EnterInTags)
            .key("enter", "TagsForm > TextField")
            .internal(),
        Command::new("tags.leave", "Cancel", LeaveTags)
            .key("escape", TAGS)
            .key("escape", "TagsForm > TextField")
            .internal(),
        Command::new("tags.paste_picture", "Paste picture", PastePicture)
            .key("ctrl-v", "TagsForm && !TextField")
            .internal(),
        // Quick Look has none of the keys of the window while something is typed in it.
        Command::new("tags.next_field", "Next field", FocusNext)
            .key("tab", "QuickLookField")
            .internal(),
        Command::new("tags.previous_field", "Previous field", FocusPrevious)
            .key("shift-tab", "QuickLookField")
            .internal(),
    ];
    for command in commands {
        register_command(command, cx);
    }
}
