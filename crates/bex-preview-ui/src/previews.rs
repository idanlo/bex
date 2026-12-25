//! What is previewed in one window: the selection it follows, the session that loads it, and the icons it needs.

use std::{
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{Backends, Entry, Location};
use bex_platform::{Format, IconOf, Services};
use bex_preview::{
    Bitmap, FileKind,
    pipeline::{Env, Item, Preview, Rules, Session, State, View},
};
use bex_ui::{ActiveTheme as _, ThemeMode};
use bex_workbench::{
    AppSettings, OverlayId, OverlayStack, Pane, SelectedItem, TabEvent, TabHandle, TabSelection,
    Workbench, WorkbenchEvent,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, Global, ImageFrame,
    RenderImage, SharedString, Subscription, Task, WeakEntity, Window,
};

use crate::{
    stage::{Kind, Stage, kind_of_preview},
    web::{Said, WebHost},
    words,
};

/// Everything is given back this long after nobody has looked at a preview.
const RELEASE_AFTER: Duration = Duration::from_secs(60);
/// More selected items than this are only counted: listing them takes time on every key press.
const MOST_SUMMED: usize = 5_000;

/// What the previews need from the rest of Bex.
#[derive(Clone)]
pub struct Environment {
    /// Where files are read from.
    pub backends: Backends,
    /// Icons, thumbnails, dates and opening files.
    pub services: Services,
}

type ItemAt = Rc<dyn Fn(&dyn TabHandle, isize, &App) -> Option<SelectedItem>>;

struct Setup {
    environment: Environment,
    /// The same for every window: what is cached in it is shared.
    pipeline: Env,
    item_at: Option<ItemAt>,
    by_workbench: HashMap<EntityId, Entity<Previews>>,
}

impl Global for Setup {}

pub(crate) fn set_up(environment: Environment, cx: &mut App) {
    let mut pipeline = Env::new(environment.backends.clone());
    pipeline.thumbnails = Some(environment.services.thumbnails.clone());
    cx.set_global(Setup {
        environment,
        pipeline,
        item_at: None,
        by_workbench: HashMap::new(),
    });
}

pub(crate) fn set_neighbours(
    item_at: impl Fn(&dyn TabHandle, isize, &App) -> Option<SelectedItem> + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Setup>().item_at = Some(Rc::new(item_at));
}

/// What "Preview Office files" is about.
const OFFICE: [FileKind; 4] = [
    FileKind::Docx,
    FileKind::Xlsx,
    FileKind::Pptx,
    FileKind::OtherSheet,
];

/// What the person has set about previews.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Wishes {
    /// The largest file to preview without asking.
    largest: u64,
    office: bool,
}

impl Wishes {
    fn get(cx: &App) -> Self {
        let settings = AppSettings::get(cx);
        Self {
            largest: settings.preview_limit.bytes().unwrap_or(u64::MAX),
            office: settings.preview_office,
        }
    }

    fn apply(self, pipeline: &mut Env) {
        let usual = Rules::default();
        pipeline.rules.largest_local = self.largest;
        // A share is slower, so its own limit is lower. Who asks for more than the usual asks for it there too.
        if self.largest > usual.largest_local {
            pipeline.rules.largest_share = self.largest;
        }
        if !self.office {
            let mut providers = pipeline.providers.to_vec();
            // The one that takes any file stays, for its card.
            providers.retain(|provider| {
                provider.handles(FileKind::Unknown)
                    || !OFFICE.iter().any(|kind| provider.handles(*kind))
            });
            pipeline.providers = providers.into();
        }
    }
}

/// The UI's form of a picture.
#[derive(Clone)]
pub(crate) struct Pic {
    pub image: Arc<RenderImage>,
    /// Some of it is transparent, so there has to be something behind it.
    pub clear: bool,
}

