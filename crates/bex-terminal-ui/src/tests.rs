//! The tab in a window: keys, the mouse, the clipboard, and that it comes to rest.

use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use bex_term::{Options, Session, Shell, Size, Status};
use bex_ui::{Theme, ThemeChoice};
use bex_workbench::{AppSettings, CloseDecision, TabItem as _, WindowRequest, open_window};
use futures::channel::oneshot;
use gpui::{
    AnyWindowHandle, ClipboardItem, ClipboardKind, Entity, Modifiers, MouseButton, Pixels, Point,
    TestAppContext, VisualTestContext, point, px, size,
};

use super::*;
use crate::tab::{COUNT_AGAIN, LONG_COMMAND, LOOK_AGAIN};

/// A window with terminals that show what they are fed. The first is in front.
struct Fixture {
    cx: VisualTestContext,
    workbench: Entity<Workbench>,
}

impl Fixture {
    fn new(terminals: usize, cx: &mut TestAppContext) -> Self {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            init(cx);
            shells::set(
                vec![
                    Shell::custom("PowerShell", "pwsh.exe"),
                    Shell::custom("Command Prompt", "cmd.exe"),
                ],
                cx,
            );
        });
        let request = WindowRequest {
            tabs: (0..terminals).map(|_| TabRequest::new(KIND)).collect(),
            ..WindowRequest::default()
        };
        let opening = cx.update(|cx| open_window(request, cx));
        cx.run_until_parked();
        let window = cx
            .foreground_executor()
            .block_on(opening)
            .expect("the window opens");
        let workbench = window.root(cx).expect("it has a workbench");
        let handle: AnyWindowHandle = window.into();
        let mut fixture = Self {
            cx: VisualTestContext::from_window(handle, cx),
            workbench,
        };
        fixture.cx.update(|window, _| window.activate_window());
        fixture.cx.simulate_resize(size(px(1000.), px(700.)));
        fixture.settle();
        fixture
    }

    /// Draws the frames that are asked for, until nothing asks for one any more. See the tests of `bex-workbench`.
    fn settle(&mut self) {
        for _ in 0..150 {
            self.cx.run_until_parked();
            if !self.cx.platform_window().simulate_scheduled_frame() {
                return;
            }
            self.cx.scheduler().advance_clock(Duration::from_millis(16));
        }
        panic!("the window never comes to rest");
    }

    fn tab(&mut self, index: usize) -> Entity<TerminalTab> {
        self.workbench.read_with(&self.cx, |workbench, _| {
            let view = workbench.tabs().nth(index).expect("tab").view();
            view.downcast::<TerminalTab>().expect("a terminal")
        })
    }

    fn count(&mut self) -> usize {
        self.workbench
            .read_with(&self.cx, |workbench, _| workbench.tabs().len())
    }

    fn active(&mut self) -> usize {
        self.workbench
            .read_with(&self.cx, |workbench, _| workbench.active_index())
    }

    fn feed(&mut self, text: &str) {
        let tab = self.tab(0);
        tab.update(&mut self.cx, |tab, cx| {
            tab.session
                .as_ref()
                .expect("a session")
                .feed(text.as_bytes());
            tab.take_news(cx);
        });
        self.settle();
    }

    fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn typed(&mut self) -> String {
        let tab = self.tab(0);
        tab.update(&mut self.cx, |tab, _| {
            String::from_utf8(std::mem::take(&mut tab.typed)).expect("text")
        })
    }

    /// The middle of the left half of a cell.
    fn cell(&mut self, row: usize, column: usize) -> Point<Pixels> {
        let tab = self.tab(0);
        tab.read_with(&self.cx, |tab, _| {
            let cell = tab.painter.cell().expect("measured");
            tab.origin
                + point(
                    cell.width * (column as f32 + 0.25),
                    cell.height * (row as f32 + 0.5),
                )
        })
    }

    fn drag(&mut self, from: (usize, usize), to: (usize, usize)) {
        let (from, to) = (self.cell(from.0, from.1), self.cell(to.0, to.1));
        self.cx
            .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        self.cx
            .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        self.cx
            .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        self.settle();
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx
            .update(|_, cx| cx.read_clipboard(ClipboardKind::Standard)?.text())
    }

    fn set_clipboard(&mut self, text: &str) {
        self.cx.update(|_, cx| {
            cx.write_clipboard(
                ClipboardKind::Standard,
                ClipboardItem::new_string(text.to_owned()),
            );
        });
    }

    fn shows(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    /// Lets time pass and draws what comes of it.
    fn wait(&mut self, time: Duration) {
        self.cx.scheduler().advance_clock(time);
        self.settle();
    }

    /// Takes what the engine's own thread has to say, until the search box says this.
    fn until_note(&mut self, wanted: &str) {
        let tab = self.tab(0);
        let started = std::time::Instant::now();
        loop {
            tab.update(&mut self.cx, |tab, cx| tab.take_news(cx));
            let note = tab.read_with(&self.cx, |tab, cx| tab.search_state(cx).note);
            if note.as_deref() == Some(wanted) {
                return self.settle();
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "not {wanted:?} but {note:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn asks_before_closing(&mut self) -> Option<String> {
        let tab = self.tab(0);
        let decision = self
            .cx
            .update(|window, cx| tab.update(cx, |tab, cx| tab.before_close(window, cx)));
        match decision {
            CloseDecision::Close => None,
            CloseDecision::Ask { message, .. } | CloseDecision::AskOrWait { message, .. } => {
                Some(message.to_string())
            }
        }
    }
}

#[gpui::test]
fn it_shows_what_the_shell_says_and_rests(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.feed("hello \x1b[31mred\x1b[0m שלום 😀 ╭─╮\r\n$ ");
    let tab = fixture.tab(0);
    tab.read_with(&fixture.cx, |tab, _| {
        assert_eq!(
            tab.screen.rows()[0].text().trim_end(),
            "hello red שלום 😀 ╭─╮"
        );
        assert_eq!(
            tab.screen.cursor().map(|at| (at.row, at.column)),
            Some((1, 2))
        );
    });
    // The blinking ends too.
    fixture.press("a");
    for _ in 0..20 {
        fixture
            .cx
            .scheduler()
            .advance_clock(Duration::from_millis(600));
        fixture.settle();
    }
    fixture
        .cx
        .scheduler()
        .advance_clock(Duration::from_secs(60));
    fixture.cx.run_until_parked();
    assert!(
        !fixture.cx.platform_window().simulate_scheduled_frame(),
        "it draws although nothing happens"
    );
}

#[gpui::test]
fn it_has_as_many_cells_as_fit(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    let size_now = |fixture: &mut Fixture| {
        let tab = fixture.tab(0);
        tab.read_with(&fixture.cx, |tab, _| {
            tab.session.as_ref().expect("a session").size()
        })
    };
    let before = size_now(&mut fixture);
    fixture.cx.simulate_resize(size(px(1300.), px(900.)));
    fixture.settle();
    let after = size_now(&mut fixture);
    assert!(after.columns > before.columns && after.rows > before.rows);
    let tab = fixture.tab(0);
    tab.read_with(&fixture.cx, |tab, cx| {
        let texts: Vec<_> = tab.status(cx).into_iter().map(|text| text.text).collect();
        assert_eq!(
            texts,
            [
                "PowerShell".to_owned(),
                format!("{} × {}", after.columns, after.rows)
            ]
        );
        assert_eq!(tab.screen.columns(), after.columns as usize);
    });
}

/// ux-spec.md, section 16.
#[gpui::test]
fn the_program_gets_every_key_but_a_few(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(3, cx);
    for (keys, bytes) in [
        ("ctrl-w", "\x17"),
        ("ctrl-t", "\x14"),
        ("ctrl-l", "\x0c"),
        ("ctrl-f", "\x06"),
        ("ctrl-n", "\x0e"),
        ("ctrl-r", "\x12"),
        ("ctrl-c", "\x03"),
        ("ctrl-a", "\x01"),
        ("ctrl-e", "\x05"),
        ("ctrl-d", "\x04"),
        ("alt-left", "\x1b[1;3D"),
        ("alt-d", "\x1bd"),
        ("alt-p", "\x1bp"),
        ("escape", "\x1b"),
        ("tab", "\t"),
        ("shift-tab", "\x1b[Z"),
        ("enter", "\r"),
        ("backspace", "\x7f"),
        ("up", "\x1b[A"),
        ("f3", "\x1bOR"),
        ("f4", "\x1bOS"),
        ("f5", "\x1b[15~"),
        ("delete", "\x1b[3~"),
        ("pageup", "\x1b[5~"),
    ] {
        fixture.press(keys);
        assert_eq!(fixture.typed(), bytes, "{keys}");
        assert_eq!((fixture.count(), fixture.active()), (3, 0), "{keys}");
    }
    fixture.cx.simulate_input("שלום é");
    assert_eq!(fixture.typed(), "שלום é");

    fixture.press("ctrl-tab");
    assert_eq!(fixture.active(), 1);
    fixture.press("ctrl-shift-tab");
    assert_eq!(fixture.active(), 0);
    fixture.press("ctrl-3");
    assert_eq!(fixture.active(), 2);
    fixture.press("ctrl-1");
    fixture.press("f6");
    let focused = |fixture: &mut Fixture| {
        let tab = fixture.tab(0);
        fixture
            .cx
            .update(|window, cx| tab.read(cx).focus.is_focused(window))
    };
    assert!(!focused(&mut fixture), "F6 leaves the terminal");
    fixture.press("shift-f6");
    assert!(focused(&mut fixture));
    fixture.press("ctrl-shift-f");
    assert!(!focused(&mut fixture), "the search box has the keyboard");
    fixture.press("escape");
    fixture.press("ctrl-1");
    assert_eq!(fixture.typed(), "");
}

#[gpui::test]
fn keys_of_the_window_work_in_a_terminal(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(2, cx);
    fixture.press("ctrl-shift-w");
    assert_eq!(fixture.count(), 1);
    fixture.press("ctrl-shift-t");
    assert_eq!(fixture.count(), 2, "it is open again");
    fixture.press("ctrl-`");
    assert_eq!(fixture.count(), 3);
}

/// A command that is typed after a click on the terminal's tab must not end up in the tab strip.
#[gpui::test]
fn what_is_typed_goes_to_the_terminal_in_front(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(2, cx);
    let first = fixture.cx.debug_bounds("tabs.tab:1").expect("a tab");
    for by_mouse in [true, false] {
        // The focus ring is on the second tab.
        fixture.press("ctrl-2 f6");
        fixture.typed();
        if by_mouse {
            fixture.cx.simulate_click(first.center(), Modifiers::none());
            fixture.settle();
        } else {
            fixture.press("ctrl-tab");
        }
        fixture.press("d i r space enter");
        assert_eq!(fixture.typed(), "dir \r", "by mouse: {by_mouse}");
        assert_eq!(fixture.active(), 0);
    }
}

#[gpui::test]
fn menus_name_the_keys_that_work_here(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    let workbench = fixture.workbench.clone();
    let (keys, more) = fixture.cx.update(|window, cx| {
        let scope = workbench.read(cx).command_scope(window, cx);
        let keys = ["tab.close", "tab.reopen", "tab.new"].map(|id| {
            let command = Command::find(id, cx).expect("a command of the window");
            command.shortcut_now(&scope, cx).map(String::from)
        });
        let bar = scope.tab.as_ref().expect("a tab").command_bar(cx);
        (keys, bar.more.expect("a menu")(&scope, cx))
    });
    assert_eq!(
        keys,
        [
            Some("Ctrl+Shift+W".into()),
            Some("Ctrl+Shift+T".into()),
            None // Ctrl+T goes to the program.
        ]
    );
    let ids: Vec<_> = more
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item) => item.id().to_string(),
            _ => "-".into(),
        })
        .collect();
    assert_eq!(ids, ["find", "selectall", "-", "tabsside", "open"]);
}

