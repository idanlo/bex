//! One terminal tab: its session, what the window asks about it, and what it looks like.

use std::{sync::Arc, time::Duration};

use bex_core::{
    Location,
    error::{Error, ErrorKind},
    path::LocalPath,
    worker::Worker,
};
use bex_term::{Activity, Found, Launch, Options, Screen, Scroll, Session, Shell, Size, Status};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, IconName, IconSource, Scrollbar, TERMINAL,
    ThemeMode, TypeExt as _, metrics,
};
use bex_workbench::{
    Address, AppSettings, BarItem, CloseDecision, Command, CommandBarLayout, CommandScope,
    MenuEntry, MenuItem, MenuOptions, NavigateTo, OpenIn, Placement, StatusText, TabEvent, TabItem,
    Workbench, actions, context, show_menu,
};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{
    App, Bounds, ClipboardItem, ClipboardKind, Context, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Point, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, canvas, div, fill, point, prelude::FluentBuilder as _,
    px, size,
};
use serde_json::{Value, json};

use crate::{
    Clear, Copy, Find, KIND, OpenFolder, Paste, SelectAll, colors,
    grid::Grid,
    leaving,
    mouse::Mouse,
    painter::{CursorState, Look, Overlays, Painter, hsla},
    shells,
};

/// The text starts this far from the edges of the pane.
const INSET: Point<Pixels> = Point {
    x: metrics::SPACE_M,
    y: metrics::SPACE_S,
};
/// The cursor stops blinking after this long without a key, so that a window left alone draws nothing.
const BLINK_FOR: Duration = Duration::from_secs(5);

/// Outside of these, nothing can be read or nothing fits. The settings are a file that a person can edit.
const TEXT_SIZES: std::ops::RangeInclusive<u8> = 8..=36;
/// A command that takes longer than this is asked about when the tab closes, so its name is looked up then.
const LONG_COMMAND: Duration = Duration::from_millis(500);

/// A terminal with a shell.
pub struct TerminalTab {
    pub(crate) workbench: WeakEntity<Workbench>,
    /// The id of the shell that was asked for. `None` is the one from Settings.
    wanted: Option<String>,
    shell: Option<Shell>,
    start_in: Option<LocalPath>,
    /// Starts when the tab is first in view: only then its size is known, and most tabs of the last session are never
    /// looked at.
    pub(crate) session: Option<Arc<Session>>,
    pub(crate) screen: Screen,
    pub(crate) painter: Painter,
    pub(crate) focus: FocusHandle,
    pub(crate) mouse: Mouse,
    /// Text that an input method is still working on.
    pub(crate) composition: Option<String>,
    active: bool,
    mode: ThemeMode,
    size: Option<Size>,
    /// The top left corner of the first cell, and the pane.
    pub(crate) origin: Point<Pixels>,
    pub(crate) pane: Bounds<Pixels>,
    scrollbar: ScrollHandle,
    /// Where the scroll bar was put. When it is elsewhere, the person moved it.
    scrollbar_at: Pixels,
    cursor_on: bool,
    cursor_at: Option<(usize, usize)>,
    blink: Option<Task<()>>,
    /// What is searched for.
    pub(crate) query: Option<SharedString>,
    found: Option<Found>,
    /// Programs of the command that runs now.
    programs: Vec<String>,
    looking_for_programs: Option<Task<()>>,
    wake: mpsc::UnboundedSender<()>,
    /// What was typed, for tests.
    #[cfg(test)]
    pub(crate) typed: Vec<u8>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TabEvent> for TerminalTab {}

impl Focusable for TerminalTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalTab {
    /// A terminal that will start this shell in this folder. Without a shell it is the one from Settings, and without a
    /// folder the person's home folder.
    pub(crate) fn new(
        shell: Option<String>,
        folder: Option<LocalPath>,
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_index(0).tab_stop(true);
        let (wake, mut woken) = mpsc::unbounded();
        cx.spawn_in(window, async move |this, cx| {
            while woken.next().await.is_some() {
                if this.update(cx, Self::take_news).is_err() {
                    return;
                }
            }
        })
        .detach();
        let subscriptions = vec![
            cx.on_focus(&focus, window, |this, _, cx| this.focus_changed(true, cx)),
            cx.on_blur(&focus, window, |this, _, cx| this.focus_changed(false, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                let focused = window.is_window_active() && this.focus.is_focused(window);
                this.focus_changed(focused, cx);
            }),
            cx.observe_global::<AppSettings>(|_, cx| cx.notify()),
            shells::when_known(window, cx, |this, _, cx| this.choose_shell(cx)),
        ];
        let mut this = Self {
            workbench,
            wanted: shell,
            shell: None,
            start_in: folder,
            session: None,
            screen: Screen::new(),
            painter: Painter::new(),
            focus,
            mouse: Mouse::default(),
            composition: None,
            active: false,
            mode: cx.theme().mode,
            size: None,
            origin: Point::default(),
            pane: Bounds::default(),
            scrollbar: ScrollHandle::new(),
            scrollbar_at: px(0.),
            cursor_on: true,
            cursor_at: None,
            blink: None,
            query: None,
            found: None,
            programs: Vec::new(),
            looking_for_programs: None,
            wake,
            #[cfg(test)]
            typed: Vec::new(),
            _subscriptions: subscriptions,
        };
        this.choose_shell(cx);
        this
    }

