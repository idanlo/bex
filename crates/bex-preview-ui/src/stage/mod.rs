//! The content itself, in the pane and in Quick Look: one module for each kind.

mod blocks;
mod both_ways;
mod card;
mod pages;
mod picked;
mod picture;
mod sound;
mod strip;
mod table;
mod tags;
mod text;
pub(crate) mod text_form;
mod tree;
mod whole;

use std::{ops::Range, sync::Arc};

use bex_preview::{
    FileKind, PagedDoc,
    model::{Block, InfoCard, TableDoc, TextDoc, TreeDoc, WebDoc},
    pipeline::{Picture, Preview, State},
};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, ProgressBar, TextArea,
    ThemeMode, metrics,
};
use bex_workbench::{Pane, Workbench};
use gpui::{
    AnyElement, App, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, Role, ScrollDelta, ScrollEvent, SharedString, Size,
    Styled as _, Subscription, TextRun, Window, container_query, div, prelude::FluentBuilder as _,
    px,
};

pub(crate) use card::item_icon;
pub use picked::RowTabs;
pub(crate) use sound::PlayerKey;

use crate::{
    previews::{Pic, Place, Previews, Subject},
    sounds::SoundNow,
    text_edit::{AtTop, TextForm},
    web::Scroll,
    words,
};

/// The largest zoom, and what one step of the wheel or of Ctrl+plus does.
const MOST_ZOOM: f32 = 8.;
const ZOOM_STEP: f32 = 1.25;

/// The content of one file, by itself so that it can be drawn while the session is asked for more.
enum Shown {
    Nothing,
    Picture(Picture<Pic>),
    Pages(Arc<dyn PagedDoc>),
    Text(Arc<dyn TextDoc>),
    Blocks(Arc<[Block]>),
    Table(Arc<dyn TableDoc>),
    Tree(Arc<dyn TreeDoc>),
    Web(WebDoc),
    Sound(Box<SoundNow>),
    Card(Box<InfoCard>, Option<Picture<Pic>>),
}

/// What kind of content the window's session has now. The views are drawn after the frame around them, so the frame asks
/// here and not at the views.
pub(crate) fn kind_of_preview(preview: Option<&Preview<Pic>>) -> Kind {
    match preview {
        None => Kind::Nothing,
        Some(Preview::Picture(_)) => Kind::Picture,
        Some(Preview::Pages(_)) => Kind::Pages,
        Some(Preview::Text(_)) => Kind::Text,
        Some(Preview::Blocks(_)) => Kind::Blocks,
        Some(Preview::Table(_)) => Kind::Table,
        Some(Preview::Tree(_)) => Kind::Tree,
        Some(Preview::Web(_)) => Kind::Web,
        Some(Preview::Sound(_)) => Kind::Sound,
        Some(Preview::Card(_)) => Kind::Card,
    }
}

impl Shown {
    fn of(preview: Option<&Preview<Pic>>) -> Self {
        match preview {
            None => Self::Nothing,
            Some(Preview::Picture(picture)) => Self::Picture(picture.clone()),
            Some(Preview::Pages(pages)) => Self::Pages(pages.doc.clone()),
            Some(Preview::Text(doc)) => Self::Text(doc.clone()),
            Some(Preview::Blocks(blocks)) => Self::Blocks(blocks.clone()),
            Some(Preview::Table(doc)) => Self::Table(doc.clone()),
            Some(Preview::Tree(doc)) => Self::Tree(doc.clone()),
            Some(Preview::Web(doc)) => Self::Web(doc.clone()),
            // What is known about it is asked of the previews: it may have been saved a moment ago.
            Some(Preview::Sound(_)) => Self::Nothing,
            Some(Preview::Card(card)) => {
                Self::Card(Box::new(card.info.clone()), card.picture.clone())
            }
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Nothing => Kind::Nothing,
            Self::Picture(_) => Kind::Picture,
            Self::Pages(_) => Kind::Pages,
            Self::Text(_) => Kind::Text,
            Self::Blocks(_) => Kind::Blocks,
            Self::Table(_) => Kind::Table,
            Self::Tree(_) => Kind::Tree,
            Self::Web(_) => Kind::Web,
            Self::Sound(_) => Kind::Sound,
            Self::Card(..) => Kind::Card,
        }
    }
}

/// What kind of content there is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    #[default]
    Nothing,
    Picture,
    Pages,
    Text,
    Blocks,
    Table,
    Tree,
    Web,
    Sound,
    Card,
}