#[gpui::test]
fn the_mouse_selects_and_the_keys_copy(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.feed("one two-three four\r\nnext line");
    fixture.drag((0, 4), (0, 13));
    fixture.press("ctrl-c");
    assert_eq!(fixture.clipboard().as_deref(), Some("two-three"));
    assert_eq!(fixture.typed(), "", "it copied");
    fixture.press("ctrl-c");
    assert_eq!(fixture.typed(), "\x03", "nothing is selected any more");

    // A line.
    let at = fixture.cell(1, 2);
    for count in 1..=3 {
        fixture.cx.simulate_event(gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count: count,
            ..Default::default()
        });
        fixture
            .cx
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    }
    fixture.settle();
    // As in Windows Terminal, the right button copies now.
    fixture
        .cx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    fixture.settle();
    assert_eq!(
        fixture
            .clipboard()
            .map(|text| text.trim_end().to_owned())
            .as_deref(),
        Some("next line")
    );

    // And without a selection it pastes.
    fixture.set_clipboard("dir");
    fixture
        .cx
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    fixture.settle();
    assert_eq!(fixture.typed(), "dir");
}

#[gpui::test]
fn right_to_left_text_is_selected_where_it_is_drawn(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.feed("a שלום b");
    // From the right end of the word, where it begins, to the middle.
    let (mut from, to) = (fixture.cell(0, 5), fixture.cell(0, 4));
    from.x += px(4.);
    fixture
        .cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    fixture
        .cx
        .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    fixture.settle();
    fixture.press("ctrl-shift-c");
    assert_eq!(fixture.clipboard().as_deref(), Some("של"));
}

