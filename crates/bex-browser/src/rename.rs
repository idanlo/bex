//! Editing a name in the list: F2, a slow second click, and the name of something new.

use std::ops::Range;

use bex_core::{
    Location, Name,
    dir::{Change, Slot},
    entry::Kind,
    name::NameProblem,
};
use bex_ops::{OnConflict, Outcome, ProblemKind, Request, Source};
use bex_ui::{FieldLook, TextField, TextFieldEvent};
use bex_workbench::{Command, Dialog, DialogAnswer, OverlayStack, register_command, show_dialog};
use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement, SharedString,
    Subscription, Window, actions,
};

use crate::{search::by_folder, shared::Shared, tab::FilesTab, words, work::Then};

actions!(
    rename,
    [
        /// F2: edits the name of the selected item.
        Rename,
        /// Enter in the name.
        SaveName,
        /// Tab in the name: saves it and goes on to the next item.
        SaveAndNext,
        /// Shift+Tab in the name: saves it and goes back to the item above.
        SaveAndPrevious,
        /// F2 in the name: selects the name, then the extension, then both.
        SelectNextPart,
        /// Esc in the name.
        KeepName,
    ]
);

/// Where the keys of the name work.
const IN_NAME: &str = "FileList > TextField";
const REFUSED: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
const REFUSED_TEXT: &str = "A file name can't contain any of these characters: \\ / : * ? \" < > |";

/// Where to go once a name is saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Onward {
    #[default]
    Stay,
    Next,
    Previous,
}

/// A name that is being edited.
pub(crate) struct Renaming {
    pub slot: Slot,
    pub field: Entity<TextField>,
    item: Source,
    old: Name,
    kind: Kind,
    /// The other selected items: they get the same name with a number.
    others: Vec<Source>,
    /// The extension that is not shown, because Settings hide extensions.
    hidden: String,
    /// The name is being saved, or a question about it is open.
    busy: bool,
    onward: Onward,
    /// The last change was our own, taking out a character that no name can have.
    refused: bool,
    /// What is wrong with the name, shown under the field.
    pub problem: Option<SharedString>,
    _events: Subscription,
}

impl Renaming {
    fn say(&mut self, problem: Option<SharedString>, cx: &mut Context<FilesTab>) {
        if self.problem != problem {
            self.problem = problem.clone();
            self.field
                .update(cx, |field, cx| field.set_error(problem, cx));
            cx.notify();
        }
    }
}

pub(crate) fn register(cx: &mut App) {
    crate::commands::hand_on::<Rename>("files.rename", cx);
    let rename = Command::new("files.rename", "Rename", Rename)
        .icon(bex_ui::IconName::Rename)
        .enabled(crate::commands::can_change);
    let rename = crate::commands::or_the_one_before(rename, cx);
    register_command(rename, cx);
    let keys = [
        Command::new("rename.save", "Save the name", SaveName).key("enter", IN_NAME),
        Command::new(
            "rename.next",
            "Save the name and rename the next item",
            SaveAndNext,
        )
        .key("tab", IN_NAME),
        Command::new(
            "rename.previous",
            "Save the name and rename the item above",
            SaveAndPrevious,
        )
        .key("shift-tab", IN_NAME),
        Command::new(
            "rename.part",
            "Select the name, the extension or both",
            SelectNextPart,
        )
        .key("f2", IN_NAME),
        Command::new("rename.cancel", "Keep the old name", KeepName).key("escape", IN_NAME),
    ];
    for command in keys {
        register_command(command.internal(), cx);
    }
}

pub(crate) fn actions<E: InteractiveElement>(element: E, cx: &Context<FilesTab>) -> E {
    element
        .on_action(cx.listener(|tab, _: &Rename, window, cx| tab.start_rename(window, cx)))
        .on_action(cx.listener(|tab, _: &SaveName, window, cx| {
            tab.save_name(Onward::Stay, window, cx);
        }))
        .on_action(cx.listener(|tab, _: &SaveAndNext, window, cx| {
            tab.save_name(Onward::Next, window, cx);
        }))
        .on_action(cx.listener(|tab, _: &SaveAndPrevious, window, cx| {
            tab.save_name(Onward::Previous, window, cx);
        }))
        .on_action(cx.listener(|tab, _: &SelectNextPart, _, cx| tab.select_next_part(cx)))
        .on_action(cx.listener(|tab, _: &KeepName, window, cx| tab.end_rename(window, cx)))
}

