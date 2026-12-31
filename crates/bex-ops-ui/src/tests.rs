//! The whole way from a button to the files and back, in a simulated window over a real folder.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use bex_core::{Backends, Location, NameRef};
use bex_ops::{Engine, JobKind, Request, Setup, Source};
use bex_platform::Services;
use bex_ui::{Theme, ThemeChoice};
use bex_workbench::{WindowRequest, open_window};
use gpui::{AnyWindowHandle, App, Modifiers, TestAppContext, VisualTestContext, Window, px, size};

use crate::{demo, model, model::SKEW};

#[cfg(unix)] // a folder that refuses is made with Unix permissions
mod administrator;
mod in_use;

struct Fixture {
    cx: VisualTestContext,
    folder: tempfile::TempDir,
}

fn location(path: &Path) -> Location {
    Location::parse(&path.to_string_lossy()).expect("an absolute path")
}

/// How long another undo doesn't count after one that can't be done.
const READING: Duration = Duration::from_millis(400);

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        Self::with(cx, |_| {})
    }

    fn with(cx: &mut TestAppContext, change: impl FnOnce(&mut Services)) -> Self {
        SKEW.set(Duration::ZERO);
        let folder = tempfile::tempdir().expect("a folder");
        cx.update(|cx| {
            Theme::init(ThemeChoice::Light, cx);
            bex_workbench::init(cx);
            let mut services = Services::fallback();
            change(&mut services);
            let backends = Backends::new();
            bex_platform::register_disks(&backends);
            let mut setup = Setup::new(backends.clone(), &services, None);
            setup.reading = READING;
            let engine = Engine::new(setup);
            crate::init(&services, &engine, cx);
            demo::init_inside(folder.path(), &backends, cx);
        });
        let opening = cx.update(|cx| open_window(WindowRequest::default(), cx));
        cx.run_until_parked();
        let window = cx
            .foreground_executor()
            .block_on(opening)
            .expect("the window opens");
        let handle: AnyWindowHandle = window.into();
        let mut cx = VisualTestContext::from_window(handle, cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1440.), px(900.)));
        let mut fixture = Self { cx, folder };
        fixture.settle();
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// A file with this text, changed this many minutes ago.
    fn file(&self, name: &str, text: &str, minutes: u64) -> PathBuf {
        let at = self.path(name);
        fs::create_dir_all(at.parent().expect("a folder")).expect("make a folder");
        fs::write(&at, text).expect("write");
        let date = std::time::SystemTime::now() - Duration::from_secs(minutes * 60);
        let file = fs::File::options().write(true).open(&at).expect("open");
        file.set_modified(date).expect("set the date");
        at
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn settle(&mut self) {
        for _ in 0..200 {
            self.cx.run_until_parked();
            if !self.cx.platform_window().simulate_scheduled_frame() {
                return;
            }
            self.cx.scheduler().advance_clock(Duration::from_millis(16));
        }
        panic!("the window never comes to rest");
    }

    /// Lets the jobs go on until they are over or ask something.
    fn work(&mut self) {
        let engine = self.cx.update(|_, cx| crate::engine(cx)).expect("init");
        assert!(engine.wait_idle(Duration::from_secs(20)), "a job hangs");
        self.refresh();
    }

    fn refresh(&mut self) {
        self.cx.update(|_, cx| {
            let operations = model::get(cx).expect("init");
            operations.update(cx, |operations, cx| operations.follow(cx));
        });
        self.settle();
    }

    /// Time goes by.
    fn later(&mut self, time: Duration) {
        SKEW.set(SKEW.get() + time);
        self.cx.scheduler().advance_clock(time);
        self.settle();
        self.refresh();
    }

    /// The person has seen the dialog that came by itself.
    fn notice_it(&mut self) {
        self.later(Duration::from_secs(1));
    }

    fn act(&mut self, act: impl FnOnce(&mut Window, &mut App)) {
        self.cx.update(act);
        self.settle();
    }

    fn copy(&mut self, names: &[&str], to: &str) {
        let items: Vec<Source> = names
            .iter()
            .map(|name| location(&self.path(name)).into())
            .collect();
        let to = location(&self.path(to));
        self.act(|window, cx| {
            crate::copy(items, to, window, cx);
        });
        self.work();
    }

    fn move_to(&mut self, names: &[&str], to: &str) {
        let items = names
            .iter()
            .map(|name| location(&self.path(name)).into())
            .collect();
        let to = location(&self.path(to));
        self.act(|window, cx| {
            crate::move_to(items, to, window, cx);
        });
        self.work();
    }

    fn engine(&mut self) -> Engine {
        self.cx.update(|_, cx| crate::engine(cx)).expect("init")
    }

    /// A job that runs until the returned sender is dropped.
    fn run_for_long(&mut self) -> std::sync::mpsc::Sender<()> {
        let (stop, stopped) = std::sync::mpsc::channel();
        self.engine()
            .run(JobKind::Extract, Vec::new(), None, move |job| {
                while !job.ctl().is_cancelled()
                    && stopped.recv_timeout(Duration::from_millis(5))
                        == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {}
                Ok(())
            });
        self.refresh();
        stop
    }

    fn shown(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    fn click(&mut self, id: &'static str) {
        let bounds = self
            .cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} is not on the screen"));
        self.cx
            .simulate_click(bounds.center(), Modifiers::default());
        self.settle();
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn notice(&mut self) -> Option<String> {
        self.cx.update(|window, cx| {
            let id = window.window_handle().window_id();
            let operations = model::get(cx)?;
            let notice = operations.read(cx).notice_in(id)?;
            Some(notice.text.to_string())
        })
    }

    fn lines(&mut self) -> Vec<String> {
        self.cx.update(|_, cx| {
            let operations = model::get(cx).expect("init").read(cx);
            operations
                .rows()
                .map(|row| format!("{}: {}", row.title(), row.second_line(&operations.words)))
                .collect()
        })
    }
}

fn three_conflicts(fixture: &Fixture) {
    fixture.file("in/newer.txt", "new", 10);
    fixture.file("out/newer.txt", "old", 100);
    fixture.file("in/older.txt", "new", 100);
    fixture.file("out/older.txt", "old", 10);
    fixture.file("in/free.txt", "new", 1);
}

const ALL: [&str; 3] = ["in/newer.txt", "in/older.txt", "in/free.txt"];

#[gpui::test]
fn a_short_copy_only_leaves_a_line_with_undo(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    fixture.copy(&["in/a.txt"], "out");
    assert_eq!(fixture.read("out/a.txt"), "a");
    assert_eq!(fixture.notice().as_deref(), Some("Copied a.txt"));
    assert!(!fixture.shown("operations"), "no flyout for that");
    assert!(!fixture.shown("status.operations"));

    fixture.later(Duration::from_secs(9));
    assert_eq!(fixture.notice(), None);
    let waits = fixture.cx.update(|_, cx| {
        let operations = model::get(cx).expect("init");
        operations.read(cx).is_waiting_for_time()
    });
    assert!(!waits, "an idle Bex has no timer");
}

#[gpui::test]
fn a_conflict_is_asked_with_safe_choices(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&ALL, "out");
    assert!(fixture.shown("dialog.conflict"));
    assert_eq!(
        fixture.read("out/free.txt"),
        "new",
        "what is free goes first"
    );
    assert_eq!(
        fixture.read("out/newer.txt"),
        "old",
        "nothing before the answer"
    );

    fixture.click("dialog.primary");
    fixture.work();
    assert!(!fixture.shown("dialog.conflict"));
    assert_eq!(fixture.read("out/newer.txt"), "new");
    assert_eq!(
        fixture.read("out/older.txt"),
        "old",
        "an older file never replaces"
    );
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Copied 2 items, skipped 1. Undo won't bring back the file it replaced."),
        "it doesn't say that all three were copied"
    );
}

