use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use bex_ui::{IconName, IconSource, Theme};
use bex_workbench::{
    TabEvent, TabItem, TabKind, TabRequest, TabSelection, WindowRequest, open_window,
    register_tab_kind,
};
use gpui::{
    EventEmitter, Focusable, InteractiveElement as _, IntoElement, Modifiers, Render, Styled as _,
    TestAppContext, TestBackgroundExecutorExt as _, VisualTestContext, div, px, size,
};

use super::*;

#[test]
fn why_it_was_not_saved() {
    let says = |kind, place: &str, programs: &[&str]| {
        let programs: Vec<_> = programs
            .iter()
            .map(|name| Program {
                name: (*name).into(),
                id: 1,
                can_close: true,
                holds: bex_core::LocalPath::parse(r"C:\a.mp3").unwrap(),
            })
            .collect();
        let place = Location::parse(place).unwrap();
        sentence(&Error::new(kind), "a.mp3", &place, &programs).unwrap()
    };
    assert_eq!(
        says(ErrorKind::InUse, r"C:\a.mp3", &["Player"]),
        "“a.mp3” is open in Player."
    );
    assert_eq!(
        says(ErrorKind::InUse, r"C:\a.mp3", &[]),
        "“a.mp3” is open in another program."
    );
    assert_eq!(
        says(ErrorKind::Offline, r"\\nas\music\a.mp3", &[]),
        "The connection to nas was lost."
    );
}

type Selected = Rc<RefCell<Option<SelectedItem>>>;

/// A tab whose selection the test makes.
struct Tab {
    selected: Selected,
    focus: FocusHandle,
}

impl EventEmitter<TabEvent> for Tab {}

impl Focusable for Tab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Tab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().track_focus(&self.focus)
    }
}

impl TabItem for Tab {
    fn kind(&self) -> &'static str {
        "test"
    }

    fn title(&self, _: &App) -> SharedString {
        "Tab".into()
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Folder.into()
    }

    fn has_preview_pane(&self) -> bool {
        true
    }

    fn selection(&self, _: &App) -> TabSelection {
        let item = self.selected.borrow().clone();
        let items: Vec<_> = item.clone().into_iter().collect();
        TabSelection::new(item, true, items.len(), move || items.clone())
    }
}

struct Fixture {
    folder: tempfile::TempDir,
    selected: Selected,
    previews: Entity<Previews>,
    cx: VisualTestContext,
}

fn item(path: &Path) -> SelectedItem {
    let name = path.file_name().unwrap().to_str().unwrap();
    SelectedItem {
        location: bex_core::LocalPath::from_path(path).unwrap().into(),
        entry: bex_core::Entry::file(name, fs::metadata(path).unwrap().len()),
    }
}

fn fixture(files: &[(&str, &[u8])], cx: &mut TestAppContext) -> Fixture {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        fs::write(folder.path().join(name), bytes).unwrap();
    }
    let selected = Selected::default();
    cx.update(|cx| {
        Theme::init(bex_ui::ThemeChoice::Light, cx);
        bex_workbench::init(cx);
        let backends = bex_core::Backends::new();
        backends.register(bex_core::location::Scheme::Local, |_, _| {
            let root = bex_core::LocalPath::from_path(Path::new("/")).unwrap();
            Ok(std::sync::Arc::new(bex_platform::LocalBackend::new(
                root.root(),
            )))
        });
        let environment = crate::Environment {
            backends,
            services: bex_platform::Services::fallback(),
        };
        crate::init(environment, cx);
        let selected = selected.clone();
        register_tab_kind(
            TabKind::new("test", 0, move |_, _, _, cx| {
                let selected = selected.clone();
                Ok(cx.new(|cx| Tab {
                    selected,
                    focus: cx.focus_handle(),
                }))
            }),
            cx,
        );
        ShellLayout::update(cx, |layout| layout.preview = true);
    });
    let request = WindowRequest {
        tabs: vec![TabRequest::new("test")],
        ..Default::default()
    };
    let opening = cx.update(|cx| open_window(request, cx));
    cx.run_until_parked();
    let window = cx.foreground_executor().block_on(opening).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    let previews = cx.update(|window, cx| {
        window.activate_window();
        Previews::of_window(window, cx).unwrap()
    });
    let mut fixture = Fixture {
        folder,
        selected,
        previews,
        cx,
    };
    fixture.select(files[0].0);
    fixture
}

