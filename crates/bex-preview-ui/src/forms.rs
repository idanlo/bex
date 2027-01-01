//! What the two forms have in common that take the place of a preview: the tags of an MP3, and the text of a file.
//!
//! A form holds on to its file. Whatever would take it away, another file, another tab, the window, waits for an answer
//! first if there are changes.

use bex_core::{
    Location,
    entry::{Attrs, Time},
    error::{Error, ErrorKind, Reason},
};
use bex_platform::{FastOps, Program};
use bex_preview::{
    FileKind,
    pipeline::{Preview, State},
    text::LARGEST_EDITED,
};
use bex_ui::TextArea;
use bex_workbench::{
    Dialog, DialogAnswer, Pane, SelectedItem, ShellLayout, Workbench, show_dialog,
};
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, FocusHandle, Focusable as _, SharedString,
    Subscription, Window,
};

use crate::{
    previews::{Place, Previews, Setup, Subject},
    tags::{Part, TagForm},
    text_edit::{AtTop, Print, TextEvent, TextForm},
};

/// Whether something can be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Editable {
    Yes,
    /// Why not.
    No(&'static str),
    /// It is nothing that could be, so there is no pencil.
    Never,
}

impl Editable {
    /// As far as the place of the file says it.
    pub fn at(item: &SelectedItem) -> Self {
        match &item.location {
            Location::Local(_) if item.entry.attrs.contains(Attrs::READ_ONLY) => {
                Self::No("This file is read-only.")
            }
            Location::Local(_) => Self::Yes,
            Location::Archive { .. } => Self::No("Extract the file first."),
            _ => Self::No("Copy the file to this PC first."),
        }
    }
}

/// Why it could not be saved.
#[derive(Clone)]
pub(crate) struct Problem {
    pub says: SharedString,
    /// Programs that have the file open and can be asked to close.
    pub programs: Vec<Program>,
}

impl Problem {
    pub fn new(says: impl Into<SharedString>) -> Self {
        Self {
            says: says.into(),
            programs: Vec::new(),
        }
    }

    pub fn with_programs(says: impl Into<SharedString>, programs: Vec<Program>) -> Self {
        Self {
            says: says.into(),
            programs: programs.into_iter().filter(|it| it.can_close).collect(),
        }
    }
}

/// What was going to happen when changes were found that nobody had saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// Show what is selected now.
    Follow,
    /// Go to another of several selected items.
    Step(isize),
    /// Only close the form.
    Close,
    /// Close the window.
    CloseWindow,
}

#[derive(Clone)]
pub(crate) enum Form {
    Tags(Entity<TagForm>),
    Text(Entity<TextForm>),
}

impl Form {
    fn item<'a>(&self, cx: &'a App) -> &'a SelectedItem {
        match self {
            Self::Tags(form) => &form.read(cx).item,
            Self::Text(form) => &form.read(cx).item,
        }
    }

    fn is_saving(&self, cx: &App) -> bool {
        match self {
            Self::Tags(form) => form.read(cx).saving,
            Self::Text(form) => form.read(cx).saving,
        }
    }

    fn set_saving(&self, saving: bool, cx: &mut App) {
        match self {
            Self::Tags(form) => form.update(cx, |form, cx| {
                form.saving = saving;
                cx.notify();
            }),
            Self::Text(form) => form.update(cx, |form, cx| {
                form.saving = saving;
                cx.notify();
            }),
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        match self {
            Self::Tags(form) => form.read(cx).is_dirty(cx),
            Self::Text(form) => form.read(cx).is_dirty(cx),
        }
    }

    fn can_save(&self, cx: &App) -> bool {
        match self {
            Self::Tags(form) => form.read(cx).can_save(cx),
            Self::Text(form) => form.read(cx).can_save(cx),
        }
    }

    fn problem<'a>(&self, cx: &'a App) -> Option<&'a Problem> {
        match self {
            Self::Tags(form) => form.read(cx).problem.as_ref(),
            Self::Text(form) => form.read(cx).problem.as_ref(),
        }
    }

    /// Where the keyboard belongs in it.
    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match self {
            Self::Tags(form) => Some(form.read(cx).input(Part::Title).focus_handle(cx)),
            Self::Text(form) => Some(form.read(cx).area.as_ref()?.focus_handle(cx)),
        }
    }
}

