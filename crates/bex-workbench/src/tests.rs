//! The window as a whole: tabs, keys, focus, and what accessibility tools see.

use std::{cell::Cell, rc::Rc};

use bex_ui::{IconName, IconSource, Theme, ThemeChoice};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, ParentElement as _, Render,
    SharedString, Styled as _, Task, TestAppContext, VisualTestContext, Window, actions, div,
    point, px, size,
};
use serde_json::{Value, json};

use super::*;

actions!(test_tab, [Rename]);

const KIND: &str = "test";

/// A tab with a name, a history of names, and a list that can have the keyboard.
struct TestTab {
    name: String,
    back: Vec<String>,
    loaded: bool,
    busy: bool,
    renamed: usize,
    typed: usize,
    renders: Rc<Cell<usize>>,
    list: FocusHandle,
    second: FocusHandle,
}

impl EventEmitter<TabEvent> for TestTab {}
impl Focusable for TestTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list.clone()
    }
}

impl TestTab {
    fn new(name: &str, cx: &mut Context<Self>) -> Self {
        Self {
            name: name.into(),
            back: Vec::new(),
            loaded: false,
            busy: name == "busy",
            renamed: 0,
            typed: 0,
            renders: Rc::default(),
            list: cx.focus_handle().tab_index(0).tab_stop(true),
            second: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    fn go(&mut self, name: &str, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.name, name.into());
        self.back.push(old);
        cx.emit(TabEvent::Title);
        cx.emit(TabEvent::Location);
        cx.notify();
    }
}

impl TabItem for TestTab {
    fn kind(&self) -> &'static str {
        KIND
    }
    fn title(&self, _: &App) -> SharedString {
        self.name
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned()
            .into()
    }
    fn parent_title(&self, _: &App) -> Option<SharedString> {
        Some(self.name.rsplit('/').nth(1)?.to_owned().into())
    }
    fn icon(&self, _: &App) -> IconSource {
        IconName::Folder.into()
    }
    fn full_title(&self, _: &App) -> SharedString {
        self.name.clone().into()
    }
    fn address(&self, _: &App) -> Option<Address> {
        Some(Address {
            crumbs: self
                .name
                .split('/')
                .map(|name| Crumb {
                    name: name.to_owned().into(),
                    has_menu: true,
                })
                .collect(),
            text: self.name.clone().into(),
        })
    }
    fn navigation(&self, _: &App) -> Navigation {
        Navigation {
            back: !self.back.is_empty(),
            forward: false,
            up: self.name.contains('/'),
            refresh: true,
        }
    }
    fn navigate(&mut self, to: NavigateTo, _: &mut Window, cx: &mut Context<Self>) {
        match to {
            NavigateTo::Back => {
                if let Some(name) = self.back.pop() {
                    self.go(&name, cx);
                    self.back.pop();
                }
            }
            NavigateTo::Up => {
                if let Some((parent, _)) = self.name.clone().rsplit_once('/') {
                    self.go(parent, cx);
                }
            }
            _ => {}
        }
    }
    fn open_here(&mut self, state: Option<&Value>, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = state.and_then(Value::as_str).unwrap_or("home").to_owned();
        self.go(&name, cx);
        true
    }
    fn crumb_menu(
        &mut self,
        _: usize,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Task<Vec<MenuEntry>> {
        Task::ready(vec![MenuItem::new("sub", "Sub").into()])
    }
    fn command_bar(&self, _: &App) -> CommandBarLayout {
        CommandBarLayout {
            items: vec![
                BarItem::Menu(BarMenu {
                    automation_id: "commands.sort".into(),
                    name: "Sort".into(),
                    icon: IconName::Sort.into(),
                    enabled: true,
                    entries: Rc::new(|_, _| {
                        vec![
                            MenuItem::new("name", "Name").into(),
                            MenuEntry::Separator,
                            MenuItem::new("size", "Size").into(),
                        ]
                    }),
                }),
                BarItem::Divider,
                BarItem::icon("test.rename"),
            ],
            more: Some(Rc::new(|_, _| {
                vec![MenuItem::new("properties", "Properties").into()]
            })),
            end: vec![BarItem::labelled("preview.toggle")],
        }
    }
    fn status(&self, _: &App) -> Vec<StatusText> {
        vec![StatusText {
            id: "count".into(),
            text: "3 items".into(),
        }]
    }
    fn nav_keys(&self, _: &App) -> Vec<SharedString> {
        vec![self.name.clone().into()]
    }
    fn search_hint(&self, cx: &App) -> Option<SharedString> {
        Some(format!("Search {}", self.title(cx)).into())
    }
    fn before_close(&mut self, _: &mut Window, _: &mut Context<Self>) -> CloseDecision {
        if self.busy {
            CloseDecision::Ask {
                title: "Close this tab?".into(),
                message: "It is busy.".into(),
                confirm: "Close tab".into(),
            }
        } else {
            CloseDecision::Close
        }
    }
    fn save_state(&self, _: &App) -> Option<Value> {
        Some(json!(self.name))
    }
    fn set_active(&mut self, active: bool, _: &mut Window, _: &mut Context<Self>) {
        self.loaded |= active;
    }
}

impl Render for TestTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        div()
            .size_full()
            .child(
                div()
                    .key_context(context::FILE_LIST)
                    .track_focus(&self.list)
                    .on_action(cx.listener(|tab, _: &Rename, _, _| tab.renamed += 1))
                    .size_20(),
            )
            .child(
                div()
                    .key_context(context::TEXT_FIELD)
                    .track_focus(&self.second)
                    .on_key_down(cx.listener(|tab, _, _, _| tab.typed += 1))
                    .size_20(),
            )
    }
}