#[gpui::test]
fn several_lines_are_asked_about(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.set_clipboard("one\r\ntwo\r\n");
    fixture.press("ctrl-v");
    assert!(fixture.shows("dialog.paste"));
    assert_eq!(fixture.typed(), "");
    fixture.press("escape");
    assert!(!fixture.shows("dialog.paste"));
    fixture.press("ctrl-v");
    fixture.press("enter");
    assert_eq!(fixture.typed(), "one\rtwo\r");

    fixture
        .cx
        .update(|_, cx| AppSettings::update(cx, |all| all.confirm_paste_lines = false));
    fixture.press("ctrl-shift-v");
    assert_eq!(fixture.typed(), "one\rtwo\r");

    // A program that knows what is pasted gets it at once.
    fixture
        .cx
        .update(|_, cx| AppSettings::update(cx, |all| all.confirm_paste_lines = true));
    fixture.feed("\x1b[?2004h");
    fixture.press("ctrl-v");
    assert!(fixture.typed().starts_with("\x1b[200~one\r"));
}

#[gpui::test]
fn the_question_before_pasting_works_by_keyboard(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    let asks = |fixture: &mut Fixture| {
        fixture
            .cx
            .update(|_, cx| AppSettings::get(cx).confirm_paste_lines)
    };
    fixture.set_clipboard("one\r\ntwo\r\n");

    // It begins on Paste, where Space pastes and doesn't tick the box.
    fixture.press("ctrl-v");
    fixture.press("space");
    assert_eq!(fixture.typed(), "one\rtwo\r");
    assert!(asks(&mut fixture));

    // Paste, Cancel, the box, and round again.
    fixture.press("ctrl-v");
    fixture.press("tab tab tab tab enter");
    assert!(!fixture.shows("dialog.paste"));
    assert_eq!(fixture.typed(), "");

    // Ticked and not ticked after all.
    fixture.press("ctrl-v");
    fixture.press("shift-tab space space enter");
    assert_eq!(fixture.typed(), "one\rtwo\r");
    assert!(asks(&mut fixture));

    // Cancel changes nothing, whatever the box says.
    fixture.press("ctrl-v");
    fixture.press("tab tab space escape");
    assert_eq!(fixture.typed(), "");
    assert!(asks(&mut fixture));

    fixture.press("ctrl-v");
    fixture.press("tab tab space");
    assert!(fixture.shows("dialog.paste"));
    fixture.press("enter");
    assert_eq!(fixture.typed(), "one\rtwo\r");
    assert!(!asks(&mut fixture));
}

