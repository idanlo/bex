//! A field for one line of text.

mod buffer;
mod element;
mod letters;
mod name_parts;

pub use name_parts::name_without_extension;

use std::{borrow::Cow, ops::Range, rc::Rc, time::Duration};

use gpui::{
    AccessibleAction, Action, App, Bounds, BoxShadow, ClipboardItem, ClipboardKind, Context,
    CursorStyle, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Global,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Point, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, UTF16Selection, Window, accesskit::ActionData, anchored,
    deferred, div, point, prelude::FluentBuilder as _, px,
};

use super::{Sentence, tooltip::tip_surface};
use crate::{
    ActiveTheme as _, ControlExt as _, Elevation, ElevationExt as _, Icon, IconButton, IconName,
    ShowAs, TypeExt as _, metrics,
};
pub(super) use buffer::class;
use buffer::{Buffer, Edit, Words};
use element::TextLine;
pub(super) use letters::Letters;

/// The caret stops blinking after this long without input, so that a window left alone draws nothing.
pub(super) const BLINK_FOR: Duration = Duration::from_secs(5);

/// The longest text a field takes from the person, in the units Windows counts in. No path in Windows is longer.
///
/// The main thread lays the whole text out, and with Hebrew in it twice the text takes about four times as long: a
/// document that is pasted by mistake must not stop the window.
const LONGEST: usize = 32_767;

/// The same for a name in a list, which is where a second Ctrl+V puts a document that the first one made a file of.
/// Hebrew with a symbol at every other word takes a second at [`LONGEST`]. No file system has names of this length, so
/// what is cut is still refused as too long and never becomes a name.
const LONGEST_NAME: usize = 2_048;

/// The key context of every text field. Bindings of lists and trees exclude it, so that letters, Delete, Space and
/// Ctrl+A belong to the text while a name is being edited inside them.
const KEY_CONTEXT: &str = "TextField";

/// Where a caret can go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretStep {
    /// One letter to the left. With a selection, to its start.
    Left,
    /// One letter to the right. With a selection, to its end.
    Right,
    /// To the start of the word.
    WordLeft,
    /// To the start of the next word.
    WordRight,
    /// To the start of the text.
    Start,
    /// To the end of the text.
    End,
}

/// What the keys do in a text field. The keys themselves are in the table of `bex-workbench`, with all others.
///
/// Enter, Esc, Tab, Up and Down are not here: what they do depends on where the field is, so the view around it binds
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Action)]
#[action(namespace = text, no_json)]
pub enum EditText {
    /// Moves the caret.
    Move(CaretStep),
    /// Moves the caret and selects what it passes.
    Select(CaretStep),
    /// Deletes the selection, or what lies between the caret and this place.
    Erase(CaretStep),
    /// Selects everything.
    SelectAll,
    /// Moves the selection to the clipboard.
    Cut,
    /// Copies the selection.
    Copy,
    /// Puts the clipboard's text in place of the selection.
    Paste,
    /// Takes the last change back.
    Undo,
    /// Does it again.
    Redo,
    /// Opens the field's context menu.
    Menu,
}

/// What a field tells its owner. Subscribe with `cx.subscribe_in`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextFieldEvent {
    /// The person changed the text. [`TextField::set_text`] does not send this.
    Changed,
    /// The keyboard went to something else in the window. Going to another window and back does not count.
    ///
    /// The field's own context menu takes the keyboard too, and gives it back. An owner that goes away with the focus
    /// has to wait for that: see `OverlayStack::has_keyboard` in `bex-workbench`.
    Blurred,
}

/// Where a field is used, which decides its size and frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldLook {
    /// In dialogs and settings: 14 px text in a frame as high as a button.
    #[default]
    Form,
    /// In the navigation row: 12 px text, 32 px high. The address and the search box.
    Bar,
    /// Over a name in a list: 12 px text, 22 px high, as wide as the text and never wider than its parent.
    Rename,
    /// No frame of its own; it fills its parent. The command palette.
    Bare,
}

/// Where the context menu of a field opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextMenuPlace {
    /// The pointer, or the caret's lower end.
    pub position: Point<Pixels>,
    /// The Menu key opened it: no animation, and the first item is highlighted.
    pub by_keyboard: bool,
}