struct TestSection;

impl NavSection for TestSection {
    fn nodes(&self, _: &App) -> Vec<NavNode> {
        vec![
            NavNode::new("nav.home", "Home", IconName::Home).key("home"),
            NavNode::header(
                "nav.pinned",
                "Pinned",
                true,
                vec![
                    NavNode::new("nav.pinned:Downloads", "Downloads", IconName::Folder)
                        .key("downloads"),
                ],
            ),
        ]
    }
    fn set_expanded(&mut self, _: &SharedString, _: bool, _: &mut Window, _: &mut Context<Self>) {}
    fn activate(
        &mut self,
        id: &SharedString,
        open_in: OpenIn,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = if id == "nav.home" {
            "home"
        } else {
            "downloads"
        };
        workbench.update(cx, |workbench, cx| {
            workbench.open(
                TabRequest::with_state(KIND, json!(name)),
                open_in,
                window,
                cx,
            );
        });
    }
}

/// A window with these tabs, the first one in front.
struct Fixture {
    cx: VisualTestContext,
    workbench: Entity<Workbench>,
}

impl Fixture {
    fn new(tabs: &[&str], cx: &mut TestAppContext) -> Self {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            init(cx);
            register_tab_kind(
                TabKind::new(KIND, 0, |state, _, _, cx| {
                    let name = state.and_then(Value::as_str).unwrap_or("home").to_owned();
                    Ok(cx.new(|cx| TestTab::new(&name, cx)))
                })
                .entries(|_| {
                    vec![NewTabEntry {
                        id: "newfoldertab".into(),
                        name: "New folder tab".into(),
                        icon: IconName::Folder.into(),
                        request: TabRequest::new(KIND),
                    }]
                }),
                cx,
            );
            register_command(
                Command::new("files.rename", "Rename", Rename)
                    .icon(IconName::Rename)
                    .automation_id("commands.rename"),
                cx,
            );
            register_command(
                Command::new("test.rename", "Rename", Rename)
                    .icon(IconName::Rename)
                    .automation_id("commands.rename"),
                cx,
            );
            let section = cx.new(|_| TestSection);
            register_nav_section(0, section, cx);
        });
        let request = WindowRequest {
            tabs: tabs
                .iter()
                .map(|name| TabRequest::with_state(KIND, json!(name)))
                .collect(),
            ..Default::default()
        };
        let opening = cx.update(|cx| open_window(request, cx));
        cx.run_until_parked();
        let window = cx
            .foreground_executor()
            .block_on(opening)
            .expect("the window opens");
        let workbench = window.root(cx).expect("it has a workbench");
        let handle: AnyWindowHandle = window.into();
        let mut cx = VisualTestContext::from_window(handle, cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1440.), px(900.)));
        let mut fixture = Self { cx, workbench };
        fixture.settle();
        fixture
    }

    /// Runs everything that is waiting and draws the frames it asks for, until nothing does any more.
    ///
    /// The simulated window draws like the real one: only when a frame was scheduled. A view that asks for a frame
    /// again and again would use the processor while nothing happens, so that is a failure here. GPUI itself keeps
    /// drawing for up to a second after a burst of input.
    fn settle(&mut self) {
        for _ in 0..150 {
            self.cx.run_until_parked();
            if !self.window_exists() || !self.cx.platform_window().simulate_scheduled_frame() {
                return;
            }
            // Animations follow the clock, not the number of frames.
            self.cx
                .scheduler()
                .advance_clock(std::time::Duration::from_millis(16));
        }
        panic!("the window never comes to rest");
    }

    fn titles(&mut self) -> Vec<String> {
        self.workbench.read_with(&self.cx, |workbench, cx| {
            workbench
                .tab_titles(cx)
                .iter()
                .map(ToString::to_string)
                .collect()
        })
    }

    fn active(&mut self) -> usize {
        self.workbench
            .read_with(&self.cx, |workbench, _| workbench.active_index())
    }

    fn tab(&mut self, index: usize) -> Entity<TestTab> {
        self.workbench.read_with(&self.cx, |workbench, _| {
            let view = workbench.tabs().nth(index).expect("tab").view();
            view.downcast::<TestTab>().expect("a test tab")
        })
    }

    fn pane(&mut self) -> Option<Pane> {
        let workbench = self.workbench.clone();
        self.cx
            .update(|window, cx| workbench.read(cx).focused_pane(window, cx))
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    /// Where the element with this automation id is.
    fn center(&mut self, id: &'static str) -> gpui::Point<gpui::Pixels> {
        self.cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} is not on the screen"))
            .center()
    }

    fn click(&mut self, id: &'static str) {
        let position = self.center(id);
        self.cx.simulate_click(position, Modifiers::none());
        self.settle();
    }

    fn middle_click(&mut self, id: &'static str) {
        let position = self.center(id);
        self.cx
            .simulate_mouse_down(position, MouseButton::Middle, Modifiers::none());
        self.cx
            .simulate_mouse_up(position, MouseButton::Middle, Modifiers::none());
        self.settle();
    }

    /// Lets time pass.
    fn wait(&mut self, time: std::time::Duration) {
        self.cx.scheduler().advance_clock(time);
        self.settle();
    }

    fn window_exists(&self) -> bool {
        self.cx.windows().len() == 1
    }

    /// The accessibility tree as (automation id, role, name). `control` gives an element the same text as element id and
    /// as automation id, and this dump shows only the first.
    fn accessibility(&mut self) -> Vec<(String, String, String)> {
        self.cx.simulate_accessibility_activation();
        self.cx.update(|window, _| window.refresh());
        self.settle();
        let tree = self
            .cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility is on");
        let tree: Value = serde_json::from_str(&tree).expect("json");
        tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .filter_map(|node| {
                let id = node["element_id"].as_str()?;
                let id = id.strip_prefix("Name(\"")?.strip_suffix("\")")?;
                let text = |key: &str| node["aria"][key].as_str().unwrap_or_default().to_owned();
                Some((id.to_owned(), text("role"), text("label")))
            })
            .collect()
    }
}