#[gpui::test]
fn it_scrolls_through_the_history(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    let lines: String = (0..500).map(|line| format!("line {line}\r\n")).collect();
    fixture.feed(&lines);
    let above = |fixture: &mut Fixture| {
        let tab = fixture.tab(0);
        tab.read_with(&fixture.cx, |tab, _| tab.screen.scroll())
    };
    let end = above(&mut fixture);
    assert_eq!(end.below, 0);
    let at = fixture.cell(3, 3);
    fixture.cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Lines(point(0., 3.)),
        ..Default::default()
    });
    fixture.settle();
    assert_eq!(above(&mut fixture).below, 3);
    fixture.press("ctrl-shift-pageup");
    assert!(above(&mut fixture).below > 20);
    // New lines don't move it.
    let before = above(&mut fixture);
    fixture.feed("new\r\n");
    assert_eq!(above(&mut fixture).above, before.above);
    // Typing does.
    fixture.press("a");
    assert_eq!(above(&mut fixture).below, 0);
}

#[gpui::test]
fn a_program_can_have_the_mouse(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.feed("some text\x1b[?1000h\x1b[?1006h");
    fixture.drag((0, 0), (0, 4));
    let tab = fixture.tab(0);
    let selected =
        |fixture: &Fixture| tab.read_with(&fixture.cx, |tab, _| tab.screen.has_selection());
    assert!(!selected(&fixture));
    fixture.feed("\x1b[?1000l");
    fixture.drag((0, 0), (0, 4));
    assert!(selected(&fixture));
}

