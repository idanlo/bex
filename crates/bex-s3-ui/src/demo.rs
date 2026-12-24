//! `bex.exe --s3-demo`: a tab that lists what is at an S3 place, plainly.
//!
//! It is here for testers, to try a server without the rest of Bex, and it shows how a real tab uses this crate: the
//! listing, [`crate::trouble`] with its buttons, [`crate::menu_entries`], titles and addresses, and what to do when a
//! location gets other settings. [`register`] alone makes it the tab for S3 places as long as no other kind serves them.

use std::{ops::Range, sync::Arc};

use bex_core::{
    Location,
    dir::{Dir, DirEngine, LoadState, Selection, Snapshot, ViewOptions},
    location::Scheme,
    sort::SortKeyer,
};
use bex_platform::Format;
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, Icon, IconName, IconSource, Label, Scrollbar,
    TypeExt as _, metrics,
};
use bex_workbench::{
    Address, History, HistoryEntry, MenuOptions, NavigateTo, Navigation, Placement, StatusText,
    TabEvent, TabItem, TabKind, TabRequest, TabSelection, Workbench,
    actions::{ListStep, MoveInList},
    context, nav_key, register_tab_kind, set_default_tab, show_menu,
};
use futures::{StreamExt as _, channel::mpsc::unbounded};
use gpui::{
    App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{
    Action, PlacesEvent, Remedy, Trouble, add_location, follow, is_back, places,
    storage_class_name, title, trouble, waiting,
};

const KIND: &str = "s3-demo";
/// Rows from the end at which the next part of a large folder is loaded.
const NEAR_END: usize = 200;

const MODIFIED: Pixels = px(150.);
const CLASS: Pixels = px(130.);
const SIZE: Pixels = px(90.);

/// Makes this tab the one that a window starts with. After [`crate::init`] and [`register`].
pub fn start_with(cx: &mut App) {
    set_default_tab(TabRequest::new(KIND), cx);
}

/// Makes this tab the one that shows S3 places, until the Files tab does. After [`crate::init`].
///
/// It comes after Files (0) and before Storage (200), which can show what takes up space in a bucket too: somebody who
/// opens a bucket wants to see what is in it.
pub fn register(keyer: Arc<dyn SortKeyer>, cx: &mut App) {
    let engine = DirEngine::new(places(cx).read(cx).backends.clone(), keyer);
    register_tab_kind(
        TabKind::new(KIND, 150, move |request, workbench, window, cx| {
            let engine = engine.clone();
            let location = request.location.clone();
            Ok(cx.new(|cx| DemoTab::new(engine, location, workbench, window, cx)))
        })
        .serves(|location| location.scheme() == Scheme::S3),
        cx,
    );
}

struct DemoTab {
    engine: DirEngine,
    format: Arc<dyn Format>,
    /// `None` is the page that says how to begin.
    history: Vec<Option<Location>>,
    current: usize,
    dir: Option<Dir>,
    snapshot: Option<Arc<Snapshot>>,
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    workbench: WeakEntity<Workbench>,
    _listening: Task<()>,
    _places: Subscription,
}

impl EventEmitter<TabEvent> for DemoTab {}

impl Focusable for DemoTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DemoTab {
    fn new(
        engine: DirEngine,
        location: Option<Location>,
        workbench: WeakEntity<Workbench>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let places = places(cx);
        let mut tab = Self {
            engine,
            format: places.read(cx).format.clone(),
            history: vec![location],
            current: 0,
            dir: None,
            snapshot: None,
            selected: None,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            workbench,
            _listening: Task::ready(()),
            _places: cx.subscribe(&places, Self::places_changed),
        };
        tab.open(cx);
        tab
    }

    fn at(&self) -> Option<&Location> {
        self.history[self.current].as_ref()
    }

    fn places_changed(
        &mut self,
        _: Entity<crate::S3Places>,
        event: &PlacesEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(Location::S3 { conn, .. }) = self.at() else {
            return;
        };
        match event {
            // Another server, other keys or another bucket: nothing that was read before counts. The way back leads
            // through places of this location too.
            PlacesEvent::Saved(saved) if saved.conn == *conn => {
                for place in self.history.iter_mut().flatten() {
                    if let Some(now) = saved.place_for(place) {
                        *place = now;
                    }
                }
                self.open(cx);
            }
            PlacesEvent::Removed(removed) if removed == conn => {
                self.history = vec![None];
                self.current = 0;
                self.open(cx);
            }
            PlacesEvent::Reach => {
                let back = self.snapshot.as_ref().is_some_and(|snapshot| {
                    let LoadState::Failed(error) = snapshot.state() else {
                        return false;
                    };
                    self.at().is_some_and(|at| is_back(error, at, cx))
                });
                if back && let Some(dir) = &self.dir {
                    dir.refresh();
                }
                // Or the server is busy, which the page and the status bar say.
                cx.emit(TabEvent::Status);
                cx.notify();
            }
            _ => {}
        }
    }

    /// What there is to say while the listing still runs.
    fn waiting(&self, cx: &App) -> Option<Trouble> {
        let state = self.snapshot.as_ref()?.state();
        if !matches!(state, LoadState::Loading | LoadState::Refreshing) {
            return None;
        }
        waiting(self.at()?, cx)
    }

    /// Ends the listing. What has arrived stays.
    fn stop(&mut self) {
        if let Some(dir) = &self.dir {
            dir.stop();
        }
    }

    fn go_to(&mut self, location: Location, cx: &mut Context<Self>) {
        self.history.truncate(self.current + 1);
        self.history.push(Some(location));
        self.current += 1;
        self.open(cx);
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.dir = None;
        self.snapshot = None;
        if let Some(location) = self.at().cloned() {
            let (wake, mut woken) = unbounded();
            let dir = self.engine.open(location, ViewOptions::default(), move || {
                // The tab may be gone.
                _ = wake.unbounded_send(());
            });
            self.snapshot = Some(dir.snapshot());
            self.dir = Some(dir);
            self._listening = cx.spawn(async move |tab, cx| {
                while woken.next().await.is_some() {
                    if tab.update(cx, Self::take_snapshot).is_err() {
                        return;
                    }
                }
            });
        }
        for event in [
            TabEvent::Title,
            TabEvent::Location,
            TabEvent::Selection,
            TabEvent::Status,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    fn take_snapshot(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = &self.dir else { return };
        let now = dir.snapshot();
        let slot = self
            .selected
            .zip(self.snapshot.as_ref())
            .and_then(|(row, before)| before.slot(row));
        self.selected = slot.and_then(|slot| now.row_of(slot));
        self.snapshot = Some(now);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        let count = self.snapshot.as_ref().map_or(0, |snapshot| snapshot.len());
        if count > 0 {
            self.selected = Some(row.min(count - 1));
            self.scroll
                .scroll_to_item(row.min(count - 1), ScrollStrategy::Nearest);
            cx.emit(TabEvent::Selection);
            cx.notify();
        }
    }

    fn move_to(&mut self, step: &MoveInList, _: &mut Window, cx: &mut Context<Self>) {
        const PAGE: isize = 20;
        let row = self.selected.unwrap_or(0);
        let by = |delta: isize| row.saturating_add_signed(delta);
        let row = match step.to {
            _ if self.selected.is_none() && step.to != ListStep::Last => 0,
            ListStep::Up | ListStep::Left => by(-1),
            ListStep::Down | ListStep::Right => by(1),
            ListStep::PageUp => by(-PAGE),
            ListStep::PageDown => by(PAGE),
            ListStep::First => 0,
            ListStep::Last => usize::MAX,
        };
        self.select(row, cx);
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let place = self
            .snapshot
            .as_ref()
            .zip(self.selected)
            .and_then(|(s, row)| {
                let item = s.row(row).filter(|item| item.kind.is_container())?;
                s.location_of(item.slot)
            });
        if let Some(place) = place {
            self.go_to(place, cx);
        }
    }

    fn show_menu_at(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workbench = self.workbench.clone();
        let position = event.position;
        window.defer(cx, move |window, cx| {
            let Some(workbench) = workbench.upgrade() else {
                return;
            };
            let scope = workbench.read(cx).command_scope(window, cx);
            let options = MenuOptions {
                name: "Context menu".into(),
                placement: Placement::At(position),
                by_keyboard: false,
            };
            show_menu(crate::menu_entries(&scope, cx), options, window, cx);
        });
    }

    fn render_rows(
        &mut self,
        rows: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let theme = cx.theme();
        let colors = theme.colors;
        let Some(snapshot) = self.snapshot.clone() else {
            return Vec::new();
        };
        if rows.end + NEAR_END >= snapshot.len()
            && *snapshot.state() == LoadState::Partial
            && let Some(dir) = &self.dir
        {
            dir.load_more();
        }
        rows.zip_and(&snapshot)
            .map(|(row, item)| {
                let name: SharedString = item.name.display().into_owned().into();
                let class = item.extra.and_then(|extra| extra.storage_class.clone());
                let selected = self.selected == Some(row);
                let cell = |width: Pixels, text: String| {
                    div()
                        .flex_none()
                        .w(width)
                        .text_color(colors.text_fill_color_secondary)
                        .child(Label::new(text))
                };
                let row = div()
                    .control(format!("files.row:{row}"), Role::ListItem, name.clone())
                    .aria_selected(selected)
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(metrics::SPACE_S)
                    .h(theme.sizes.row_height)
                    .px(metrics::SPACE_S)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                    .when(selected, |row| row.bg(colors.bex_selection_fill))
                    .child(div().flex_none().size(metrics::ICON_SIZE).when(
                        item.kind.is_container(),
                        |slot| {
                            slot.child(
                                Icon::new(IconName::Folder)
                                    .size(metrics::ICON_SIZE)
                                    .color(colors.text_fill_color_secondary),
                            )
                        },
                    ))
                    .child(div().flex_1().min_w_0().child(Label::new(name)))
                    .child(cell(MODIFIED, self.format.date_time(item.modified)))
                    .child(cell(
                        CLASS,
                        class
                            .map(|class| storage_class_name(&class).to_owned())
                            .unwrap_or_default(),
                    ))
                    .child(cell(
                        SIZE,
                        item.size
                            .map(|size| self.format.size(size))
                            .unwrap_or_default(),
                    ))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |tab, event, window, cx| {
                            tab.select(row, cx);
                            tab.show_menu_at(event, window, cx);
                        }),
                    )
                    .on_click(cx.listener(move |tab, event: &gpui::ClickEvent, _, cx| {
                        tab.select(row, cx);
                        if event.click_count() == 2 {
                            tab.open_selected(cx);
                        }
                    }));
                // The list gives a row its width only when the row asks for all of it, and the space at both ends is not
                // the row's.
                div().w_full().px(metrics::SPACE_XS).child(row)
            })
            .collect()
    }

    /// The page in place of the list: how to begin, or what went wrong.
    fn render_note(&self, cx: &mut Context<Self>) -> Option<Div> {
        let theme = cx.theme();
        let page = |text: SharedString| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics::SPACE_L)
                .type_body(&theme.fonts)
                .text_color(theme.colors.text_fill_color_secondary)
                .child(
                    div()
                        .control("files.message", Role::Label, text.clone())
                        .max_w(px(480.))
                        .text_center()
                        .child(text),
                )
        };
        let Some(at) = self.at().cloned() else {
            let text = "Choose an S3 location on the left, or add one.";
            return Some(
                page(text.into()).child(
                    Button::new("files.add", "Add S3 location")
                        .on_press(|_, window, cx| add_location(window, cx)),
                ),
            );
        };
        let snapshot = self.snapshot.as_ref()?;
        if !snapshot.is_empty() {
            return None;
        }
        let trouble = match snapshot.state() {
            LoadState::Failed(error) => {
                trouble(error, &at, Action::List, cx).unwrap_or_else(|| Trouble {
                    text: error.to_string().into(),
                    remedies: vec![Remedy::TryAgain],
                })
            }
            LoadState::Done => return Some(page("This folder is empty.".into())),
            LoadState::Stopped => Trouble {
                text: "Stopped.".into(),
                remedies: vec![Remedy::TryAgain],
            },
            _ => self.waiting(cx)?,
        };
        let buttons = trouble
            .remedies
            .into_iter()
            .enumerate()
            .map(|(index, remedy)| {
                let at = at.clone();
                Button::new(format!("files.message.action:{index}"), remedy.label()).on_press(
                    cx.listener(move |tab, _, window, cx| {
                        if follow(remedy, &at, window, cx) {
                            return;
                        }
                        match remedy {
                            Remedy::TryAgain => tab.open(cx),
                            Remedy::Stop => tab.stop(),
                            _ => {}
                        }
                    }),
                )
            });
        Some(page(trouble.text).child(div().flex().gap(metrics::SPACE_S).children(buttons)))
    }
}