impl Pic {
    pub fn new(bitmap: Bitmap) -> Self {
        let clear = bitmap
            .bytes()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] != 255);
        let (width, height) = (bitmap.width(), bitmap.height());
        let frame = ImageFrame::from_bgra(width, height, bitmap.into_bytes(), Duration::ZERO);
        // `Bitmap` has checked the length already.
        let image = RenderImage::from_frames(frame.ok());
        Self {
            image: Arc::new(image),
            clear,
        }
    }
}

/// Where a preview is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    Pane,
    QuickLook,
}

/// What is selected, as far as a preview cares.
#[derive(Default)]
pub(crate) enum Subject {
    #[default]
    Nothing,
    One(SelectedItem),
    Several(Several),
}

/// Several selected items. The pane sums them up, and Quick Look goes through them.
pub(crate) struct Several {
    pub count: usize,
    /// All of them, or none if there are too many.
    pub items: Vec<SelectedItem>,
    /// Which of them Quick Look shows.
    pub at: usize,
    /// The size of all of them. `None` if it isn't known: there are too many, or a folder that nobody has counted.
    pub size: Option<u64>,
    /// The number of items of each type.
    pub types: Vec<(SharedString, usize)>,
}

impl Several {
    fn new(selection: &TabSelection) -> Self {
        let items = if selection.count <= MOST_SUMMED {
            selection.items()
        } else {
            Vec::new()
        };
        let focused = selection.focused.as_ref().map(|item| &item.location);
        let at = items
            .iter()
            .position(|item| Some(&item.location) == focused);
        let mut types: Vec<(SharedString, usize)> = Vec::new();
        for item in &items {
            let name = words::type_of(&item.entry);
            match types.iter_mut().find(|(known, _)| *known == name) {
                Some((_, count)) => *count += 1,
                None => types.push((name, 1)),
            }
        }
        let is_known = !items.is_empty()
            && items
                .iter()
                .all(|item| !item.entry.kind.is_container() || item.entry.size > 0);
        types.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Self {
            count: selection.count,
            at: at.unwrap_or(0),
            size: is_known.then(|| items.iter().map(|item| item.entry.size).sum()),
            types,
            items,
        }
    }
}

/// How long the last selection took, for the log.
struct Clock {
    since: Instant,
    first: bool,
    full: bool,
    /// Something of this has not been painted yet.
    owed: bool,
}

/// The previews of one window. The pane and Quick Look draw what is in here.
pub struct Previews {
    workbench: WeakEntity<Workbench>,
    window: AnyWindowHandle,
    session: Option<Session<Pic>>,
    subject: Subject,
    /// Counts the items shown, so that a view knows when to start from the top again.
    generation: u64,
    before: Option<Location>,
    pane: bool,
    stages: HashMap<Place, WeakEntity<Stage>>,
    quick_look: bool,
    /// Quick Look, while it is open.
    pub(crate) panel: Option<OverlayId>,
    /// The boxes that pictures are decoded for.
    boxes: HashMap<Place, (u16, u16)>,
    zoom: f32,
    icons: HashMap<(SharedString, u32), Option<Arc<RenderImage>>>,
    icon_answers: mpsc::UnboundedSender<Icon>,
    pub(crate) web: WebHost,
    clock: Clock,
    release: Option<Task<()>>,
    /// What the session was made for.
    wishes: Wishes,
    _icons: Task<()>,
    _wake: Option<Task<()>>,
    _follow: [Subscription; 3],
}

struct Icon {
    key: (SharedString, u32),
    image: Arc<bex_platform::Image>,
}

impl Previews {
    /// The previews of the window that `window` is, if it has a workbench.
    pub fn of_window(window: &mut Window, cx: &mut App) -> Option<Entity<Self>> {
        let workbench = crate::workbench(window, cx)?;
        Some(Self::of(&workbench, window, cx))
    }