/// The context menu of a text that is being edited, for whoever shows it: see [`TextField::set_menu`].
#[derive(Clone, Debug)]
pub struct TextMenu {
    /// Where it opens.
    pub place: TextMenuPlace,
    /// Where the chosen [`EditText`] goes.
    pub focus: FocusHandle,
    /// There is a change to take back.
    pub can_undo: bool,
    /// The text can be changed.
    pub can_change: bool,
    /// There is no text.
    pub is_empty: bool,
    /// Something is selected.
    pub has_selection: bool,
    /// The text may go to the clipboard: it is no password.
    pub may_leave: bool,
}

/// Opens it once the control that asks is done with its event.
pub(super) fn open_text_menu(menu: TextMenu, window: &mut Window, cx: &mut App) {
    if let Some(FieldMenu(open)) = cx.try_global::<FieldMenu>() {
        let open = open.clone();
        window.defer(cx, move |window, cx| open(menu, window, cx));
    }
}

type MenuHandler = Rc<dyn Fn(TextMenu, &mut Window, &mut App)>;

struct FieldMenu(MenuHandler);
impl Global for FieldMenu {}

/// One line of text that can be edited: the address, the search box, a new name, a password.
///
/// It is an entity. Make it once, keep it, and draw it by putting the entity in the tree:
///
/// ```
/// use bex_ui::{TextField, TextFieldEvent};
/// use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Window, div};
///
/// struct NewFolder {
///     name: Entity<TextField>,
/// }
///
/// impl NewFolder {
///     fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
///         let name = cx.new(|cx| {
///             TextField::new("dialog.newfolder.name", "Name", window, cx).with_text("New folder")
///         });
///         name.update(cx, |name, cx| name.select_all(cx));
///         cx.subscribe(&name, |_, name, event, cx| {
///             if *event == TextFieldEvent::Changed {
///                 let problem = name.read(cx).text().contains('/').then(|| "A name can't contain /".into());
///                 name.update(cx, |name, cx| name.set_error(problem, cx));
///             }
///         })
///         .detach();
///         Self { name }
///     }
/// }
///
/// impl Render for NewFolder {
///     fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
///         div().child(self.name.clone())
///     }
/// }
/// ```
///
/// It takes the width of its parent. It handles the caret, selection by mouse and keyboard, words, the clipboard,
/// undo, input methods and scrolling, and it draws an error below itself. Its keys come from the key table of
/// `bex-workbench`; [`EditText`] says which ones and which are left to the owner.
///
/// Offsets are bytes of [`TextField::text`].
pub struct TextField {
    id: SharedString,
    name: SharedString,
    role: Role,
    look: FieldLook,
    placeholder: SharedString,
    icon: Option<IconName>,
    clear: Option<SharedString>,
    trailing: Pixels,
    error: Option<SharedString>,
    refuses: Option<Refused>,
    /// Something that is refused was just typed.
    refused: bool,
    disabled: bool,
    occlude: bool,
    show_as: ShowAs,
    buffer: Buffer,
    focus_handle: FocusHandle,
    /// What was drawn last, to turn a pointer position into a place in the text.
    drawn: Option<Drawn>,
    scroll: Pixels,
    /// The word or place a drag started from, while the button is down.
    selecting: Option<Selecting>,
    caret_on: bool,
    blink: Option<Task<()>>,
    _focus: [Subscription; 2],
}

/// Letters that the text can't have, and the sentence that says so.
struct Refused {
    letters: &'static str,
    message: SharedString,
}

struct Drawn {
    letters: Letters,
    bounds: Bounds<Pixels>,
}