    fn choose_shell(&mut self, cx: &mut Context<Self>) {
        if self.shell.is_some() {
            return;
        }
        let wanted = self
            .wanted
            .clone()
            .or_else(|| AppSettings::get(cx).default_shell.clone());
        self.shell = shells::known(cx)
            .and_then(|shells| bex_term::shells::choose(shells, wanted.as_deref()))
            .cloned();
        if self.shell.is_some() {
            cx.emit(TabEvent::Title);
            cx.emit(TabEvent::Status);
            cx.notify();
        }
    }

    fn options(&self) -> Options {
        Options {
            palette: colors::palette(self.mode),
            ..Options::default()
        }
    }

    fn start(&mut self, size: Size) {
        let Some(shell) = self.shell.clone() else {
            return;
        };
        let wake = self.wake.clone();
        let launch = Launch::new(shell, self.start_in.clone());
        let wake = move || {
            // It fails after the tab has gone, when nobody wants to know any more.
            wake.unbounded_send(()).ok();
        };
        // The clock of the tests doesn't like threads that wake the UI when they want.
        let session = if cfg!(test) {
            Session::detached(size, self.options())
        } else {
            Session::start(launch, size, self.options(), wake)
        };
        self.session = Some(Arc::new(session));
    }

    /// Shows another session, for tests.
    #[cfg(test)]
    pub(crate) fn attach(&mut self, session: Session, cx: &mut Context<Self>) {
        self.session = Some(Arc::new(session));
        self.size = None;
        cx.notify();
    }

    // --- what the session says -------------------------------------------------------------------------------------

    pub(crate) fn take_news(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let news = session.take_news();
        if news.title {
            cx.emit(TabEvent::Title);
        }
        if news.folder {
            cx.emit(TabEvent::Location);
            // Two terminals with the same title are told apart by their folders.
            cx.emit(TabEvent::Title);
        }
        if news.status {
            cx.emit(TabEvent::Status);
            cx.emit(TabEvent::Commands);
        }
        if news.activity {
            self.look_for_programs(cx);
        }
        if let Some(text) = news.copy {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        }
        if news.found.is_some() {
            self.found = news.found.filter(|_| self.query.is_some());
            cx.emit(TabEvent::Status);
        }
        if self.active && (news.screen || news.status || news.found.is_some()) {
            cx.notify();
        }
    }

    pub(crate) fn shell_status(&self) -> Status {
        self.session
            .as_ref()
            .map_or(Status::Starting, |session| session.status())
    }

    /// Whether there is no shell any more that keys could go to.
    pub(crate) fn has_ended(&self) -> bool {
        matches!(self.shell_status(), Status::Exited(_) | Status::Failed(_))
    }