#[gpui::test]
fn the_table_has_straight_columns(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "new", 10);
    fixture.file("out/a.txt", "old", 100);
    let long = "a much longer name than the other one has.txt";
    fixture.file(&format!("in/{long}"), "new", 10);
    fixture.file(&format!("out/{long}"), "old", 100);
    fixture.copy(&["in/a.txt", &format!("in/{long}")], "out");
    let mut left = |id| fixture.cx.debug_bounds(id).expect("a row").left();
    assert_eq!(
        left("conflict.row:0.choice"),
        left("conflict.row:1.choice"),
        "whatever the names are"
    );
}

#[gpui::test]
fn esc_puts_the_question_off(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&ALL, "out");
    fixture.notice_it();
    fixture.keys("escape");
    assert!(!fixture.shown("dialog.conflict"));
    assert!(
        fixture.shown("operations"),
        "it says where the question went"
    );
    assert_eq!(
        fixture.lines(),
        [format!(
            "Copying 3 items to {}: Waiting for your choice on 2 files",
            crate::text::place(&location(&fixture.path("out")))
        )]
    );
    // An open flyout costs nothing while the job waits for an answer.
    fixture.later(Duration::from_secs(5));
    assert!(fixture.shown("operations"));
    let timer = fixture.cx.update(|_, cx| {
        let operations = model::get(cx).expect("init");
        operations.read(cx).is_waiting_for_time()
    });
    assert!(!timer, "nothing changes by itself");
    fixture.click("operations.item:0.choose");
    assert!(fixture.shown("dialog.conflict"));
    fixture.click("conflict.all.keepboth");
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(fixture.read("out/newer.txt"), "old");
    assert_eq!(fixture.read("out/newer (2).txt"), "new");
    assert_eq!(fixture.read("out/older (2).txt"), "new");
}