#[derive(Clone)]
struct Selecting {
    start: Range<usize>,
    by_words: bool,
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    /// An empty field. `id` is its automation id and `name` what an accessibility tool calls it.
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_index(0).tab_stop(true);
        let focused = cx.on_focus(&focus_handle, window, |this, _, cx| this.show_caret(cx));
        let blurred = cx.on_blur(&focus_handle, window, |this, window, cx| {
            this.blink = None;
            this.selecting = None;
            this.refused = false;
            this.buffer.unmark();
            // GPUI also says this when the whole window goes to the back. The field keeps the focus then.
            if !this.focus_handle.is_focused(window) {
                cx.emit(TextFieldEvent::Blurred);
            }
            cx.notify();
        });
        Self {
            id: id.into(),
            name: name.into(),
            role: Role::TextInput,
            look: FieldLook::default(),
            placeholder: SharedString::default(),
            icon: None,
            clear: None,
            trailing: Pixels::ZERO,
            error: None,
            refuses: None,
            refused: false,
            disabled: false,
            occlude: false,
            show_as: ShowAs::Live,
            buffer: Buffer::default(),
            focus_handle,
            drawn: None,
            scroll: px(0.),
            selecting: None,
            caret_on: true,
            blink: None,
            _focus: [focused, blurred],
        }
    }

    /// Size and frame. [`FieldLook::Form`] unless said otherwise.
    pub fn look(mut self, look: FieldLook) -> Self {
        self.look = look;
        self.buffer.words = if look == FieldLook::Rename {
            Words::Names
        } else {
            Words::Signs
        };
        self
    }

    /// The text at the start. The caret is behind it.
    pub fn with_text(mut self, text: impl Into<SharedString>) -> Self {
        self.buffer.reset(text.into());
        self
    }

    /// What an empty field says, in grey.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Makes it a search box: a magnifying glass, and a button that empties it while there is text. `clear` is the
    /// name of that button; its id is the field's id with `.clear` behind it.
    pub fn search(mut self, clear: impl Into<SharedString>) -> Self {
        self.role = Role::SearchInput;
        self.icon = Some(IconName::Search);
        self.clear = Some(clear.into());
        self
    }

    /// Shows dots instead of the text, and keeps it away from the clipboard and from accessibility tools.
    pub fn password(mut self) -> Self {
        self.role = Role::PasswordInput;
        self
    }

    /// Leaves out letters that the text can't have, typed or pasted, and says so with `message` until the next key.
    ///
    /// For a new name: `.refusing(r#"\/:*?"<>|"#, "A file name can't contain any of these characters: …")`.
    pub fn refusing(mut self, letters: &'static str, message: impl Into<SharedString>) -> Self {
        self.refuses = Some(Refused {
            letters,
            message: message.into(),
        });
        self
    }

    /// Needed over a drag area of the title bar, as on [`IconButton::occlude`].
    pub fn occlude(mut self) -> Self {
        self.occlude = true;
        self
    }

    /// Draws one state for the gallery.
    pub fn show_as(mut self, state: ShowAs) -> Self {
        self.show_as = state;
        self
    }

    /// The text.
    pub fn text(&self) -> &SharedString {
        self.buffer.text()
    }

    /// Puts `text` in the field with the caret behind it, and forgets what could be undone. It sends no event.
    ///
    /// Do not call it on every [`TextFieldEvent::Changed`]: it moves the caret.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.buffer.reset(text.into());
        cx.notify();
    }

    /// The selected part of the text. Empty when there is only a caret.
    pub fn selected_text(&self) -> &str {
        self.buffer.selected_text()
    }

    /// The selection. It is empty, and at the caret, when nothing is selected.
    pub fn selection(&self) -> Range<usize> {
        self.buffer.selection()
    }

    /// Selects a part of the text, for example a name without its extension. The caret goes to its end.
    pub fn select(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.buffer.select(range);
        self.show_caret(cx);
    }

    /// Selects everything.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.select(0..self.text().len(), cx);
    }

    /// Selects a name without its extension: what Rename starts with for a file. For a folder call
    /// [`TextField::select_all`].
    pub fn select_name(&mut self, cx: &mut Context<Self>) {
        self.select(name_without_extension(self.text()), cx);
    }

    /// What F2 does while a name is edited: it selects the name, then the extension, then both.
    pub fn select_next_part(&mut self, cx: &mut Context<Self>) {
        let next = name_parts::next_part(self.text(), &self.buffer.selection());
        self.select(next, cx);
    }

    /// Whether there is a change to take back.
    pub fn can_undo(&self) -> bool {
        self.buffer.can_undo()
    }

    /// Whether there is a change to do again.
    pub fn can_redo(&self) -> bool {
        self.buffer.can_redo()
    }

    /// Whether the text is hidden behind dots.
    pub fn is_password(&self) -> bool {
        self.role == Role::PasswordInput
    }

    /// What an accessibility tool calls it.
    pub fn name(&self) -> &SharedString {
        &self.name
    }

    /// Shows a sentence below the field that says what is wrong, or takes it away.
    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        if self.error != error {
            self.error = error;
            cx.notify();
        }
    }

    /// Changes what an accessibility tool calls the field, for one that stays while its purpose changes: "Search
    /// Downloads".
    pub fn set_name(&mut self, name: impl Into<SharedString>, cx: &mut Context<Self>) {
        let name = name.into();
        if self.name != name {
            self.name = name;
            cx.notify();
        }
    }

    /// Changes the automation id, for one of several fields whose place among them changes.
    pub fn set_id(&mut self, id: impl Into<SharedString>, cx: &mut Context<Self>) {
        let id = id.into();
        if self.id != id {
            self.id = id;
            cx.notify();
        }
    }

    /// Changes what the empty field says.
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    /// Keeps room at the right end, inside the frame, for something that the owner draws there.
    pub fn set_trailing_space(&mut self, space: Pixels, cx: &mut Context<Self>) {
        if self.trailing != space {
            self.trailing = space;
            cx.notify();
        }
    }

    /// Greys the field out. Its text can still be read, but not changed or focused.
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }

    /// Says how the context menu of every text that can be edited opens. `bex-workbench` does this once; nobody else needs to.
    pub fn set_menu(cx: &mut App, open: impl Fn(TextMenu, &mut Window, &mut App) + 'static) {
        cx.set_global(FieldMenu(Rc::new(open)));
    }

    /// Changes the text the way the person does, so that it can be undone and the owner is told.
    fn edit(&mut self, range: Range<usize>, new: &str, edit: Edit, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        // What doesn't fit is left out without a word, as in the fields of Windows.
        let replaced = self.text().get(range.clone()).map_or(0, utf16_len);
        let others = utf16_len(self.text()).saturating_sub(replaced);
        let had_text = !new.is_empty();
        let longest = if self.look == FieldLook::Rename {
            LONGEST_NAME
        } else {
            LONGEST
        };
        let new = beginning(new, longest.saturating_sub(others));
        let allowed = self.allowed(new);
        // Only what is refused was typed, or the field is full: the selection stays, as if the key had not been pressed.
        let nothing_left = allowed.is_empty() && had_text;
        let refused = allowed.len() < new.len();
        if !nothing_left && self.buffer.replace(range, &allowed, edit) {
            cx.emit(TextFieldEvent::Changed);
        }
        self.show_caret(cx);
        self.refused = refused;
    }

    fn allowed<'a>(&self, new: &'a str) -> Cow<'a, str> {
        match &self.refuses {
            Some(refuses) if new.contains(|c| refuses.letters.contains(c)) => Cow::Owned(
                new.chars()
                    .filter(|c| !refuses.letters.contains(*c))
                    .collect(),
            ),
            _ => Cow::Borrowed(new),
        }
    }

    /// The sentence that goes with the field now.
    fn message(&self) -> Option<SharedString> {
        self.refuses
            .as_ref()
            .filter(|_| self.refused)
            .map(|refuses| refuses.message.clone())
            .or_else(|| self.error.clone())
    }

    fn target(&self, step: CaretStep) -> usize {
        let (buffer, caret) = (&self.buffer, self.buffer.caret());
        // Where words begin is nobody's business when the letters are hidden.
        let hidden = self.is_password();
        match step {
            CaretStep::Left => buffer.previous(caret),
            CaretStep::Right => buffer.next(caret),
            CaretStep::WordLeft if hidden => 0,
            CaretStep::WordRight if hidden => buffer.text().len(),
            CaretStep::WordLeft => buffer.previous_word(caret),
            CaretStep::WordRight => buffer.next_word(caret),
            CaretStep::Start => 0,
            CaretStep::End => buffer.text().len(),
        }
    }

    fn on_edit(&mut self, action: &EditText, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.buffer.selection();
        match *action {
            EditText::Move(step) => {
                let target = match step {
                    CaretStep::Left if !selection.is_empty() => selection.start,
                    CaretStep::Right if !selection.is_empty() => selection.end,
                    step => self.target(step),
                };
                self.buffer.move_to(target, false);
                self.show_caret(cx);
            }
            EditText::Select(step) => {
                self.buffer.move_to(self.target(step), true);
                self.show_caret(cx);
            }
            EditText::Erase(step) => {
                let edit = match step {
                    _ if !selection.is_empty() => Edit::Whole,
                    CaretStep::Left => Edit::DeleteBack,
                    CaretStep::Right => Edit::DeleteForward,
                    _ => Edit::Whole,
                };
                let range = if selection.is_empty() {
                    let (caret, target) = (self.buffer.caret(), self.target(step));
                    caret.min(target)..caret.max(target)
                } else {
                    selection
                };
                self.edit(range, "", edit, cx);
            }
            EditText::SelectAll => self.select_all(cx),
            EditText::Cut => {
                if self.copy(cx) {
                    self.edit(selection, "", Edit::Whole, cx);
                }
            }
            EditText::Copy => _ = self.copy(cx),
            EditText::Paste => self.paste_clipboard(window, cx),
            EditText::Undo | EditText::Redo if self.disabled => {}
            EditText::Undo => {
                if self.buffer.undo() {
                    cx.emit(TextFieldEvent::Changed);
                    self.show_caret(cx);
                }
            }
            EditText::Redo => {
                if self.buffer.redo() {
                    cx.emit(TextFieldEvent::Changed);
                    self.show_caret(cx);
                }
            }
            EditText::Menu => {
                let position = self.caret_position();
                self.open_menu(
                    TextMenuPlace {
                        position,
                        by_keyboard: true,
                    },
                    window,
                    cx,
                );
            }
        }
    }

    fn copy(&self, cx: &mut Context<Self>) -> bool {
        let text = self.selected_text();
        if text.is_empty() || self.is_password() {
            return false;
        }
        cx.write_clipboard(
            ClipboardKind::Standard,
            ClipboardItem::new_string(text.to_owned()),
        );
        true
    }

    fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The program that owns the clipboard may take its time to hand the text over.
        let read = cx.read_clipboard_async(ClipboardKind::Standard);
        cx.spawn_in(window, async move |this, cx| {
            let text = match read.await {
                Ok(item) => item.and_then(|item| item.text()),
                Err(error) => {
                    log::warn!("cannot read the clipboard: {error}");
                    None
                }
            };
            if let Some(text) = text {
                this.update(cx, |this, cx| {
                    let selection = this.buffer.selection();
                    this.edit(selection, &one_line(&text), Edit::Whole, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Shows the caret now and lets it blink for a while.
    fn show_caret(&mut self, cx: &mut Context<Self>) {
        self.refused = false;
        self.caret_on = true;
        cx.notify();
        let Some(interval) = cx
            .theme()
            .system
            .caret_blink
            .filter(|interval| !interval.is_zero())
        else {
            self.blink = None;
            return;
        };
        // An even number of changes, so that the caret stays on in the end.
        let changes = (BLINK_FOR.as_millis() / interval.as_millis().max(1)).max(2) / 2 * 2;
        self.blink = Some(cx.spawn(async move |this, cx| {
            for _ in 0..changes {
                cx.background_executor().timer(interval).await;
                let shown = this.update(cx, |this, cx| {
                    this.caret_on = !this.caret_on;
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        }));
    }

    /// The caret's lower end in the window, for the menu.
    fn caret_position(&self) -> Point<Pixels> {
        self.drawn.as_ref().map_or_else(Point::default, |drawn| {
            let caret = self.to_shown(self.buffer.caret());
            point(
                drawn.bounds.left() + drawn.letters.caret(caret) - self.scroll,
                drawn.bounds.bottom(),
            )
        })
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        self.drawn.as_ref().map_or(0, |drawn| {
            let x = position.x - drawn.bounds.left() + self.scroll;
            self.byte_of_shown(drawn.letters.nearest(x))
        })
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A row or a dialog around the field must not take the click for itself.
        cx.stop_propagation();
        if self.disabled {
            return;
        }
        window.focus(&self.focus_handle, cx);
        let index = self.index_at(event.position);
        match event.click_count {
            1 if event.modifiers.shift => {
                let anchor = if self.buffer.reversed() {
                    self.buffer.selection().end
                } else {
                    self.buffer.selection().start
                };
                self.buffer.move_to(index, true);
                self.selecting = Some(Selecting {
                    start: anchor..anchor,
                    by_words: false,
                });
            }
            1 => {
                self.buffer.move_to(index, false);
                self.selecting = Some(Selecting {
                    start: index..index,
                    by_words: false,
                });
            }
            2 if !self.is_password() => {
                let word = self.buffer.word_at(index);
                self.buffer.select(word.clone());
                self.selecting = Some(Selecting {
                    start: word,
                    by_words: true,
                });
            }
            _ => {
                self.buffer.select(0..self.text().len());
                self.selecting = None;
            }
        }
        self.show_caret(cx);
    }

    fn on_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(Selecting { start, by_words }) = self.selecting.clone() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The button came up outside the window.
            self.selecting = None;
            return;
        }
        let index = self.index_at(event.position);
        let reached = if by_words {
            self.buffer.word_at(index)
        } else {
            index..index
        };
        if index < start.start {
            self.buffer.select(start.end..reached.start);
        } else {
            self.buffer.select(start.start..reached.end.max(start.end));
        }
        self.show_caret(cx);
    }

    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.disabled {
            return;
        }
        window.focus(&self.focus_handle, cx);
        let index = self.index_at(event.position);
        let selection = self.buffer.selection();
        if selection.is_empty() || !(selection.start..=selection.end).contains(&index) {
            self.buffer.move_to(index, false);
        }
        self.show_caret(cx);
        self.open_menu(
            TextMenuPlace {
                position: event.position,
                by_keyboard: false,
            },
            window,
            cx,
        );
    }

    fn open_menu(&self, place: TextMenuPlace, window: &mut Window, cx: &mut Context<Self>) {
        let menu = TextMenu {
            place,
            focus: self.focus_handle.clone(),
            can_undo: self.can_undo(),
            can_change: true,
            is_empty: self.text().is_empty(),
            has_selection: !self.selection().is_empty(),
            may_leave: !self.is_password(),
        };
        open_text_menu(menu, window, cx);
    }

    /// What is on the screen: the text, or one dot for each of its letters.
    fn shown(&self) -> SharedString {
        if self.is_password() {
            let letters = self.shown_len(self.text().len());
            "•".repeat(letters).into()
        } else {
            self.text().clone()
        }
    }

    fn shown_len(&self, offset: usize) -> usize {
        use unicode_segmentation::UnicodeSegmentation as _;
        self.text()[..offset].graphemes(true).count()
    }

    fn to_shown(&self, offset: usize) -> usize {
        if self.is_password() {
            self.shown_len(offset) * '•'.len_utf8()
        } else {
            offset
        }
    }

    fn byte_of_shown(&self, offset: usize) -> usize {
        if !self.is_password() {
            return offset;
        }
        (0..offset / '•'.len_utf8()).fold(0, |at, _| self.buffer.next(at))
    }
}

/// Text from the clipboard as one line. A path copied together with the line break behind it is the usual case.
fn one_line(text: &str) -> String {
    let mut line = String::new();
    for part in text
        .trim_matches(['\r', '\n'])
        .split(['\r', '\n'])
        .filter(|part| !part.is_empty())
    {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(part);
        // A unit has three bytes at most, so a field has no room for what comes after this.
        if line.len() > LONGEST * 3 {
            break;
        }
    }
    line
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// As much of `text` as has room in `units` of UTF-16, without cutting through what looks like one letter.
fn beginning(text: &str, units: usize) -> &str {
    use unicode_segmentation::UnicodeSegmentation as _;
    // Every unit has at least one byte, so most text needs no counting.
    if text.len() <= units {
        return text;
    }
    let mut left = units;
    let end = text
        .grapheme_indices(true)
        .find(|(_, letter)| match left.checked_sub(utf16_len(letter)) {
            Some(rest) => {
                left = rest;
                false
            }
            None => true,
        })
        .map_or(text.len(), |(index, _)| index);
    &text[..end]
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let focused = match self.show_as {
            ShowAs::Live => self.focus_handle.is_focused(window),
            state => state == ShowAs::Focused,
        };
        let framed = self.look != FieldLook::Bare;
        let inside = |y: Pixels, color| BoxShadow::new(px(0.), y, color).inset();
        let (fill, edge) = match self.look {
            _ if self.disabled => (colors.control_fill_color_disabled, None),
            FieldLook::Bare => (colors.subtle_fill_color_transparent, None),
            FieldLook::Rename => (
                colors.solid_background_fill_color_quarternary,
                Some(inside(px(-2.), colors.accent_fill_color_default)),
            ),
            _ if focused => (
                colors.control_fill_color_input_active,
                Some(inside(px(-2.), colors.accent_fill_color_default)),
            ),
            // At rest the search box looks like the address beside it.
            FieldLook::Bar => (colors.control_fill_color_default, None),
            FieldLook::Form => (
                colors.control_fill_color_default,
                Some(inside(px(-1.), colors.control_strong_stroke_color_default)),
            ),
        };
        let clear = self
            .clear
            .clone()
            .filter(|_| !self.text().is_empty() && !self.disabled);

        let field =
            div()
                .control(self.id.clone(), self.role, self.name.clone())
                .aria_value(self.shown())
                .when(!self.placeholder.is_empty(), |field| {
                    field.aria_placeholder(self.placeholder.clone())
                })
                .when(self.disabled, |field| field.aria_disabled(true))
                .when_some(self.message(), |field, message| {
                    field.aria_description(message)
                })
                .key_context(KEY_CONTEXT)
                .flex()
                .items_center()
                .min_w_0()
                .overflow_hidden()
                .text_color(if self.disabled {
                    colors.text_fill_color_disabled
                } else {
                    colors.text_fill_color_primary
                })
                .map(|field| match self.look {
                    FieldLook::Form => field
                        .type_body(&theme.fonts)
                        .w_full()
                        .h(theme.sizes.control_height)
                        .px(px(10.)),
                    FieldLook::Bar => field
                        .type_list(&theme.fonts)
                        .w_full()
                        .h(metrics::CONTROL_HEIGHT)
                        .px(px(10.)),
                    FieldLook::Rename => field
                        .type_list(&theme.fonts)
                        .flex_none()
                        .max_w_full()
                        .px(px(3.))
                        .py(px(2.)),
                    FieldLook::Bare => field.type_body(&theme.fonts).size_full(),
                })
                .bg(fill)
                .when(framed, |field| {
                    field
                        .rounded(metrics::CONTROL_CORNER_RADIUS)
                        .border_1()
                        .border_color(colors.control_stroke_color_default)
                })
                .when_some(edge, |field, edge| field.shadow(vec![edge]))
                .when(
                    !self.disabled && !focused && framed && self.look != FieldLook::Rename,
                    |field| field.hover(|style| style.bg(colors.control_fill_color_secondary)),
                )
                .when(self.occlude, |field| field.occlude())
                .when(!self.disabled, |field| {
                    field
                        .track_focus(&self.focus_handle)
                        .cursor(CursorStyle::IBeam)
                        .on_action(cx.listener(Self::on_edit))
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                        .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
                        .on_a11y_action(AccessibleAction::SetValue, {
                            let field = cx.weak_entity();
                            move |data, _, cx| {
                                let Some(ActionData::Value(value)) = data else {
                                    return;
                                };
                                let value = one_line(value);
                                field
                                    .update(cx, |field, cx| {
                                        let all = 0..field.text().len();
                                        field.edit(all, &value, Edit::Whole, cx);
                                    })
                                    .ok();
                            }
                        })
                })
                .when_some(self.icon, |field, icon| {
                    field.child(div().flex_none().mr(metrics::SPACE_S).child(
                        Icon::new(icon).color(if self.disabled {
                            colors.text_fill_color_disabled
                        } else {
                            colors.text_fill_color_secondary
                        }),
                    ))
                })
                .child(TextLine::new(cx.entity()))
                .when_some(clear, |field, name| {
                    let this = cx.weak_entity();
                    field.child(
                        div().flex_none().ml(metrics::SPACE_XS).mr(px(-7.)).child(
                            IconButton::new(format!("{}.clear", self.id), IconName::Close, name)
                                .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
                                .on_press(move |_, window, cx| {
                                    this.update(cx, |this, cx| {
                                        let all = 0..this.text().len();
                                        this.edit(all, "", Edit::Whole, cx);
                                        window.focus(&this.focus_handle, cx);
                                    })
                                    .ok();
                                }),
                        ),
                    )
                })
                .when(self.trailing > Pixels::ZERO, |field| {
                    field.child(div().flex_none().w(self.trailing))
                });

        match (self.look, self.message()) {
            (FieldLook::Rename, message) => div()
                .relative()
                .flex()
                .flex_none()
                .max_w_full()
                .child(field)
                .when_some(message, |place, message| {
                    let note = tip_surface(&theme)
                        .control(format!("{}.error", self.id), Role::Alert, message.clone())
                        .elevation(Elevation::Tooltip, &theme)
                        .child(Sentence::new(message));
                    // Over the rows below, which stay where they are.
                    place.child(
                        div().absolute().left_0().top_full().child(
                            deferred(
                                anchored()
                                    .offset(point(px(0.), metrics::SPACE_XS))
                                    .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                                    .child(note),
                            )
                            .with_priority(1),
                        ),
                    )
                })
                .into_any_element(),
            (FieldLook::Form, Some(error)) => div()
                .flex()
                .flex_col()
                .w_full()
                .gap(metrics::SPACE_XS)
                .child(field)
                .child(
                    div()
                        .control(format!("{}.error", self.id), Role::Label, error.clone())
                        .type_list(&theme.fonts)
                        .text_color(colors.system_fill_color_critical)
                        .child(Sentence::new(error)),
                )
                .into_any_element(),
            _ => field.into_any_element(),
        }
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_password() {
            return None;
        }
        let range = self.buffer.bytes_of_utf16(&range);
        *adjusted = Some(self.buffer.range_to_utf16(&range));
        Some(self.text().get(range)?.to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selection()),
            reversed: self.buffer.reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        Some(self.buffer.range_to_utf16(&self.buffer.marked()?))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.input_range(range);
        self.edit(range, &one_line(text), Edit::Type, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = self.input_range(range);
        // The selection is relative to the new text and counts UTF-16 units, as everything from an input method.
        let bytes = |units: usize| {
            let mut left = units;
            text.char_indices()
                .find(|(_, c)| {
                    let here = left == 0;
                    left = left.saturating_sub(c.len_utf16());
                    here
                })
                .map_or(text.len(), |(index, _)| index)
        };
        let selected = selected.map_or(text.len()..text.len(), |selected| {
            bytes(selected.start)..bytes(selected.end)
        });
        self.buffer.compose(range, text, selected);
        cx.emit(TextFieldEvent::Changed);
        self.show_caret(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let drawn = self.drawn.as_ref()?;
        let range = self.buffer.bytes_of_utf16(&range);
        let x = |offset| bounds.left() + drawn.letters.caret(self.to_shown(offset)) - self.scroll;
        let (start, end) = (x(range.start), x(range.end));
        Some(Bounds::from_corners(
            point(start.min(end), bounds.top()),
            point(start.max(end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.to_utf16(self.index_at(position)))
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.buffer.bytes_of_utf16(&range);
        self.select(range, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.to_utf16(self.text().len()))
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.disabled
    }
}

impl TextField {
    /// The part of the text new input replaces.
    fn input_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| self.buffer.bytes_of_utf16(&range))
            .or_else(|| self.buffer.marked())
            .unwrap_or_else(|| self.buffer.selection())
    }
}

#[cfg(test)]
mod tests;