pub(crate) struct Forms {
    pub open: Option<Form>,
    /// The pencils of the pane and of Quick Look. They go while a form is open, and get the keyboard again after it.
    pencils: [FocusHandle; 2],
    /// What had the keyboard when the pencil was pressed. `None` if the list gets it after the form.
    came_from: Option<FocusHandle>,
    /// Where the pencil was pressed: the tab, and the pane or Quick Look.
    opened: Option<(EntityId, Place)>,
    asking: bool,
    after_save: Option<Then>,
    /// What was saved last, as long as the preview still is the one from before.
    written: Option<Written>,
    /// The mouse button is down while the form is there.
    pressed: bool,
    /// Something else was selected by that press.
    waiting: bool,
    _hears: Option<Subscription>,
}

/// The text that was written into a file. It stays on the screen until the file has been read again.
struct Written {
    area: Entity<TextArea>,
    location: Location,
}

impl Forms {
    pub fn new(cx: &mut App) -> Self {
        Self {
            open: None,
            pencils: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
            came_from: None,
            opened: None,
            asking: false,
            after_save: None,
            written: None,
            pressed: false,
            waiting: false,
            _hears: None,
        }
    }

    pub fn pencil(&self, place: Place) -> &FocusHandle {
        match place {
            Place::Pane => &self.pencils[0],
            Place::QuickLook => &self.pencils[1],
        }
    }
}

impl Previews {
    /// Call it when a pencil is pressed, before the form takes the keyboard. A click leaves the keyboard where it is, so
    /// whoever has it now gets it back. Not the pane itself, whose ring around everything would look like an error.
    pub(crate) fn remember_focus(&mut self, window: &Window, cx: &App) {
        let pencil = self.forms.pencils.iter().find(|it| it.is_focused(window));
        let pane = self.workbench().upgrade();
        let pane = pane.and_then(|it| it.read(cx).focused_pane(window, cx));
        self.forms.came_from = match (pencil, pane) {
            (Some(pencil), _) => Some(pencil.clone()),
            (None, None | Some(Pane::Content | Pane::Preview)) => None,
            (None, Some(_)) => window.focused(cx),
        };
    }

    /// The text of the shown file is edited, or will be when it has been read.
    pub(crate) fn text_form(&self) -> Option<&Entity<TextForm>> {
        match &self.forms.open {
            Some(Form::Text(form)) => Some(form),
            _ => None,
        }
    }

    pub(crate) fn tags_form(&self) -> Option<&Entity<TagForm>> {
        match &self.forms.open {
            Some(Form::Tags(form)) => Some(form),
            _ => None,
        }
    }

    /// A form takes the place of the preview.
    pub(crate) fn open_form(&mut self, form: Form, hears: Subscription, cx: &mut Context<Self>) {
        match &form {
            // These end with the form.
            Form::Tags(form) => cx.observe(form, |_, _, cx| cx.notify()).detach(),
            Form::Text(form) => cx.observe(form, |_, _, cx| cx.notify()).detach(),
        }
        self.forms._hears = Some(hears);
        self.forms.open = Some(form);
        let tab = self.workbench().upgrade();
        let tab = tab.and_then(|it| Some(it.read(cx).active_tab()?.entity_id()));
        self.forms.opened = tab.map(|tab| (tab, self.leader()));
        cx.notify();
    }

    // --- The text ---

    /// Whether the text that is shown can be edited.
    pub(crate) fn text_editable(&self) -> Editable {
        let Some(item) = self.item() else {
            return Editable::Never;
        };
        use FileKind::{Code, Csv, Html, Json, Log, Markdown, Text, Tsv, Xml};
        let kind = || FileKind::from_name(&item.entry.name.display());
        let is_short = item.entry.size <= LARGEST_EDITED;
        let is_text = match self.view().preview {
            Some(Preview::Text(doc)) => doc.is_editable(),
            Some(Preview::Web(doc)) => doc.source.is_editable(),
            // These views don't know whether the encoding was guessed: whoever presses the pencil is told.
            Some(Preview::Blocks(_)) => is_short && kind() == Markdown,
            Some(Preview::Table(_)) => is_short && matches!(kind(), Csv | Tsv),
            // Of an empty file there is only a card that says so.
            Some(Preview::Card(_)) => {
                let kind = kind();
                let is_plain = matches!(kind, Text | Code | Json | Log | Xml);
                let is_drawn = matches!(kind, Markdown | Csv | Tsv | Html);
                item.entry.size == 0 && (is_plain || is_drawn)
            }
            _ => false,
        };
        match is_text {
            true => Editable::at(item),
            false => Editable::Never,
        }
    }