/// Rows with their numbers.
trait ZipRows {
    fn zip_and(
        self,
        snapshot: &Arc<Snapshot>,
    ) -> impl Iterator<Item = (usize, bex_core::dir::Item<'_>)>;
}

impl ZipRows for Range<usize> {
    fn zip_and(
        self,
        snapshot: &Arc<Snapshot>,
    ) -> impl Iterator<Item = (usize, bex_core::dir::Item<'_>)> {
        self.clone().zip(snapshot.rows(self))
    }
}

impl TabItem for DemoTab {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, cx: &App) -> SharedString {
        self.at()
            .and_then(|at| title(at, cx))
            .unwrap_or_else(|| "S3".into())
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Cloud.into()
    }

    fn location(&self, _: &App) -> Option<Location> {
        self.at().cloned()
    }

    fn selection(&self, _: &App) -> TabSelection {
        let (Some(snapshot), Some(row)) = (&self.snapshot, self.selected) else {
            return TabSelection::default();
        };
        let mut selection = Selection::default();
        selection.select(snapshot, row);
        TabSelection::from_snapshot(snapshot, &std::rc::Rc::new(selection))
    }

    fn address(&self, cx: &App) -> Option<Address> {
        crate::address(self.at()?, cx)
    }

    fn navigation(&self, cx: &App) -> Navigation {
        Navigation {
            back: self.current > 0,
            forward: self.current + 1 < self.history.len(),
            up: self.parent(cx).is_some(),
            refresh: self.at().is_some(),
        }
    }