#[gpui::test]
fn keys_that_were_meant_for_the_list_answer_nothing(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&ALL, "out");
    assert!(fixture.shown("dialog.conflict"));
    // Somebody is typing to find a file, and Enter opens it.
    fixture.keys("n e w e r enter");
    assert!(fixture.shown("dialog.conflict"));
    fixture.later(Duration::from_millis(300));
    fixture.keys("escape");
    assert!(fixture.shown("dialog.conflict"), "nobody can have read it");
    // Slowly, looking at the keys. The first of them is a command.
    for key in ["ctrl-l", "c", ":", "a", "space", "b", "space", "enter"] {
        fixture.later(Duration::from_millis(1500));
        fixture.keys(key);
        assert!(fixture.shown("dialog.conflict"), "{key}");
    }
    assert_eq!(fixture.read("out/newer.txt"), "old");

    fixture.later(Duration::from_secs(3));
    fixture.keys("enter");
    fixture.work();
    assert!(!fixture.shown("dialog.conflict"));
    assert_eq!(fixture.read("out/newer.txt"), "new");
}

#[gpui::test]
fn whoever_uses_the_question_has_seen_it(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&ALL, "out");
    fixture.keys("a");
    fixture.click("conflict.all.keepboth");
    // Past "Replace older files" and the two choices, to "Continue".
    fixture.keys("tab tab tab tab enter");
    fixture.work();
    assert!(!fixture.shown("dialog.conflict"));
    assert_eq!(fixture.read("out/newer (2).txt"), "new");
}

#[gpui::test]
fn a_question_waits_while_somebody_writes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.keys("ctrl-l");
    let is_writing = |fixture: &mut Fixture| {
        fixture.cx.update(|window, _| {
            let stack = window.context_stack();
            stack
                .iter()
                .any(|at| at.contains(bex_workbench::context::TEXT_FIELD))
        })
    };
    assert!(is_writing(&mut fixture), "the address is a text now");
    fixture.copy(&ALL, "out");
    assert!(!fixture.shown("dialog.conflict"));
    assert!(fixture.shown("operations"), "it is not kept a secret");
    assert!(is_writing(&mut fixture), "the keyboard stays where it is");
    fixture.keys("escape");
    fixture.notice_it();
    assert!(
        !fixture.shown("dialog.conflict"),
        "and it doesn't come up later either"
    );

    // Whoever asks for it wants to answer it at once.
    fixture.click("operations.item:0.choose");
    fixture.keys("enter");
    fixture.work();
    assert_eq!(fixture.read("out/newer.txt"), "new");
}