/// The part of a name that is selected at the start: without the extension.
fn stem(name: &str, kind: Kind) -> Range<usize> {
    if kind.is_container() {
        return 0..name.len();
    }
    let name = Name::from(name);
    0..name.as_ref().split_for_rename().0.as_bytes().len()
}

/// What F2 selects in a name when `selected` is selected now: the name, the extension without its dot, then both.
fn next_part(name: &str, kind: Kind, selected: &Range<usize>) -> Range<usize> {
    let stem = stem(name, kind);
    let extension = (stem.end + 1).min(name.len())..name.len();
    if extension.is_empty() {
        return 0..name.len();
    }
    if *selected == stem {
        extension
    } else if *selected == extension {
        0..name.len()
    } else {
        stem
    }
}

impl FilesTab {
    fn select_next_part(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = &self.renaming else {
            return;
        };
        let kind = renaming.kind;
        renaming.field.update(cx, |field, cx| {
            let part = next_part(field.text(), kind, &field.selection());
            field.select(part, cx);
        });
    }

    /// Puts a field over the name of the selected item.
    pub(crate) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changeable().is_none() || self.renaming.is_some() {
            return;
        }
        let Some(listing) = self.ready() else {
            return;
        };
        let snapshot = listing.snapshot.clone();
        let focus = listing
            .selection
            .focus()
            .filter(|slot| listing.selection.contains(*slot));
        let Some(slot) = focus.or_else(|| {
            let mut selected = listing.selection.selected_rows(&snapshot);
            selected.next().map(|item| item.slot)
        }) else {
            return;
        };
        let (Some(item), Some(at)) = (snapshot.item(slot), snapshot.location_of(slot)) else {
            return;
        };
        // That is a copy of everything in it, and nobody has said how much it is.
        if item.kind.is_container() && matches!(at, Location::S3 { .. }) {
            return;
        }
        let (old, kind) = (item.name.to_name(), item.kind);
        let item = Source::new(at.clone(), item.to_entry());
        let others = if listing.selection.len() > 1 {
            let mut all = self.sources(cx);
            all.retain(|source| source.at != at);
            all
        } else {
            Vec::new()
        };
        let mut text = old.display().into_owned();
        let mut hidden = String::new();
        let shows_extensions = Shared::of(cx).services.settings.get().show_extensions;
        if !shows_extensions && !kind.is_container() {
            hidden = text.split_off(stem(&text, kind).end);
        }
        let selected = stem(&text, kind);
        let row = snapshot.row_of(slot);
        if let Some(row) = row {
            self.show_row(row);
        }
        let field = cx.new(|cx| {
            TextField::new("files.rename", "Rename", window, cx)
                .look(FieldLook::Rename)
                .with_text(text)
        });
        field.update(cx, |field, cx| field.select(selected, cx));
        let events = cx.subscribe_in(&field, window, |tab, _, event, window, cx| match event {
            TextFieldEvent::Changed => tab.name_changed(cx),
            TextFieldEvent::Blurred => {
                // Its own context menu gives the keyboard back, and a question about the name comes from us.
                if !OverlayStack::has_keyboard(window, cx) {
                    tab.save_name(Onward::Stay, window, cx);
                }
            }
        });
        if let Some(listing) = &self.listing {
            // The row stays where it is, whatever the new name is.
            listing.dir.hold(slot);
        }
        self.typed.forget();
        self.hide_tip(cx);
        self.renaming = Some(Renaming {
            slot,
            field: field.clone(),
            item,
            old,
            kind,
            others,
            hidden,
            busy: false,
            onward: Onward::Stay,
            refused: false,
            problem: None,
            _events: events,
        });
        // The field is drawn first: only what is on the screen can have the keyboard.
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    /// Takes characters out that no name can have, and says so.
    fn name_changed(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = &mut self.renaming else {
            return;
        };
        let text = renaming.field.read(cx).text().clone();
        if !text.contains(REFUSED) {
            // The text without the refused character is a change too, and must not take the message away again.
            if !std::mem::take(&mut renaming.refused) {
                renaming.say(None, cx);
            }
            return;
        }
        renaming.refused = true;
        renaming.say(Some(REFUSED_TEXT.into()), cx);
        renaming.field.update(cx, |field, cx| {
            let caret = field.selection().end;
            let before = text.get(..caret).unwrap_or(&text);
            let caret = before.replace(REFUSED, "").len();
            field.set_text(text.replace(REFUSED, ""), cx);
            field.select(caret..caret, cx);
        });
    }

    fn name_error(&mut self, error: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = &mut self.renaming else {
            return;
        };
        renaming.busy = false;
        let field = renaming.field.clone();
        renaming.say(Some(error), cx);
        window.focus(&field.focus_handle(cx), cx);
    }

