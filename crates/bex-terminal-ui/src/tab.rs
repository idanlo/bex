//! One terminal tab: its session, what the window asks about it, and what it looks like.

use std::{sync::Arc, time::Duration};

use bex_core::{
    Location,
    error::{Error, ErrorKind},
    path::LocalPath,
    worker::Worker,
};
use bex_term::{
    Activity, Direction, Found, Launch, Modes, Options, Screen, Scroll, Session, Shell, ShellKind,
    Size, Status,
};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, IconName, IconSource, Scrollbar, TERMINAL,
    ThemeMode, TypeExt as _, metrics,
};
use bex_workbench::{
    Address, AppSettings, BarItem, CloseDecision, CommandBarLayout, CommandScope, MenuEntry,
    MenuItem, MenuOptions, NavigateTo, OpenIn, Placement, SearchState, SearchStep, StatusText,
    TabEvent, TabItem, Workbench, actions, context, show_menu, take_dropped_paths,
};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{
    App, Bounds, ClipboardItem, ClipboardKind, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point,
    Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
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
pub(crate) const LONG_COMMAND: Duration = Duration::from_millis(500);
/// While there is output, a shell that doesn't tell what it does is looked at again this often.
pub(crate) const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// While output arrives, matches are counted again this often. Counting reads the whole history.
pub(crate) const COUNT_AGAIN: Duration = Duration::from_millis(250);

/// The tag beside the pointer while files are dragged over a terminal.
const PASTE_PATH: &str = "Paste path";

/// A terminal with a shell.
pub struct TerminalTab {
    pub(crate) workbench: WeakEntity<Workbench>,
    /// The id of the shell that was asked for. `None` is the one from Settings.
    wanted: Option<String>,
    pub(crate) shell: Option<Shell>,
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
    pub(crate) counting: Option<Task<()>>,
    /// What the shell said last about what it does.
    activity: Activity,
    /// It has said so since the last Enter: when a command starts, and when it is done. Otherwise [`Self::programs`] is
    /// all there is to know.
    tells: bool,
    /// Programs that run in the terminal besides the shell.
    pub(crate) programs: Vec<String>,
    looking: Option<Task<()>>,
    look_again: bool,
    wake: mpsc::UnboundedSender<()>,
    /// What was typed, for tests.
    #[cfg(test)]
    pub(crate) typed: Vec<u8>,
    /// [`running_programs`], except in tests.
    pub(crate) running_programs: fn(Arc<Session>) -> oneshot::Receiver<Vec<String>>,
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
            counting: None,
            activity: Activity::Unknown,
            tells: false,
            programs: Vec::new(),
            looking: None,
            look_again: false,
            wake,
            #[cfg(test)]
            typed: Vec::new(),
            running_programs: if cfg!(test) {
                |_| oneshot::channel().1
            } else {
                running_programs
            },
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
            let before = std::mem::replace(&mut self.activity, session.activity());
            let is_cmd = matches!(&self.shell, Some(shell) if shell.kind == ShellKind::Cmd);
            self.tells |= match self.activity {
                // Of Command Prompt it is a guess, made at Enter. If the person has changed its prompt, nothing says
                // that the command is done.
                Activity::Running => !is_cmd,
                // From one prompt to the next: a quick command has run by now, and only the news is left of it.
                Activity::Prompt => before != Activity::Unknown,
                Activity::Unknown => false,
            };
            if self.tells && self.activity == Activity::Prompt {
                self.programs.clear();
                self.looking = None;
            }
        }
        let runs = news.activity && self.activity == Activity::Running;
        if runs || news.screen && !self.tells {
            self.look_for_programs(cx);
        }
        if let Some(text) = news.copy {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        }
        if news.found.is_some() && self.query.is_some() && news.found != self.found {
            self.found = news.found;
            cx.emit(TabEvent::Search);
        }
        if news.screen {
            self.count_matches(cx);
        }
        // A search moves the view and selects.
        if self.active && (news.screen || news.status || news.found.is_some()) {
            cx.notify();
        }
    }

    /// The number of matches in the search box follows the output, some time later.
    pub(crate) fn count_matches(&mut self, cx: &mut Context<Self>) {
        if self.query.is_none() || self.counting.is_some() {
            return;
        }
        self.counting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COUNT_AGAIN).await;
            this.update(cx, |this, _| {
                this.counting = None;
                if let Some(session) = this.session.as_ref().filter(|_| this.query.is_some()) {
                    session.count_matches();
                }
            })
            .ok();
        }));
    }

    /// Goes to another match, up or down.
    pub(crate) fn go_to_match(&self, direction: Direction) {
        if let Some(session) = self.session.as_ref().filter(|_| self.query.is_some()) {
            session.find_next(direction);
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
    ///
    /// A shell that tells is looked at when a command has run for a while, for the program's name. Another one after
    /// Enter and after output, which also comes when a program has ended: the prompt. So nothing is done while nothing
    /// happens.
    fn look_for_programs(&mut self, cx: &mut Context<Self>) {
        // Another program of that name is the shell itself: Git's `bash.exe` starts the real one.
        let own = match &self.shell {
            // The programs of Linux are none of Windows'.
            Some(shell) if matches!(shell.kind, ShellKind::Wsl(_)) => return,
            Some(shell) if matches!(shell.kind, ShellKind::Other | ShellKind::GitBash) => {
                let name = shell.program_name().to_ascii_lowercase();
                Some(name.trim_end_matches(".exe").to_owned())
            }
            _ => None,
        };
        if self.looking.is_some() {
            self.look_again = true;
            return;
        }
        self.looking = Some(cx.spawn(async move |this, cx| {
            let mut pause = LONG_COMMAND;
            loop {
                cx.background_executor().timer(pause).await;
                pause = LOOK_AGAIN;
                let wanted = this.update(cx, |this, _| {
                    this.look_again = false;
                    let session = this.session.clone()?;
                    if !this.active {
                        // Only then it tells of the next output, and with that of the program's end.
                        session.update(&mut this.screen);
                    }
                    Some((session, this.running_programs))
                });
                let Ok(Some((session, running_programs))) = wanted else {
                    return;
                };
                let mut programs = running_programs(session).await.unwrap_or_default();
                programs.retain(|name| own.as_ref() != Some(&name.to_ascii_lowercase()));
                let again = this.update(cx, |this, _| {
                    this.programs = programs;
                    if !this.look_again {
                        this.looking = None;
                    }
                    this.look_again
                });
                if !again.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    pub(crate) fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.restart();
            (self.activity, self.tells) = (Activity::Unknown, false);
            self.programs.clear();
            self.looking = None;
            self.show_cursor(cx);
            cx.emit(TabEvent::Status);
        }
    }

    /// Bytes are on their way to the shell that may start a program.
    pub(crate) fn enter_was_typed(&mut self, cx: &mut Context<Self>) {
        // A shell that tells does it again long before anybody looks. But PSReadLine, which does that for PowerShell,
        // can be gone from one line to the next.
        if self.activity != Activity::Running {
            self.tells = false;
            self.look_for_programs(cx);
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
                .when(failed, |bar| {
                    bar.child(
                        Button::new("terminal.settings", "Terminal settings")
                            .on_press(|_, window, cx| Workbench::open_settings(window, cx)),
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

/// What runs in a terminal besides its shell. Asks on a thread of its own: Windows needs a moment for it.
fn running_programs(session: Arc<Session>) -> oneshot::Receiver<Vec<String>> {
    let (answer, answered) = oneshot::channel();
    Worker::new("bex-programs").post(move || {
        answer.send(session.running_programs()).ok();
    });
    answered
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

    /// There is never a file in a terminal that could be previewed, and Alt+P goes to the shell.
    fn has_preview_pane(&self) -> bool {
        false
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
                let group = |ids: [&str; 2]| {
                    let items = ids.map(|id| MenuItem::command(id, scope, cx));
                    items.into_iter().flatten().map(MenuEntry::from)
                };
                group(["terminal.find", "terminal.select_all"])
                    .chain([MenuEntry::Separator])
                    // Of the window, as in the menu of every other tab.
                    .chain(group(["tabs.side", "settings.open"]))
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
        texts
    }

    fn search_hint(&self, _: &App) -> Option<SharedString> {
        Some("Find in terminal".into())
    }

    fn search_text(&self, _: &App) -> Option<SharedString> {
        self.query.clone()
    }

    /// The matches are counted in the box, where the person looks, and not in the status bar.
    fn search_state(&self, _: &App) -> SearchState {
        SearchState {
            note: self.found.map(|found| match (found.current, found.total) {
                (_, 0) => "No matches".into(),
                (0, 1) => "1 match".into(),
                (0, total) => format!("{total} matches").into(),
                (current, total) => format!("{current} of {total}").into(),
            }),
            ..SearchState::default()
        }
    }

    fn search(&mut self, query: Option<&str>, _: &mut Window, cx: &mut Context<Self>) {
        self.query = query
            .filter(|query| !query.is_empty())
            .map(|query| query.to_owned().into());
        // The box keeps the old number until the new one comes, or it would flicker with every letter.
        if self.query.is_none() {
            self.found = None;
        }
        if let Some(session) = &self.session {
            match &self.query {
                Some(query) => session.find(query, false),
                None => session.end_find(),
            }
        }
        cx.emit(TabEvent::Search);
        cx.notify();
    }

    /// The keyboard stays in the box: in the terminal, the next Enter would run what is typed there.
    ///
    /// The search starts at the newest line, so the next match is the one above, also for F3 in the terminal itself.
    fn search_step(&mut self, step: SearchStep, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.go_to_match(match step {
            SearchStep::Next | SearchStep::Up => Direction::Up,
            SearchStep::Previous | SearchStep::Down => Direction::Down,
        });
        true
    }

    fn before_close(&mut self, _: &mut Window, _: &mut Context<Self>) -> CloseDecision {
        let runs = self.session.as_ref().is_some_and(|session| {
            session.status() == Status::Running
                && match session.activity() {
                    Activity::Running => true,
                    Activity::Prompt if self.tells => false,
                    // A program that fills the screen is seen even where its name can't be found out, as in Linux.
                    _ => !self.programs.is_empty() || session.modes().contains(Modes::FULL_SCREEN),
                }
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
            // In the background it isn't told of new output.
            self.count_matches(cx);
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
        let this = cx.weak_entity();
        let take_paths = move |paths: &[LocalPath], window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| {
                this.insert_paths(paths, cx);
                window.focus(&this.focus, cx);
            })
            .ok();
            // The rest of the command is typed here.
            window.activate_window();
        };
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
                    .when(!self.has_ended(), |terminal| {
                        take_dropped_paths(terminal, PASTE_PATH, take_paths)
                    })
                    .child(Grid(grid))
                    .child(self.history())
                    .child(Scrollbar::vertical("terminal.scrollbar", &self.scrollbar)),
            )
            .children(self.message(cx))
    }
}
