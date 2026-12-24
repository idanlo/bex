//! Keys, text and the clipboard.

use std::ops::Range;

use bex_core::path::LocalPath;
use bex_term::{
    Activity, Direction, Modes, ShellKind,
    keys::{self, Action, Mods},
};
use bex_ui::Checkbox;
use bex_workbench::{AppSettings, Dialog, DialogAnswer, TabEvent, Workbench, actions, show_dialog};
use gpui::{
    AppContext as _, Bounds, ClipboardEntry, ClipboardItem, ClipboardKind, Context,
    EntityInputHandler, ExternalPaths, FocusHandle, IntoElement, KeyDownEvent, Modifiers, Pixels,
    Point, Render, UTF16Selection, Window,
};

use crate::tab::TerminalTab;

pub(crate) fn mods(modifiers: Modifiers) -> Mods {
    Mods {
        shift: modifiers.shift,
        alt: modifiers.alt,
        ctrl: modifiers.control,
        windows: modifiers.platform,
    }
}

impl TerminalTab {
    pub(crate) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // AltGr is Ctrl and Alt to Windows, but what it types is text.
        let Some(session) = self
            .session
            .clone()
            .filter(|_| !event.prefer_character_input)
        else {
            return;
        };
        let key = event.keystroke.key.as_str();
        let mods = mods(event.keystroke.modifiers);
        let plain = mods == Mods::default();
        match key {
            "menu" if plain => {
                self.show_menu(self.cursor_position(), true, window, cx);
                return cx.stop_propagation();
            }
            // While something is searched for, and only then: programs have their own use for it.
            "f3" if self.query.is_some() && !mods.ctrl && !mods.alt => {
                self.go_to_match(if mods.shift {
                    Direction::Down
                } else {
                    Direction::Up
                });
                return cx.stop_propagation();
            }
            _ => {}
        }
        let modes = session.modes();
        let mut action = keys::action(key, mods, modes, self.screen.has_selection());
        // The console of Windows 10 makes a plain Backspace of Ctrl+Backspace. Ctrl+W does the same in PowerShell, but
        // may be something else in a program that runs in it.
        if key == "backspace"
            && (mods.ctrl && !mods.shift && !mods.alt)
            && !modes.contains(Modes::WINDOWS_KEYS)
            && session.shell().kind == ShellKind::PowerShell
            && session.activity() == Activity::Prompt
        {
            action = Action::Send(b"\x17".into());
        }
        match action {
            // The key goes on: as text to the input handler, or to the window.
            Action::Text | Action::Window => return,
            Action::Send(_) if self.has_ended() => {
                if key == "enter" && plain {
                    cx.emit(TabEvent::CloseRequested);
                }
            }
            Action::Send(bytes) => self.type_bytes(bytes, cx),
            Action::Copy => self.copy(cx),
            Action::Paste => self.paste(window, cx),
            Action::Find => Workbench::run(&actions::FocusSearch, window, cx),
            Action::Scroll(scroll) => {
                session.scroll(scroll);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    /// Everything that is typed goes through here.
    fn type_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.typed.extend_from_slice(&bytes);
        if let Some(session) = self.session.as_ref().filter(|_| !self.has_ended()) {
            let is_command = bytes.contains(&b'\r');
            session.input(bytes);
            self.show_cursor(cx);
            if is_command {
                self.enter_was_typed(cx);
            }
        }
    }

    /// Copies the selection and drops it, as Windows Terminal does. Ctrl+C stops the program again after that.
    pub(crate) fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        if let Some(text) = session.selected_text().filter(|text| !text.is_empty()) {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
            session.clear_selection();
            cx.notify();
        }
    }