#[gpui::test]
fn tabs_open_switch_and_close(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    assert_eq!(fixture.titles(), ["a", "b", "c"]);
    assert_eq!(fixture.active(), 0);

    fixture.keys("ctrl-tab");
    assert_eq!(fixture.active(), 1);
    fixture.keys("ctrl-shift-tab ctrl-shift-tab");
    assert_eq!(fixture.active(), 2, "it goes around");
    fixture.keys("ctrl-tab");
    assert_eq!(fixture.active(), 0);
    fixture.keys("ctrl-2");
    assert_eq!(fixture.active(), 1);
    fixture.keys("ctrl-7");
    assert_eq!(fixture.active(), 1, "there is no seventh");
    fixture.keys("ctrl-9");
    assert_eq!(fixture.active(), 2);

    fixture.keys("ctrl-t");
    assert_eq!(fixture.titles(), ["a", "b", "c", "home"]);
    assert_eq!(fixture.active(), 3);

    fixture.keys("ctrl-2 ctrl-w");
    assert_eq!(fixture.titles(), ["a", "c", "home"]);
    assert_eq!(fixture.active(), 1, "the tab on the right takes over");
    fixture.keys("ctrl-9 ctrl-w");
    assert_eq!(fixture.titles(), ["a", "c"]);
    assert_eq!(fixture.active(), 1, "at the end it is the left one");

    fixture.keys("ctrl-shift-t ctrl-shift-t");
    assert_eq!(fixture.titles(), ["a", "c", "home", "b"]);
    assert_eq!(fixture.active(), 3);
}