    /// Finds out what runs, for the question before closing. It cannot be done then: it waits for Windows.
    fn look_for_programs(&mut self, cx: &mut Context<Self>) {
        self.programs.clear();
        self.looking_for_programs = None;
        let runs = |session: &Session| session.activity() == Activity::Running;
        if !self.session.as_deref().is_some_and(runs) {
            return;
        }
        self.looking_for_programs = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LONG_COMMAND).await;
            let session = this
                .read_with(cx, |this, _| this.session.clone())
                .ok()
                .flatten()
                .filter(|session| runs(session));
            let Some(session) = session else {
                return;
            };
            let (answer, answered) = oneshot::channel();
            Worker::new("bex-programs").post(move || {
                answer.send(session.running_programs()).ok();
            });
            let programs = answered.await.unwrap_or_default();
            this.update(cx, |this, _| this.programs = programs).ok();
        }));
    }

    pub(crate) fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.restart();
            self.show_cursor(cx);
            cx.emit(TabEvent::Status);
        }
    }

    // --- the cursor ------------------------------------------------------------------------------------------------

    fn focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.set_focus(focused);
        }
        if focused {
            self.show_cursor(cx);
        } else {
            self.blink = None;
            self.composition = None;
            self.mouse.link = None;
            cx.notify();
        }
    }

    /// Shows the cursor now and lets it blink for a while.
    pub(crate) fn show_cursor(&mut self, cx: &mut Context<Self>) {
        self.cursor_on = true;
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
        // An even number of changes, so that the cursor stays on in the end.
        let changes = (BLINK_FOR.as_millis() / interval.as_millis()).max(2) / 2 * 2;
        self.blink = Some(cx.spawn(async move |this, cx| {
            for _ in 0..changes {
                cx.background_executor().timer(interval).await;
                let shown = this.update(cx, |this, cx| {
                    this.cursor_on = !this.cursor_on;
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        }));
    }

    fn cursor_state(&self, window: &Window) -> CursorState {
        if !window.is_window_active() || !self.focus.is_focused(window) {
            return CursorState::Away;
        }
        let steady = self
            .screen
            .cursor()
            .is_some_and(|cursor| cursor.blinks == Some(false));
        if self.cursor_on || steady {
            CursorState::Shown
        } else {
            CursorState::Hidden
        }
    }

    // --- drawing ---------------------------------------------------------------------------------------------------

    fn look(&self, cx: &App) -> Look {
        let fonts = &cx.theme().fonts;
        let size = AppSettings::get(cx).terminal_text_size;
        let size = px(f32::from(
            size.clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end()),
        )) * fonts.scale;
        Look {
            font: fonts.mono.clone(),
            size,
            line_height: size * (TERMINAL.line_height / TERMINAL.size),
        }
    }

    /// Fits the terminal into the pane, and starts it the first time.
    pub(crate) fn lay_out(
        &mut self,
        pane: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.painter.measure(&self.look(cx), window);
        self.pane = pane;
        let scale = window.scale_factor();
        let snap = |length: Pixels| px((f32::from(length) * scale).round() / scale);
        self.origin = point(snap(pane.origin.x + INSET.x), snap(pane.origin.y + INSET.y));
        let room = size(
            pane.right() - metrics::SCROLLBAR_LANE - self.origin.x,
            pane.bottom() - self.origin.y,
        );
        // A window that is being minimized has no room at all. Its text must not be wrapped to that.
        let wanted = self
            .painter
            .grid_size(room)
            .filter(|_| room.width > px(32.) && room.height > px(8.));
        if let Some(size) = wanted.filter(|size| self.size != Some(*size)) {
            match &self.session {
                Some(session) => session.resize(size),
                None if self.active => self.start(size),
                None => {}
            }
            if let Some(session) = &self.session {
                self.size = Some(size);
                session.update(&mut self.screen);
                // The scroll bar and the status bar were drawn for the old size.
                let this = cx.entity();
                window.defer(cx, move |_, cx| {
                    this.update(cx, |_, cx| {
                        cx.emit(TabEvent::Status);
                        cx.notify();
                    });
                });
            }
        }
        self.painter.prepare(&self.screen, window);
    }

    /// Paints it. Returns where the cursor is.
    pub(crate) fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Bounds<Pixels> {
        let palette = colors::palette(self.mode);
        let overlays = Overlays {
            selection: hsla(palette.selection).opacity(match self.mode {
                ThemeMode::Dark => 0.3,
                ThemeMode::Light => 0.18,
            }),
            found: cx.theme().colors.bex_find_match_fill,
        };
        let state = if self.composition.is_some() || self.has_ended() {
            CursorState::Hidden
        } else {
            self.cursor_state(window)
        };
        let link = self.mouse.link.as_ref();
        let cells = link.map_or(&[][..], |link| &link.cells);
        self.painter
            .paint(&self.screen, self.origin, overlays, state, cells, window);
        if let Some(text) = &self.composition {
            self.painter
                .paint_composition(text, &self.screen, self.origin, window, cx);
        }
        self.screen
            .cursor()
            .and_then(|cursor| self.painter.cell_bounds(cursor, self.origin))
            .unwrap_or(Bounds::new(self.origin, size(px(1.), px(1.))))
    }

    /// Brings the copy of the screen and the scroll bar up to date, before anything is laid out.
    fn catch_up(&mut self, cx: &mut Context<Self>) {
        let mode = cx.theme().mode;
        if mode != self.mode {
            self.mode = mode;
            if let Some(session) = &self.session {
                session.set_palette(colors::palette(mode));
            }
        }
        let (Some(session), Some(cell)) = (&self.session, self.painter.cell()) else {
            return;
        };
        let at = -self.scrollbar.offset().y;
        if (at - self.scrollbar_at).abs() > px(0.5) {
            session.scroll(Scroll::Above((at / cell.height).round().max(0.) as usize));
        }
        let had_selection = self.screen.has_selection();
        session.update(&mut self.screen);
        if had_selection != self.screen.has_selection() {
            cx.emit(TabEvent::Commands);
        }
        self.scrollbar_at = cell.height * self.screen.scroll().above as f32;
        self.scrollbar.set_offset(point(px(0.), -self.scrollbar_at));

        let cursor_at = self.screen.cursor().map(|at| (at.row, at.column));
        if cursor_at != self.cursor_at {
            self.cursor_at = cursor_at;
            self.cursor_on = true;
        }
    }

    /// The scroll bar reads a place that scrolls, and this one has none: it draws only what is in view. So this has the
    /// height of the whole history and no width.
    fn history(&self) -> impl IntoElement {
        let scroll = self.screen.scroll();
        let line = self.painter.cell().map_or(px(0.), |cell| cell.height);
        div()
            .id("terminal.history")
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w_0()
            .overflow_y_scroll()
            .track_scroll(&self.scrollbar)
            .child(div().h_full().flex_none())
            .child(
                div()
                    .flex_none()
                    .h(line * (scroll.above + scroll.below) as f32),
            )
    }

    /// What is under the terminal when there is no shell in it.
    fn message(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (text, failed) = match self.shell_status() {
            Status::Exited(code) => (
                format!("The shell exited with code {code}. Press Enter to close this tab."),
                false,
            ),
            Status::Failed(error) => {
                let program = self.shell.as_ref().map_or("the shell", Shell::program_name);
                (
                    format!("Bex couldn't start {program}. {}", reason(&error)),
                    true,
                )
            }
            Status::Starting | Status::Running => return None,
        };
        let theme = cx.theme();
        let settings = Command::find(crate::SETTINGS_COMMAND, cx).filter(|_| failed);
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .px(metrics::SPACE_M)
                .py(metrics::SPACE_S)
                .border_t_1()
                .border_color(theme.colors.divider_stroke_color_default)
                .bg(theme.colors.layer_fill_color_default)
                .type_body(&theme.fonts)
                .text_color(theme.colors.text_fill_color_primary)
                .child(
                    div()
                        .control("terminal.message", Role::Label, text.clone())
                        .flex_1()
                        .min_w_0()
                        .child(text),
                )
                .when_some(settings, |bar, command| {
                    bar.child(
                        Button::new("terminal.settings", "Terminal settings").on_press(
                            move |_, window, cx| Workbench::run(command.action(), window, cx),
                        ),
                    )
                })
                .child(
                    Button::new("terminal.restart", "Start again").on_press(cx.listener(
                        |this, _, window, cx| {
                            this.restart(cx);
                            window.focus(&this.focus, cx);
                        },
                    )),
                ),
        )
    }

    fn name(&self) -> SharedString {
        self.shell
            .as_ref()
            .map_or("Terminal".into(), |shell| shell.name.clone().into())
    }

    /// Where the shell is, or where it will start.
    pub(crate) fn folder(&self) -> Option<LocalPath> {
        self.session
            .as_ref()
            .and_then(|session| session.folder())
            .or_else(|| self.start_in.clone())
            .or_else(home)
    }

    /// Opens the context menu.
    pub(crate) fn show_menu(
        &mut self,
        at: Point<Pixels>,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The menu asks this tab which commands are possible, so it cannot be borrowed then.
        let tab = cx.entity();
        window.defer(cx, move |window, cx| {
            let scope = CommandScope {
                tab: Some(Box::new(tab)),
                ..CommandScope::default()
            };
            let mut entries: Vec<MenuEntry> = Vec::new();
            for id in [
                "terminal.copy",
                "terminal.paste",
                "",
                "terminal.find",
                "terminal.clear",
                "",
                "terminal.open_folder",
            ] {
                match MenuItem::command(id, &scope, cx) {
                    Some(item) => entries.push(item.into()),
                    None => entries.push(MenuEntry::Separator),
                }
            }
            let options = MenuOptions {
                name: "Context menu".into(),
                placement: Placement::At(at),
                by_keyboard,
            };
            show_menu(entries, options, window, cx);
        });
    }

    fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder() {
            self.open_location(Location::Local(folder), None, window, cx);
        }
    }

    pub(crate) fn open_location(
        &self,
        location: Location,
        select: Option<bex_core::Name>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workbench
            .update(cx, |workbench, cx| {
                workbench.open_location(location, select, OpenIn::NewTab, window, cx);
            })
            .ok();
    }
}