    fn save_name(&mut self, onward: Onward, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = &mut self.renaming else {
            return;
        };
        if renaming.busy {
            return;
        }
        renaming.onward = onward;
        // Windows drops dots and spaces at the end by itself, without saying so.
        let typed = renaming.field.read(cx).text().to_string();
        let typed = typed.trim_start();
        let text = if renaming.hidden.is_empty() {
            typed.trim_end_matches(['.', ' ']).to_owned()
        } else {
            format!("{typed}{}", renaming.hidden)
        };
        let name = Name::from(text.as_str());
        if typed.is_empty() || (name == renaming.old && renaming.others.is_empty()) {
            return self.renamed(window, cx);
        }
        let error: Option<SharedString> = match name.as_ref().problem() {
            None => None,
            Some(NameProblem::Empty) => return self.renamed(window, cx),
            Some(NameProblem::TooLong) => Some("A file name can have up to 255 characters.".into()),
            Some(NameProblem::Reserved) => {
                Some(format!("“{text}” isn't a name Windows allows.").into())
            }
            Some(_) => Some(REFUSED_TEXT.into()),
        };
        if let Some(error) = error {
            return self.name_error(error, window, cx);
        }
        let taken = |renaming: &Renaming, tab: &Self| {
            // Results are in many folders, where the same name can be free. The engine finds out.
            let listing = tab.ready().filter(|listing| listing.tally.is_none())?;
            let snapshot = &listing.snapshot;
            let slot = snapshot.slot(snapshot.find(name.as_ref())?)?;
            // Another case of its own name is fine.
            (slot != renaming.slot).then_some(())
        };
        let Some(renaming) = &self.renaming else {
            return;
        };
        if renaming.others.is_empty() && taken(renaming, self).is_some() {
            let error = words::name_taken(&text, renaming.kind);
            return self.name_error(error, window, cx);
        }
        let extension = |name: &Name| {
            let name = name.as_ref();
            String::from_utf8_lossy(name.split_for_rename().1.as_bytes()).into_owned()
        };
        let (before, after) = (extension(&renaming.old), extension(&name));
        let changes_type = !renaming.kind.is_container()
            && !before.is_empty()
            && !before.eq_ignore_ascii_case(&after);
        if changes_type {
            self.ask_about_extension(name, &before, &after, window, cx);
        } else {
            self.rename_to(name, window, cx);
        }
    }

    fn ask_about_extension(
        &mut self,
        name: Name,
        before: &str,
        after: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(renaming) = &mut self.renaming {
            renaming.busy = true;
        }
        let title = if after.is_empty() {
            format!("Remove the extension {before}?")
        } else {
            format!("Change the extension from {before} to {after}?")
        };
        let kept = {
            let name = name.display();
            let stem = name.strip_suffix(after).unwrap_or(&name);
            Name::from(format!("{stem}{before}").as_str())
        };
        let tab = cx.weak_entity();
        let dialog = Dialog::new("extension", title, "Change")
            .message("The file might open in a different app, or not at all.")
            .secondary(format!("Keep {before}"))
            .for_tab(cx.entity_id())
            .on_answer(move |answer, window, cx| {
                tab.update(cx, |tab, cx| match answer {
                    DialogAnswer::Primary => tab.rename_to(name, window, cx),
                    DialogAnswer::Secondary if tab.is_old_name(&kept) => tab.renamed(window, cx),
                    DialogAnswer::Secondary => tab.rename_to(kept, window, cx),
                    DialogAnswer::Cancel => {
                        if let Some(renaming) = &mut tab.renaming {
                            renaming.busy = false;
                            let field = renaming.field.focus_handle(cx);
                            window.focus(&field, cx);
                        }
                    }
                })
                .ok();
            });
        show_dialog(dialog, window, cx);
    }

    fn is_old_name(&self, name: &Name) -> bool {
        self.renaming
            .as_ref()
            .is_some_and(|renaming| renaming.old == *name)
    }

