//! What is previewed in one window: the selection it follows, the session that loads it, and the icons it needs.

use std::{
    collections::{HashMap, HashSet},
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
    forms::Forms,
    sounds::Sounds,
    stage::{Kind, RowTabs, Stage, kind_of_preview},
    web::{Said, WebHost},
    words,
};

/// Everything is given back this long after nobody has looked at a preview.
const RELEASE_AFTER: Duration = Duration::from_secs(60);
/// More selected items than this are only counted: listing them takes time on every key press.
const MOST_SUMMED: usize = 5_000;

/// Has a tab open an item as its own list would. False if it can't.
pub(crate) fn open_in_tab(
    tab: &dyn TabHandle,
    item: SelectedItem,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let open = cx.global::<Setup>().open_item.clone();
    open.is_some_and(|open| open(tab, item, window, cx))
}

/// What the previews need from the rest of Bex.
#[derive(Clone)]
pub struct Environment {
    /// Where files are read from.
    pub backends: Backends,
    /// Icons, thumbnails, dates and opening files.
    pub services: Services,
}

pub(crate) type ItemAt = Rc<dyn Fn(&dyn TabHandle, isize, &App) -> Option<SelectedItem>>;

/// Opens or drags an item with a tab.
pub(crate) type OpenItem = Rc<dyn Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool>;

/// Says something in the status bar.
pub(crate) type Say = Rc<dyn Fn(SharedString, &mut App)>;

pub(crate) struct Setup {
    environment: Environment,
    /// The same for every window: what is cached in it is shared.
    pipeline: Env,
    pub(crate) item_at: Option<ItemAt>,
    open_item: Option<OpenItem>,
    drag_item: Option<OpenItem>,
    pub(crate) select_item: Option<OpenItem>,
    pub(crate) say: Option<Say>,
    row_tabs: Option<Rc<dyn RowTabs>>,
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
        open_item: None,
        drag_item: None,
        select_item: None,
        say: None,
        row_tabs: None,
        by_workbench: HashMap::new(),
    });
}

pub(crate) fn set_neighbours(
    item_at: impl Fn(&dyn TabHandle, isize, &App) -> Option<SelectedItem> + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Setup>().item_at = Some(Rc::new(item_at));
}

pub(crate) fn set_open_item(
    open: impl Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Setup>().open_item = Some(Rc::new(open));
}

pub(crate) fn set_drag_item(
    drag: impl Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Setup>().drag_item = Some(Rc::new(drag));
}

pub(crate) fn set_select_item(
    select: impl Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Setup>().select_item = Some(Rc::new(select));
}

pub(crate) fn set_say(say: impl Fn(SharedString, &mut App) + 'static, cx: &mut App) {
    cx.global_mut::<Setup>().say = Some(Rc::new(say));
}

pub(crate) fn set_row_tabs(tabs: impl RowTabs + 'static, cx: &mut App) {
    cx.global_mut::<Setup>().row_tabs = Some(Rc::new(tabs));
}

/// What the person has set about previews.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Wishes {
    /// The largest file to preview without asking.
    largest: u64,
}

impl Wishes {
    fn get(cx: &App) -> Self {
        let settings = AppSettings::get(cx);
        Self {
            largest: settings.preview_limit.bytes().unwrap_or(u64::MAX),
        }
    }

    fn apply(self, pipeline: &mut Env) {
        pipeline.rules.largest_local = self.largest;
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
    /// The one that the keyboard is on in the list.
    focused: Option<Location>,
    /// The size of all of them. `None` if it isn't known: there are too many, or a folder that nobody has counted.
    pub size: Option<u64>,
    /// The number of items of each type.
    pub types: Vec<(SharedString, usize)>,
}

impl Several {
    /// `before` is what was selected until now, and `beside` gives the items around the focused one in the list.
    fn new(
        selection: &TabSelection,
        before: Option<&Self>,
        beside: impl Fn(isize) -> Option<SelectedItem>,
    ) -> Self {
        let items = if selection.count <= MOST_SUMMED {
            selection.items()
        } else {
            Vec::new()
        };
        let focused = selection.focused.as_ref().map(|item| &item.location);
        let on_focused = place_of(focused, &items);
        let at = match (before, on_focused) {
            (Some(before), Some(_)) if before.has_moved_to(focused, &items, beside) => on_focused,
            (Some(before), _) => before.place_in(&items, on_focused).or(on_focused),
            (None, _) => on_focused,
        };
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
            focused: focused.cloned(),
            size: is_known.then(|| items.iter().map(|item| item.entry.size).sum()),
            types,
            items,
        }
    }