/// The person's home folder, where a shell starts without another one.
fn home() -> Option<LocalPath> {
    LocalPath::from_path(&std::env::home_dir()?)
}

fn reason(error: &Error) -> &'static str {
    match error.kind() {
        ErrorKind::NotFound => "The file wasn't found.",
        ErrorKind::AccessDenied => "Windows didn't allow it.",
        _ => "Windows couldn't run it.",
    }
}

impl TabItem for TerminalTab {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, _: &App) -> SharedString {
        self.session
            .as_ref()
            .and_then(|session| session.title())
            .map_or_else(|| self.name(), Into::into)
    }

    /// Not the folder around the shell's folder: what tells two terminals apart is the folder they are in.
    fn parent_title(&self, cx: &App) -> Option<SharedString> {
        Some(self.location(cx)?.title().into())
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Terminal.into()
    }

    fn description(&self, cx: &App) -> SharedString {
        format!("Terminal, {}", self.full_title(cx)).into()
    }

    fn location(&self, _: &App) -> Option<Location> {
        self.folder().map(Location::Local)
    }

    fn address(&self, cx: &App) -> Option<Address> {
        let mut address = Address::from_location(&self.location(cx)?);
        // Another folder can't be chosen here: that would have to be typed into the shell.
        for crumb in &mut address.crumbs {
            crumb.has_menu = false;
        }
        Some(address)
    }

    fn navigate(&mut self, to: NavigateTo, window: &mut Window, cx: &mut Context<Self>) {
        let NavigateTo::Crumb(index) = to else {
            return;
        };
        let crumb = self
            .address(cx)
            .and_then(|address| address.crumbs.into_iter().nth(index));
        if let Some(location) = crumb.and_then(|crumb| crumb.location) {
            self.open_location(location, None, window, cx);
        }
    }

    fn command_bar(&self, _: &App) -> CommandBarLayout {
        CommandBarLayout {
            items: vec![
                BarItem::Split {
                    id: "terminal.new",
                    show_name: true,
                    menu: std::rc::Rc::new(|_, cx| crate::shell_menu(cx)),
                },
                BarItem::Divider,
                BarItem::icon("terminal.copy"),
                BarItem::icon("terminal.paste"),
                BarItem::Divider,
                BarItem::labelled("terminal.open_folder"),
                BarItem::labelled("terminal.clear"),
            ],
            more: Some(std::rc::Rc::new(|scope, cx| {
                ["terminal.find", "terminal.select_all"]
                    .iter()
                    .filter_map(|id| Some(MenuItem::command(id, scope, cx)?.into()))
                    .collect()
            })),
            end: Vec::new(),
        }
    }

    fn status(&self, _: &App) -> Vec<StatusText> {
        let mut texts = vec![StatusText {
            id: "shell".into(),
            text: self.name(),
        }];
        if let Some(size) = self.size {
            texts.push(StatusText {
                id: "size".into(),
                text: format!("{} × {}", size.columns, size.rows).into(),
            });
        }
        if let Some(found) = self.found {
            texts.push(StatusText {
                id: "matches".into(),
                text: match found.total {
                    0 => "No matches".into(),
                    total => format!("{} of {total} matches", found.current).into(),
                },
            });
        }
        texts
    }

    fn search_hint(&self, _: &App) -> Option<SharedString> {
        Some("Find in terminal".into())
    }

    fn search_text(&self, _: &App) -> Option<SharedString> {
        self.query.clone()
    }

    fn search(&mut self, query: Option<&str>, _: &mut Window, cx: &mut Context<Self>) {
        self.query = query
            .filter(|query| !query.is_empty())
            .map(|query| query.to_owned().into());
        self.found = None;
        if let Some(session) = &self.session {
            match &self.query {
                Some(query) => session.find(query, false),
                None => session.end_find(),
            }
        }
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    fn before_close(&mut self, _: &mut Window, _: &mut Context<Self>) -> CloseDecision {
        let runs = self.session.as_ref().is_some_and(|session| {
            session.status() == Status::Running && session.activity() == Activity::Running
        });
        if !runs {
            return CloseDecision::Close;
        }
        let names: Vec<String> = self
            .programs
            .iter()
            .take(3)
            .map(|name| format!("“{name}”"))
            .collect();
        CloseDecision::Ask {
            title: "Close this tab?".into(),
            message: match names.len() {
                0 => "A command is still running.".into(),
                1 => format!("{} is still running.", names[0]).into(),
                _ => format!("{} are still running.", names.join(", ")).into(),
            },
            confirm: "Close tab".into(),
        }
    }

    fn save_state(&self, _: &App) -> Option<Value> {
        let shell = self.shell.as_ref().map(|shell| &shell.id);
        Some(json!({ "shell": shell.or(self.wanted.as_ref()) }))
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if active {
            shells::look_for(cx);
            cx.notify();
        } else {
            self.blink = None;
        }
    }
}