impl Kind {
    /// Something with an edge of its own, which stands on a tinted ground. The rest fills the space.
    pub fn is_framed(self) -> bool {
        matches!(self, Self::Picture | Self::Pages)
    }

    /// Something to read from the first line to the last. PageDown and End are for it and not for the list, also when all
    /// of it fits: how long it is, is known only after it was drawn.
    pub fn is_document(self) -> bool {
        matches!(
            self,
            Self::Pages | Self::Text | Self::Blocks | Self::Table | Self::Tree
        )
    }
}

/// Draws what the session of a window has, and knows how far it is scrolled.
pub(crate) struct Stage {
    pub place: Place,
    previews: Entity<Previews>,
    /// What the positions below belong to: the item, and the kind of its content.
    seen: (u64, Kind),
    /// The page that the frame around this knows of.
    told: Option<(usize, usize)>,
    area: BoundsProbe,
    picture: picture::PictureView,
    pages: pages::PagesView,
    text: text::TextView,
    blocks: blocks::BlocksView,
    table: table::TableView,
    tree: tree::TreeView,
    sound: sound::SoundView,
    card: card::CardView,
    /// The tab of a row that isn't selected any more, while a name is saved in it.
    resting: Option<picked::Behind>,
    _follow: [Subscription; 2],
}

impl Stage {
    pub fn new(place: Place, previews: Entity<Previews>, cx: &mut Context<Self>) -> Self {
        let follow = cx.observe(&previews, |stage: &mut Self, _, cx| {
            stage.forget_picked_if_hidden(cx);
            cx.notify();
        });
        let playback = previews.read(cx).sounds.playback.clone();
        let sounds = cx.observe(&playback, |stage: &mut Self, _, cx| {
            if stage.leads(cx) {
                cx.notify();
            }
        });
        let this = cx.entity();
        previews.update(cx, |previews, _| previews.add_stage(place, &this));
        Self {
            place,
            previews,
            seen: Default::default(),
            told: None,
            area: BoundsProbe::new(),
            picture: Default::default(),
            pages: Default::default(),
            text: Default::default(),
            blocks: Default::default(),
            table: Default::default(),
            tree: Default::default(),
            sound: Default::default(),
            card: Default::default(),
            resting: None,
            _follow: [follow, sounds],
        }
    }

    pub fn previews(&self) -> &Entity<Previews> {
        &self.previews
    }