#[gpui::test]
fn what_was_put_off_is_not_asked_again(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    fixture.copy(&["in/x.txt", "in/a.txt", "in/y.txt"], "out");
    assert!(fixture.shown("dialog.problems"));
    fixture.click("dialog.cancel");
    assert!(!fixture.shown("dialog.problems"), "Decide later");
    fixture.copy(&["in/a.txt"], "in");
    assert!(!fixture.shown("dialog.problems"), "something else happened");

    // One of the two is answered, and the other one stays in the list.
    fixture.click("operations.item:0.choose");
    assert!(fixture.shown("dialog.problems"));
    fixture.click("problems.row:0.skip");
    fixture.work();
    assert!(fixture.shown("dialog.problems"));
    // The button that was pressed is gone, and the keyboard is still in the dialog.
    fixture.keys("escape");
    assert!(!fixture.shown("dialog.problems"));
    fixture.refresh();
    assert!(!fixture.shown("dialog.problems"));
}

#[gpui::test]
fn a_list_of_problems_is_answered_with_one_key(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fs::create_dir_all(fixture.path("out")).expect("out");
    fixture.copy(&["in/x.txt", "in/y.txt", "in/z.txt"], "out");
    fixture.notice_it();
    fixture.click("problems.row:1.skip");
    fixture.work();
    fixture.keys("enter");
    fixture.work();
    assert!(fixture.shown("dialog.problems"), "one is left");
    fixture.keys("enter");
    fixture.work();
    assert!(!fixture.shown("dialog.problems"));
    assert_eq!(fixture.notice().as_deref(), Some("Skipped 3 items"));
}

#[gpui::test]
fn the_problems_come_after_the_names(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&["in/newer.txt", "in/missing.txt"], "out");
    assert!(fixture.shown("dialog.conflict"));
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(fixture.read("out/newer.txt"), "new");
    assert!(
        fixture.shown("dialog.problems"),
        "nobody has seen this question yet"
    );
}

#[gpui::test]
fn enter_answers_and_down_changes_a_choice(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&ALL, "out");
    fixture.notice_it();
    // From Continue back to the choice of the last row, which says Skip: one up is Replace.
    fixture.keys("shift-tab up");
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(fixture.read("out/older.txt"), "new");
}

#[gpui::test]
fn cancelling_keeps_what_was_copied(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&ALL, "out");
    fixture.click("dialog.cancel");
    fixture.work();
    assert_eq!(fixture.read("out/newer.txt"), "old");
    assert_eq!(fixture.read("out/free.txt"), "new");
    assert!(!fixture.shown("dialog.conflict"));
}

#[gpui::test]
fn undo_and_redo_say_what_they_did(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    let (item, to) = (
        location(&fixture.path("in/a.txt")),
        location(&fixture.path("out")),
    );
    fixture.act(|window, cx| {
        crate::move_to(vec![item.into()], to, window, cx);
    });
    fixture.work();
    assert_eq!(fixture.notice().as_deref(), Some("Moved a.txt"));
    fixture.click("status.notice.action");
    fixture.work();
    assert_eq!(fixture.read("in/a.txt"), "a");
    assert_eq!(fixture.notice().as_deref(), Some("Undid move of a.txt"));
    fixture.act(|window, cx| {
        assert!(crate::redo(window, cx));
    });
    fixture.work();
    assert_eq!(fixture.read("out/a.txt"), "a");
    assert_eq!(fixture.notice().as_deref(), Some("Redid move of a.txt"));

    fixture.file("out/a.txt", "changed", 0);
    fixture.act(|window, cx| {
        assert!(crate::undo(window, cx));
    });
    fixture.work();
    assert_eq!(
        fixture.read("out/a.txt"),
        "changed",
        "nothing is undone then"
    );
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Can't undo the move. “a.txt” has changed since.")
    );
}

#[gpui::test]
fn undo_never_reaches_past_a_copy_that_replaced(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/plan.txt", "new", 1);
    fixture.file("out/plan.txt", "old", 100);
    let old = location(&fixture.file("elsewhere/old.txt", "o", 1));
    fixture.act(|window, cx| {
        crate::rename(old.into(), "new.txt".into(), window, cx);
    });
    fixture.work();
    fixture.copy(&["in/plan.txt"], "out");
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Copied plan.txt. It replaced 1 file, which can't be brought back.")
    );
    assert!(!fixture.shown("status.notice.action"), "no Undo");

    let says = Some("Can't undo the copy. The file it replaced is gone.");
    fixture.act(|window, cx| {
        assert!(crate::undo(window, cx));
    });
    fixture.work();
    assert_eq!(fixture.notice().as_deref(), says);
    assert!(
        !fixture.shown("status.operations"),
        "it isn't a problem to look at"
    );
    // The second of two quick ones.
    fixture.act(|window, cx| {
        assert!(!crate::undo(window, cx));
    });
    fixture.work();
    assert_eq!(fixture.notice().as_deref(), says);
    assert_eq!(fixture.read("elsewhere/new.txt"), "o");
    assert_eq!(fixture.read("out/plan.txt"), "new");

    std::thread::sleep(READING * 2);
    fixture.act(|window, cx| {
        assert!(crate::undo(window, cx));
    });
    fixture.work();
    assert_eq!(fixture.read("elsewhere/old.txt"), "o");
    assert_eq!(fixture.notice().as_deref(), Some("Undid rename of old.txt"));
}