impl Fixture {
    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap()
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    /// Files are read on real threads, so this waits for them.
    fn until(&mut self, what: &str, mut is_so: impl FnMut(&mut Self) -> bool) {
        for _ in 0..500 {
            self.draw();
            if is_so(self) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (state, card) = self.previews.read_with(&self.cx, |previews, _| {
            let view = previews.view();
            let card = match view.preview {
                Some(Preview::Card(card)) => format!("{:?}", card.info),
                other => format!("{}", other.is_some()),
            };
            (view.state, card)
        });
        panic!("never happens: {what}, {state:?}, {card}");
    }

    fn select(&mut self, name: &str) {
        *self.selected.borrow_mut() = Some(item(&self.path(name)));
        self.previews
            .update(&mut self.cx, |previews, cx| previews.follow(cx));
        self.draw();
    }

    fn has(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    fn click(&mut self, id: &'static str) {
        self.until(id, |f| f.has(id));
        let bounds = self.cx.debug_bounds(id).unwrap();
        self.cx
            .simulate_click(bounds.center(), Modifiers::default());
        self.draw();
    }

    fn edit(&mut self) {
        self.until("nothing of a file before is left", |f| !f.is_resting());
        self.click("preview.edit");
        self.until("the text can be edited", |f| f.has("textedit.text"));
    }

    /// Whether the text that was saved is still there in the place of a preview.
    fn is_resting(&self) -> bool {
        self.previews
            .read_with(&self.cx, |it, _| it.written_text().is_some())
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    fn is_open(&self) -> bool {
        self.previews
            .read_with(&self.cx, |previews, _| previews.forms.open.is_some())
    }

    fn until_closed(&mut self) {
        self.until("the form closes", |f| !f.is_open());
    }

    fn shown(&self) -> Option<String> {
        self.previews.read_with(&self.cx, |previews, _| {
            Some(previews.item()?.entry.name.display().into_owned())
        })
    }
}

#[gpui::test]
fn a_text_is_changed_and_saved(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"\xEF\xBB\xBFone\r\ntwo\n")], cx);
    f.edit();
    assert!(!f.has("preview.edit"), "one is enough");
    f.keys("down end x enter y");
    assert!(f.has("textedit.state"));
    f.keys("ctrl-s");
    f.until_closed();
    assert_eq!(f.bytes("a.txt"), b"\xEF\xBB\xBFone\r\ntwox\ny\n");
    f.until("the pencil is back", |f| f.has("preview.edit"));
}

#[gpui::test]
fn the_keyboard_goes_back_to_where_it_was(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"one"), ("b.txt", b"two")], cx);
    let workbench = f.cx.update(|window, cx| Workbench::of(window, cx).unwrap());
    let pane = |f: &mut Fixture| {
        let workbench = workbench.clone();
        f.cx.update(|window, cx| workbench.read(cx).focused_pane(window, cx))
    };
    let go_to = |f: &mut Fixture, pane| {
        let workbench = workbench.clone();
        f.cx.update(|window, cx| workbench.update(cx, |it, cx| it.focus_pane(pane, window, cx)));
        f.draw();
    };
    let on_pencil = |f: &mut Fixture| {
        let pencil = |it: &Previews, _: &App| it.forms.pencil(Place::Pane).clone();
        let pencil = f.previews.read_with(&f.cx, pencil);
        f.cx.update(|window, _| pencil.is_focused(window))
    };
    // From the list and from the pane, after Save, Esc and "Don't save".
    for from in [Pane::Content, Pane::Preview] {
        for end in ["ctrl-s", "escape", "don't save"] {
            go_to(&mut f, from);
            f.edit();
            assert_eq!(pane(&mut f), Some(Pane::Preview));
            match end {
                "don't save" => {
                    f.keys("x escape");
                    f.click("dialog.secondary");
                }
                "escape" => f.keys("escape"),
                end => {
                    f.keys("x");
                    f.keys(end);
                }
            }
            f.until_closed();
            f.until("the list has the keyboard", |f| {
                pane(f) == Some(Pane::Content)
            });
        }
    }
    // With the keyboard to the pencil, and back to it.
    for end in ["escape", "x ctrl-s"] {
        go_to(&mut f, Pane::Preview);
        f.keys("tab");
        assert!(on_pencil(&mut f));
        f.keys("enter");
        f.until("the text can be edited", |f| f.has("textedit.text"));
        f.keys(end);
        f.until_closed();
        f.until("the pencil has the keyboard", on_pencil);
    }
}