/// Shells don't start in tests: that is an error like another one.
#[gpui::test]
fn a_shell_that_does_not_start_says_so(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(2, cx);
    let tab = fixture.tab(0);
    tab.update(&mut fixture.cx, |tab, cx| {
        let shell = Shell::custom("Missing", r"C:\missing.exe");
        let launch = bex_term::Launch::new(shell, None);
        let session = Session::start(launch, Size::new(80, 24), Options::default(), || {});
        tab.attach(session, cx);
    });
    let started = std::time::Instant::now();
    while !tab.read_with(&fixture.cx, |tab, _| tab.has_ended()) {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(tab.read_with(&fixture.cx, |tab, _| matches!(
        tab.shell_status(),
        Status::Failed(_)
    )));
    tab.update(&mut fixture.cx, |tab, cx| tab.take_news(cx));
    fixture.settle();
    assert!(fixture.shows("terminal.message"));
    assert!(fixture.shows("terminal.restart"));
    let settings = fixture.cx.debug_bounds("terminal.settings");
    let settings = settings.expect("a button for Settings").center();
    fixture.cx.simulate_click(settings, Modifiers::default());
    fixture.settle();
    assert_eq!(fixture.count(), 3, "Settings is a tab");
    fixture.press("ctrl-w");
    fixture.press("ctrl-1");
    // No keys go anywhere, and Enter closes the tab.
    fixture.press("a");
    assert_eq!(fixture.count(), 2);
    fixture.press("enter");
    assert_eq!(fixture.count(), 1);
}

/// With the shell of the Mac: the engine starts that too.
#[cfg(unix)]
#[gpui::test]
fn a_shell_that_ends_says_so_and_enter_closes_the_tab(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(2, cx);
    let tab = fixture.tab(0);
    tab.update(&mut fixture.cx, |tab, cx| {
        let shell = Shell::custom("sh", "/bin/sh");
        let launch = bex_term::Launch {
            command: Some("echo bye; exit 3".into()),
            ..bex_term::Launch::new(shell, None)
        };
        let session = Session::start(launch, Size::new(80, 24), Options::default(), || {});
        tab.attach(session, cx);
    });
    let started = std::time::Instant::now();
    while !tab.read_with(&fixture.cx, |tab, _| tab.has_ended()) {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    tab.update(&mut fixture.cx, |tab, cx| tab.take_news(cx));
    fixture.settle();
    assert_eq!(
        tab.read_with(&fixture.cx, |tab, _| tab.shell_status()),
        Status::Exited(3)
    );
    assert!(fixture.shows("terminal.message"));
    // The output stays, and can be copied.
    fixture.drag((0, 0), (0, 3));
    fixture.press("ctrl-shift-c");
    assert_eq!(fixture.clipboard().as_deref(), Some("bye"));
    fixture.press("x");
    assert_eq!(fixture.count(), 2);
    fixture.press("enter");
    assert_eq!(fixture.count(), 1);
}

#[gpui::test]
fn a_running_command_is_asked_about(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    assert_eq!(fixture.asks_before_closing(), None);
    // The marks that shells print around prompts and commands.
    fixture.feed("\x1b]133;A\x07$ \x1b]133;B\x07");
    assert_eq!(fixture.asks_before_closing(), None);
    fixture.feed("\x1b]133;C\x07");
    assert!(fixture.asks_before_closing().is_some());
    fixture.feed("\x1b]133;D;0\x07\x1b]133;A\x07$ ");
    assert_eq!(fixture.asks_before_closing(), None);
}

/// PowerShell without PSReadLine says when it is done but not when it starts, and other shells say nothing.
#[gpui::test]
fn a_program_of_a_shell_that_tells_nothing_is_asked_about(cx: &mut TestAppContext) {
    static PROGRAMS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static LOOKS: AtomicUsize = AtomicUsize::new(0);
    let runs = |names: &[&str]| {
        *PROGRAMS.lock().unwrap() = names.iter().map(|name| (*name).to_owned()).collect();
    };
    let mut fixture = Fixture::new(1, cx);
    fixture.tab(0).update(&mut fixture.cx, |tab, _| {
        tab.running_programs = |_| {
            LOOKS.fetch_add(1, Ordering::SeqCst);
            let (answer, answered) = oneshot::channel();
            answer.send(PROGRAMS.lock().unwrap().clone()).ok();
            answered
        };
    });
    fixture.feed("\x1b]133;A\x07PS> ");
    fixture.wait(LONG_COMMAND);
    assert_eq!(fixture.asks_before_closing(), None);

    fixture.press("enter");
    runs(&["ping"]);
    fixture.wait(LONG_COMMAND);
    let message = fixture.asks_before_closing().expect("a question");
    assert!(message.contains("ping"), "{message}");

    // Nothing happens, and nothing is done.
    let before = LOOKS.load(Ordering::SeqCst);
    fixture.wait(Duration::from_secs(60));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before);

    // Its prompt says that it has ended.
    runs(&[]);
    fixture.feed("\r\n\x1b]133;D;0\x07\x1b]133;A\x07PS> ");
    fixture.wait(LONG_COMMAND);
    assert_eq!(fixture.asks_before_closing(), None);

    // One that tells is not looked at for a quick command.
    let before = LOOKS.load(Ordering::SeqCst);
    fixture.press("enter");
    fixture.feed("\r\n\x1b]133;C\x07");
    fixture.feed("done\r\n\x1b]133;D;0\x07\x1b]133;A\x07PS> ");
    fixture.wait(Duration::from_secs(5));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before);
    // And when it stops telling, it is.
    fixture.press("enter");
    runs(&["ping"]);
    fixture.wait(LONG_COMMAND);
    assert!(fixture.asks_before_closing().is_some());
    runs(&[]);
    fixture.feed("\r\n\x1b]133;D;0\x07\x1b]133;A\x07PS> ");
    fixture.wait(LOOK_AGAIN);
    assert_eq!(fixture.asks_before_closing(), None);

    // An editor in Linux: Windows doesn't know its name.
    fixture.feed("\x1b[?1049h");
    assert!(fixture.asks_before_closing().is_some());
    fixture.feed("\x1b[?1049l");
    assert_eq!(fixture.asks_before_closing(), None);
}