    pub(crate) fn of(
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let id = workbench.entity_id();
        if let Some(previews) = cx.global::<Setup>().by_workbench.get(&id) {
            return previews.clone();
        }
        let previews = cx.new(|cx| Self::new(workbench, window, cx));
        let setup = cx.global_mut::<Setup>();
        setup.by_workbench.insert(id, previews.clone());
        cx.observe_release(workbench, move |_, cx| {
            cx.global_mut::<Setup>().by_workbench.remove(&id);
        })
        .detach();
        previews
    }

    fn new(workbench: &Entity<Workbench>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (icon_answers, mut icons) = mpsc::unbounded::<Icon>();
        let take_icons = cx.spawn(async move |this, cx| {
            while let Some(icon) = icons.next().await {
                let taken = this.update(cx, |this, cx| {
                    let image = icon_picture(&icon.image);
                    this.icons.insert(icon.key, image);
                    cx.notify();
                });
                if taken.is_err() {
                    break;
                }
            }
        });
        let follow = cx.subscribe(workbench, |this, _, event, cx| {
            if matches!(
                event,
                WorkbenchEvent::ActiveTabChanged
                    | WorkbenchEvent::ActiveTabUpdated(TabEvent::Selection | TabEvent::Location)
            ) {
                this.follow(cx);
            }
        });
        // The browser control would be over an open menu.
        let overlays = OverlayStack::of(window, cx);
        let cover = cx.observe_in(&overlays, window, |this, _, window, cx| {
            let covered = OverlayStack::has_keyboard(window, cx);
            this.web.set_covered(covered, cx);
        });
        let settings = cx.observe_global::<AppSettings>(|this, cx| {
            if this.wishes != Wishes::get(cx) {
                this.begin_again(cx);
            }
        });
        Self {
            workbench: workbench.downgrade(),
            window: window.window_handle(),
            session: None,
            subject: Subject::Nothing,
            generation: 0,
            before: None,
            pane: false,
            stages: HashMap::new(),
            quick_look: false,
            panel: None,
            boxes: HashMap::new(),
            zoom: 1.,
            icons: HashMap::new(),
            icon_answers,
            web: WebHost::new(crate::web::owner(window)),
            clock: Clock {
                since: Instant::now(),
                first: true,
                full: true,
                owed: false,
            },
            release: None,
            wishes: Wishes::get(cx),
            _icons: take_icons,
            _wake: None,
            _follow: [follow, cover, settings],
        }
    }

    pub(crate) fn environment(cx: &App) -> &Environment {
        &cx.global::<Setup>().environment
    }

    // --- Who looks ---