#[gpui::test]
fn without_changes_it_just_closes(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"one"), ("b.txt", b"two")], cx);
    f.edit();
    f.keys("escape");
    assert!(!f.is_open());
    f.edit();
    // Undone is not changed.
    f.keys("x ctrl-z");
    f.select("b.txt");
    assert!(!f.is_open());
    assert_eq!(f.shown().as_deref(), Some("b.txt"));
}

#[gpui::test]
fn another_file_waits_for_an_answer(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"one"), ("b.txt", b"two")], cx);
    f.edit();
    f.keys("x");
    f.select("b.txt");
    f.until("it asks", |f| f.has("dialog.text.unsaved"));
    assert_eq!(f.shown().as_deref(), Some("a.txt"));
    f.keys("escape");
    f.until("the question goes", |f| !f.has("dialog.text.unsaved"));
    assert!(f.is_open(), "Cancel goes on with the text");
    // The keyboard is in the text again.
    f.keys("y");
    f.select("b.txt");
    f.until("it asks", |f| f.has("dialog.text.unsaved"));
    f.keys("enter");
    f.until_closed();
    assert_eq!(f.bytes("a.txt"), b"xyone");
    assert_eq!(f.shown().as_deref(), Some("b.txt"));
    f.edit();
    f.keys("z");
    f.select("a.txt");
    f.click("dialog.secondary");
    f.until_closed();
    assert_eq!(f.bytes("b.txt"), b"two");
    assert_eq!(f.shown().as_deref(), Some("a.txt"));
}

#[gpui::test]
fn what_another_program_wrote_is_not_lost_unasked(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"one")], cx);
    f.edit();
    f.keys("x");
    fs::write(f.path("a.txt"), "theirs").unwrap();
    f.keys("ctrl-s");
    f.until("it asks", |f| f.has("dialog.text.changed"));
    // Enter alone overwrites nothing.
    f.keys("enter");
    f.until("the question goes", |f| !f.has("dialog.text.changed"));
    assert!(f.is_open());
    assert_eq!(f.bytes("a.txt"), b"theirs");
    f.keys("ctrl-s");
    f.click("dialog.primary");
    f.until_closed();
    assert_eq!(f.bytes("a.txt"), b"xone");
}

#[gpui::test]
fn what_can_not_be_edited_has_no_pencil(cx: &mut TestAppContext) {
    let long = vec![b'a'; (1 << 20) + 1];
    let mut f = fixture(
        &[
            ("a.txt", b"\xF9\xEC\xE5\xED \xF2\xE5\xEC\xED"),
            ("long.txt", &long),
            ("empty.txt", b""),
        ],
        cx,
    );
    let loaded = |f: &mut Fixture| {
        f.previews.read_with(&f.cx, |previews, _| {
            previews.view().state == bex_preview::pipeline::State::Ready
        })
    };
    f.until("it is shown", loaded);
    assert!(!f.has("preview.edit"));
    f.select("long.txt");
    f.until("it is shown", loaded);
    assert!(!f.has("preview.edit"));
    // There is nothing in it yet.
    f.select("empty.txt");
    f.edit();
    f.keys("a");
    f.keys("ctrl-s");
    f.until_closed();
    assert_eq!(f.bytes("empty.txt"), b"a");
}