#[gpui::test]
fn an_undo_says_what_it_leaves(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.move_to(&ALL, "out");
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Moved 2 items, skipped 1. Undo won't bring back the file it replaced.")
    );
    fixture.act(|window, cx| {
        assert!(crate::undo(window, cx));
    });
    fixture.work();
    assert_eq!(fixture.read("in/free.txt"), "new");
    assert_eq!(fixture.read("in/newer.txt"), "new", "it goes back");
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Undid move of 2 items. The file it replaced can't be brought back.")
    );
}

#[gpui::test]
fn a_job_that_nobody_followed_is_told_about(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    let finished = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = finished.clone();
    fixture.act(move |_, cx| {
        let operations = crate::operations(cx).expect("init");
        cx.subscribe(&operations, move |_, event, _| {
            if matches!(event, crate::OperationsEvent::Finished { .. }) {
                count.set(count.get() + 1);
            }
        })
        .detach();
    });
    let request = Request::copy(
        [location(&fixture.path("in/a.txt"))],
        location(&fixture.path("out")),
    );
    let job = fixture.engine().start(request);
    // Over before the main thread hears of it.
    job.wait();
    fixture.refresh();
    assert_eq!(fixture.notice().as_deref(), Some("Copied a.txt"));
    assert_eq!(finished.get(), 1);
    fixture.act(move |window, cx| crate::follow(&job, window, cx));
    fixture.refresh();
    assert_eq!(finished.get(), 1, "once is enough");
}

#[gpui::test]
fn without_a_recycle_bin_there_is_one_question(cx: &mut TestAppContext) {
    // The stand-in for Windows has no Recycle Bin anywhere.
    let mut fixture = Fixture::new(cx);
    let files = ["in/a.txt", "in/b.txt", "in/c.txt"];
    for file in files {
        fixture.file(file, "x", 1);
    }
    let items: Vec<Source> = files
        .iter()
        .map(|file| location(&fixture.path(file)).into())
        .collect();
    let delete = |fixture: &mut Fixture| {
        let items = items.clone();
        fixture.act(|window, cx| {
            crate::delete(items, crate::Deletion::ToRecycleBin, window, cx);
        });
        fixture.work();
    };
    delete(&mut fixture);
    assert!(fixture.shown("dialog.delete"));
    assert!(!fixture.shown("dialog.problems"));
    fixture.notice_it();
    fixture.keys("enter");
    fixture.work();
    assert!(!fixture.shown("dialog.delete"));
    for file in files {
        assert_eq!(fixture.read(file), "x", "Enter alone must not lose data");
    }
    assert_eq!(fixture.notice(), None, "it is as if nobody had asked");

    delete(&mut fixture);
    fixture.click("dialog.primary");
    fixture.work();
    assert!(!fixture.shown("dialog.delete"));
    for file in files {
        assert!(!fixture.path(file).exists());
    }
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Deleted 3 items permanently")
    );
}

/// A tab that hides a part of what is deleted has that said, and never without a question.
#[gpui::test]
fn what_a_tab_warns_of_is_in_the_one_question(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    for how in [crate::Deletion::ToRecycleBin, crate::Deletion::Permanent] {
        fixture.file("in/a.txt", "x", 1);
        let items = vec![Source::from(location(&fixture.path("in/a.txt")))];
        fixture.act(|window, cx| {
            let warning = Some("The filter hides it.".into());
            crate::actions::delete_after_warning(items, how, warning, window, cx);
        });
        fixture.work();
        assert!(fixture.shown("dialog.delete"));
        fixture.keys("enter");
        fixture.work();
        assert!(!fixture.shown("dialog.delete"));
        assert_eq!(fixture.read("in/a.txt"), "x", "Enter alone is Cancel");
    }
}

