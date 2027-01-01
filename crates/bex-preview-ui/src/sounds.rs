//! What the previews of a window do about a sound: playing it, the one before and after it, and changing its tags.

use std::sync::{Arc, Weak};

use bex_core::Location;
use bex_preview::{
    FileKind,
    audio::SoundInfo,
    pipeline::{Preview, State},
};
use bex_tags::Tags;
use bex_workbench::{SelectedItem, TabHandle, Workbench};
use gpui::{App, AppContext as _, Context, Entity, EntityId, Subscription, Window};

use crate::{
    forms::{Editable, Form},
    playback::{Playback, Step},
    previews::{Pic, Previews, Setup, Subject},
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
    /// It played when Save was pressed.
    resume: bool,
    saved: Option<Saved>,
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
            resume: false,
            saved: None,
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
    pub(crate) fn select_in_tab(
        &self,
        item: SelectedItem,
        tab: Option<EntityId>,
        cx: &mut Context<Self>,
    ) {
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

    pub(crate) fn in_window(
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
        Editable::at(item)
    }

    /// The pencil.
    pub(crate) fn edit_tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.forms.open.is_some() || self.editable() != Editable::Yes {
            return;
        }
        let (Some(sound), Some(item)) = (self.sound(), self.item().cloned()) else {
            return;
        };
        let Some(path) = item.location.local().map(|path| path.to_path_buf()) else {
            return;
        };
        let has_cover = sound.cover.is_some() || sound.cover_follows;
        let tags = sound.tags.clone();
        self.remember_focus(window, cx);
        let form = cx.new(|cx| TagForm::new(item, path, &tags, has_cover, window, cx));
        form.read(cx)
            .input(Part::Title)
            .clone()
            .update(cx, |title, cx| {
                window.focus(&gpui::Focusable::focus_handle(title, cx), cx);
                title.select_all(cx);
            });
        let hears = cx.subscribe(&form, Self::hear_tags);
        self.open_form(Form::Tags(form), hears, cx);
    }

    /// The picture that was chosen in the form and is not shown goes with it.
    pub(crate) fn forget_cover_of(&self, form: &Entity<TagForm>, cx: &mut Context<Self>) {
        let shown = self.sounds.saved.as_ref().map(|saved| &saved.cover);
        let cover = form.read(cx).cover.clone();
        if let Cover::New { picture, .. } = cover
            && !matches!(shown, Some(Cover::New { picture: kept, .. }) if Arc::ptr_eq(&kept.image, &picture.image))
        {
            cx.drop_image(picture.image, None);
        }
    }

    /// Save, Ctrl+S and Enter.
    pub(crate) fn save_tags(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.tags_form().cloned() else {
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

    fn hear_tags(&mut self, form: Entity<TagForm>, event: &FormEvent, cx: &mut Context<Self>) {
        let resume = std::mem::take(&mut self.sounds.resume);
        match event {
            FormEvent::Failed => {
                if resume {
                    self.start_sound(cx);
                }
                self.form_was_not_saved(cx);
            }
            FormEvent::Saved(written) => {
                let Written { tags, about, cover } = &**written;
                let location = form.read(cx).item.location.clone();
                self.forget_saved(cx);
                let is_shown = self.item().is_some_and(|item| item.location == location);
                let stays = is_shown && !self.waits_for_save();
                // Also if another file is next: the player stays on the screen until that one is there.
                if let Some(sound) = self.sound().filter(|_| is_shown) {
                    self.sounds.saved = Some(Saved {
                        old: Arc::downgrade(&sound.info),
                        tags: tags.clone(),
                        cover: cover.clone(),
                    });
                    self.sounds.play_next = resume && stays;
                }
                self.form_was_saved("Tags saved.", about.as_ref(), cx);
            }
        }
    }
}