/// After `prompt $G` Command Prompt says nothing any more, and that a command runs is only guessed.
#[gpui::test]
fn a_program_of_a_silent_command_prompt_is_forgotten_when_it_ends(cx: &mut TestAppContext) {
    static PROGRAMS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static LOOKS: AtomicUsize = AtomicUsize::new(0);
    let mut fixture = Fixture::new(1, cx);
    let tab = fixture.tab(0);
    tab.update(&mut fixture.cx, |tab, _| {
        tab.shell = Some(Shell::custom("Command Prompt", "cmd.exe"));
        tab.running_programs = |_| {
            LOOKS.fetch_add(1, Ordering::SeqCst);
            let (answer, answered) = oneshot::channel();
            answer.send(PROGRAMS.lock().unwrap().clone()).ok();
            answered
        };
    });
    let programs = |fixture: &mut Fixture| tab.read_with(&fixture.cx, |tab, _| tab.programs.len());
    *PROGRAMS.lock().unwrap() = vec!["PING".into()];
    fixture.press("enter");
    fixture.feed("\x1b]133;C\x07"); // what the session guesses at Enter
    fixture.wait(LONG_COMMAND);
    assert_eq!(programs(&mut fixture), 1);
    PROGRAMS.lock().unwrap().clear();
    fixture.feed("\r\n>");
    fixture.wait(LOOK_AGAIN);
    assert_eq!(programs(&mut fixture), 0);

    // With Bex's own prompt a quick command is still over before anybody looks.
    fixture.feed("\x1b]133;A\x07C:\\>");
    let before = LOOKS.load(Ordering::SeqCst);
    fixture.press("enter");
    fixture.feed("\x1b]133;C\x07done\r\n\x1b]133;A\x07C:\\>");
    fixture.wait(Duration::from_secs(60));
    assert_eq!(LOOKS.load(Ordering::SeqCst), before);
    assert_eq!(fixture.asks_before_closing(), None);
}