#[gpui::test]
fn undoing_a_copy_without_a_recycle_bin_asks_first(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    fixture.copy(&["in/a.txt"], "out");
    fixture.click("status.notice.action");
    fixture.work();
    assert!(fixture.shown("dialog.delete"));
    fixture.click("dialog.cancel");
    fixture.work();
    assert_eq!(fixture.read("out/a.txt"), "a");
    fixture.act(|window, cx| {
        assert!(crate::undo(window, cx), "it can still be undone");
    });
    fixture.work();
    fixture.click("dialog.primary");
    fixture.work();
    assert!(!fixture.path("out/a.txt").exists());
    assert_eq!(fixture.notice().as_deref(), Some("Undid copy of a.txt"));
}

#[gpui::test]
fn closing_can_wait_for_what_runs(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    let running = fixture.run_for_long();
    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    assert!(fixture.shown("dialog.closewindow"));
    fixture.keys("escape");
    assert_eq!(fixture.notice(), None, "Keep Bex open");

    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    fixture.keys("enter");
    assert!(!fixture.shown("dialog.closewindow"));
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Bex closes when this is done.")
    );
    fixture.click("status.notice.action");
    assert_eq!(fixture.notice(), None, "somebody has thought better of it");

    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    fixture.click("dialog.primary");
    drop(running);
    let engine = fixture.engine();
    assert!(engine.wait_idle(Duration::from_secs(20)));
    fixture.cx.update(|_, cx| {
        let operations = model::get(cx).expect("init");
        operations.update(cx, |operations, cx| operations.follow(cx));
    });
    let app: TestAppContext = (*fixture.cx).clone();
    app.run_until_parked();
    assert!(app.update(|cx| cx.windows().is_empty()));
}

#[gpui::test]
fn a_restart_asks_about_what_runs_also_with_another_window(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    let running = fixture.run_for_long();
    let other = |cx: &mut App| open_window(WindowRequest::default(), cx);
    fixture.cx.update(|_, cx| other(cx)).detach();
    fixture.settle();
    assert_eq!(fixture.cx.windows().len(), 2);
    fixture.cx.update(|_, cx| bex_workbench::restart(cx));
    fixture.settle();
    assert!(fixture.shown("dialog.closewindow"));
    fixture.keys("escape");
    assert_eq!(fixture.cx.windows().len(), 2);
    drop(running);
}

#[gpui::test]
fn closing_can_cancel_what_runs(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    let _running = fixture.run_for_long();
    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    fixture.keys("tab");
    let app: TestAppContext = (*fixture.cx).clone();
    fixture.cx.simulate_keystrokes("enter");
    app.run_until_parked();
    assert!(app.update(|cx| cx.windows().is_empty()));
}

#[gpui::test]
fn deleting_for_good_asks_and_starts_on_cancel(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    let item = location(&fixture.path("in/a.txt"));
    let delete = |fixture: &mut Fixture| {
        let item = item.clone();
        fixture.act(|window, cx| {
            crate::delete(vec![item.into()], crate::Deletion::Permanent, window, cx);
        });
    };
    delete(&mut fixture);
    assert!(fixture.shown("dialog.delete"));
    fixture.keys("enter");
    fixture.work();
    assert_eq!(
        fixture.read("in/a.txt"),
        "a",
        "Enter alone must not lose data"
    );
    delete(&mut fixture);
    fixture.click("dialog.primary");
    fixture.work();
    assert!(!fixture.path("in/a.txt").exists());
}

#[gpui::test]
fn skipping_everything_is_not_called_copying(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    three_conflicts(&fixture);
    fixture.copy(&["in/newer.txt", "in/older.txt"], "out");
    fixture.click("conflict.all.skip");
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(fixture.read("out/newer.txt"), "old");
    assert_eq!(fixture.notice().as_deref(), Some("Skipped 2 items"));
}