#[gpui::test]
fn closing_the_last_tab_closes_the_window(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    assert!(fixture.window_exists());
    fixture.keys("ctrl-w");
    assert!(!fixture.window_exists());
}

#[gpui::test]
fn only_the_tab_in_front_loads(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    let loaded = |fixture: &mut Fixture| {
        [0, 1, 2].map(|index| {
            let tab = fixture.tab(index);
            tab.read_with(&fixture.cx, |tab, _| tab.loaded)
        })
    };
    assert_eq!(loaded(&mut fixture), [true, false, false]);
    fixture.keys("ctrl-3");
    assert_eq!(loaded(&mut fixture), [true, false, true]);
}

#[gpui::test]
fn the_mouse_switches_and_closes_tabs(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    fixture.click("tabs.tab:2");
    assert_eq!(fixture.active(), 1);
    fixture.middle_click("tabs.tab:1");
    assert_eq!(fixture.titles(), ["b", "c"]);
    assert_eq!(fixture.active(), 0, "the current tab stays in front");
    fixture.click("tabs.tab:1.close");
    assert_eq!(fixture.titles(), ["c"]);
    fixture.click("tabs.new");
    assert_eq!(fixture.titles(), ["c", "home"]);
    assert_eq!(
        fixture.pane(),
        Some(Pane::Content),
        "a click never takes the keyboard"
    );
}

