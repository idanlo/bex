//! What the previews of a window do about a sound: playing it, the one before and after it, and changing its tags.

use std::sync::{Arc, Weak};

use bex_core::{
    Location,
    entry::{Attrs, Time},
};
use bex_preview::{
    FileKind,
    audio::SoundInfo,
    pipeline::{Preview, State},
};
use bex_tags::Tags;
use bex_workbench::{
    Dialog, DialogAnswer, Pane, SelectedItem, ShellLayout, TabHandle, Workbench, show_dialog,
};
use gpui::{App, AppContext as _, Context, Entity, EntityId, SharedString, Subscription, Window};

use crate::{
    playback::{Playback, Step},
    previews::{Pic, Place, Previews, Setup, Subject},
    tags::{Cover, FormEvent, Part, TagForm, Written},
};

/// The sound before and after is looked for among this many rows. Beyond them the buttons are off.
const FARTHEST: isize = 100;

/// A picture and its size in pixels.
#[derive(Clone)]
pub(crate) struct Art {
    pub image: Pic,
    pub size: (u32, u32),
}

/// The sound that is shown, with what was saved last if its file has not been read again since.
#[derive(Clone)]
pub(crate) struct SoundNow {
    pub info: Arc<SoundInfo>,
    pub tags: Tags,
    pub cover: Option<Art>,
    /// There is a cover, which is still being read.
    pub cover_follows: bool,
    pub tint: Option<[u8; 3]>,
}

/// Whether the tags can be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Editable {
    Yes,
    /// Why not.
    No(&'static str),
    /// It is no MP3, so there is no pencil.
    Never,
}

/// What was going to happen when changes were found that nobody had saved.
#[derive(Clone, Copy, Debug)]
enum Then {
    /// Show what is selected now.
    Follow,
    /// Go to another of several selected items.
    Step(isize),
    /// Only close the form.
    Close,
}

struct Saved {
    /// The file as it was read before.
    old: Weak<SoundInfo>,
    tags: Tags,
    cover: Cover,
}

pub(crate) struct Sounds {
    pub playback: Entity<Playback>,
    /// The sounds before and after the shown one, in the order of the list.
    beside: [Option<SelectedItem>; 2],
    /// It plays as soon as it is there.
    play_next: bool,
    pub form: Option<Entity<TagForm>>,
    /// Where the pencil was pressed: the tab, and the pane or Quick Look.
    opened: Option<(EntityId, Place)>,
    asking: bool,
    after_save: Option<Then>,
    /// The mouse button is down while the form is there.
    pressed: bool,
    /// Something else was selected by that press.
    waiting: bool,
    /// It played when Save was pressed.
    resume: bool,
    saved: Option<Saved>,
    _form: Option<Subscription>,
    _step: Subscription,
}

impl Sounds {
    pub fn new(cx: &mut Context<Previews>) -> Self {
        let playback = cx.new(Playback::new);
        let step = cx.subscribe(&playback, |this: &mut Previews, _, step: &Step, cx| {
            this.step_sound(step.0, cx);
        });
        Self {
            playback,
            beside: [None, None],
            play_next: false,
            form: None,
            opened: None,
            asking: false,
            after_save: None,
            pressed: false,
            waiting: false,
            resume: false,
            saved: None,
            _form: None,
            _step: step,
        }
    }
}

fn is_sound(item: &SelectedItem) -> bool {
    !item.entry.kind.is_container()
        && FileKind::from_name(&item.entry.name.display()) == FileKind::Audio
}

impl Previews {
    // --- Playing ---

    /// Another item is shown.
    pub(crate) fn turn_sound_to(&mut self, location: Option<&Location>, cx: &mut Context<Self>) {
        self.sounds
            .playback
            .update(cx, |playback, cx| playback.turn_to(location, cx));
        self.sounds.beside = match self.item() {
            Some(item) if is_sound(item) => [-1, 1].map(|by| self.sound_beside(by, cx)),
            _ => [None, None],
        };
    }