    fn rename_to(&mut self, name: Name, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = &mut self.renaming else {
            return;
        };
        renaming.busy = true;
        if renaming.others.is_empty() {
            let names = vec![(renaming.old.clone(), name.clone())];
            let request =
                Request::rename(renaming.item.clone(), name).on_conflict(OnConflict::Fail);
            return self.start(request, Then::Renamed(names), window, cx);
        }
        // `Photo (1).jpg`, `Photo (2).jpg`: the stem is what was typed, and every file keeps its own type.
        let stem = {
            let text = name.display();
            text[..stem(&text, renaming.kind).end].to_owned()
        };
        let all = std::iter::once(&renaming.item).chain(&renaming.others);
        let mut names = Vec::new();
        let mut items = Vec::new();
        for (index, item) in all.enumerate() {
            let Some(old) = item.at.file_name() else {
                continue;
            };
            let folder = item.entry.as_ref().is_some_and(|e| e.kind.is_container());
            let extension = if folder {
                String::new()
            } else {
                old.as_ref().split_for_rename().1.display().into_owned()
            };
            let new = Name::from(format!("{stem} ({}){extension}", index + 1).as_str());
            names.push((old, new.clone()));
            items.push((item.clone(), new));
        }
        let request = Request::rename_many(items).on_conflict(OnConflict::KeepBoth);
        self.start(request, Then::Renamed(names), window, cx);
    }

    /// The engine is done with a new name.
    pub(crate) fn rename_over(
        &mut self,
        names: Vec<(Name, Name)>,
        outcome: &Outcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let taken = outcome
            .problems
            .iter()
            .any(|problem| problem.kind == ProblemKind::NameTaken);
        if taken && let [(_, name)] = names.as_slice() {
            let kind = self.renaming.as_ref().map_or(Kind::File, |r| r.kind);
            let error = words::name_taken(&name.display(), kind);
            return self.name_error(error, window, cx);
        }
        if outcome.problem_count == 0 && !outcome.cancelled {
            self.show_new_names(&names, cx);
        }
        self.renamed(window, cx);
    }

    /// Shows new names now, and not when the disk reports them.
    fn show_new_names(&self, names: &[(Name, Name)], cx: &mut Context<Self>) {
        let Some(renaming) = &self.renaming else {
            return;
        };
        let entries = std::iter::once(&renaming.item)
            .chain(&renaming.others)
            .filter_map(|item| Some((item.at.parent()?, item.entry.as_ref()?)));
        let changes = entries
            .zip(names)
            .filter(|((_, entry), (from, _))| entry.name == *from)
            .map(|((folder, entry), (from, to))| {
                let mut entry = entry.clone();
                entry.name = to.clone();
                let change = Change::Renamed {
                    from: from.clone(),
                    to: entry,
                };
                (folder, change)
            });
        let show = |tab: &Self, folder: &Location, changes: &Vec<Change>| {
            for listing in tab.listings() {
                listing.dir.apply_in(folder, changes.clone());
            }
        };
        for (folder, changes) in by_folder(changes) {
            for tab in Shared::tabs(cx) {
                if tab == cx.entity() {
                    show(self, &folder, &changes);
                } else {
                    show(tab.read(cx), &folder, &changes);
                }
            }
        }
    }

    /// Takes the field away. After Tab it goes to the next row, and after Shift+Tab to the one before.
    fn renamed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        self.focus_if_in(&renaming, window, cx);
        cx.notify();
        let onward = self.ready().and_then(|listing| {
            let row = listing.snapshot.row_of(renaming.slot)?;
            let row = match renaming.onward {
                Onward::Stay => return None,
                Onward::Next => row + 1,
                Onward::Previous => row.checked_sub(1)?,
            };
            (row < listing.snapshot.len()).then_some(row)
        });
        if let Some(row) = onward {
            self.change_selection(cx, |selection, snapshot| selection.select(snapshot, row));
            self.start_rename(window, cx);
        }
    }

    /// Esc: the old name stays.
    pub(crate) fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        if let Some(listing) = &self.listing {
            listing.dir.release();
        }
        self.focus_if_in(&renaming, window, cx);
        cx.notify();
    }

    /// The list gets the keyboard back, unless the person has gone somewhere else with it.
    fn focus_if_in(&self, renaming: &Renaming, window: &mut Window, cx: &mut Context<Self>) {
        let field = renaming.field.focus_handle(cx);
        if field.contains_focused(window, cx) || window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// The name of the only selected item was clicked again: rename it, unless this becomes a double click.
    pub(crate) fn clicked_again(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let (choices, double_click) = (self.choices, self.double_click);
        self.second_click = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(double_click).await;
            this.update(cx, |tab, cx| {
                let still = tab.choices == choices
                    && tab.pointer.press.is_none()
                    && tab
                        .ready()
                        .is_some_and(|listing| listing.selection.contains(slot));
                if still {
                    tab.in_window(cx, |tab, window, cx| {
                        if tab.focus_handle.is_focused(window) {
                            tab.start_rename(window, cx);
                        }
                    });
                }
            })
            .ok();
        }));
    }
}