#[gpui::test]
fn tab_widths_wait_for_the_pointer_to_leave(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..9).map(|index| format!("t{index}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut fixture = Fixture::new(&names, cx);
    let width = |fixture: &mut Fixture| {
        fixture
            .cx
            .debug_bounds("tabs.tab:1")
            .expect("tab")
            .size
            .width
    };
    let before = width(&mut fixture);
    fixture.click("tabs.tab:1.close");
    assert_eq!(width(&mut fixture), before);
    fixture
        .cx
        .simulate_mouse_move(point(px(700.), px(500.)), None, Modifiers::none());
    fixture.settle();
    assert!(width(&mut fixture) > before);
}

#[gpui::test]
fn scroll_buttons_follow_the_tab_brought_into_view(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..20).map(|index| format!("tab{index}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut fixture = Fixture::new(&names, cx);
    let mut ends = |keys: &str| {
        fixture.keys(keys);
        fixture.workbench.read_with(&fixture.cx, |workbench, cx| {
            let ends = workbench.tab_strip.read(cx).scroll_ends;
            (ends.start, ends.end)
        })
    };
    assert_eq!(ends("ctrl-9"), (false, true));
    assert_eq!(ends("ctrl-1"), (true, false));
    assert_eq!(ends("ctrl-8"), (true, false), "still in view");
    assert_eq!(ends("ctrl-9"), (false, true));
}

#[gpui::test]
fn tabs_move_with_the_keyboard(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    fixture.keys("f6 f6");
    assert_eq!(fixture.pane(), Some(Pane::Tabs));
    fixture.keys("ctrl-shift-right");
    assert_eq!(fixture.titles(), ["b", "a", "c"]);
    assert_eq!(
        fixture.active(),
        1,
        "the moved tab is still the current one"
    );
    fixture.keys("ctrl-shift-right ctrl-shift-right");
    assert_eq!(fixture.titles(), ["b", "c", "a"], "it stops at the end");
    fixture.keys("ctrl-shift-left");
    assert_eq!(fixture.titles(), ["b", "a", "c"]);
    // The arrows only move the keyboard. Enter switches, and the keyboard stays in the strip.
    fixture.keys("left");
    assert_eq!(fixture.active(), 1);
    fixture.keys("enter");
    assert_eq!(fixture.active(), 0);
    assert_eq!(fixture.pane(), Some(Pane::Tabs));
}

#[gpui::test]
fn f6_goes_through_the_panes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    assert_eq!(fixture.pane(), Some(Pane::Content));
    let mut seen = Vec::new();
    for _ in 0..6 {
        fixture.keys("f6");
        seen.extend(fixture.pane());
    }
    assert_eq!(
        seen,
        [
            Pane::Preview,
            Pane::Tabs,
            Pane::Address,
            Pane::Commands,
            Pane::Navigation,
            Pane::Content
        ]
    );
    fixture.keys("shift-f6");
    assert_eq!(fixture.pane(), Some(Pane::Navigation));

    // Without the preview pane it is skipped.
    fixture.keys("alt-p f6");
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("f6");
    assert_eq!(fixture.pane(), Some(Pane::Tabs));

    // In a narrow window the navigation pane is not there either.
    fixture.cx.simulate_resize(size(px(680.), px(600.)));
    fixture.settle();
    fixture.keys("shift-f6 shift-f6");
    assert_eq!(fixture.pane(), Some(Pane::Commands));
}

#[gpui::test]
fn each_tab_remembers_where_the_keyboard_was(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    let first = fixture.tab(0);
    let second_part = first.read_with(&fixture.cx, |tab, _| tab.second.clone());
    fixture
        .cx
        .update(|window, cx| window.focus(&second_part, cx));
    fixture.keys("ctrl-tab");
    let list = fixture
        .tab(1)
        .read_with(&fixture.cx, |tab, _| tab.list.clone());
    fixture
        .cx
        .update(|window, _| assert!(list.is_focused(window), "a tab starts in its list"));
    fixture.keys("ctrl-tab");
    fixture
        .cx
        .update(|window, _| assert!(second_part.is_focused(window)));
}

#[gpui::test]
fn the_nearest_part_gets_the_key(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a/b", "c"], cx);
    let tab = fixture.tab(0);
    let renamed = |fixture: &Fixture| tab.read_with(&fixture.cx, |tab, _| tab.renamed);

    // F2 belongs to the list. It does nothing while another pane has the keyboard.
    fixture.keys("f2");
    assert_eq!(renamed(&fixture), 1);
    fixture.keys("shift-f6 f2");
    assert_eq!(renamed(&fixture), 1);
    // The window's keys work from every pane.
    fixture.keys("alt-up");
    assert_eq!(fixture.titles(), ["a", "c"]);
    fixture.keys("alt-left");
    assert_eq!(fixture.titles(), ["b", "c"]);

    // The button in the command bar reaches the list from anywhere.
    fixture.click("commands.rename");
    assert_eq!(renamed(&fixture), 2);

    // While a menu is open, no key of the window or the list works.
    fixture.click("commands.sort");
    fixture.keys("ctrl-tab f2");
    assert_eq!(fixture.active(), 0);
    assert_eq!(renamed(&fixture), 2);
    fixture.keys("escape ctrl-tab");
    assert_eq!(fixture.active(), 1);
}

#[gpui::test]
fn letters_reach_a_text_field(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let tab = fixture.tab(0);
    let field = tab.read_with(&fixture.cx, |tab, _| tab.second.clone());
    fixture.cx.update(|window, cx| window.focus(&field, cx));
    fixture.keys("d x space");
    assert_eq!(tab.read_with(&fixture.cx, |tab, _| tab.typed), 3);
}

#[gpui::test]
fn menus_open_choose_and_give_the_keyboard_back(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let chosen = Rc::new(Cell::new(0));
    let counter = chosen.clone();
    let open = |fixture: &mut Fixture, by_keyboard| {
        let counter = counter.clone();
        fixture.cx.update(|window, cx| {
            let choose = |amount: usize| {
                let counter = counter.clone();
                move |_: &mut Window, _: &mut App| counter.set(counter.get() + amount)
            };
            show_menu(
                vec![
                    MenuItem::new("one", "One").on_choose(choose(1)).into(),
                    MenuEntry::Separator,
                    MenuItem::new("more", "More")
                        .kind(MenuItemKind::Submenu(vec![
                            MenuItem::new("ten", "Ten").on_choose(choose(10)).into(),
                        ]))
                        .into(),
                    MenuItem::new("never", "Never")
                        .disabled(true)
                        .on_choose(choose(1000))
                        .into(),
                ],
                MenuOptions {
                    name: "Test".into(),
                    placement: Placement::At(point(px(400.), px(300.))),
                    by_keyboard,
                },
                window,
                cx,
            );
        });
        fixture.settle();
    };
    open(&mut fixture, true);
    assert_eq!(fixture.pane(), None);
    fixture.keys("enter");
    assert_eq!(chosen.get(), 1);
    assert_eq!(fixture.pane(), Some(Pane::Content));

    open(&mut fixture, true);
    fixture.keys("down right enter");
    assert_eq!(chosen.get(), 11, "an item of the submenu");

    open(&mut fixture, true);
    fixture.keys("up enter");
    assert_eq!(chosen.get(), 11, "a disabled item does nothing");
    fixture.keys("escape");
    assert_eq!(fixture.pane(), Some(Pane::Content));

    open(&mut fixture, false);
    fixture.keys("o");
    assert_eq!(chosen.get(), 12, "its first letter chooses it");

    // A press outside closes the menu and does nothing else.
    open(&mut fixture, false);
    fixture.click("tabs.new");
    assert_eq!(fixture.titles(), ["a"]);
    assert!(
        fixture
            .cx
            .update(|window, cx| { OverlayStack::of(window, cx).read(cx).is_empty() })
    );
}

#[gpui::test]
fn a_busy_tab_asks_first(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "busy"], cx);
    fixture.keys("ctrl-2 ctrl-w");
    assert_eq!(fixture.titles(), ["a", "busy"]);
    assert!(fixture.cx.debug_bounds("dialog.closetab").is_some());
    // The dialog keeps the keyboard, whichever way Tab goes.
    fixture.keys("tab tab tab shift-tab ctrl-t");
    assert_eq!(fixture.pane(), None);
    assert_eq!(fixture.titles(), ["a", "busy"]);
    fixture.keys("escape");
    assert_eq!(fixture.titles(), ["a", "busy"]);
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("ctrl-w");
    fixture.click("dialog.primary");
    assert_eq!(fixture.titles(), ["a"]);
}