impl Drop for TerminalTab {
    /// A thread that looks for running programs may hold the session a moment longer. The shell ends now.
    fn drop(&mut self) {
        if let Some(session) = &self.session {
            session.close();
            leaving::let_go(session.clone());
        }
    }
}

/// The background of the tab. Beside the navigation pane the content of a window has a round corner.
fn paper(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut paper = fill(bounds, color);
            if bounds.left() > px(1.) {
                paper.corner_radii.top_left = metrics::OVERLAY_CORNER_RADIUS - px(1.);
            }
            window.paint_quad(paper);
        },
    )
    .absolute()
    .inset_0()
}

impl Render for TerminalTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.catch_up(cx);
        let background = hsla(colors::palette(self.mode).background);
        // Making the text of a whole screen is only worth it when somebody reads it.
        let text = window
            .is_a11y_active()
            .then(|| self.screen.text())
            .filter(|text| !text.is_empty());
        let grid: Entity<Self> = cx.entity();
        div()
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .child(paper(background))
            .child(
                div()
                    .control(
                        "terminal",
                        Role::Terminal,
                        format!("Terminal, {}", self.name()),
                    )
                    .when_some(text, |terminal, text| terminal.aria_value(text))
                    .key_context(context::TERMINAL)
                    .track_focus(&self.focus)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
                    .on_action(cx.listener(|this, _: &Paste, window, cx| this.paste(window, cx)))
                    .on_action(cx.listener(|this, _: &Clear, _, cx| this.clear(cx)))
                    .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
                    .on_action(|_: &Find, window, cx| {
                        Workbench::run(&actions::FocusSearch, window, cx);
                    })
                    .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
                        this.open_folder(window, cx);
                    }))
                    .on_action(
                        cx.listener(|this, _: &actions::ShowContextMenu, window, cx| {
                            this.show_menu(this.cursor_position(), true, window, cx);
                        }),
                    )
                    .on_key_down(cx.listener(Self::key_down))
                    .on_modifiers_changed(cx.listener(|this, event, window, cx| {
                        this.modifiers_changed(event, window, cx);
                    }))
                    .on_any_mouse_down(cx.listener(Self::mouse_down))
                    .on_scroll(cx.listener(Self::wheel))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.insert_files(paths, cx);
                        window.focus(&this.focus, cx);
                    }))
                    .child(Grid(grid))
                    .child(self.history())
                    .child(Scrollbar::vertical("terminal.scrollbar", &self.scrollbar)),
            )
            .children(self.message(cx))
    }
}