    /// The prefix of the automation ids.
    pub fn prefix(&self) -> &'static str {
        match self.place {
            Place::Pane => "preview",
            Place::QuickLook => "quicklook",
        }
    }

    fn id(&self, part: &str) -> SharedString {
        format!("{}.{part}", self.prefix()).into()
    }

    pub fn kind(&self) -> Kind {
        self.seen.1
    }

    /// The page that is mostly on the screen and how many there are.
    pub fn page(&self) -> Option<(usize, usize)> {
        (self.kind() == Kind::Pages && self.pages.count > 1)
            .then_some((self.pages.current, self.pages.count))
    }

    /// Whether a password is being typed.
    pub fn is_typing(&self, window: &Window, cx: &App) -> bool {
        self.card.is_typing(window, cx) || self.has_form(cx)
    }

    /// Whether the tags of a sound or a text are being changed here.
    pub fn has_form(&self, cx: &App) -> bool {
        let previews = self.previews.read(cx);
        let edits = |form: &Entity<TextForm>| form.read(cx).area.is_some();
        self.leads(cx)
            && (previews.tags_form().is_some() || previews.text_form().is_some_and(edits))
    }

    /// What is at the top, for an editor of the file's text. `tabs`: it is a TSV file.
    pub fn at_top(&mut self, tabs: bool) -> AtTop {
        match self.kind() {
            Kind::Text => AtTop::Text(self.text.place()),
            Kind::Blocks => match self.blocks.words_at_top() {
                Some((words, before)) => AtTop::Words { words, before },
                None => AtTop::Text(None),
            },
            Kind::Table => AtTop::Row {
                row: self.table.row_at_top(),
                tabs,
            },
            _ => AtTop::Text(None),
        }
    }

    /// The editor is gone, and had this at its top.
    pub fn go_back_to(&mut self, top: AtTop) {
        match top {
            AtTop::Text(top) => self.text.go_to(top),
            AtTop::Row { row, .. } => self.table.go_to_row(row),
            AtTop::Words { .. } => {}
        }
    }

    /// The file was saved, and is read again.
    pub fn expects_another(&mut self) {
        match self.kind() {
            Kind::Table => self.table.expects_another(),
            _ => self.text.expects_another(),
        }
    }

    pub fn has_selection(&self) -> bool {
        match self.kind() {
            Kind::Text => self.text.has_selection(),
            Kind::Blocks => self.blocks.has_selection(),
            _ => false,
        }
    }

    /// Whether the pages are the slides of a presentation.
    pub fn shows_slides(&self) -> bool {
        self.pages.slides
    }

    /// Only the view in front asks for more; the other shows what is there.
    fn leads(&self, cx: &App) -> bool {
        self.previews.read(cx).leader() == self.place
    }

    fn zoom_now(&self, cx: &App) -> f32 {
        match self.leads(cx) {
            true => self.previews.read(cx).zoom(),
            false => 1.,
        }
    }

    // --- Moving through the content ---

    pub fn turn_page(&mut self, by: isize, cx: &mut Context<Self>) {
        match self.kind() {
            Kind::Pages => self.pages.turn(by),
            Kind::Web => self.scroll_page(Scroll::Screens(by as f32 * 0.9), cx),
            _ => self.scroll_by(by as f32 * 0.9 * self.area.bounds().size.height),
        }
        cx.notify();
    }

    fn scroll_page(&self, by: Scroll, cx: &App) {
        if self.leads(cx) {
            self.previews.read(cx).web.scroll(by);
        }
    }

    /// Whether there is more than fits, so that PageDown is for the content and not for the list.
    pub fn can_scroll(&self, cx: &App) -> bool {
        match self.kind() {
            Kind::Pages => self.pages.count > 1 || self.pages.scroll.max_offset().y > px(1.),
            Kind::Picture => self.picture.scroll.max_offset().y > px(1.),
            Kind::Text => self.text.rows.handle.max_offset().y > px(1.),
            Kind::Table => self.table.rows.handle.max_offset().y > px(1.),
            Kind::Blocks => self.blocks.list.max_offset_for_scrollbar().y > px(1.),
            Kind::Tree => self.tree.scroll.is_scrollable(),
            Kind::Web => self.previews.read(cx).web.can_scroll(),
            Kind::Nothing | Kind::Sound | Kind::Card => false,
        }
    }

    pub fn lines(&mut self, by: f32, cx: &mut Context<Self>) {
        let distance = by * cx.theme().sizes.row_height;
        match self.kind() {
            Kind::Web => self.scroll_page(Scroll::Pixels(distance.as_f32()), cx),
            _ => self.scroll_by(distance),
        }
        cx.notify();
    }

    fn scroll_by(&mut self, distance: Pixels) {
        let along = |handle: &gpui::ScrollHandle| {
            let mut offset = handle.offset();
            offset.y = (offset.y - distance).clamp(-handle.max_offset().y, px(0.));
            handle.set_offset(offset);
        };
        match self.kind() {
            Kind::Pages => along(&self.pages.scroll),
            Kind::Picture => along(&self.picture.scroll),
            Kind::Text => {
                let rows = distance / self.text.rows.height.max(px(1.));
                self.text.rows.scroll_by(f64::from(rows));
            }
            Kind::Table => {
                let rows = distance / self.table.rows.height.max(px(1.));
                self.table.rows.scroll_by(f64::from(rows));
            }
            Kind::Blocks => self.blocks.list.scroll_by(distance),
            Kind::Tree => along(&self.tree.scroll.0.borrow().base_handle),
            Kind::Nothing | Kind::Sound | Kind::Card | Kind::Web => {}
        }
    }

    /// Home and End.
    pub fn go_to_end(&mut self, end: bool, cx: &mut Context<Self>) {
        match self.kind() {
            Kind::Text => self.text.rows.scroll_to(if end { f64::MAX } else { 0. }),
            Kind::Table => self.table.go_to_end(end),
            Kind::Blocks if end => self.blocks.list.scroll_to_end(),
            Kind::Blocks => self.blocks.list.scroll_to(Default::default()),
            Kind::Web if end => self.scroll_page(Scroll::End, cx),
            Kind::Web => self.scroll_page(Scroll::Start, cx),
            _ => self.scroll_by(px(if end { 1e7 } else { -1e7 })),
        }
        cx.notify();
    }

    // --- Size ---

    /// Makes it larger with a positive number of steps. Pictures, pages, and text.
    pub fn zoom(&mut self, steps: f32, cx: &mut Context<Self>) {
        let least = match self.kind() {
            Kind::Text | Kind::Blocks | Kind::Table | Kind::Web => 0.5,
            Kind::Picture | Kind::Pages => 1.,
            _ => return,
        };
        let now = self.zoom_now(cx);
        let zoom = (now * ZOOM_STEP.powf(steps)).clamp(least, MOST_ZOOM);
        // Not 0.9999 after three steps up and three down.
        let zoom = if (zoom - 1.).abs() < 0.01 { 1. } else { zoom };
        self.keep_middle(zoom / now);
        self.previews.update(cx, |p, cx| p.set_zoom(zoom, cx));
        cx.notify();
    }

    pub fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        self.previews.update(cx, |p, cx| p.set_zoom(1., cx));
        cx.notify();
    }

    /// What is in the middle stays there while the size changes.
    fn keep_middle(&self, factor: f32) {
        let handle = match self.kind() {
            Kind::Picture => &self.picture.scroll,
            Kind::Pages => &self.pages.scroll,
            _ => return,
        };
        let (offset, half) = (handle.offset(), handle.bounds().size / 2.);
        let along = |offset: Pixels, half: Pixels| (offset - half) * factor + half;
        handle.set_offset(gpui::point(
            along(offset.x, half.width).min(px(0.)),
            along(offset.y, half.height).min(px(0.)),
        ));
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.modifiers.control || event.modifiers.platform {
            let steps = match event.delta {
                ScrollDelta::Lines(lines) => lines.y / 3.,
                ScrollDelta::Pages(pages) => pages.y,
                ScrollDelta::Pixels(pixels) => pixels.y / px(60.),
            };
            self.zoom(steps.clamp(-2., 2.), cx);
            cx.stop_propagation();
        }
    }

    // --- Text ---

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        match self.kind() {
            Kind::Text => text::copy(self, cx),
            Kind::Blocks => blocks::copy(self, cx),
            _ => {}
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        match self.kind() {
            Kind::Text => self.text.select_all(),
            Kind::Blocks => self.blocks.select_all(),
            _ => return,
        }
        cx.notify();
    }

    // --- Drawing ---

    /// Something that is laid out for the room it gets in this very frame. The size in the frame before is no guide: the
    /// facts below come and go with what is shown, and whatever was laid out for that size moves at the next redraw.
    fn in_room(
        cx: &Context<Self>,
        draw: impl FnOnce(&mut Self, Size<Pixels>, &mut Window, &mut Context<Self>) -> AnyElement
        + 'static,
    ) -> AnyElement {
        let this = cx.entity();
        container_query(move |room, window, cx| {
            this.update(cx, |stage, cx| draw(stage, room, window, cx))
        })
        .into_any_element()
    }

    /// The page number is drawn before the pages are. When it turns out to be another one, it is drawn again.
    fn tell_page(&mut self, cx: &mut Context<Self>) {
        if self.told != self.page() {
            self.told = self.page();
            let this = cx.entity().downgrade();
            cx.defer(move |cx| {
                this.update(cx, |_, cx| cx.notify()).ok();
            });
        }
    }

    /// What a screen reader says for the whole content.
    fn describe(&self, shown: &Shown, cx: &App) -> SharedString {
        match shown {
            Shown::Nothing | Shown::Card(..) => SharedString::default(),
            Shown::Picture(picture) => {
                let facts = self.previews.read(cx).view().facts;
                let size = facts.iter().find(|(name, _)| name.as_ref() == "Dimensions");
                match size {
                    Some((_, size)) => format!(
                        "Picture, {}",
                        size.replace(" x ", " by ").replace(" × ", " by ")
                    )
                    .into(),
                    None => format!("Picture, {} by {}", picture.size.0, picture.size.1).into(),
                }
            }
            Shown::Pages(doc) => pages::text_of(self, doc.as_ref()),
            Shown::Text(doc) => {
                let lines = doc.lines(0..40);
                let lines = lines.iter().flatten().map(|line| line.text.as_ref());
                lines.collect::<Vec<_>>().join("\n").into()
            }
            Shown::Blocks(blocks) => blocks::text_of(blocks, 4_000).into(),
            Shown::Table(_) => "Table".into(),
            Shown::Tree(_) => "Contents".into(),
            Shown::Web(_) => "Web page".into(),
            Shown::Sound(_) => "Sound".into(),
        }
    }
}

impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let dark = theme.mode == ThemeMode::Dark;
        let leads = self.leads(cx);
        let (shown, no_browser, state, is_old, generation, subject) =
            self.previews.update(cx, |previews, _| {
                if leads {
                    previews.set_dark(dark);
                }
                let generation = previews.generation();
                let view = previews.view();
                let (shown, no_browser) = match Shown::of(view.preview) {
                    // Without a browser its source is all there is.
                    Shown::Web(doc) if previews.web.is_missing(&doc) => {
                        (Shown::Text(doc.source), previews.web.why_missing())
                    }
                    _ if let Some(sound) = previews.sound() => {
                        (Shown::Sound(Box::new(sound)), None)
                    }
                    shown => (shown, None),
                };
                let subject =
                    matches!(previews.subject(), Subject::One(_)) || self.place == Place::QuickLook;
                (
                    shown,
                    no_browser,
                    view.state,
                    view.is_old,
                    generation,
                    subject,
                )
            });
        let shown = if subject { shown } else { Shown::Nothing };
        // The content of the item before stays where it was scrolled to until the new one is there.
        let is_page = self.seen == (generation, Kind::Text) && shown.kind() == Kind::Web;
        if is_page {
            self.seen.1 = Kind::Web;
        } else if state != State::Previous && self.seen != (generation, shown.kind()) {
            self.seen = (generation, shown.kind());
            if self.card.is_typing(window, cx) {
                // The password was right, and its field goes away.
                window.defer(cx, |window, cx| {
                    if let Some(workbench) = Workbench::of(window, cx) {
                        workbench.update(cx, |workbench, cx| {
                            workbench.focus_pane(Pane::Content, window, cx);
                        });
                    }
                });
            }
            self.picture = Default::default();
            self.pages.reset(cx);
            self.text = Default::default();
            self.blocks.reset(cx);
            self.table = Default::default();
            self.rest(window, cx);
            self.tree = Default::default();
            self.card = Default::default();
            if shown.kind() != Kind::Sound {
                self.sound.clear(cx);
            }
        }
        let form = self
            .previews
            .read(cx)
            .text_form()
            .filter(|_| leads)
            .cloned();
        let area = form.as_ref().and_then(|form| form.read(cx).area.clone());
        let written = self.previews.read(cx).written_text();
        let mut written = written.filter(|_| leads && area.is_none()).cloned();
        // The new page is loaded behind the text that was saved.
        let behind = match &shown {
            Shown::Web(_) if !is_old && state != State::Previous => written.take(),
            _ => None,
        };
        if area.is_some() || written.is_some() {
            // The page is a window of its own and would cover the editor.
            self.previews
                .update(cx, |previews, cx| previews.web.hide(cx));
        }
        let described = match area.as_ref().or(written.as_ref()) {
            // The field inside tells what it says now.
            Some(_) => "Text".into(),
            None => self.describe(&shown, cx),
        };
        let content: AnyElement = match shown {
            _ if let Some(area) = area => {
                let zoom = self.zoom_now(cx);
                area.update(cx, |area, cx| area.set_zoom(zoom, cx));
                area.into_any_element()
            }
            _ if let Some(written) = written => resting(written),
            Shown::Nothing => card::waiting(self, state, window, cx),
            Shown::Picture(picture) => Self::in_room(cx, move |stage, room, window, cx| {
                picture::render(stage, picture, state, room, window, cx)
            }),
            Shown::Pages(doc) => Self::in_room(cx, |stage, room, window, cx| {
                let pages = pages::render(stage, doc, room, window, cx);
                stage.tell_page(cx);
                pages
            }),
            Shown::Text(doc) => {
                let cut = doc.cut().map(|cut| {
                    let format = &Previews::environment(cx).services.format;
                    words::cut_text(cut, doc.line_count().0, format.as_ref())
                });
                let text = Self::in_room(cx, |stage, room, window, cx| {
                    text::render(stage, doc, room, window, cx)
                });
                let below = match (no_browser, cut) {
                    (Some(why), _) => Some(("no_browser", why.into())),
                    (_, Some(says)) => Some(("first_only", says)),
                    _ => None,
                };
                match below {
                    None => text,
                    Some((id, says)) => div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(div().flex_1().min_h_0().child(text))
                        .child(table::line_below(self, id, says, cx))
                        .into_any_element(),
                }
            }
            Shown::Blocks(blocks) => blocks::render(self, blocks, state, cx),
            Shown::Table(doc) => table::render(self, doc, window, cx),
            Shown::Tree(doc) => tree::render(self, doc, window, cx),
            Shown::Web(doc) => {
                let text = doc.source.clone();
                let stays = behind.is_some();
                let source = |cx: &mut Context<Self>| {
                    if let Some(written) = behind {
                        return resting(written);
                    }
                    Self::in_room(cx, |stage, room, window, cx| {
                        text::render(stage, text, room, window, cx)
                    })
                };
                self.render_web(doc, stays, source, cx)
            }
            Shown::Sound(sound) => Self::in_room(cx, move |stage, room, window, cx| {
                sound::render(stage, *sound, room, window, cx)
            }),
            Shown::Card(info, picture) => card::render(self, *info, picture, state, window, cx),
        };
        let content = match form {
            Some(form) => text_form::render(self, &form, content, cx),
            None => content,
        };
        if self.kind() != Kind::Pages {
            self.tell_page(cx);
        }
        let previews = self.previews.clone();
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .probe_bounds(&self.area)
            .control(self.id("content"), Role::Document, described)
            .on_scroll(cx.listener(Self::wheel))
            .child(content)
            .when(subject && state == State::Slow, |stage| {
                stage.child(div().absolute().top_0().left_0().right_0().child(
                    ProgressBar::waiting(self.id("loading"), "Loading the preview"),
                ))
            })
            .child(gpui::canvas(
                |_, _, _| {},
                move |_, _, _, cx| previews.update(cx, |previews, _| previews.painted()),
            ))
    }
}