    /// What the pane says below their number.
    pub(crate) fn summary(&self, format: &dyn Format) -> Vec<(SharedString, SharedString)> {
        let size = self.size.map(|size| format.size(size).into());
        let size = size.map(|size| ("Total size".into(), size));
        let types = self.types.iter().take(6);
        let types = types.map(|(name, count)| (name.clone(), format.number(*count as u64).into()));
        size.into_iter().chain(types).collect()
    }

    /// Whether the person has gone to another item in the list, one of those selected `now`. The list also moves the focus
    /// by itself, when the item that has it is deleted.
    fn has_moved_to(
        &self,
        focused: Option<&Location>,
        now: &[SelectedItem],
        beside: impl Fn(isize) -> Option<SelectedItem>,
    ) -> bool {
        let was = self.focused.as_ref();
        let is_beside = |by| beside(by).is_some_and(|item| Some(&item.location) == was);
        focused != was
            && (place_of(was, now).is_some()
                // It was not selected before: a deletion selects nothing.
                || place_of(focused, &self.items).is_none()
                // Shift+Up has taken the old one out of the selection.
                || is_beside(1)
                || is_beside(-1))
    }

    /// Where the item that Quick Look shows is `now`. If it is gone, the next one that is left, or the one before.
    fn place_in(&self, now: &[SelectedItem], on_focused: Option<usize>) -> Option<usize> {
        let shown = &self.items.get(self.at)?.location;
        let place = place_of(Some(shown), now);
        // With the focus on it, the list has looked for the next one already.
        if place.is_some() || on_focused.is_some() && self.focused.as_ref() == Some(shown) {
            return place;
        }
        let left: HashSet<_> = now.iter().map(|item| &item.location).collect();
        let (above, below) = self.items.split_at(self.at);
        let nearest = below.iter().chain(above.iter().rev());
        place_of(
            nearest
                .map(|item| &item.location)
                .find(|at| left.contains(at)),
            now,
        )
    }
}