    /// Tells whether the pane or Quick Look is on the screen. Nothing is loaded while neither is.
    pub(crate) fn set_visible(&mut self, place: Place, visible: bool, cx: &mut Context<Self>) {
        let shown = match place {
            Place::Pane => &mut self.pane,
            Place::QuickLook => &mut self.quick_look,
        };
        if *shown == visible {
            return;
        }
        *shown = visible;
        self.zoom = 1.;
        if self.pane || self.quick_look {
            self.release = None;
            // Quick Look opens in another size, and whatever is there is stretched until it is sharp.
            self.resize(true);
            self.follow(cx);
        } else {
            self.close_files(cx);
            self.release = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RELEASE_AFTER).await;
                this.update(cx, |this, cx| this.give_back(cx)).ok();
            }));
        }
        cx.notify();
    }

    fn give_back(&mut self, cx: &mut Context<Self>) {
        self.free_pictures(cx);
        self._wake = None;
        self.session = None;
        self.web.close(cx);
        for icon in std::mem::take(&mut self.icons).into_values().flatten() {
            cx.drop_image(icon, None);
        }
        self.release = None;
        log::debug!("previews: everything given back");
    }

    /// The settings are others now, and a session keeps those it was made with.
    fn begin_again(&mut self, cx: &mut Context<Self>) {
        self.close_files(cx);
        self._wake = None;
        self.session = None;
        self.wishes = Wishes::get(cx);
        self.follow(cx);
    }

    pub(crate) fn add_stage(&mut self, place: Place, stage: &Entity<Stage>) {
        self.stages.insert(place, stage.downgrade());
    }

    /// Quick Look is in front of the pane, which then shows what is there without asking for anything.
    pub(crate) fn leader(&self) -> Place {
        if self.quick_look {
            Place::QuickLook
        } else {
            Place::Pane
        }
    }

    pub(crate) fn leading_stage(&self) -> Option<Entity<Stage>> {
        self.stages.get(&self.leader())?.upgrade()
    }

    /// The box that a picture has in one place, in device pixels. Returns whether it is another one than before.
    pub(crate) fn set_box(&mut self, place: Place, px: (u16, u16)) -> bool {
        let before = self.boxes.insert(place, px);
        if before != Some(px) && self.leader() == place {
            // Until now it was a guess. After that the size changes while an edge is dragged.
            self.resize(before.is_none());
        }
        before != Some(px)
    }

    pub(crate) fn box_of(&self, place: Place) -> (u16, u16) {
        self.boxes.get(&place).copied().unwrap_or((800, 800))
    }

    pub(crate) fn zoom(&self) -> f32 {
        self.zoom
    }

    pub(crate) fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if self.zoom != zoom {
            self.zoom = zoom;
            self.resize(false);
            cx.notify();
        }
    }

    fn resize(&mut self, now: bool) {
        let (w, h) = self.box_of(self.leader());
        // Only a picture is decoded larger for a zoom. Pages say their own size when they are asked for.
        let zoom = match self.view().preview {
            Some(Preview::Picture(_)) => self.zoom,
            _ => 1.,
        };
        let side = |side: u16| {
            (f32::from(side) * zoom.max(1.))
                .min(8_000.)
                .max(f32::from(side)) as u16
        };
        if let Some(session) = &mut self.session {
            session.set_size((side(w), side(h)), now);
        }
    }

    // --- What is selected ---

    /// Asks the current tab what is selected, and shows that.
    pub(crate) fn follow(&mut self, cx: &mut Context<Self>) {
        if !self.pane && !self.quick_look {
            return;
        }
        let Some(workbench) = self.workbench.upgrade() else {
            return;
        };
        let workbench = workbench.read(cx);
        let tab = workbench.active_tab();
        let selection = tab.map(|tab| tab.selection(cx)).unwrap_or_default();
        let subject = match selection.count {
            0 => Subject::Nothing,
            1 => selection.single().map_or(Subject::Nothing, Subject::One),
            _ => Subject::Several(Several::new(&selection)),
        };
        // Which way the person is going: the item they came from is next to this one.
        let item_at = cx.global::<Setup>().item_at.clone();
        let near = match (&subject, item_at, tab) {
            (Subject::One(_), Some(item_at), Some(tab)) => {
                let at = |offset| item_at(tab, offset, cx);
                let up = at(1).is_some_and(|next| Some(&next.location) == self.before.as_ref());
                let step = if up { -1 } else { 1 };
                [step, 2 * step, -step].into_iter().filter_map(at).collect()
            }
            _ => Vec::new(),
        };
        self.subject = subject;
        self.show(near, cx);
    }

    /// Goes to another of several selected items. Returns whether there are several.
    pub(crate) fn step_item(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Subject::Several(several) = &mut self.subject else {
            return false;
        };
        let last = several.items.len().saturating_sub(1);
        let to = several.at.saturating_add_signed(by).min(last);
        if to != several.at {
            several.at = to;
            self.show(Vec::new(), cx);
        }
        true
    }

    /// The one item whose content is shown now.
    pub(crate) fn item(&self) -> Option<&SelectedItem> {
        match &self.subject {
            Subject::Nothing => None,
            Subject::One(item) => Some(item),
            // The pane sums up. Quick Look shows one of them.
            Subject::Several(several) if self.quick_look => several.items.get(several.at),
            Subject::Several(_) => None,
        }
    }

    /// The one item that is shown in this place. With several selected Quick Look shows one of them, while the pane behind
    /// it goes on summing them up.
    pub(crate) fn item_in(&self, place: Place) -> Option<&SelectedItem> {
        match &self.subject {
            Subject::Several(_) if place == Place::Pane => None,
            _ => self.item(),
        }
    }

    pub(crate) fn subject(&self) -> &Subject {
        &self.subject
    }

    fn show(&mut self, near: Vec<SelectedItem>, cx: &mut Context<Self>) {
        let item = self.item().cloned();
        let location = item.as_ref().map(|item| item.location.clone());
        if location != self.before {
            self.generation += 1;
            self.clock = Clock {
                since: Instant::now(),
                first: location.is_none(),
                full: location.is_none(),
                owed: false,
            };
            if self.zoom != 1. {
                self.zoom = 1.;
                self.resize(false);
            }
            self.before = location;
        }
        match item {
            Some(item) => {
                let near = near.into_iter().map(to_item).collect();
                self.start_session(cx);
                if let Some(session) = &mut self.session {
                    session.show(to_item(item), near);
                }
                self.take_in(cx);
            }
            None => {
                if let Some(session) = &mut self.session {
                    session.clear();
                }
                self.web.hide(cx);
            }
        }
        cx.notify();
    }

    fn start_session(&mut self, cx: &mut Context<Self>) {
        if self.session.is_none() {
            let (sender, mut wakes) = mpsc::unbounded::<()>();
            let notify = move || _ = sender.unbounded_send(());
            let mut pipeline = cx.global::<Setup>().pipeline.clone();
            self.wishes.apply(&mut pipeline);
            let mut session = Session::new(pipeline, notify, Pic::new);
            session.set_dark(cx.theme().mode == ThemeMode::Dark);
            session.set_size(self.box_of(self.leader()), true);
            self.session = Some(session);
            self.browser_changed();
            self._wake = Some(cx.spawn(async move |this, cx| {
                while wakes.next().await.is_some() {
                    while wakes.try_recv().is_ok() {}
                    if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    /// What the browser control says.
    #[cfg_attr(not(windows), allow(dead_code, reason = "only the control speaks"))]
    pub(crate) fn hear(&mut self, what: Said, cx: &mut Context<Self>) {
        match &what {
            Said::Shown(_) => log::debug!(
                "the browser control shows a page after {:.1} ms",
                self.clock.since.elapsed().as_secs_f64() * 1000.
            ),
            Said::Zoomed(zoom) => self.zoom = *zoom,
            // For Windows the page is a window with a keyboard of its own, and nobody else notices that it changes hands.
            // Without this the list would go on as if it had the keyboard, and a click there that only comes back to
            // the selected file would rename it.
            Said::Entered => self.focus(Pane::Preview, cx),
            Said::Left => self.focus(Pane::Content, cx),
            _ => {}
        }
        if self.web.hear(what, cx) {
            self.browser_changed();
            cx.notify();
        }
    }

    /// Moves the keyboard to a part of the window.
    fn focus(&self, pane: Pane, cx: &mut Context<Self>) {
        let (window, workbench) = (self.window, self.workbench.clone());
        cx.defer(move |cx| {
            let moved = window.update(cx, |_, window, cx| {
                workbench.update(cx, |workbench, cx| workbench.focus_pane(pane, window, cx))
            });
            if let Err(error) = moved.flatten() {
                log::debug!("the window is gone: {error}");
            }
        });
    }

    /// A web page is quick once the browser runs, and then a held key need not wait for it.
    pub(crate) fn browser_changed(&mut self) {
        let warm = self.web.is_warm();
        if let Some(session) = &mut self.session
            && session.rules().warm_browser != warm
        {
            session.set_rules(Rules {
                warm_browser: warm,
                ..session.rules().clone()
            });
        }
    }

    /// Takes in what the workers have done.
    fn poll(&mut self, cx: &mut Context<Self>) {
        let changed = self.session.as_mut().is_some_and(Session::poll);
        self.free_pictures(cx);
        if changed {
            self.take_in(cx);
            cx.notify();
        }
    }

    /// Looks at what there is to show now, before it is drawn.
    fn take_in(&mut self, cx: &mut Context<Self>) {
        let (state, is_web) = {
            let view = self.view();
            (view.state, matches!(view.preview, Some(Preview::Web(_))))
        };
        if !is_web {
            self.web.hide(cx);
        }
        if !self.clock.first && matches!(state, State::Loading | State::Ready) {
            let has_any = self.view().preview.is_some();
            self.clock.first = has_any;
            self.clock.owed = has_any;
        }
        if !self.clock.full && state == State::Ready {
            self.clock.full = true;
            self.clock.owed = true;
        }
    }

    /// For the log: something was painted. Said once per step, so that it costs nothing while scrolling.
    pub(crate) fn painted(&mut self) {
        if !std::mem::take(&mut self.clock.owed) || !log::log_enabled!(log::Level::Debug) {
            return;
        }
        let Some(item) = self.item() else { return };
        log::debug!(
            "preview of {}: {} after {:.1} ms",
            item.entry.name.display(),
            match self.kind() {
                Kind::Card => "a card",
                _ if self.clock.full => "complete",
                _ => "something",
            },
            self.clock.since.elapsed().as_secs_f64() * 1000.
        );
    }

    fn free_pictures(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            for picture in session.take_dropped() {
                cx.drop_image(picture.image, None);
            }
        }
    }

    pub(crate) fn close_files(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            session.clear();
        }
        self.before = None;
        self.web.hide(cx);
        self.free_pictures(cx);
        cx.notify();
    }

    /// Every window is drawn again when the theme changes, so whoever draws says what it is.
    pub(crate) fn set_dark(&mut self, dark: bool) {
        if let Some(session) = &mut self.session {
            session.set_dark(dark);
        }
    }

    // --- For drawing ---

    pub(crate) fn view(&self) -> View<'_, Pic> {
        match &self.session {
            Some(session) => session.view(),
            None => View {
                item: None,
                preview: None,
                kind: None,
                preview_of: None,
                outdated: None,
                facts: &[],
                state: State::Nothing,
            },
        }
    }

    /// What the list does not say about the item. The engine knows about pictures and media; what can be told from the
    /// content that is there is added here.
    pub(crate) fn facts(&self, format: &dyn Format) -> Vec<(SharedString, SharedString)> {
        let view = self.view();
        let given = view.facts.iter();
        let mut facts: Vec<(SharedString, SharedString)> = given
            .map(|(name, value)| (name.to_string().into(), value.to_string().into()))
            .collect();
        if view.state == State::Previous {
            return facts;
        }
        let mut add = |name: &'static str, value: String| {
            if !facts.iter().any(|(known, _)| known.as_ref() == name) {
                facts.push((name.into(), value.into()));
            }
        };
        match view.preview {
            Some(Preview::Pages(pages)) => {
                let count = format.number(pages.doc.page_count() as u64);
                let first = pages.doc.page_size(0);
                let name = if view.kind == Some(FileKind::Pptx) {
                    "Slides"
                } else {
                    "Pages"
                };
                match words::paper(first) {
                    Some(paper) => add(name, format!("{count}, {paper}")),
                    None => add(name, count),
                }
            }
            Some(Preview::Text(doc)) => {
                let (lines, complete) = doc.line_count();
                if complete {
                    let first = if doc.is_first_part() { "First " } else { "" };
                    add("Lines", format!("{first}{}", format.number(lines)));
                }
                add("Encoding", doc.encoding().to_string());
            }
            Some(Preview::Table(doc)) => {
                let sheets = doc.sheets();
                if sheets.len() > 1 {
                    add("Sheets", format.number(sheets.len() as u64));
                }
                if let [sheet] = &*sheets
                    && sheet.complete
                {
                    let first = if sheet.capped { "First " } else { "" };
                    add("Rows", format!("{first}{}", format.number(sheet.rows)));
                }
            }
            Some(Preview::Tree(doc)) => {
                let all = doc.summary();
                let (contents, size) = words::archive(&all, format);
                add("Contents", contents);
                if let Some(size) = size {
                    add("Size", size);
                }
                if all.encrypted {
                    add("Protected", "With a password".into());
                }
            }
            _ => {}
        }
        facts
    }

    /// The file whose content is shown, if it is on a disk.
    #[cfg(windows)]
    pub(crate) fn shown_file(&self) -> Option<&bex_core::LocalPath> {
        self.view().preview_of?.location.local()
    }

    /// Whether the file whose preview is shown has none because of the setting "Preview Office files".
    pub(crate) fn is_turned_off(&self) -> bool {
        !self.wishes.office && self.view().kind.is_some_and(|kind| OFFICE.contains(&kind))
    }

    /// What kind of content there is now.
    pub(crate) fn kind(&self) -> Kind {
        kind_of_preview(self.view().preview)
    }

    pub(crate) fn session(&mut self) -> Option<&mut Session<Pic>> {
        self.session.as_mut()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// The icon of an item at a size in device pixels, or nothing until it has been looked up.
    pub(crate) fn icon(
        &mut self,
        entry: &Entry,
        size: u32,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let folder = entry.kind.is_container();
        let extension: SharedString = if folder {
            "/".into()
        } else {
            words::extension(entry).unwrap_or_default().into()
        };
        let key = (extension.clone(), size);
        if let Some(icon) = self.icons.get(&key) {
            return icon.clone();
        }
        self.icons.insert(key.clone(), None);
        let of = if folder {
            IconOf::Folder
        } else {
            IconOf::Extension(extension.as_ref().into())
        };
        // The answer can come before this returns, on this thread. The channel keeps it apart.
        let answers = self.icon_answers.clone();
        Self::environment(cx).services.icons.icon(
            of,
            size,
            Box::new(move |answer| {
                if let Ok(image) = answer {
                    _ = answers.unbounded_send(Icon { key, image });
                }
            }),
        );
        None
    }
}

fn to_item(item: SelectedItem) -> Item {
    Item {
        location: item.location,
        entry: item.entry,
    }
}

fn icon_picture(image: &bex_platform::Image) -> Option<Arc<RenderImage>> {
    let bitmap = Bitmap::from_premultiplied_bgra(image.width, image.height, image.pixels.clone())?;
    Some(Pic::new(bitmap).image)
}

#[cfg(test)]
mod tests {
    use bex_core::entry::{Entry, Kind};

    use super::*;

    fn several(kinds: Vec<Kind>) -> Several {
        let items = move || {
            let item = |(at, kind): (usize, &Kind)| SelectedItem {
                location: Location::parse(&format!(r"C:\files\{at}.txt")).unwrap(),
                entry: Entry {
                    kind: *kind,
                    size: if *kind == Kind::File { 10 } else { 0 },
                    ..Entry::default()
                },
            };
            kinds.iter().enumerate().map(item).collect::<Vec<_>>()
        };
        Several::new(&TabSelection::new(None, false, items().len(), items))
    }

    #[test]
    fn a_size_is_said_only_when_it_is_known() {
        assert_eq!(several(vec![Kind::File; 3]).size, Some(30));
        assert_eq!(several(vec![Kind::File; MOST_SUMMED]).size, Some(50_000));
        let many = several(vec![Kind::File; MOST_SUMMED + 1]);
        assert_eq!((many.count, many.size), (MOST_SUMMED + 1, None));
        assert_eq!(several(vec![Kind::File, Kind::Folder]).size, None);
        assert_eq!(several(vec![Kind::Folder; 2]).size, None);
    }
}