#[gpui::test]
fn a_full_disk_says_how_much_is_missing(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    let at = fixture.file("in/big.iso", &"x".repeat(1_700_000), 1);
    let to = Location::parse(demo::SMALL_DISK).expect("a place");
    fixture.act(|window, cx| {
        crate::copy(vec![location(&at).into()], to, window, cx);
    });
    fixture.work();
    assert!(fixture.shown("dialog.problems"));
    let questions = fixture.engine().jobs()[0].questions();
    assert_eq!(questions.len(), 1);
    let bex_ops::Ask::Problem(problem) = &questions[0].ask else {
        panic!("a problem, not a conflict");
    };
    assert_eq!(
        (problem.kind, problem.needs),
        (bex_ops::ProblemKind::DiskFull, 1_700_000)
    );
    // "Cancel copy" ends it, and nothing half stays behind.
    fixture.click("dialog.secondary");
    fixture.work();
    assert!(!fixture.shown("dialog.problems"));
}

#[gpui::test]
fn what_is_gone_is_a_problem_with_one_button(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    fixture.copy(&["in/a.txt", "in/missing.txt"], "out");
    assert!(fixture.shown("dialog.problems"));
    assert_eq!(fixture.read("out/a.txt"), "a", "the rest goes on");
    fixture.click("dialog.primary");
    fixture.work();
    assert!(!fixture.shown("dialog.problems"));
    assert!(fixture.notice().is_some());
}

#[gpui::test]
fn cut_files_move_once(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/a.txt", "a", 1);
    fs::create_dir_all(fixture.path("out")).expect("out");
    let item = location(&fixture.path("in/a.txt"));
    let to = location(&fixture.path("out"));
    let cut = item.clone();
    fixture.act(|window, cx| {
        assert!(crate::cut_to_clipboard(&[item], window, cx));
    });
    assert!(fixture.cx.update(|_, cx| crate::is_cut(&cut, cx)));
    fixture.act(|window, cx| crate::paste(to, window, cx));
    fixture.settle();
    fixture.work();
    fixture.settle();
    assert_eq!(fixture.read("out/a.txt"), "a");
    assert!(!fixture.path("in/a.txt").exists());
    assert!(
        !fixture.cx.update(|_, cx| crate::can_paste(cx)),
        "the clipboard lets go of them"
    );
}

#[gpui::test]
fn another_extension_is_asked_about(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    fixture.file("in/notes.txt", "n", 1);
    let item = location(&fixture.path("in/notes.txt"));
    let rename = |fixture: &mut Fixture| {
        let item = item.clone();
        fixture.act(|window, cx| {
            let name = NameRef::new("diary.md").to_name();
            crate::rename(item.into(), name, window, cx);
        });
    };
    rename(&mut fixture);
    assert!(fixture.shown("dialog.extension"));
    fixture.click("dialog.cancel");
    fixture.work();
    assert_eq!(fixture.read("in/notes.txt"), "n");
    rename(&mut fixture);
    fixture.click("dialog.secondary");
    fixture.work();
    assert_eq!(fixture.read("in/diary.txt"), "n", "Keep .txt");
}

#[gpui::test]
fn the_flyout_opens_by_itself_once(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    let _running = fixture.run_for_long();
    assert!(
        !fixture.shown("status.operations"),
        "not in the first moment"
    );
    fixture.later(Duration::from_millis(700));
    assert!(fixture.cx.debug_bounds("status.operations").is_some());
    assert!(!fixture.shown("operations"));
}

#[gpui::test]
fn the_flyout_is_complete_in_its_first_frame_after_a_click(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx);
    let _running = fixture.run_for_long();
    fixture.later(Duration::from_millis(700));
    let button = fixture
        .cx
        .debug_bounds("status.operations")
        .expect("something runs");
    fixture
        .cx
        .simulate_click(button.center(), Modifiers::default());
    fixture.cx.run_until_parked();
    fixture.cx.platform_window().simulate_scheduled_frame();
    let first = fixture.cx.debug_bounds("operations").expect("it is there");
    // One more is allowed, for what was measured in the first.
    let mut more = 0;
    while fixture.cx.platform_window().frame_scheduled() {
        more += 1;
        assert!(more < 2, "it is animated");
        fixture.cx.platform_window().simulate_scheduled_frame();
        fixture.cx.run_until_parked();
    }
    fixture.settle();
    assert_eq!(fixture.cx.debug_bounds("operations"), Some(first));
}