#[gpui::test]
fn a_search_marks_and_counts(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.feed("apple\r\npear\r\napple pie\r\n");
    let tab = fixture.tab(0);
    fixture.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| tab.search(Some("apple"), window, cx));
    });
    fixture.until_note("2 of 2");
    tab.read_with(&fixture.cx, |tab, _| {
        assert_eq!(tab.screen.matches(0).next(), Some(0..5));
    });

    // The number follows the output, and the current match stays.
    fixture.feed("apple apple\r\n");
    fixture.wait(COUNT_AGAIN);
    fixture.until_note("2 of 4");
    fixture.wait(Duration::from_secs(60));
    assert!(
        tab.read_with(&fixture.cx, |tab, _| tab.counting.is_none()),
        "it counts although nothing happens"
    );

    // Also from none.
    fixture.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| tab.search(Some("cherry"), window, cx));
    });
    fixture.until_note("No matches");
    fixture.feed("cherry\r\n");
    fixture.wait(COUNT_AGAIN);
    fixture.until_note("1 match");
}

/// What is typed at the prompt must not run because somebody goes from match to match.
#[gpui::test]
fn enter_in_the_search_box_stays_there(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.feed("apple\r\napple\r\napple\r\n$ del important");
    fixture.press("ctrl-shift-f");
    // Without a word too.
    fixture.press("enter");
    fixture.cx.simulate_input("apple");
    fixture.settle();
    fixture.wait(Duration::from_millis(500));
    fixture.until_note("3 of 3");
    for (key, note) in [
        ("enter", "2 of 3"),
        ("f3", "1 of 3"),
        ("shift-enter", "2 of 3"),
        ("shift-f3", "3 of 3"),
        ("up", "2 of 3"),
        ("down", "3 of 3"),
    ] {
        fixture.press(key);
        fixture.until_note(note);
    }
    assert_eq!(fixture.typed(), "");

    // The same keys in the terminal, but not Enter.
    let tab = fixture.tab(0);
    fixture
        .cx
        .update(|window, cx| window.focus(&tab.read(cx).focus.clone(), cx));
    fixture.press("f3");
    fixture.until_note("2 of 3");
    fixture.press("shift-f3");
    fixture.until_note("3 of 3");
    assert_eq!(fixture.typed(), "");
    fixture.press("enter");
    assert_eq!(fixture.typed(), "\r");
}

#[gpui::test]
fn words_in_the_address_bar_open_terminals(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(1, cx);
    fixture.cx.read(|cx| {
        let place = Location::parse(r"C:\code\a.zip\inside").expect("a place");
        let request = request_for_address("CMD.exe", Some(&place), cx).expect("a terminal");
        assert_eq!(request.location, Location::parse(r"C:\code").ok());
        assert_eq!(request.state, Some(json!({ "shell": "cmd" })));
        assert!(
            request_for_address("wsl", None, cx).is_none(),
            "it isn't installed"
        );
        assert!(request_for_address("cmdkey", None, cx).is_none());
        assert!(
            request_for_address("bash", None, cx).is_none(),
            "then it is a program like any other"
        );
    });
    fixture.cx.update(|_, cx| {
        let git = Shell::custom("Git Bash", r"D:\Git\bin\bash.exe");
        let id = git.id.clone();
        shells::set(vec![Shell::custom("PowerShell", "pwsh.exe"), git], cx);
        let request = request_for_address("bash", None, cx).expect("a terminal");
        assert_eq!(request.state, Some(json!({ "shell": id })));
    });
}
