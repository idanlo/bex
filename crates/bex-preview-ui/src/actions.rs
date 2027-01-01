//! Quick Look's commands. Their keys are in the table of `bex-workbench`; those of the pane, which only work while it has
//! the keyboard, are here.

use bex_ui::{EditLines, IconName, LineStep};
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
        /// Writes the changed text into the file.
        SaveText,
        /// Leaves the text that is edited.
        LeaveText,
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
/// Around a text that is edited.
pub(crate) const TEXT: &str = "TextForm";
/// In it. The keys of every text field are there too, and these go before them: Home is the start of the row and not of the
/// text.
const IN_TEXT: &str = "TextForm > TextArea";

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
        Command::new("textedit.save_now", "Save", SaveText)
            .key("ctrl-s", TEXT)
            .internal(),
        Command::new("textedit.leave", "Cancel", LeaveText)
            .key("escape", TEXT)
            .key("escape", IN_TEXT)
            .internal(),
        // Quick Look has none of the keys of the window while something is typed in it.
        Command::new("tags.next_field", "Next field", FocusNext)
            .key("tab", "QuickLookField")
            .internal(),
        Command::new("tags.previous_field", "Previous field", FocusPrevious)
            .key("shift-tab", "QuickLookField")
            .internal(),
    ];
    for command in commands.into_iter().chain(edit_commands()) {
        register_command(command, cx);
    }
}

/// The keys for a text of many lines, which nothing else has.
fn edit_commands() -> impl Iterator<Item = Command> {
    use EditLines::{Move, NewLine, Select, Tab};
    use LineStep::{Down, LineEnd, LineStart, PageDown, PageUp, Up};
    let commands = [
        ("textedit.up", "Line up", Move(Up), "up"),
        ("textedit.down", "Line down", Move(Down), "down"),
        ("textedit.page_up", "Page up", Move(PageUp), "pageup"),
        (
            "textedit.page_down",
            "Page down",
            Move(PageDown),
            "pagedown",
        ),
        (
            "textedit.line_start",
            "Start of line",
            Move(LineStart),
            "home",
        ),
        ("textedit.line_end", "End of line", Move(LineEnd), "end"),
        (
            "textedit.select_up",
            "Select line up",
            Select(Up),
            "shift-up",
        ),
        (
            "textedit.select_down",
            "Select line down",
            Select(Down),
            "shift-down",
        ),
        (
            "textedit.select_page_up",
            "Select page up",
            Select(PageUp),
            "shift-pageup",
        ),
        (
            "textedit.select_page_down",
            "Select page down",
            Select(PageDown),
            "shift-pagedown",
        ),
        (
            "textedit.select_line_start",
            "Select to start of line",
            Select(LineStart),
            "shift-home",
        ),
        (
            "textedit.select_line_end",
            "Select to end of line",
            Select(LineEnd),
            "shift-end",
        ),
        ("textedit.new_line", "New line", NewLine, "enter"),
        ("textedit.tab", "Tab", Tab, "tab"),
    ];
    commands.into_iter().map(|(id, name, action, key)| {
        let command = Command::new(id, name, action).key(key, IN_TEXT).internal();
        match action {
            NewLine => command.key("shift-enter", IN_TEXT),
            _ => command,
        }
    })
}