    fn history(&self, cx: &App) -> History {
        let entry = |at: &Option<Location>| HistoryEntry {
            name: at
                .as_ref()
                .and_then(|at| title(at, cx))
                .unwrap_or_else(|| "S3".into()),
            icon: IconName::Cloud.into(),
        };
        History {
            entries: self.history.iter().map(entry).collect(),
            current: self.current,
        }
    }

    fn navigate(&mut self, to: NavigateTo, _: &mut Window, cx: &mut Context<Self>) {
        match to {
            NavigateTo::Back => self.show(self.current.saturating_sub(1), cx),
            NavigateTo::Forward => self.show(self.current + 1, cx),
            NavigateTo::History(step) => self.show(step, cx),
            NavigateTo::Up => {
                if let Some(parent) = self.parent(cx) {
                    self.go_to(parent, cx);
                }
            }
            NavigateTo::Refresh => {
                if let Some(dir) = &self.dir {
                    dir.refresh();
                }
            }
            NavigateTo::Crumb(crumb) => {
                let place = self
                    .address(cx)
                    .and_then(|address| address.crumbs.get(crumb)?.location.clone());
                if let Some(place) = place {
                    self.go_to(place, cx);
                }
            }
        }
    }

    fn open_here(&mut self, request: &TabRequest, _: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(location) = &request.location {
            self.go_to(location.clone(), cx);
        }
        true
    }