    /// The pencil over a text.
    pub(crate) fn edit_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.forms.open.is_some() || self.text_editable() != Editable::Yes {
            return;
        }
        let Some(item) = self.item().cloned() else {
            return;
        };
        // The text of the file before is there until this one is read.
        let shown = self.view().preview_of;
        if shown.is_none_or(|shown| shown.location != item.location) {
            return;
        }
        let Some(path) = item.location.local().map(|path| path.to_path_buf()) else {
            return;
        };
        self.remember_focus(window, cx);
        let stage = self.leading_stage();
        let tabs = FileKind::from_name(&item.entry.name.display()) == FileKind::Tsv;
        let top = stage.map(|stage| stage.update(cx, |stage, _| stage.at_top(tabs)));
        let top = top.unwrap_or(AtTop::Text(None));
        let form = cx.new(|cx| TextForm::new(item, path, top, window, cx));
        let hears = cx.subscribe(&form, Self::hear_text);
        self.open_form(Form::Text(form), hears, cx);
    }

    /// Save, and Ctrl+S in a text.
    pub(crate) fn save_text(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.text_form().cloned()
            && form.read(cx).can_save(cx)
        {
            form.update(cx, |form, cx| form.save(cx));
        }
    }

    fn hear_text(&mut self, _: Entity<TextForm>, event: &TextEvent, cx: &mut Context<Self>) {
        match event {
            TextEvent::Saved(about) => self.form_was_saved("File saved.", about.as_ref(), cx),
            TextEvent::Failed => self.form_was_not_saved(cx),
            TextEvent::Changed(now) => self.ask_to_overwrite(*now, cx),
        }
    }

    fn ask_to_overwrite(&mut self, now: Print, cx: &mut Context<Self>) {
        let then = self.forms.after_save.take();
        let Some(name) = self.edited_name(cx) else {
            return;
        };
        self.forms.asking = true;
        let previews = cx.weak_entity();
        self.in_window(cx, move |_, window, cx| {
            let title = format!("“{name}” was changed by another program.");
            let dialog = Dialog::new("text.changed", title, "Overwrite")
                .message("If you overwrite it, those changes are lost.")
                .start_on_cancel()
                .on_answer(move |answer, _, cx| {
                    let answered = |previews: &mut Self, cx: &mut Context<Self>| {
                        previews.forms.asking = false;
                        if answer != DialogAnswer::Primary {
                            return previews.go_back(cx);
                        }
                        if let Some(form) = previews.text_form().cloned() {
                            form.update(cx, |form, _| form.accept(now));
                            previews.forms.after_save = then;
                            previews.save_text(cx);
                        }
                    };
                    previews.update(cx, answered).ok();
                });
            show_dialog(dialog, window, cx);
        });
    }

    // --- Changes that are not saved ---

    /// Whether there are changes that would be lost.
    pub(crate) fn has_unsaved(&self, cx: &App) -> bool {
        let form = self.forms.open.as_ref();
        form.is_some_and(|form| form.is_saving(cx) || form.is_dirty(cx))
    }

    /// The name of the file that is being edited.
    pub(crate) fn edited_name(&self, cx: &App) -> Option<String> {
        let form = self.forms.open.as_ref()?;
        Some(form.item(cx).entry.name.display().to_string())
    }

    /// Cancel and Esc in the form. Changes are asked about.
    pub(crate) fn leave_form(&mut self, cx: &mut Context<Self>) {
        match self.has_unsaved(cx) {
            true => self.ask(Then::Close, cx),
            false => self.close_form(true, cx),
        }
    }

    /// The form goes away, and what was typed with it.
    pub(crate) fn close_form(&mut self, focus: bool, cx: &mut Context<Self>) {
        let Some(form) = self.forms.open.take() else {
            return;
        };
        self.forms._hears = None;
        (self.forms.pressed, self.forms.waiting) = (false, false);
        match form {
            Form::Tags(form) => self.forget_cover_of(&form, cx),
            Form::Text(form) => {
                let top = form.update(cx, |form, cx| form.at_top(cx));
                if let Some(stage) = self.leading_stage() {
                    stage.update(cx, |stage, _| stage.go_back_to(top));
                }
            }
        }
        // The field that had the keyboard is gone.
        if focus {
            match self.forms.came_from.take() {
                Some(handle) => self.in_window(cx, move |_, window, cx| window.focus(&handle, cx)),
                None => self.focus(Pane::Content, cx),
            }
        }
        cx.notify();
    }

    /// Whether the form has to be dealt with before `next` can be shown.
    pub(crate) fn form_holds(&mut self, next: Option<&Location>, cx: &mut Context<Self>) -> bool {
        self.holds(next, Then::Follow, cx)
    }

    /// The same before a step to another of several selected items.
    pub(crate) fn form_holds_step(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        self.holds(None, Then::Step(by), cx)
    }

    fn holds(&mut self, next: Option<&Location>, then: Then, cx: &mut Context<Self>) -> bool {
        let Some(form) = self.forms.open.clone() else {
            return false;
        };
        if next == Some(&form.item(cx).location) {
            return false;
        }
        if form.is_saving(cx) {
            self.forms.after_save = Some(then);
        } else if self.forms.pressed && matches!(then, Then::Follow) && next.is_some() {
            self.forms.waiting = true;
        } else if form.is_dirty(cx) {
            self.ask(then, cx);
        } else {
            self.close_form(false, cx);
            return false;
        }
        true
    }

    pub(crate) fn button_is_down(&mut self) {
        self.forms.pressed = true;
    }

    /// What was selected by the press is shown now, unless it was dropped on the form. After a drag that is `heard` a
    /// little later than the button.
    pub(crate) fn button_is_up(&mut self, heard: bool, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.forms.pressed) || !self.forms.waiting {
            return;
        }
        let wait = std::time::Duration::from_millis(if heard { 150 } else { 0 });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                if std::mem::take(&mut this.forms.waiting) {
                    this.follow(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The picture came from the list, and pressing it there has selected it.
    pub(crate) fn picture_was_dropped(&mut self, cx: &mut Context<Self>) {
        self.forms.pressed = false;
        if std::mem::take(&mut self.forms.waiting) {
            self.go_back(cx);
        }
    }

    /// Nobody can see the form any more.
    pub(crate) fn form_is_hidden(&mut self, cx: &mut Context<Self>) {
        self.holds(None, Then::Follow, cx);
    }

    fn ask(&mut self, then: Then, cx: &mut Context<Self>) {
        if self.forms.asking {
            return;
        }
        let Some(name) = self.edited_name(cx) else {
            return;
        };
        self.forms.asking = true;
        let previews = cx.weak_entity();
        let tab = self.forms.opened.map(|(tab, _)| tab);
        let is_text = self.text_form().is_some();
        self.in_window(cx, move |workbench, window, cx| {
            let is_there = workbench
                .read(cx)
                .tabs()
                .any(|it| Some(it.entity_id()) == tab);
            let (id, title) = match is_text {
                true => ("text.unsaved", format!("Save changes to “{name}”?")),
                false => (
                    "tags.unsaved",
                    format!("Save changes to the tags of “{name}”?"),
                ),
            };
            let mut dialog = Dialog::new(id, title, "Save").secondary("Don't save");
            if !is_there {
                dialog = dialog.without_cancel();
            }
            let dialog = dialog.on_answer(move |answer, _, cx| {
                previews
                    .update(cx, |previews, cx| {
                        previews.forms.asking = false;
                        previews.answered(answer, then, cx);
                    })
                    .ok();
            });
            show_dialog(dialog, window, cx);
        });
    }

    fn answered(&mut self, answer: DialogAnswer, then: Then, cx: &mut Context<Self>) {
        match answer {
            DialogAnswer::Primary => self.save_and(then, cx),
            DialogAnswer::Secondary => {
                self.close_form(matches!(then, Then::Close), cx);
                self.go_on(then, cx);
            }
            DialogAnswer::Cancel => self.go_back(cx),
        }
    }

    /// Saves, and then does what was going to happen. If nothing can be saved, as with a year that isn't one, the form says
    /// why and stays.
    pub(crate) fn save_and(&mut self, then: Then, cx: &mut Context<Self>) {
        let form = self.forms.open.clone();
        if form.as_ref().is_some_and(|form| form.is_saving(cx)) {
            self.forms.after_save = Some(then);
            return;
        }
        match form.filter(|form| form.can_save(cx)) {
            Some(Form::Tags(_)) => self.save_tags(cx),
            Some(Form::Text(_)) => self.save_text(cx),
            None => return self.go_back(cx),
        }
        self.forms.after_save = Some(then);
    }

    fn go_on(&mut self, then: Then, cx: &mut Context<Self>) {
        match then {
            Then::Follow => self.follow(cx),
            Then::Step(by) => {
                self.step_item(by, cx);
            }
            Then::Close => {}
            Then::CloseWindow => {
                self.in_window(cx, |_, window, cx| Workbench::close_window(window, cx));
            }
        }
    }

    /// The form goes, and the file is shown as it is now, or whatever was waiting for this happens.
    pub(crate) fn form_was_saved(
        &mut self,
        says: &'static str,
        about: Option<&std::fs::Metadata>,
        cx: &mut Context<Self>,
    ) {
        let then = self.forms.after_save.take();
        let form = self.forms.open.as_ref();
        let Some(mut item) = form.map(|form| form.item(cx).clone()) else {
            return;
        };
        if let Some(say) = cx.global::<Setup>().say.clone() {
            cx.defer(move |cx| say(SharedString::from(says), cx));
        }
        let area = self.text_form().and_then(|it| it.read(cx).area.clone());
        let was_text = area.is_some();
        self.forms.written = area.map(|area| {
            area.update(cx, |area, cx| area.set_read_only(true, cx));
            let location = item.location.clone();
            Written { area, location }
        });
        let goes_on = then.filter(|then| *then != Then::Close);
        self.close_form(goes_on.is_none(), cx);
        // The list says the same a moment later, and then it is no news.
        if let Some(about) = about {
            item.entry.size = about.len();
            item.entry.modified = about.modified().map_or(Time::UNKNOWN, Time::from);
        }
        let written = self.to_item(item.clone());
        if let Some(session) = self.session() {
            session.written(written);
        }
        if let Some(then) = goes_on {
            return self.go_on(then, cx);
        }
        if was_text && let Some(stage) = self.leading_stage() {
            stage.update(cx, |stage, _| stage.expects_another());
        }
        if let Some(shown) = self.item_mut().filter(|it| it.location == item.location) {
            *shown = item;
        }
        self.show(Vec::new(), cx);
    }

    /// The text that was just saved, if all there is of its file otherwise is what it was before.
    pub(crate) fn written_text(&self) -> Option<&Entity<TextArea>> {
        let written = self.forms.written.as_ref()?;
        let view = self.view();
        if view.preview_of?.location != written.location {
            return None;
        }
        let is_coming = match view.preview {
            Some(Preview::Web(doc)) => self.web.is_coming(doc),
            _ => false,
        };
        (view.is_old || view.state == State::Previous || is_coming).then_some(&written.area)
    }

    /// Lets go of it as soon as there is something newer to see.
    pub(crate) fn forget_written(&mut self) {
        if self.written_text().is_none() {
            self.forms.written = None;
        }
    }

    /// The form says why. Whoever was leaving comes back to it.
    pub(crate) fn form_was_not_saved(&mut self, cx: &mut Context<Self>) {
        if self.forms.after_save.take().is_some() {
            self.go_back(cx);
        }
    }

    /// Whether something waits for the changes to be saved.
    pub(crate) fn waits_for_save(&self) -> bool {
        self.forms.after_save.is_some()
    }

    /// Back to the file that is being edited.
    fn go_back(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.forms.open else {
            return;
        };
        let (item, focus) = (form.item(cx).clone(), form.focus_handle(cx));
        let (tab, place) = self.forms.opened.unzip();
        if !matches!(self.subject(), Subject::Several(_)) {
            self.select_in_tab(item, tab, cx);
        }
        let hidden = !self.is_visible(Place::Pane) && !self.is_visible(Place::QuickLook);
        self.in_window(cx, move |workbench, window, cx| {
            if hidden && place == Some(Place::Pane) {
                ShellLayout::update(cx, |layout| layout.preview = true);
            }
            if hidden && !workbench.read(cx).is_preview_shown(window, cx) {
                crate::open_quick_look(window, cx);
            }
            if let Some(focus) = focus {
                window.focus(&focus, cx);
            }
        });
    }

    /// "Close VLC": asks the programs that have the file open to close. Then it is saved once more.
    pub(crate) fn close_programs(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.forms.open.clone() else {
            return;
        };
        let Some(problem) = form.problem(cx).cloned().filter(|_| !form.is_saving(cx)) else {
            return;
        };
        form.set_saving(true, cx);
        let ops = Previews::environment(cx).services.fast_ops.clone();
        let closed = apart(move || ops.close_programs(&problem.programs, &|| true));
        cx.spawn(async move |this, cx| {
            let closed = closed.await.unwrap_or(false);
            this.update(cx, |previews, cx| {
                form.set_saving(false, cx);
                if closed {
                    match form {
                        Form::Tags(_) => previews.save_tags(cx),
                        Form::Text(_) => previews.save_text(cx),
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Runs something that may wait for a disk or a server on a thread of its own. GPUI's own threads are few, and one that
/// waits is missing everywhere else.
pub(crate) fn apart<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> futures::channel::oneshot::Receiver<T> {
    let (reply, done) = futures::channel::oneshot::channel();
    let thread = std::thread::Builder::new().name("bex-form".into());
    if let Err(error) = thread.spawn(move || _ = reply.send(work())) {
        log::warn!("no thread for a form: {error}"); // the answer is that there is none
    }
    done
}

/// The programs that are in the way of saving, if that is what was wrong. Blocks.
///
/// Without this one: its preview gives way to a save, but Windows names it beside the program that doesn't, or even alone
/// where it can't see the other one, as on a share.
pub(crate) fn used_by(error: &Error, place: &Location, ops: &dyn FastOps) -> Vec<Program> {
    match (error.kind(), place.local()) {
        (ErrorKind::InUse, Some(path)) => {
            let mut programs = ops.used_by(path);
            programs.retain(|program| program.id != std::process::id());
            programs
        }
        _ => Vec::new(),
    }
}

/// Why a file could not be changed. `None` if there is no more to say than that.
pub(crate) fn sentence(
    error: &Error,
    name: &str,
    place: &Location,
    used_by: &[Program],
) -> Option<String> {
    if error.reason() == Some(Reason::ReadOnly) {
        return Some(format!("“{name}” is read-only."));
    }
    Some(match error.kind() {
        // Not Windows says no but Bex itself: the new file would not have the permissions of the old one.
        ErrorKind::AccessDenied if error.code().is_none() => {
            format!("Bex can't save “{name}” here without changing who may open it.")
        }
        ErrorKind::AccessDenied => format!("You don't have permission to change “{name}”."),
        ErrorKind::InUse => {
            let mut programs: Vec<&str> = used_by.iter().map(|it| it.name.as_str()).collect();
            programs.dedup();
            match programs.as_slice() {
                [] => format!("“{name}” is open in another program."),
                [one] => format!("“{name}” is open in {one}."),
                [first, .., last] => format!("“{name}” is open in {first} and {last}."),
            }
        }
        ErrorKind::Offline => {
            let path = place.local();
            match path.and_then(|path| Some(path.server()?.display().to_string())) {
                Some(server) => format!("The connection to {server} was lost."),
                None => format!("The connection to the drive of “{name}” was lost."),
            }
        }
        ErrorKind::NotFound => format!("“{name}” was moved or deleted."),
        ErrorKind::NoSpace => "There isn't enough space on the drive.".into(),
        ErrorKind::Changed => format!("Another program has just changed “{name}”. Save again."),
        _ => return None,
    })
}

/// "Close PowerPoint": the button after "is open in".
pub(crate) fn close_button(programs: &[Program]) -> Option<SharedString> {
    let mut names: Vec<&str> = programs.iter().map(|it| it.name.as_str()).collect();
    names.dedup();
    Some(match names.as_slice() {
        [] => return None,
        [one] if one.chars().count() <= 22 => format!("Close {one}").into(),
        [_] => "Close it".into(),
        _ => "Close them".into(),
    })
}

#[cfg(test)]
mod tests;