#[gpui::test]
fn the_window_asks_for_its_busy_tabs(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "busy"], cx);
    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    assert!(fixture.window_exists());
    assert_eq!(fixture.active(), 1, "the tab in question is in front");
    fixture.click("dialog.primary");
    fixture.settle();
    assert!(!fixture.window_exists());
}

#[gpui::test]
fn the_navigation_pane_works_from_the_keyboard(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    fixture.keys("shift-f6 down down enter");
    assert_eq!(fixture.titles(), ["downloads", "b"]);
    assert_eq!(fixture.pane(), Some(Pane::Navigation), "the keyboard stays");
    fixture.keys("up up ctrl-enter");
    assert_eq!(fixture.titles(), ["downloads", "home", "b"]);
    assert_eq!(fixture.active(), 0, "a new tab from here opens behind");
    // Several in a row keep their order.
    fixture.keys("ctrl-enter");
    assert_eq!(fixture.titles(), ["downloads", "home", "home", "b"]);

    // Coming back starts at the place the tab shows, not where the keyboard was before.
    fixture.keys("f6 shift-f6 up enter");
    assert_eq!(
        fixture.titles(),
        ["downloads", "home", "home", "b"],
        "the row above Downloads is the header"
    );
}

#[gpui::test]
fn same_titles_add_what_contains_them(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["site-a/logs", "site-b/logs", "other"], cx);
    assert_eq!(
        fixture.titles(),
        ["logs (site-a)", "logs (site-b)", "other"]
    );
    fixture.keys("ctrl-w");
    assert_eq!(fixture.titles(), ["logs", "other"]);
}