#[gpui::test]
fn closing_the_window_asks_and_can_save(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"one")], cx);
    f.edit();
    f.keys("x");
    f.cx.update(Workbench::close_window);
    f.until("it asks", |f| f.has("dialog.closewindow"));
    f.keys("enter");
    for _ in 0..500 {
        f.cx.run_until_parked();
        if f.cx.windows().is_empty() {
            assert_eq!(f.bytes("a.txt"), b"xone");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the window stays");
}

impl Fixture {
    fn on_stage<R>(
        &mut self,
        run: impl FnOnce(&mut crate::stage::Stage, &mut Context<crate::stage::Stage>) -> R,
    ) -> R {
        let stage = self
            .previews
            .read_with(&self.cx, |it, _| it.leading_stage());
        let done = stage.unwrap().update(&mut self.cx, |stage, cx| {
            cx.notify();
            run(stage, cx)
        });
        self.draw();
        done
    }

    fn at_top(&mut self) -> AtTop {
        self.on_stage(|stage, _| stage.at_top(false))
    }

    /// The line at the top of the editor.
    fn line(&mut self) -> u64 {
        let previews = self.previews.clone();
        self.cx.update(|_, cx| {
            let form = previews.read(cx).text_form().cloned().unwrap();
            let area = form.read(cx).area.clone().unwrap();
            area.update(cx, |area, _| area.top().0 as u64)
        })
    }

    fn until_settled(&mut self) {
        self.until("the file is read again", |f| {
            f.previews.read_with(&f.cx, |previews, _| {
                previews.view().state == bex_preview::pipeline::State::Ready
                    && previews.written_text().is_none()
            })
        });
    }
}

#[gpui::test]
fn a_value_in_a_table_is_changed_where_it_is(cx: &mut TestAppContext) {
    let mut text = String::from("name,number\r\n\"two\r\nlines\",0\r\n");
    (1..900).for_each(|n| text += &format!("row {n},{n}\r\n"));
    let mut f = fixture(&[("a.csv", text.as_bytes())], cx);
    f.until("the table is there", |f| f.has("preview.edit"));
    f.until_settled();
    let row = |row: f64| AtTop::Row { row, tabs: false };
    assert_eq!(f.at_top(), row(0.));
    f.on_stage(|stage, _| stage.go_back_to(row(600.)));
    assert_eq!(f.at_top(), row(600.));
    f.edit();
    // One of the rows before it has two lines.
    assert_eq!(f.line(), 601);
    f.keys("escape");
    assert!(!f.is_open());
    f.draw();
    assert_eq!(f.at_top(), row(600.));
    f.edit();
    f.keys("x ctrl-s");
    f.until_closed();
    assert_eq!(
        String::from_utf8(f.bytes("a.csv")).unwrap(),
        text.replace("row 599,", "xrow 599,")
    );
    f.until_settled();
    f.until("the same rows", |f| f.at_top() == row(600.));
    // To the last row and back.
    f.edit();
    f.keys("ctrl-end x ctrl-z escape");
    f.draw();
    let AtTop::Row { row: last, .. } = f.at_top() else {
        panic!("it is a table");
    };
    f.on_stage(|stage, cx| stage.go_to_end(true, cx));
    assert_eq!(f.at_top(), row(last));
    assert!(last > 850.);
}

#[gpui::test]
fn a_drawn_markdown_file_is_changed_where_it_is(cx: &mut TestAppContext) {
    let paragraph = |n| format!("Paragraph *{n}* of the file, which goes on for a while\n\n");
    let text: String = (0..200).map(paragraph).collect();
    let mut f = fixture(&[("a.md", text.as_bytes())], cx);
    f.until("it is drawn", |f| f.has("preview.edit"));
    f.until_settled();
    assert_eq!(f.at_top(), AtTop::Text(None));
    f.on_stage(|stage, cx| stage.lines(60., cx));
    let AtTop::Words { words, before: 0 } = f.at_top() else {
        panic!("no words");
    };
    f.edit();
    let line = f.line();
    let found = text.lines().nth(line as usize).unwrap();
    assert!(line > 10 && crate::text_edit::letters(found).starts_with(&words));
    f.keys("x ctrl-end n e w enter enter w ctrl-s");
    f.until_closed();
    f.until_settled();
    // There is one more now, and the place stays.
    assert!(
        String::from_utf8(f.bytes("a.md"))
            .unwrap()
            .ends_with("\n\nnew\n\nw")
    );
    let now = AtTop::Words {
        words: format!("x{words}").chars().take(20).collect(),
        before: 0,
    };
    f.until("the same paragraph", |f| f.at_top() == now);
}

#[gpui::test]
fn the_source_of_a_page_is_changed(cx: &mut TestAppContext) {
    let guessed = b"# caf\xE9 au lait\n";
    let files: [(&str, &[u8]); 3] = [
        ("a.html", b"<p>one</p>"),
        ("b.md", guessed),
        ("empty.csv", b""),
    ];
    let mut f = fixture(&files, cx);
    f.edit();
    f.keys("x ctrl-s");
    f.until_closed();
    assert_eq!(f.bytes("a.html"), b"x<p>one</p>");
    f.until_settled();
    // It is said only now that this one would not be the same again.
    f.select("b.md");
    f.click("preview.edit");
    f.until("it says why", |f| f.has("textedit.problem"));
    assert!(!f.has("textedit.text"));
    f.click("textedit.cancel");
    assert!(!f.is_open());
    f.select("empty.csv");
    f.edit();
    f.keys("a ctrl-s");
    f.until_closed();
    assert_eq!(f.bytes("empty.csv"), b"a");
}

#[gpui::test]
fn escape_leaves_the_editor_in_quick_look(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"one"), ("b.md", b"# one")], cx);
    for name in ["a.txt", "b.md"] {
        f.select(name);
        f.until_settled();
        f.cx.update(crate::open_quick_look);
        f.draw();
        f.until("the pencil", |f| f.has("quicklook.edit"));
        let next = f.cx.debug_bounds("quicklook.next");
        f.click("quicklook.edit");
        assert_eq!(f.cx.debug_bounds("quicklook.next"), next);
        f.until("the text can be edited", |f| f.has("textedit.text"));
        f.keys("escape");
        assert!(!f.is_open(), "{name}");
        f.cx.update(crate::close_quick_look);
        f.draw();
    }
}