/// A text that was saved, for the moment until its file has been read again. Nobody can click into it.
fn resting(text: Entity<TextArea>) -> AnyElement {
    div()
        .size_full()
        .relative()
        .child(text)
        .child(div().absolute().inset_0().occlude())
        .into_any_element()
}

/// The padding around a framed content.
pub(crate) const PADDING: Pixels = metrics::SPACE_M;

/// Gives a part of a text the ground that says it is selected. GPUI finds that part also where the text runs from right to
/// left, or both ways.
fn mark(runs: Vec<TextRun>, part: Range<usize>, color: Hsla) -> Vec<TextRun> {
    let mut marked = Vec::with_capacity(runs.len() + 2);
    let mut at = 0;
    for run in runs {
        let (start, end) = (at, at + run.len);
        at = end;
        let from = part.start.clamp(start, end);
        let to = part.end.clamp(from, end);
        for (len, selected) in [(from - start, false), (to - from, true), (end - to, false)] {
            if len > 0 {
                let ground = if selected {
                    Some(color)
                } else {
                    run.background_color
                };
                marked.push(TextRun {
                    len,
                    background_color: ground,
                    ..run.clone()
                });
            }
        }
    }
    marked
}

/// The word that a double click at a byte of `text` selects.
fn word_around(text: &str, index: usize) -> Range<usize> {
    let is_word = |c: &char| c.is_alphanumeric() || *c == '_';
    let Some((before, after)) = text.split_at_checked(index) else {
        return 0..0;
    };
    let before = before.chars().rev().take_while(is_word);
    let after = after.chars().take_while(is_word);
    let before: usize = before.map(char::len_utf8).sum();
    let after: usize = after.map(char::len_utf8).sum();
    index - before..index + after
}