#[gpui::test]
fn tabs_go_to_the_side_and_back(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    let tab = |fixture: &mut Fixture| fixture.cx.debug_bounds("tabs.tab:2").expect("tab");
    assert!(tab(&mut fixture).left() > px(200.));
    fixture.keys("ctrl-shift-,");
    let side = tab(&mut fixture);
    assert_eq!((side.left(), side.size.width), (px(4.), px(192.)));
    assert_eq!(side.size.height, px(32.));
    fixture.click("tabs.collapse");
    assert_eq!(tab(&mut fixture).size.width, px(40.));
    fixture.keys("ctrl-shift-,");
    assert!(tab(&mut fixture).left() > px(200.));
}

#[gpui::test]
fn bars_have_the_heights_of_the_design(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let mut bounds = |id: &'static str| fixture.cx.debug_bounds(id).expect(id);
    assert_eq!(bounds("tabs").size.height, px(40.));
    assert_eq!(bounds("tabs.tab:1").top(), px(8.));
    assert_eq!(bounds("tabs.tab:1").size.height, px(32.));
    assert_eq!(bounds("address").top(), px(46.));
    assert_eq!(bounds("address").size.height, px(32.));
    assert_eq!(bounds("search").right(), px(1432.));
    assert_eq!(bounds("commands").top(), px(84.));
    assert_eq!(bounds("commands").size.height, px(40.));
    assert_eq!(bounds("nav").top(), px(124.));
    assert_eq!(bounds("nav").size.width, px(248.));
    assert_eq!(bounds("preview").size.width, px(360.));
    assert_eq!(bounds("status").top(), px(876.));
    assert_eq!(bounds("caption.close").right(), px(1440.));
    assert_eq!(bounds("caption.close").size, size(px(46.), px(40.)));
}