    fn sound_beside(&self, by: isize, cx: &App) -> Option<SelectedItem> {
        if let Subject::Several(several) = self.subject() {
            let mut at = several.at;
            loop {
                at = at.checked_add_signed(by)?;
                let item = several.items.get(at)?;
                if is_sound(item) {
                    return Some(item.clone());
                }
            }
        }
        let item_at = cx.global::<Setup>().item_at.clone()?;
        let workbench = self.workbench().upgrade()?;
        let tab = workbench.read(cx).active_tab()?;
        for far in 1..=FARTHEST {
            let item = item_at(tab, by * far, cx)?;
            if is_sound(&item) {
                return Some(item);
            }
        }
        None
    }

    /// Whether there is a sound before and after the shown one.
    pub(crate) fn has_beside(&self) -> (bool, bool) {
        let [before, after] = &self.sounds.beside;
        (before.is_some(), after.is_some())
    }

    /// Goes to the sound before or after this one, and moves the selection with it. It plays if this one does.
    pub(crate) fn step_sound(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(item) = self.sound_beside(by, cx) else {
            return;
        };
        let plays = self.sounds.playback.read(cx).playing;
        if let Subject::Several(several) = self.subject() {
            let to = several
                .items
                .iter()
                .position(|it| it.location == item.location);
            let by = to.map_or(0, |to| to as isize - several.at as isize);
            self.step_item(by, cx);
            self.play_when_shown(plays, cx);
            return;
        }
        self.select_in_tab(item, None, cx);
        self.sounds.play_next = plays;
    }

    /// Selects an item in the tab in front, or in another one, which comes to the front.
    fn select_in_tab(&self, item: SelectedItem, tab: Option<EntityId>, cx: &mut Context<Self>) {
        let Some(select) = cx.global::<Setup>().select_item.clone() else {
            return;
        };
        self.in_window(cx, move |workbench, window, cx| {
            let index = tab.and_then(|tab| {
                workbench
                    .read(cx)
                    .tabs()
                    .position(|it| it.entity_id() == tab)
            });
            if let Some(index) = index.filter(|it| *it != workbench.read(cx).active_index()) {
                workbench.update(cx, |workbench, cx| {
                    workbench.activate_tab(index, window, cx)
                });
            }
            let tab = workbench.read(cx).active_tab().map(TabHandle::boxed_clone);
            if let Some(tab) = tab {
                select(&*tab, item, window, cx);
            }
        });
    }

    fn in_window(
        &self,
        cx: &mut Context<Self>,
        run: impl FnOnce(&Entity<Workbench>, &mut Window, &mut App) + 'static,
    ) {
        let (window, workbench) = (self.window, self.workbench());
        cx.defer(move |cx| {
            let ran = window.update(cx, |_, window, cx| {
                if let Some(workbench) = workbench.upgrade() {
                    run(&workbench, window, cx);
                }
            });
            if let Err(error) = ran {
                log::debug!("the window is gone: {error}");
            }
        });
    }

    fn play_when_shown(&mut self, plays: bool, cx: &mut Context<Self>) {
        self.sounds.play_next = plays;
        self.sound_arrived(cx);
    }

    /// Something was loaded. If it is the sound that was asked for, it plays now.
    pub(crate) fn sound_arrived(&mut self, cx: &mut Context<Self>) {
        let state = self.view().state;
        if self.sounds.saved.is_some() && self.sound().is_none_or(|sound| !self.is_old(&sound.info))
        {
            self.forget_saved(cx);
        }
        if !self.sounds.play_next || !matches!(state, State::Loading | State::Ready) {
            return;
        }
        if self.sound().is_some_and(|sound| !self.is_old(&sound.info)) {
            self.sounds.play_next = false;
            self.start_sound(cx);
        } else if state == State::Ready && self.sounds.saved.is_none() {
            self.sounds.play_next = false; // it is no sound, or a damaged one
        }
    }

    fn start_sound(&mut self, cx: &mut Context<Self>) {
        if let Some((info, title)) = self.info_and_title() {
            let beside = self.has_beside();
            self.sounds
                .playback
                .update(cx, |playback, cx| playback.start(&info, &title, beside, cx));
        }
    }

    fn info_and_title(&self) -> Option<(Arc<SoundInfo>, String)> {
        let sound = self.sound()?;
        let name = self.item()?.entry.name.display().to_string();
        Some((sound.info, sound.tags.title.unwrap_or(name)))
    }