fn place_of(location: Option<&Location>, items: &[SelectedItem]) -> Option<usize> {
    let location = location?;
    items.iter().position(|item| item.location == *location)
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
    pub(crate) window: AnyWindowHandle,
    session: Option<Session<Pic>>,
    subject: Subject,
    /// Counts the items shown, so that a view knows when to start from the top again.
    generation: u64,
    before: Option<Location>,
    /// Folders in which something was changed from the preview, and how often. Their own date doesn't tell when that was
    /// further down, and never does in S3, so the session would take the list it has for the current one.
    changed: HashMap<Location, u64>,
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
    pub(crate) sounds: Sounds,
    pub(crate) forms: Forms,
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

    pub(crate) fn existing(workbench: &Entity<Workbench>, cx: &App) -> Option<Entity<Self>> {
        let all = &cx.global::<Setup>().by_workbench;
        all.get(&workbench.entity_id()).cloned()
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
            changed: HashMap::new(),
            pane: false,
            stages: HashMap::new(),
            quick_look: false,
            panel: None,
            boxes: HashMap::new(),
            zoom: 1.,
            icons: HashMap::new(),
            icon_answers,
            web: WebHost::new(crate::web::owner(window)),
            sounds: Sounds::new(cx),
            forms: Forms::new(cx),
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

    pub(crate) fn row_tabs(cx: &App) -> Option<Rc<dyn RowTabs>> {
        cx.global::<Setup>().row_tabs.clone()
    }

    pub(crate) fn workbench(&self) -> WeakEntity<Workbench> {
        self.workbench.clone()
    }

    // --- Who looks ---

    pub(crate) fn is_visible(&self, place: Place) -> bool {
        match place {
            Place::Pane => self.pane,
            Place::QuickLook => self.quick_look,
        }
    }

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
        if self.quick_look && place == Place::QuickLook {
            // It opens on the focused item, and not where it was the last time.
            self.subject = Subject::Nothing;
        }
        if self.pane || self.quick_look {
            self.release = None;
            // Quick Look opens in another size, and whatever is there is stretched until it is sharp.
            self.resize(true);
            self.follow(cx);
        } else {
            self.form_is_hidden(cx);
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
        let item_at = cx.global::<Setup>().item_at.clone();
        let subject = match selection.count {
            0 => Subject::Nothing,
            1 => selection.single().map_or(Subject::Nothing, Subject::One),
            _ => {
                let before = match &self.subject {
                    Subject::Several(several) => Some(several),
                    _ => None,
                };
                let beside = |by| item_at.as_ref()?(tab?, by, cx);
                Subject::Several(Several::new(&selection, before, beside))
            }
        };
        // Which way the person is going: the item they came from is next to this one.
        let near = match (&subject, item_at, tab) {
            (Subject::One(_), Some(item_at), Some(tab)) => {
                let at = |offset| item_at(tab, offset, cx);
                let up = at(1).is_some_and(|next| Some(&next.location) == self.before.as_ref());
                let step = if up { -1 } else { 1 };
                [step, 2 * step, -step].into_iter().filter_map(at).collect()
            }
            _ => Vec::new(),
        };
        let next = match &subject {
            Subject::Nothing => None,
            Subject::One(item) => Some(item),
            Subject::Several(several) => several.items.get(several.at),
        };
        let next = next.map(|item| item.location.clone());
        if self.form_holds(next.as_ref(), cx) {
            return;
        }
        self.subject = subject;
        self.show(near, cx);
    }

    /// Something in the shown folder is another one now. Its list stays until the new one is there.
    pub(crate) fn read_again(&mut self, cx: &mut Context<Self>) {
        let folder = self.item().filter(|item| item.entry.kind.is_container());
        if let Some(folder) = folder.map(|item| item.location.clone()) {
            *self.changed.entry(folder).or_default() += 1;
            self.follow(cx);
        }
    }

    pub(crate) fn to_item(&self, item: SelectedItem) -> Item {
        let mut entry = item.entry;
        if let Some(times) = self.changed.get(&item.location) {
            // A folder has no size of its own, and the session reads it again when this is another one.
            entry.size = entry.size.wrapping_add(*times);
        }
        Item {
            location: item.location,
            entry,
        }
    }

    /// Goes to another of several selected items. Returns whether there are several.
    pub(crate) fn step_item(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Subject::Several(several) = &self.subject else {
            return false;
        };
        let last = several.items.len().saturating_sub(1);
        let to = several.at.saturating_add_signed(by).min(last);
        if to != several.at && !self.form_holds_step(by, cx) {
            if let Subject::Several(several) = &mut self.subject {
                several.at = to;
            }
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

    pub(crate) fn item_mut(&mut self) -> Option<&mut SelectedItem> {
        match &mut self.subject {
            Subject::Nothing => None,
            Subject::One(item) => Some(item),
            Subject::Several(several) => several.items.get_mut(several.at),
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

    pub(crate) fn show(&mut self, near: Vec<SelectedItem>, cx: &mut Context<Self>) {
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
            self.before.clone_from(&location);
            self.turn_sound_to(location.as_ref(), cx);
        }
        match item {
            Some(item) => {
                let near = near.into_iter().map(|item| self.to_item(item)).collect();
                let item = self.to_item(item);
                self.start_session(cx);
                if let Some(session) = &mut self.session {
                    session.show(item, near);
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
        self.forget_written();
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
            self.forget_written();
            self.browser_changed();
            cx.notify();
        }
    }

    /// Moves the keyboard to a part of the window.
    pub(crate) fn focus(&self, pane: Pane, cx: &mut Context<Self>) {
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

    /// Has the tab open something that is in the shown folder or archive. Quick Look closes, as with its "Open", and the
    /// list gets the keyboard.
    pub(crate) fn open(&self, item: SelectedItem, cx: &mut Context<Self>) {
        let Some(open) = cx.global::<Setup>().open_item.clone() else {
            return;
        };
        let (window, workbench) = (self.window, self.workbench.clone());
        // A row of the pane that a file was opened from stays selected, as in a list.
        let stays = !self.quick_look
            && !item.entry.kind.is_container()
            && !words::is_archive(&item.entry)
            && Self::row_tabs(cx).is_some();
        cx.defer(move |cx| {
            let opened = window.update(cx, |_, window, cx| {
                let Some(workbench) = workbench.upgrade() else {
                    return;
                };
                let tab = workbench.read(cx).active_tab().map(TabHandle::boxed_clone);
                if tab.is_some_and(|tab| open(&*tab, item, window, cx)) {
                    if stays {
                        return;
                    }
                    crate::close_quick_look(window, cx);
                    workbench.update(cx, |workbench, cx| {
                        workbench.focus_pane(Pane::Content, window, cx);
                    });
                }
            });
            if let Err(error) = opened {
                log::debug!("the window is gone: {error}");
            }
        });
    }

    /// Has the tab drag a file that is in the shown archive. The button is down.
    pub(crate) fn drag(&self, item: SelectedItem, cx: &mut Context<Self>) {
        let Some(drag) = cx.global::<Setup>().drag_item.clone() else {
            return;
        };
        let (window, workbench) = (self.window, self.workbench.clone());
        cx.defer(move |cx| {
            let dragged = window.update(cx, |_, window, cx| {
                let workbench = workbench.upgrade();
                let tab =
                    workbench.and_then(|w| w.read(cx).active_tab().map(TabHandle::boxed_clone));
                tab.is_some_and(|tab| drag(&*tab, item, window, cx))
            });
            if let Err(error) = dragged {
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
            self.forget_written();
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
        self.sound_arrived(cx);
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
        self.forget_written();
        self.before = None;
        self.turn_sound_to(None, cx);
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
                is_old: false,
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
        let mut add = |name: &str, value: String| {
            if !facts.iter().any(|(known, _)| known.as_ref() == name) {
                facts.push((name.to_owned().into(), value.into()));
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
                if complete && let Some(lines) = words::lines(lines, doc.cut(), format) {
                    add("Lines", lines);
                }
                if let Some(lines) = doc.about_lines() {
                    add("Lines", words::about_lines(lines, format));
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
            Some(Preview::Sound(sound)) => {
                for (name, value) in &sound.info.facts {
                    add(name, value.to_string());
                }
            }
            Some(Preview::Tree(doc)) => {
                add("Contents", words::archive(&doc.summary(), format).0);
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
        Several::new(
            &TabSelection::new(None, false, items().len(), items),
            None,
            |_| None,
        )
    }

    fn item(name: &str, size: u64) -> SelectedItem {
        SelectedItem {
            location: Location::parse(&format!(r"C:\files\{name}.txt")).unwrap(),
            entry: Entry::file(format!("{name}.txt"), size),
        }
    }

    /// The files whose names are the letters of `names`, with the focus on one of them.
    fn letters(names: &str, focus: &str, size: impl Fn(char) -> u64) -> TabSelection {
        let items: Vec<_> = names
            .chars()
            .map(|name| item(&name.to_string(), size(name)))
            .collect();
        let selected = names.contains(focus);
        let focus = Some(item(focus, 10));
        TabSelection::new(focus, selected, items.len(), move || items.clone())
    }

    fn shown(several: &Several) -> (String, usize) {
        let shown = &several.items[several.at];
        (shown.entry.name.display().to_string(), several.at + 1)
    }

    #[test]
    fn quick_look_keeps_its_place_while_files_change() {
        let alone = |_| None;
        let same = |_| 10;
        let mut before = Several::new(&letters("abcdef", "a", same), None, alone);
        assert_eq!(shown(&before), ("a.txt".into(), 1));
        before.at = 2;
        let after = |names, focus| {
            let now = letters(names, focus, same);
            shown(&Several::new(&now, Some(&before), alone))
        };
        // Another one grows.
        let grown = letters("abcdef", "a", |name| if name == 'f' { 50 } else { 10 });
        let grown = Several::new(&grown, Some(&before), alone);
        assert_eq!(
            (shown(&grown), grown.size),
            (("c.txt".into(), 3), Some(100))
        );
        // The shown one grows: it is told with its new size, so that it is loaded again.
        let grown = letters("abcdef", "a", |name| if name == 'c' { 50 } else { 10 });
        let grown = Several::new(&grown, Some(&before), alone);
        assert_eq!(
            (shown(&grown), grown.items[2].entry.size),
            (("c.txt".into(), 3), 50)
        );
        // Others are deleted, also the one with the focus, which the list then moves on.
        assert_eq!(after("abcdf", "a"), ("c.txt".into(), 3));
        assert_eq!(after("bcdef", "b"), ("c.txt".into(), 2));
        // The shown one is deleted, and what comes after it too.
        assert_eq!(after("abdef", "a"), ("d.txt".into(), 3));
        assert_eq!(after("ab", "a"), ("b.txt".into(), 2));
        // Another order.
        assert_eq!(after("fedcba", "a"), ("c.txt".into(), 4));
        // Another folder.
        assert_eq!(after("xyz", "y"), ("y.txt".into(), 2));
    }

    #[test]
    fn quick_look_follows_the_focus() {
        let same = |_| 10;
        let mut before = Several::new(&letters("abcd", "d", same), None, |_| None);
        assert_eq!(shown(&before), ("d.txt".into(), 4));
        // Shift+Down and Shift+Up, whether Quick Look has gone on by itself or not.
        for at in [3, 1] {
            before.at = at;
            let longer = Several::new(&letters("abcde", "e", same), Some(&before), |_| None);
            assert_eq!(shown(&longer), ("e.txt".into(), 5));
            let below = |by| (by == 1).then(|| item("d", 10));
            let shorter = Several::new(&letters("abc", "c", same), Some(&before), below);
            assert_eq!(shown(&shorter), ("c.txt".into(), 3));
        }
        // Ctrl+Up only moves the focus: to one of them, or to one that isn't selected.
        let within = Several::new(&letters("abcd", "c", same), Some(&before), |_| None);
        assert_eq!(shown(&within), ("c.txt".into(), 3));
        let outside = Several::new(&letters("abcd", "x", same), Some(&before), |_| None);
        assert_eq!(shown(&outside), ("b.txt".into(), 2));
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