#[gpui::test]
fn automation_ids_are_in_the_accessibility_tree(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["users/sam", "b"], cx);
    let nodes = fixture.accessibility();
    let expected = [
        ("caption.minimize", "Button", "Minimize"),
        ("caption.maximize", "Button", "Maximize"),
        ("caption.close", "Button", "Close"),
        ("tabs", "TabList", "Tabs"),
        ("tabs.tab:1", "Tab", "sam"),
        ("tabs.tab:1.close", "Button", "Close sam"),
        ("tabs.tab:2", "Tab", "b"),
        ("tabs.new", "Button", "New tab"),
        ("tabs.newmenu", "Button", "New tab options"),
        ("toolbar", "Toolbar", "Navigation"),
        ("toolbar.back", "Button", "Back"),
        ("toolbar.forward", "Button", "Forward"),
        ("toolbar.up", "Button", "Up"),
        ("toolbar.refresh", "Button", "Refresh"),
        ("address", "Group", "Address bar"),
        ("address.crumb:0", "Button", "users"),
        ("address.crumb:0.menu", "Button", "Folders in users"),
        ("address.crumb:1", "Button", "sam"),
        ("address.recent", "Button", "Recent locations"),
        ("search", "SearchInput", "Search sam"),
        ("commands", "Toolbar", "Commands"),
        ("commands.sort", "Button", "Sort"),
        ("commands.rename", "Button", "Rename"),
        ("commands.more", "Button", "See more"),
        ("commands.preview", "Button", "Preview pane"),
        ("nav", "Tree", "Navigation pane"),
        ("nav.home", "TreeItem", "Home"),
        ("nav.pinned", "TreeItem", "Pinned"),
        ("nav.pinned:Downloads", "TreeItem", "Downloads"),
        ("preview", "Region", "Preview"),
        ("status", "Status", "Status bar"),
        ("status.count", "Label", "3 items"),
    ];
    for (id, role, name) in expected {
        let found: Vec<_> = nodes.iter().filter(|node| node.0 == id).collect();
        assert_eq!(found.len(), 1, "{id} is there once");
        assert_eq!(
            (found[0].1.as_str(), found[0].2.as_str()),
            (role, name),
            "{id}"
        );
    }

    fixture.keys("ctrl-shift-,");
    fixture.click("commands.sort");
    let nodes = fixture.accessibility();
    for id in ["tabs.collapse", "menu", "menu.name", "menu.size"] {
        assert!(nodes.iter().any(|node| node.0 == id), "{id}");
    }
}

#[gpui::test]
fn a_change_in_the_tab_does_not_draw_the_other_panes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let tab = fixture.tab(0);
    let renders = tab.read_with(&fixture.cx, |tab, _| tab.renders.clone());
    let before = renders.get();
    // Something happens in another pane.
    let row = fixture
        .workbench
        .read_with(&fixture.cx, |workbench, _| workbench.navigation_row_id());
    fixture.cx.update(|_, cx| cx.notify(row));
    fixture.settle();
    assert_eq!(renders.get(), before);
    tab.update(&mut fixture.cx, |_, cx| cx.notify());
    fixture.settle();
    assert_eq!(renders.get(), before + 1);
}

#[gpui::test]
fn tooltips_wait_and_escape_only_hides_them(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a/b"], cx);
    let up = fixture.center("toolbar.up");
    fixture.cx.simulate_mouse_move(up, None, Modifiers::none());
    fixture.settle();
    assert!(fixture.cx.debug_bounds("tooltip").is_none());
    fixture.wait(bex_ui::motion::TOOLTIP_DELAY);
    fixture.settle();
    assert!(fixture.cx.debug_bounds("tooltip").is_some());
    fixture.keys("escape");
    assert!(fixture.cx.debug_bounds("tooltip").is_none());
}

#[gpui::test]
fn an_idle_window_asks_for_no_frames(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    for keys in ["ctrl-tab", "f6", "f6", "ctrl-t", "ctrl-shift-,"] {
        fixture.keys(keys);
    }
    fixture.wait(std::time::Duration::from_secs(20));
    assert!(!fixture.cx.platform_window().frame_scheduled());
}