impl Fixture {
    /// What the text on the screen says.
    fn on_screen(&mut self) -> String {
        let previews = self.previews.clone();
        self.cx.update(|_, cx| {
            let previews = previews.read(cx);
            let form = previews
                .text_form()
                .and_then(|form| form.read(cx).area.as_ref());
            if let Some(area) = form.or(previews.written_text()) {
                return area.read(cx).text().to_owned();
            }
            match previews.view().preview {
                Some(Preview::Text(doc)) => {
                    let lines = doc.lines(0..9);
                    let lines = lines.iter().flatten().map(|line| line.text.to_string());
                    lines.collect::<Vec<_>>().join("\n")
                }
                _ => "something else".into(),
            }
        })
    }
}

#[gpui::test]
fn after_a_save_nothing_older_is_shown(cx: &mut TestAppContext) {
    let mut f = fixture(&[("a.txt", b"old"), ("b.txt", b"two")], cx);
    for (typed, now) in [("x", "xold"), ("y", "yxold")] {
        f.edit();
        f.keys(typed);
        f.keys("ctrl-s");
        f.until("the file has been read again", |f| {
            assert_eq!(f.on_screen(), now);
            !f.is_open()
                && f.previews
                    .read_with(&f.cx, |it, _| it.forms.written.is_none())
        });
    }
    // Saved on the way to another file, while the one before may stay for a moment.
    f.edit();
    f.keys("z");
    f.select("b.txt");
    f.until("it asks", |f| f.has("dialog.text.unsaved"));
    f.keys("enter");
    f.until("the other file is there", |f| {
        let says = f.on_screen();
        assert!(
            ["zyxold", "two", "something else"].contains(&&*says),
            "{says}"
        );
        says == "two"
    });
    f.select("a.txt");
    f.until("the first file is there", |f| {
        let says = f.on_screen();
        assert_ne!(says, "yxold");
        says == "zyxold"
    });
}