    pub(crate) fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let clipboard = cx.read_clipboard_async(ClipboardKind::Standard);
        cx.spawn_in(window, async move |this, cx| {
            let item = match clipboard.await {
                Ok(Some(item)) => item,
                Ok(None) => return,
                Err(error) => {
                    log::warn!("the clipboard cannot be read: {error}");
                    return;
                }
            };
            this.update_in(cx, |this, window, cx| this.paste_item(&item, window, cx))
                .ok();
        })
        .detach();
    }

    fn paste_item(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text().filter(|text| !text.is_empty()) {
            return self.paste_text(text, window, cx);
        }
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(paths) = entry {
                self.insert_files(paths, cx);
            }
        }
    }

    fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| !self.has_ended()) else {
            return;
        };
        let lines = keys::lines_to_paste(&text);
        // With bracketed paste the program knows that it is pasted, and doesn't run it.
        let harmless = lines < 2 || session.modes().contains(Modes::BRACKETED_PASTE);
        if harmless || !AppSettings::get(cx).confirm_paste_lines {
            return self.send_pasted(&text, cx);
        }
        let choice = cx.new(|cx| DontAskAgain {
            checked: false,
            // After the buttons, so that the question still begins on Paste. From there Shift+Tab comes here.
            focus: cx.focus_handle().tab_index(1).tab_stop(true),
        });
        let this = cx.weak_entity();
        let dialog = Dialog::new("paste", format!("Paste {lines} lines?"), "Paste")
            .message("They may run as soon as they are pasted.")
            .content(choice.clone())
            .for_tab(cx.entity_id())
            .on_answer(move |answer, _, cx| {
                if answer != DialogAnswer::Primary {
                    return;
                }
                if choice.read(cx).checked {
                    AppSettings::update(cx, |settings| settings.confirm_paste_lines = false);
                }
                this.update(cx, |this, cx| this.send_pasted(&text, cx)).ok();
            });
        window.defer(cx, move |window, cx| {
            show_dialog(dialog, window, cx);
        });
    }

    fn send_pasted(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let bytes = keys::paste(text, session.modes());
            self.type_bytes(bytes, cx);
        }
    }

    pub(crate) fn insert_files(&mut self, files: &ExternalPaths, cx: &mut Context<Self>) {
        let paths: Vec<LocalPath> = files
            .paths()
            .iter()
            .filter_map(|path| LocalPath::from_path(path))
            .collect();
        self.insert_paths(&paths, cx);
    }

    /// Types paths, quoted as the shell wants them: for files that are dropped on the terminal or pasted into it.
    pub fn insert_paths(&mut self, paths: &[LocalPath], cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| !self.has_ended()) else {
            return;
        };
        if !paths.is_empty() {
            self.send_pasted(&session.shell().quote(paths), cx);
        }
    }

    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.clear();
            self.count_matches(cx);
            cx.notify();
        }
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.select_all();
            cx.notify();
        }
    }

    /// Below the cursor, for a menu that a key opens.
    pub(crate) fn cursor_position(&self) -> Point<Pixels> {
        self.screen
            .cursor()
            .and_then(|cursor| self.painter.cell_bounds(cursor, self.origin))
            .map_or(self.origin, |cell| cell.bottom_left())
    }
}

/// The box in the question before pasting.
struct DontAskAgain {
    checked: bool,
    focus: FocusHandle,
}

impl Render for DontAskAgain {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        Checkbox::new("dialog.paste.never", "Don't ask again", self.checked)
            .track_focus(&self.focus)
            .on_change(move |checked, _, cx| {
                this.update(cx, |this, cx| {
                    this.checked = checked;
                    cx.notify();
                })
                .ok();
            })
    }
}

/// Text arrives here: what keys type in the current layout, dead keys, and input methods.
///
/// To them the terminal is a field that is always empty. What they are still working on is drawn at the cursor and
/// reaches the shell when it is done.
impl EntityInputHandler for TerminalTab {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.composition.as_deref()?.encode_utf16().collect();
        Some(String::from_utf16_lossy(units.get(range)?))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.composition.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        Some(0..utf16_len(self.composition.as_deref()?))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composition = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composition = None;
        // A key that nobody wanted can still arrive as the control character that Windows makes of it.
        let text: String = text.chars().filter(|char| !char.is_control()).collect();
        if !text.is_empty() {
            self.type_bytes(text.into_bytes(), cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composition = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        cursor: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(cursor)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}