    fn status(&self, cx: &App) -> Vec<StatusText> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let count = self.format.number(snapshot.total() as u64);
        let waiting = self.waiting(cx).map(|waiting| waiting.text.to_string());
        let text = match snapshot.state() {
            _ if let Some(waiting) = waiting => waiting,
            LoadState::Loading if snapshot.total() == 0 => "Loading\u{2026}".into(),
            LoadState::Loading => format!("{count} objects, loading more\u{2026}"),
            LoadState::Partial => format!("{count} objects, more when you scroll"),
            // What was there before stays in the list, so this is the only place that says why it isn't newer.
            LoadState::Failed(error) if snapshot.total() > 0 => {
                let trouble = self
                    .at()
                    .and_then(|at| trouble(error, at, Action::List, cx));
                trouble.map_or_else(|| error.to_string(), |trouble| trouble.text.to_string())
            }
            LoadState::Failed(_) => return Vec::new(),
            _ => format!("{count} items"),
        };
        vec![StatusText {
            id: "count".into(),
            text: text.into(),
        }]
    }

    fn nav_keys(&self, cx: &App) -> Vec<SharedString> {
        let crumbs = self.address(cx).map(|address| address.crumbs);
        crumbs
            .into_iter()
            .flatten()
            .rev()
            .filter_map(|crumb| Some(nav_key(&crumb.location?)))
            .collect()
    }
}

impl DemoTab {
    fn show(&mut self, step: usize, cx: &mut Context<Self>) {
        if step < self.history.len() {
            self.current = step;
            self.open(cx);
        }
    }

    fn parent(&self, cx: &App) -> Option<Location> {
        let crumbs = crate::address(self.at()?, cx)?.crumbs;
        crumbs.iter().rev().nth(1)?.location.clone()
    }
}

impl Render for DemoTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let count = self.snapshot.as_ref().map_or(0, |snapshot| snapshot.len());
        div()
            .control("files", Role::List, "Objects")
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::move_to))
            .on_key_down(cx.listener(|tab, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "enter" => tab.open_selected(cx),
                    "escape" => tab.stop(),
                    _ => {}
                }
            }))
            .size_full()
            .relative()
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_primary)
            .child(
                uniform_list("s3.objects", count, cx.processor(Self::render_rows))
                    .size_full()
                    .py(metrics::SPACE_XS)
                    .track_scroll(&self.scroll),
            )
            .child(Scrollbar::for_list("files.scroll", &self.scroll))
            .children(self.render_note(cx))
    }
}