/// The kind of a file by its name, for what depends on it before there is any content.
fn kind_of(entry: &bex_core::Entry) -> FileKind {
    FileKind::from_name(&entry.name.display())
}

/// Device pixels of a length on the screen.
fn device(length: Pixels, scale: f32) -> u16 {
    (length.as_f32() * scale)
        .round()
        .clamp(1., f32::from(u16::MAX)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_splits_the_runs() {
        let run = |len: usize| TextRun {
            len,
            font: gpui::font("Segoe UI"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked = |part| -> Vec<(usize, bool)> {
            let runs = mark(vec![run(4), run(6)], part, gpui::red());
            let of = |run: &TextRun| (run.len, run.background_color.is_some());
            runs.iter().map(of).collect()
        };
        assert_eq!(marked(2..5), [(2, false), (2, true), (1, true), (5, false)]);
        assert_eq!(marked(0..10), [(4, true), (6, true)]);
        assert_eq!(marked(0..0), [(4, false), (6, false)]);
        assert_eq!(marked(8..90), [(4, false), (4, false), (2, true)]);
    }

    #[test]
    fn a_word_is_found_around_a_letter() {
        assert_eq!(word_around("one two_2, three", 5), 4..9);
        assert_eq!(word_around("one two", 4), 4..7);
        assert_eq!(word_around("a, b", 2), 2..2);
        assert_eq!(word_around("\u{5e9}\u{5dc}", 1), 0..0);
        assert_eq!(word_around("", 5), 0..0);
    }
}