    /// Play, or pause. While the sound is still being read it plays as soon as it is there. False if it is no sound.
    pub(crate) fn toggle_sound(&mut self, cx: &mut Context<Self>) -> bool {
        let loading = matches!(
            self.view().state,
            State::Previous | State::Waiting | State::Slow
        );
        if loading && self.item().is_some_and(is_sound) {
            self.sounds.play_next = !self.sounds.play_next;
            return true;
        }
        let Some((info, title)) = self.info_and_title() else {
            return false;
        };
        let beside = self.has_beside();
        self.sounds.playback.update(cx, |playback, cx| {
            playback.toggle(&info, &title, beside, cx)
        });
        true
    }

    /// The sound that is shown.
    pub(crate) fn sound(&self) -> Option<SoundNow> {
        let Some(Preview::Sound(sound)) = self.view().preview else {
            return None;
        };
        let mut now = SoundNow {
            info: sound.info.clone(),
            tags: sound.info.tags.clone(),
            cover: sound.cover.as_ref().map(|cover| Art {
                image: cover.image.clone(),
                size: cover.size,
            }),
            cover_follows: sound.cover_follows,
            tint: sound.tint,
        };
        if let Some(saved) = self
            .sounds
            .saved
            .as_ref()
            .filter(|_| self.is_old(&sound.info))
        {
            now.tags = saved.tags.clone();
            match &saved.cover {
                Cover::Keep => {}
                Cover::Remove => (now.cover, now.tint, now.cover_follows) = (None, None, false),
                Cover::New {
                    picture,
                    size,
                    tint,
                    ..
                } => {
                    now.cover = Some(Art {
                        image: picture.clone(),
                        size: *size,
                    });
                    (now.tint, now.cover_follows) = (*tint, false);
                }
            }
        }
        Some(now)
    }

    /// Whether this is what the file said before its tags were saved.
    fn is_old(&self, info: &Arc<SoundInfo>) -> bool {
        let saved = self.sounds.saved.as_ref();
        saved.is_some_and(|saved| std::ptr::eq(saved.old.as_ptr(), Arc::as_ptr(info)))
    }

    fn forget_saved(&mut self, cx: &mut Context<Self>) {
        if let Some(Saved {
            cover: Cover::New { picture, .. },
            ..
        }) = self.sounds.saved.take()
        {
            cx.drop_image(picture.image, None);
        }
    }

    // --- The tags ---

    pub(crate) fn editable(&self) -> Editable {
        let (Some(Preview::Sound(sound)), Some(item)) = (self.view().preview, self.item()) else {
            return Editable::Never;
        };
        if !sound.info.is_mp3() {
            return Editable::Never;
        }
        match &item.location {
            Location::Local(_) if item.entry.attrs.contains(Attrs::READ_ONLY) => {
                Editable::No("This file is read-only.")
            }
            Location::Local(_) => Editable::Yes,
            Location::Archive { .. } => Editable::No("Extract the file first."),
            _ => Editable::No("Copy the file to this PC first."),
        }
    }

    /// The pencil.
    pub(crate) fn edit_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sounds.form.is_some() || self.editable() != Editable::Yes {
            return;
        }
        let (Some(sound), Some(item)) = (self.sound(), self.item().cloned()) else {
            return;
        };
        let Some(path) = item.location.local().map(|path| path.to_path_buf()) else {
            return;
        };
        let has_cover = sound.cover.is_some() || sound.cover_follows;
        let form = cx.new(|cx| TagForm::new(item, path, &sound.tags, has_cover, window, cx));
        form.read(cx)
            .input(Part::Title)
            .clone()
            .update(cx, |title, cx| {
                window.focus(&gpui::Focusable::focus_handle(title, cx), cx);
                title.select_all(cx);
            });
        self.sounds._form = Some(cx.subscribe(&form, Self::hear_form));
        cx.observe(&form, |_, _, cx| cx.notify()).detach(); // ends with the form
        self.sounds.form = Some(form);
        let tab = self.workbench().upgrade();
        let tab = tab.and_then(|it| Some(it.read(cx).active_tab()?.entity_id()));
        self.sounds.opened = tab.map(|tab| (tab, self.leader()));
        cx.notify();
    }

    /// Whether there are changes that would be lost.
    pub(crate) fn has_unsaved(&self, cx: &App) -> bool {
        let form = self.sounds.form.as_ref();
        form.is_some_and(|form| form.read(cx).saving || form.read(cx).is_dirty(cx))
    }

    /// The name of the file that is being edited.
    pub(crate) fn edited_name(&self, cx: &App) -> Option<String> {
        let form = self.sounds.form.as_ref()?;
        Some(form.read(cx).item.entry.name.display().to_string())
    }

    /// Esc in the form. Changes are asked about.
    pub(crate) fn leave_form(&mut self, cx: &mut Context<Self>) {
        match self.has_unsaved(cx) {
            true => self.ask(Then::Close, cx),
            false => self.close_form(true, cx),
        }
    }

    /// The form goes away, and what was typed with it.
    pub(crate) fn close_form(&mut self, focus: bool, cx: &mut Context<Self>) {
        let Some(form) = self.sounds.form.take() else {
            return;
        };
        self.sounds._form = None;
        (self.sounds.pressed, self.sounds.waiting) = (false, false);
        let shown = self.sounds.saved.as_ref().map(|saved| &saved.cover);
        let cover = form.read(cx).cover.clone();
        if let Cover::New { picture, .. } = cover
            && !matches!(shown, Some(Cover::New { picture: kept, .. }) if Arc::ptr_eq(&kept.image, &picture.image))
        {
            cx.drop_image(picture.image, None);
        }
        // The field that had the keyboard is gone.
        if focus {
            let pane = match self.leader() {
                Place::Pane => Pane::Preview,
                Place::QuickLook => Pane::Content,
            };
            self.focus(pane, cx);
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
        let Some(form) = &self.sounds.form else {
            return false;
        };
        let form = form.read(cx);
        if next == Some(&form.item.location) {
            return false;
        }
        if form.saving {
            self.sounds.after_save = Some(then);
        } else if self.sounds.pressed && matches!(then, Then::Follow) && next.is_some() {
            self.sounds.waiting = true;
        } else if form.is_dirty(cx) {
            self.ask(then, cx);
        } else {
            self.close_form(false, cx);
            return false;
        }
        true
    }

    pub(crate) fn button_is_down(&mut self) {
        self.sounds.pressed = true;
    }

    /// What was selected by the press is shown now, unless it was dropped on the form. After a drag that is `heard` a
    /// little later than the button.
    pub(crate) fn button_is_up(&mut self, heard: bool, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.sounds.pressed) || !self.sounds.waiting {
            return;
        }
        let wait = std::time::Duration::from_millis(if heard { 150 } else { 0 });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                if std::mem::take(&mut this.sounds.waiting) {
                    this.follow(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The picture came from the list, and pressing it there has selected it.
    pub(crate) fn picture_was_dropped(&mut self, cx: &mut Context<Self>) {
        self.sounds.pressed = false;
        if std::mem::take(&mut self.sounds.waiting) {
            self.go_back(cx);
        }
    }

    /// Nobody can see the form any more.
    pub(crate) fn form_is_hidden(&mut self, cx: &mut Context<Self>) {
        self.holds(None, Then::Follow, cx);
    }

    fn ask(&mut self, then: Then, cx: &mut Context<Self>) {
        if self.sounds.asking {
            return;
        }
        let Some(name) = self.edited_name(cx) else {
            return;
        };
        self.sounds.asking = true;
        let previews = cx.weak_entity();
        let tab = self.sounds.opened.map(|(tab, _)| tab);
        self.in_window(cx, move |workbench, window, cx| {
            let is_there = workbench
                .read(cx)
                .tabs()
                .any(|it| Some(it.entity_id()) == tab);
            let title = format!("Save changes to the tags of “{name}”?");
            let mut dialog = Dialog::new("tags.unsaved", title, "Save").secondary("Don't save");
            if !is_there {
                dialog = dialog.without_cancel();
            }
            let dialog = dialog.on_answer(move |answer, _, cx| {
                previews
                    .update(cx, |previews, cx| {
                        previews.sounds.asking = false;
                        previews.answered(answer, then, cx);
                    })
                    .ok();
            });
            show_dialog(dialog, window, cx);
        });
    }

    fn answered(&mut self, answer: DialogAnswer, then: Then, cx: &mut Context<Self>) {
        let ready = self
            .sounds
            .form
            .as_ref()
            .is_some_and(|it| it.read(cx).can_save(cx));
        match answer {
            DialogAnswer::Primary if ready => {
                self.save_tags(cx);
                self.sounds.after_save = Some(then);
            }
            DialogAnswer::Secondary => {
                self.close_form(matches!(then, Then::Close), cx);
                self.go_on(then, cx);
            }
            // With a year that isn't one nothing can be saved, and the form says so.
            _ => self.go_back(cx),
        }
    }

    fn go_on(&mut self, then: Then, cx: &mut Context<Self>) {
        match then {
            Then::Follow => self.follow(cx),
            Then::Step(by) => {
                self.step_item(by, cx);
            }
            Then::Close => {}
        }
    }

    /// Back to the file whose tags are being changed.
    fn go_back(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.sounds.form else {
            return;
        };
        let (item, title) = (
            form.read(cx).item.clone(),
            form.read(cx).input(Part::Title).clone(),
        );
        let (tab, place) = self.sounds.opened.unzip();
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
            window.focus(&gpui::Focusable::focus_handle(&title, cx), cx);
        });
    }

    /// Save, Ctrl+S and Enter.
    pub(crate) fn save_tags(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.sounds.form.clone() else {
            return;
        };
        if !form.read(cx).can_save(cx) {
            return;
        }
        let (player, plays) = self.sounds.playback.update(cx, |playback, cx| {
            let plays = playback.playing;
            cx.notify();
            (playback.stop(), plays)
        });
        self.sounds.play_next = false;
        self.sounds.resume = plays;
        let source = self.sound().map(|sound| sound.info.source.clone());
        form.update(cx, |form, cx| form.save(player, source, cx));
        cx.notify();
    }

    /// "Close VLC": then it is saved once more.
    pub(crate) fn close_programs(&mut self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        if let Some(form) = self.sounds.form.clone() {
            let again = move |cx: &mut App| {
                this.update(cx, |previews, cx| previews.save_tags(cx)).ok();
            };
            form.update(cx, |form, cx| form.close_programs(again, cx));
        }
    }

    fn hear_form(&mut self, form: Entity<TagForm>, event: &FormEvent, cx: &mut Context<Self>) {
        let resume = std::mem::take(&mut self.sounds.resume);
        let then = self.sounds.after_save.take();
        match event {
            FormEvent::Failed => {
                if resume {
                    self.start_sound(cx);
                }
                if then.is_some() {
                    self.go_back(cx);
                }
            }
            FormEvent::Saved(written) => {
                let Written { tags, about, cover } = &**written;
                let location = form.read(cx).item.location.clone();
                if let Some(say) = cx.global::<Setup>().say.clone() {
                    cx.defer(move |cx| say(SharedString::from("Tags saved."), cx));
                }
                self.forget_saved(cx);
                let is_shown = self.item().is_some_and(|item| item.location == location);
                if let Some(sound) = self.sound().filter(|_| is_shown && then.is_none()) {
                    self.sounds.saved = Some(Saved {
                        old: Arc::downgrade(&sound.info),
                        tags: tags.clone(),
                        cover: cover.clone(),
                    });
                    self.sounds.play_next = resume;
                }
                self.close_form(!matches!(then, Some(Then::Follow | Then::Step(_))), cx);
                if let Some(then @ (Then::Follow | Then::Step(_))) = then {
                    return self.go_on(then, cx);
                }
                // The list says the same a moment later, and then it is no news.
                if let Some(about) = about
                    && let Some(item) = self.item_mut().filter(|item| item.location == location)
                {
                    item.entry.size = about.len();
                    item.entry.modified = about.modified().map_or(Time::UNKNOWN, Time::from);
                }
                self.show(Vec::new(), cx);
            }
        }
    }
}
