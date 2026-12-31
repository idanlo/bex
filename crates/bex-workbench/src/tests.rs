//! The window as a whole: tabs, keys, focus, and what accessibility tools see.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use bex_core::{Entry, Kind, Location, NameRef};
use bex_ui::{Checkbox, ControlExt as _, IconName, IconSource, RadioGroup, Theme, ThemeChoice};
use futures::channel::oneshot;
use gpui::{
    AnyWindowHandle, App, AppContext as _, ClipboardKind, Context, DismissEvent, Entity, EntityId,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels,
    PlatformInput, Render, Role, SharedString, Styled as _, Task, TestAppContext,
    VisualTestContext, WeakEntity, Window, actions, div, point, px, size,
};
use serde_json::{Value, json};

use super::*;

mod offer;
mod pages;
mod saved;

actions!(test_tab, [Rename, Delete, QuickLook, NextItem, PlayOrClose]);

const KIND: &str = "test";

/// The folder with this path below `C:\`: "users/sam".
fn place(path: &str) -> Location {
    Location::parse(&format!(r"C:\{}", path.replace('/', r"\"))).expect("a path")
}

/// The other way around.
fn path_of(location: &Location) -> String {
    let text = location.to_string();
    text.trim_start_matches(r"C:\")
        .trim_end_matches('\\')
        .replace('\\', "/")
}

/// A tab with a folder's path, a history, and a list that can have the keyboard. In the list is a field, as when a name
/// is edited.
struct TestTab {
    name: String,
    back: Vec<String>,
    loaded: bool,
    busy: bool,
    selected: Option<String>,
    searched: Option<String>,
    scope: SearchScope,
    /// It marks what it finds in place, and these are the steps from match to match.
    steps: Option<Vec<SearchStep>>,
    renamed: usize,
    deleted: usize,
    looked: usize,
    menus: usize,
    moves: Vec<MoveInList>,
    renders: Rc<Cell<usize>>,
    list: FocusHandle,
    field: Entity<TextField>,
}

impl EventEmitter<TabEvent> for TestTab {}
impl Focusable for TestTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list.clone()
    }
}

impl TestTab {
    fn new(name: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            name: name.into(),
            back: Vec::new(),
            loaded: false,
            busy: name.starts_with("busy"),
            selected: None,
            searched: None,
            scope: SearchScope::default(),
            steps: None,
            renamed: 0,
            deleted: 0,
            looked: 0,
            menus: 0,
            moves: Vec::new(),
            renders: Rc::default(),
            list: cx.focus_handle().tab_index(0).tab_stop(true),
            field: cx.new(|cx| TextField::new("test.name", "Name", window, cx)),
        }
    }

    fn go(&mut self, name: &str, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.name, name.into());
        self.back.push(old);
        self.selected = None;
        self.searched = None;
        cx.emit(TabEvent::Title);
        cx.emit(TabEvent::Location);
        cx.notify();
    }

    fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        self.selected = Some(name.into());
        cx.emit(TabEvent::Selection);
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
    fn icon(&self, _: &App) -> IconSource {
        IconName::Folder.into()
    }
    fn location(&self, _: &App) -> Option<Location> {
        Some(place(&self.name))
    }
    fn selection(&self, _: &App) -> TabSelection {
        let Some(name) = &self.selected else {
            return TabSelection::default();
        };
        let item = SelectedItem {
            location: place(&self.name)
                .child(name.as_str(), Kind::File)
                .expect("a file"),
            entry: Entry::new(name.as_str(), Kind::File),
        };
        TabSelection::new(Some(item.clone()), true, 1, move || vec![item.clone()])
    }
    fn address(&self, _: &App) -> Option<Address> {
        let mut path = String::new();
        let crumbs = self.name.split('/').map(|name| {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(name);
            Crumb {
                name: name.to_owned().into(),
                has_menu: true,
                location: Some(place(&path)),
            }
        });
        Some(Address {
            crumbs: crumbs.collect(),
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
    fn history(&self, _: &App) -> History {
        let entries: Vec<_> = self
            .back
            .iter()
            .chain([&self.name])
            .map(|name| HistoryEntry {
                name: name.clone().into(),
                icon: IconName::Folder.into(),
            })
            .collect();
        History {
            current: entries.len() - 1,
            entries,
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
            NavigateTo::History(index) => {
                let name = self.back[index].clone();
                self.go(&name, cx);
                self.back.truncate(index);
            }
            NavigateTo::Up => {
                if let Some((parent, _)) = self.name.clone().rsplit_once('/') {
                    self.go(parent, cx);
                }
            }
            NavigateTo::Crumb(index) => {
                let parts: Vec<_> = self.name.split('/').take(index + 1).collect();
                self.go(&parts.join("/"), cx);
            }
            NavigateTo::Forward | NavigateTo::Refresh => {}
        }
    }
    fn open_here(&mut self, request: &TabRequest, _: &mut Window, cx: &mut Context<Self>) -> bool {
        self.go(&name_in(request), cx);
        self.selected = request
            .select
            .as_ref()
            .map(|name| name.display().into_owned());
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
                BarItem::icon("files.rename"),
                BarItem::icon("files.delete"),
                BarItem::Split {
                    id: "test.terminal",
                    show_name: true,
                    menu: Rc::new(|_, _| vec![MenuItem::new("wsl", "Ubuntu").into()]),
                },
            ],
            more: Some(Rc::new(|_, _| {
                vec![MenuItem::new("properties", "Properties").into()]
            })),
            end: vec![BarItem::labelled("preview.toggle")],
        }
    }
    fn has_preview_pane(&self) -> bool {
        !self.name.starts_with("terminal")
    }
    fn refusal(&self, command: &str, _: &App) -> Option<SharedString> {
        let is_in_use = self.selected.as_deref() == Some("pagefile.sys");
        (command == "files.delete" && is_in_use).then(|| "Windows uses this file.".into())
    }
    fn status(&self, _: &App) -> Vec<StatusText> {
        vec![StatusText {
            id: "count".into(),
            text: "3 items".into(),
        }]
    }
    fn search_hint(&self, cx: &App) -> Option<SharedString> {
        Some(format!("Search {}", self.title(cx)).into())
    }
    fn search_text(&self, _: &App) -> Option<SharedString> {
        self.searched.clone().map(Into::into)
    }
    fn search(&mut self, query: Option<&str>, _: &mut Window, cx: &mut Context<Self>) {
        self.searched = query.map(ToOwned::to_owned);
        cx.emit(TabEvent::Location);
    }
    fn search_state(&self, _: &App) -> SearchState {
        let folder = SearchScope::Subfolders;
        SearchState {
            scopes: vec![folder, SearchScope::ThisFolder, SearchScope::ThisPc],
            scope: self.scope,
            found: self.searched.as_ref().map(String::len),
            running: self.busy,
            note: (self.searched.as_deref() == Some("nothing")).then(|| "No matches".into()),
        }
    }
    fn set_search_scope(&mut self, scope: SearchScope, _: &mut Window, cx: &mut Context<Self>) {
        self.scope = scope;
        cx.emit(TabEvent::Search);
    }

    fn search_step(&mut self, step: SearchStep, _: &mut Window, _: &mut Context<Self>) -> bool {
        let steps = self.steps.as_mut();
        steps.map(|steps| steps.push(step)).is_some()
    }
    fn before_close(&mut self, _: &mut Window, _: &mut Context<Self>) -> CloseDecision {
        if self.busy {
            CloseDecision::Ask {
                title: "Close this tab?".into(),
                message: format!("{} is busy.", self.name).into(),
                confirm: "Close tab".into(),
            }
        } else {
            CloseDecision::Close
        }
    }
    fn set_active(&mut self, active: bool, _: &mut Window, _: &mut Context<Self>) {
        self.loaded |= active;
    }
}

fn name_in(request: &TabRequest) -> String {
    match (&request.location, &request.state) {
        (Some(location), _) => path_of(location),
        (None, Some(state)) => state.as_str().expect("a name").to_owned(),
        (None, None) => "home".to_owned(),
    }
}

impl Render for TestTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        div()
            .size_full()
            .debug_selector(|| "test.tab".into())
            .child(
                div()
                    .key_context(context::FILE_LIST)
                    .track_focus(&self.list)
                    .on_action(cx.listener(|tab, _: &Rename, _, _| tab.renamed += 1))
                    .on_action(cx.listener(|tab, _: &Delete, _, _| tab.deleted += 1))
                    .on_action(cx.listener(|tab, _: &QuickLook, _, _| tab.looked += 1))
                    .on_action(cx.listener(|tab, _: &ShowContextMenu, _, _| tab.menus += 1))
                    .on_action(
                        cx.listener(|tab, action: &MoveInList, _, _| tab.moves.push(*action)),
                    )
                    .size_80()
                    .child(self.field.clone()),
            )
    }
}

struct TestSection;

impl NavSection for TestSection {
    fn nodes(&self, _: &App) -> Vec<NavNode> {
        vec![
            NavNode::new("nav.home", "Home", IconName::Home).location(place("home")),
            NavNode::header(
                "nav.pinned",
                "Pinned",
                true,
                vec![
                    NavNode::new("nav.pinned:Downloads", "Downloads", IconName::Folder)
                        .location(place("downloads")),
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
            workbench.open_location(place(name), None, open_in, window, cx);
        });
    }
    fn menu(
        &mut self,
        id: &SharedString,
        _: &Entity<Workbench>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        vec![MenuItem::new("of", format!("Of {id}")).into()]
    }
}

/// A window with these tabs, the first one in front.
struct Fixture {
    cx: VisualTestContext,
    workbench: Entity<Workbench>,
}

impl Fixture {
    fn new(tabs: &[&str], cx: &mut TestAppContext) -> Self {
        Self::with(tabs, cx, |_| {})
    }

    /// The same, after `register` has added something of its own.
    fn with(tabs: &[&str], cx: &mut TestAppContext, register: impl FnOnce(&mut App)) -> Self {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            init(cx);
            register_tab_kind(
                TabKind::new(KIND, 0, |request, _, window, cx| {
                    let name = name_in(request);
                    Ok(cx.new(|cx| TestTab::new(&name, window, cx)))
                })
                .serves(|location| location.local().is_some())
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
                Command::new("files.delete", "Delete", Delete)
                    .icon(IconName::Delete)
                    .enabled(|scope, cx| match scope.selection(cx).count {
                        0 => Availability::DisabledBecause("Nothing is selected.".into()),
                        _ => Availability::Enabled,
                    }),
                cx,
            );
            register_command(
                Command::new("files.quick_look", "Quick Look", QuickLook),
                cx,
            );
            register_command(Command::new("test.terminal", "New terminal", Rename), cx);
            let section = cx.new(|_| TestSection);
            register_nav_section(0, section, cx);
            register(cx);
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

    /// Reads something of the current tab.
    fn current<T>(&mut self, read: impl FnOnce(&TestTab) -> T) -> T {
        let index = self.active();
        let tab = self.tab(index);
        tab.read_with(&self.cx, |tab, _| read(tab))
    }

    /// Lets the workbench do something.
    fn act(&mut self, act: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>)) {
        let workbench = self.workbench.clone();
        self.cx
            .update(|window, cx| workbench.update(cx, |workbench, cx| act(workbench, window, cx)));
        self.settle();
    }

    fn ids(&mut self) -> Vec<EntityId> {
        self.workbench.read_with(&self.cx, |workbench, _| {
            workbench.tabs().map(|tab| tab.entity_id()).collect()
        })
    }

    fn overlays_drawn(&mut self) -> usize {
        self.cx
            .update(|window, cx| OverlayStack::of(window, cx).read(cx).drawn())
    }

    fn shown(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.settle();
    }

    /// Presses F6 until the keyboard is there.
    fn go_to(&mut self, pane: Pane) {
        for _ in 0..8 {
            if self.pane() == Some(pane) {
                return;
            }
            self.keys("f6");
        }
        panic!("F6 does not reach {pane:?}");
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

    fn right_click(&mut self, id: &'static str) {
        let position = self.center(id);
        self.cx
            .simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
        self.cx
            .simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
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

    /// The accessibility tree as (automation id, role, name).
    fn accessibility(&mut self) -> Vec<(String, String, String)> {
        let nodes = self.aria().into_iter();
        nodes
            .map(|(id, aria)| {
                let text = |key: &str| aria[key].as_str().unwrap_or_default().to_owned();
                (id, text("role"), text("label"))
            })
            .collect()
    }

    /// The id of the selected element among those whose id starts like this.
    fn selected(&mut self, start: &str) -> String {
        let mut nodes = self.aria().into_iter();
        nodes
            .find(|(id, aria)| id.starts_with(start) && aria["selected"] == Value::Bool(true))
            .map(|(id, _)| id)
            .unwrap_or_default()
    }

    /// What accessibility tools see of each element, by its automation id. `control` gives an element the same text as
    /// element id and as automation id, and this dump shows only the first.
    fn aria(&mut self) -> Vec<(String, Value)> {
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
                Some((id.to_owned(), node["aria"].clone()))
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
            let ends = workbench.parts().0.read(cx).scroll_ends;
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
    fixture.keys("f6");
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
fn the_keyboard_goes_with_the_tab_in_front(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c", "d"], cx);
    for side in [false, true] {
        fixture.cx.update(|_, cx| {
            ShellLayout::update(cx, |layout| layout.side_tabs = side);
        });
        fixture.settle();
        // Another tab than the one with the focus ring, with the mouse and with the keys.
        fixture.go_to(Pane::Tabs);
        fixture.click("tabs.tab:3");
        assert_eq!((fixture.active(), fixture.pane()), (2, Some(Pane::Content)));
        for (keys, tab) in [("ctrl-tab", 3), ("ctrl-shift-tab", 2), ("ctrl-1", 0)] {
            fixture.go_to(Pane::Tabs);
            fixture.keys(keys);
            assert_eq!(
                (fixture.active(), fixture.pane()),
                (tab, Some(Pane::Content)),
                "{keys}"
            );
        }
        // The arrows went to a tab that is not in front, and the mouse then presses that one.
        fixture.go_to(Pane::Tabs);
        fixture.keys("right");
        fixture.click("tabs.tab:2");
        assert_eq!((fixture.active(), fixture.pane()), (1, Some(Pane::Content)));
        // The one that is in front already.
        fixture.go_to(Pane::Tabs);
        fixture.click("tabs.tab:2");
        assert_eq!((fixture.active(), fixture.pane()), (1, Some(Pane::Content)));
        fixture.keys("space");
        assert_eq!(fixture.active(), 1);
        fixture.go_to(Pane::Tabs);
        fixture.keys("ctrl-1");
        assert_eq!((fixture.active(), fixture.pane()), (0, Some(Pane::Content)));
    }
    // What is made or closed from the strip.
    fixture.go_to(Pane::Tabs);
    fixture.click("tabs.new");
    assert_eq!((fixture.active(), fixture.pane()), (4, Some(Pane::Content)));
    fixture.go_to(Pane::Tabs);
    fixture.middle_click("tabs.tab:2");
    assert_eq!(fixture.titles(), ["a", "c", "d", "home"]);
    assert_eq!((fixture.active(), fixture.pane()), (3, Some(Pane::Content)));
    fixture.go_to(Pane::Tabs);
    fixture.keys("ctrl-w");
    assert_eq!((fixture.active(), fixture.pane()), (2, Some(Pane::Content)));
}

#[gpui::test]
fn pressing_the_current_tab_leaves_a_name_that_is_edited(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    let tab = fixture.tab(0);
    let field = tab.read_with(&fixture.cx, |tab, cx| tab.field.focus_handle(cx));
    fixture.cx.update(|window, cx| window.focus(&field, cx));
    fixture.click("tabs.tab:1");
    fixture
        .cx
        .update(|window, _| assert!(field.is_focused(window)));
}

#[gpui::test]
fn f6_goes_through_the_panes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("alt-p");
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
    let second_part = first.read_with(&fixture.cx, |tab, cx| tab.field.focus_handle(cx));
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
    let field = tab.read_with(&fixture.cx, |tab, _| tab.field.clone());
    tab.update(&mut fixture.cx, |tab, cx| tab.select("report.pdf", cx));
    fixture.cx.update(|window, cx| {
        let handle = field.focus_handle(cx);
        window.focus(&handle, cx);
    });
    fixture.settle();
    // The field is inside the list, whose keys these are otherwise. A space or Delete at the end of the text leaves
    // nothing for the field to do, and still they are not for the list.
    fixture.type_text("a b");
    fixture.keys("space delete home delete f2 down shift-down enter backspace");
    let text = field.read_with(&fixture.cx, |field, _| field.text().clone());
    assert_eq!(text, " b ");
    tab.read_with(&fixture.cx, |tab, _| {
        assert_eq!((tab.deleted, tab.looked, tab.renamed), (0, 0, 0));
        assert!(tab.moves.is_empty());
    });
    assert_eq!(fixture.titles(), ["a"], "Backspace is not Back");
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
    assert_eq!(chosen.get(), 11, "a disabled item is passed by");
    fixture.keys("escape escape");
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
fn a_menu_opens_where_there_is_room(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let mut open = |at: gpui::Point<Pixels>| {
        fixture.cx.update(|window, cx| {
            let entries = (0..10)
                .map(|n| MenuItem::new(format!("item:{n}"), "Item").into())
                .collect();
            let options = MenuOptions {
                name: "Test".into(),
                placement: Placement::At(at),
                by_keyboard: true,
            };
            show_menu(entries, options, window, cx);
        });
        fixture.settle();
        let menu = fixture.cx.debug_bounds("menu").expect("it is open");
        fixture.keys("escape");
        assert!(!fixture.shown("menu"));
        menu
    };
    let at = point(px(400.), px(300.));
    assert_eq!(open(at).origin, at);
    // The window is 1440 by 900.
    let at = point(px(1400.), px(850.));
    assert_eq!(
        open(at).bottom_right(),
        at,
        "to the upper left of the pointer"
    );
    let menu = open(point(px(1400.), px(300.)));
    assert_eq!((menu.right(), menu.top()), (px(1400.), px(300.)));
}

#[gpui::test]
fn the_right_button_opens_the_next_menu(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c", "d"], cx);
    let right = |fixture: &mut Fixture, id: &'static str| {
        let at = fixture.center(id);
        fixture
            .cx
            .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        fixture.settle();
        fixture
            .cx
            .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        fixture.settle();
        at
    };
    let first = right(&mut fixture, "tabs.tab:1");
    let menu = fixture.cx.debug_bounds("menu").expect("the menu of a tab");
    assert_eq!(menu.origin, first);
    // Somewhere the first menu does not cover.
    let second = right(&mut fixture, "tabs.tab:4");
    let menu = fixture
        .cx
        .debug_bounds("menu")
        .expect("the menu of the other");
    assert_eq!(menu.origin, second);
    // A tap: the button is up again before the window has drawn anything. It opens the menu of what is there too, and so
    // does the next one.
    for id in ["tabs.tab:1", "tabs.tab:4"] {
        let at = fixture.center(id);
        fixture.right_click(id);
        let menu = fixture.cx.debug_bounds("menu").expect("the menu of a tap");
        assert_eq!(menu.origin, at, "{id}");
    }
    fixture.keys("escape");
    assert!(!fixture.shown("menu"));
    assert_eq!(fixture.pane(), Some(Pane::Content));
}

#[gpui::test]
fn a_menu_is_complete_in_its_first_frame_and_gone_in_the_next(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    // Below the pointer, and above it where there is no room.
    for y in [300., 890.] {
        fixture.cx.update(|window, cx| {
            let options = MenuOptions {
                name: "Test".into(),
                placement: Placement::At(point(px(400.), px(y))),
                by_keyboard: false,
            };
            let entries = vec![MenuItem::new("one", "One").into()];
            show_menu(entries, options, window, cx);
        });
        fixture.cx.run_until_parked();
        fixture.cx.platform_window().simulate_scheduled_frame();
        let first = fixture.cx.debug_bounds("menu").expect("it is open");
        let edge = if y < 500. {
            first.top()
        } else {
            first.bottom()
        };
        assert_eq!(edge, px(y));
        // It takes no more than one frame after that one, for what was measured in it, and the menu stays where it was.
        let mut more = 0;
        while fixture.cx.platform_window().frame_scheduled() {
            more += 1;
            assert!(more < 2, "it is animated");
            fixture.cx.platform_window().simulate_scheduled_frame();
            fixture.cx.run_until_parked();
        }
        fixture.wait(std::time::Duration::from_millis(200));
        assert_eq!(fixture.cx.debug_bounds("menu"), Some(first));

        fixture.cx.simulate_mouse_down(
            point(px(1000.), px(700.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        fixture.cx.run_until_parked();
        assert_eq!(fixture.overlays_drawn(), 0, "at once");
        fixture.settle();
    }
}

#[gpui::test]
fn a_menu_without_anything_in_it_does_not_open(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let menu = fixture.cx.update(|window, cx| {
        let options = MenuOptions {
            name: "Test".into(),
            placement: Placement::At(point(px(400.), px(300.))),
            by_keyboard: true,
        };
        // None of the commands is there.
        let entries = vec![MenuEntry::IconRow(Vec::new()), MenuEntry::Separator];
        show_menu(entries, options, window, cx)
    });
    assert_eq!(menu, None);
    fixture.settle();
    assert_eq!(fixture.pane(), Some(Pane::Content));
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
    let homes = ["home (C:)", "home (C:)"];
    assert_eq!(fixture.titles(), ["downloads", homes[0], homes[1], "b"]);

    // Coming back starts at the place the tab shows, not where the keyboard was before.
    fixture.keys("f6 shift-f6 up enter");
    assert_eq!(
        fixture.titles(),
        ["downloads", homes[0], homes[1], "b"],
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
    fixture.keys("alt-p");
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
    fixture.keys("alt-p");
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
        ("commands.delete", "Button", "Delete"),
        ("commands.terminal", "Button", "New terminal"),
        ("commands.terminal.menu", "Button", "New terminal options"),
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
        .read_with(&fixture.cx, |workbench, _| workbench.parts().1.entity_id());
    fixture.cx.update(|_, cx| cx.notify(row));
    fixture.settle();
    assert_eq!(renders.get(), before);
    tab.update(&mut fixture.cx, |_, cx| cx.notify());
    fixture.settle();
    assert_eq!(renders.get(), before + 1);
}

#[gpui::test]
fn a_greyed_menu_item_says_why_and_is_highlighted(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.act(|_, window, cx| {
        let entries = vec![
            MenuItem::new("open", "Open").into(),
            MenuItem::new("delete", "Delete")
                .disabled_because("Windows uses this file.")
                .into(),
        ];
        let options = MenuOptions {
            name: "Context menu".into(),
            placement: Placement::At(point(px(300.), px(300.))),
            by_keyboard: false,
        };
        show_menu(entries, options, window, cx);
    });
    let item = fixture.center("menu.delete");
    fixture
        .cx
        .simulate_mouse_move(item, None, Modifiers::none());
    fixture.wait(std::time::Duration::from_secs(1));
    assert!(fixture.shown("tooltip"));
    // The pointer is on it for the menu as well: the arrows go on from there.
    fixture.keys("up");
    assert!(!fixture.shown("tooltip"), "a key puts it away");
    fixture.keys("enter");
    assert!(!fixture.shown("menu.open"));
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

// What the parts of Bex know of each other

#[gpui::test]
fn places_open_in_the_kind_of_tab_that_serves_them(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "z"], cx);
    let mut open = |path: &str, select: Option<&str>, open_in| {
        let (location, select) = (place(path), select.map(|name| NameRef::new(name).to_name()));
        fixture.act(|workbench, window, cx| {
            workbench.open_location(location, select, open_in, window, cx);
        });
        let selected = fixture.current(|tab| tab.selected.clone());
        (fixture.titles(), fixture.active(), selected)
    };
    assert_eq!(
        open("b", Some("report.pdf"), OpenIn::Here),
        (vec!["b".into(), "z".into()], 0, Some("report.pdf".into()))
    );
    let (titles, active, _) = open("c", None, OpenIn::Background);
    assert_eq!(
        (titles, active),
        (vec!["b".into(), "c".into(), "z".into()], 0)
    );
    let (titles, active, _) = open("d", None, OpenIn::NewTab);
    assert_eq!(
        titles,
        ["b", "c", "d", "z"],
        "the second one goes behind the first"
    );
    assert_eq!(active, 2);
    // Nobody shows buckets here.
    fixture.act(|workbench, window, cx| {
        let bucket = Location::parse("s3://bucket/logs/").expect("a place");
        workbench.open_location(bucket, None, OpenIn::Here, window, cx);
    });
    assert_eq!(fixture.titles(), ["b", "c", "d", "z"]);
}

#[gpui::test]
fn a_disabled_command_does_nothing_until_something_is_selected(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.keys("delete");
    fixture.click("commands.delete");
    assert_eq!(fixture.current(|tab| tab.deleted), 0);
    // The bar hears of it through the event alone.
    fixture
        .tab(0)
        .update(&mut fixture.cx, |tab, cx| tab.select("report.pdf", cx));
    fixture.settle();
    fixture.click("commands.delete");
    fixture.keys("delete");
    assert_eq!(fixture.current(|tab| tab.deleted), 2);
}

/// The command comes from one crate and the tab from another, which knows more about its items.
#[gpui::test]
fn a_tab_can_say_why_a_command_is_not_possible(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let availability = |fixture: &mut Fixture, item: &str| {
        fixture
            .tab(0)
            .update(&mut fixture.cx, |tab, cx| tab.select(item, cx));
        fixture.settle();
        fixture.keys("delete");
        let workbench = fixture.workbench.clone();
        fixture.cx.update(|window, cx| {
            let scope = workbench.read(cx).command_scope(window, cx);
            let delete = Command::find("files.delete", cx).expect("a command");
            delete.availability(&scope, cx)
        })
    };
    assert_eq!(
        availability(&mut fixture, "pagefile.sys")
            .reason()
            .as_deref(),
        Some("Windows uses this file.")
    );
    assert_eq!(fixture.current(|tab| tab.deleted), 0);
    assert!(availability(&mut fixture, "report.pdf").is_enabled());
    assert_eq!(fixture.current(|tab| tab.deleted), 1);
}

struct Noted {
    /// What was selected when it was made.
    text: SharedString,
    focus_handle: FocusHandle,
}
impl Noted {
    fn new(workbench: &Entity<Workbench>, cx: &mut Context<Self>) -> Self {
        let tab = workbench.read(cx).active_tab().map(|tab| tab.title(cx));
        Self {
            text: tab.unwrap_or_else(|| "no tab".into()),
            focus_handle: cx.focus_handle(),
        }
    }
}
impl Focusable for Noted {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl PreviewView for Noted {
    fn name(&self, _: &App) -> SharedString {
        format!("Preview of {}", self.text).into()
    }
}
impl Render for Noted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus_handle)
            .control("noted", Role::Label, self.text.clone())
            .size_full()
    }
}

#[gpui::test]
fn what_is_registered_can_look_at_the_window_it_is_made_for(cx: &mut TestAppContext) {
    let mut fixture = Fixture::with(&["a", "b"], cx, |cx| {
        register_status_item(
            StatusItem {
                side: StatusSide::Right,
                order: 0,
                create: Rc::new(|workbench, _, cx| {
                    workbench.update(cx, |_, cx| cx.notify());
                    cx.new(|cx| Noted::new(workbench, cx)).into()
                }),
            },
            cx,
        );
        register_preview(|workbench, _, cx| Noted::new(workbench, cx), cx);
    });
    fixture.keys("ctrl-2 alt-p");
    let nodes = fixture.accessibility();
    let preview = nodes.iter().find(|node| node.0 == "preview");
    assert_eq!(preview.expect("the pane").2, "Preview of b");
    fixture.keys("f6");
    assert_eq!(fixture.pane(), Some(Pane::Preview));
}

#[gpui::test]
fn a_tab_is_told_the_width_that_it_gets(cx: &mut TestAppContext) {
    let mut fixture = Fixture::with(&["a"], cx, |cx| {
        register_preview(|workbench, _, cx| Noted::new(workbench, cx), cx);
    });
    for side_tabs in [false, true] {
        for preview in [true, false] {
            // Wide, the preview pane narrow, the preview pane gone, the navigation pane gone.
            for width in [1440., 1054., 900., 700.] {
                fixture.cx.update(|_, cx| {
                    ShellLayout::update(cx, |layout| {
                        layout.side_tabs = side_tabs;
                        layout.preview = preview;
                    });
                });
                fixture.cx.simulate_resize(size(px(width), px(700.)));
                fixture.settle();
                let told = fixture
                    .cx
                    .update(|window, cx| ShellLayout::tab_width(window, cx));
                let got = fixture.cx.debug_bounds("test.tab").expect("the tab");
                assert_eq!(
                    told, got.size.width,
                    "{width} wide, side tabs {side_tabs}, preview {preview}"
                );
            }
        }
    }
    // The pane is really there in the first round: the tab is narrower by it.
    fixture.cx.update(|_, cx| {
        ShellLayout::update(cx, |layout| {
            layout.side_tabs = false;
            layout.preview = true;
        });
    });
    fixture.cx.simulate_resize(size(px(1440.), px(700.)));
    fixture.settle();
    let with = fixture.cx.debug_bounds("test.tab").expect("the tab");
    assert_eq!(with.size.width, px(1440. - 248. - 1. - 360.));
}

// Panels that leave the keyboard in the list

struct TestPanel {
    items: usize,
    index: usize,
    focus_handle: FocusHandle,
}
impl EventEmitter<DismissEvent> for TestPanel {}
impl Focusable for TestPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl Render for TestPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .key_context(context::QUICK_LOOK)
            .track_focus(&self.focus_handle)
            .control("quicklook", Role::Region, "Quick Look")
            .on_action(cx.listener(|_, _: &PlayOrClose, _, cx| cx.emit(DismissEvent)))
            .size_64();
        if self.items > 1 {
            panel.on_action(cx.listener(|panel, _: &NextItem, _, _| panel.index += 1))
        } else {
            panel
        }
    }
}

fn open_panel(fixture: &mut Fixture, items: usize) -> Entity<TestPanel> {
    let index = fixture.active();
    let tab = fixture.ids()[index];
    let panel = fixture.cx.update(|window, cx| {
        register_command(
            Command::new("quicklook.next", "Next item", NextItem).internal(),
            cx,
        );
        register_command(
            Command::new("quicklook.play_or_close", "Play or close", PlayOrClose).internal(),
            cx,
        );
        let panel = cx.new(|cx| TestPanel {
            items,
            index: 0,
            focus_handle: cx.focus_handle(),
        });
        let options = OverlayOptions::panel(Placement::Center)
            .without_focus()
            .for_tab(tab);
        show_overlay(panel.clone(), options, window, cx);
        panel
    });
    fixture.settle();
    panel
}

#[gpui::test]
fn quick_look_leaves_the_keyboard_in_the_list(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    let panel = open_panel(&mut fixture, 1);
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("down f2 right");
    fixture.current(|tab| {
        assert_eq!(tab.renamed, 1);
        let to: Vec<_> = tab.moves.iter().map(|action| action.to).collect();
        assert_eq!(to, [ListStep::Down, ListStep::Right]);
    });
    assert_eq!(panel.read_with(&fixture.cx, |panel, _| panel.index), 0);
    // Space belongs to the panel now, and to the list again when it is gone.
    fixture.keys("space");
    assert!(!fixture.shown("quicklook"));
    assert_eq!(fixture.current(|tab| tab.looked), 0);
    fixture.keys("space");
    assert_eq!(fixture.current(|tab| tab.looked), 1);

    // With several items the arrows go through them.
    let panel = open_panel(&mut fixture, 2);
    fixture.keys("right");
    assert_eq!(panel.read_with(&fixture.cx, |panel, _| panel.index), 1);
    assert_eq!(fixture.current(|tab| tab.moves.len()), 2);
    fixture.keys("escape");
    assert!(!fixture.shown("quicklook"));
    assert_eq!(fixture.pane(), Some(Pane::Content));

    // It goes with its tab.
    open_panel(&mut fixture, 1);
    fixture.keys("ctrl-tab");
    assert!(!fixture.shown("quicklook"));
}

#[gpui::test]
fn a_name_that_is_edited_gets_the_keys_of_quick_look(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    open_panel(&mut fixture, 2);
    let field = fixture.current(|tab| tab.field.clone());
    fixture.cx.update(|window, cx| {
        let handle = field.focus_handle(cx);
        window.focus(&handle, cx);
    });
    fixture.settle();
    fixture.type_text("a b");
    assert!(fixture.shown("quicklook"));
    assert_eq!(
        field.read_with(&fixture.cx, |field, _| field.text().clone()),
        "a b"
    );
}

#[gpui::test]
fn alt_p_in_a_narrow_window_is_quick_look(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.simulate_resize(size(px(900.), px(600.)));
    fixture.settle();
    fixture.keys("alt-p");
    assert_eq!(fixture.current(|tab| tab.looked), 1);
    let layout = fixture.cx.update(|_, cx| ShellLayout::get(cx));
    assert!(!layout.preview, "the next wide window looks as before");
}

#[gpui::test]
fn a_tab_without_files_has_no_preview_pane(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "terminal"], cx);
    let is_on = |fixture: &mut Fixture| fixture.cx.update(|_, cx| ShellLayout::get(cx).preview);
    fixture.keys("alt-p");
    assert!(fixture.shown("preview"));
    fixture.keys("ctrl-2");
    assert!(!fixture.shown("preview") && !fixture.shown("preview.splitter"));
    // There is nothing to switch, and nothing changes out of sight.
    fixture.keys("alt-p");
    assert!(is_on(&mut fixture));
    assert_eq!(fixture.current(|tab| tab.looked), 0);
    // With something selected it is Quick Look, as in a narrow window.
    fixture
        .tab(1)
        .update(&mut fixture.cx, |tab, cx| tab.select("notes.txt", cx));
    fixture.settle();
    fixture.keys("alt-p");
    assert!(is_on(&mut fixture));
    assert_eq!(fixture.current(|tab| tab.looked), 1);
    fixture.keys("ctrl-1");
    assert!(fixture.shown("preview"), "the other tabs keep theirs");
}

// Dialogs and closing

/// A field that can go away while it has the keyboard, as in a dialog with several pages.
struct Vanishing {
    focus_handle: Option<FocusHandle>,
}
impl Render for Vanishing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_8()
            .children(self.focus_handle.as_ref().map(|handle| {
                div()
                    .track_focus(handle)
                    .key_context(context::TEXT_FIELD)
                    .size_4()
            }))
    }
}

#[gpui::test]
fn the_keyboard_never_falls_through_a_dialog(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture
        .tab(0)
        .update(&mut fixture.cx, |tab, cx| tab.select("report.pdf", cx));
    let page = fixture.cx.update(|window, cx| {
        let page = cx.new(|cx| Vanishing {
            focus_handle: Some(cx.focus_handle()),
        });
        show_dialog(
            Dialog::new("test", "Two pages", "Next").content(page.clone()),
            window,
            cx,
        );
        page
    });
    fixture.settle();
    fixture.cx.update(|window, cx| {
        let handle = page.read(cx).focus_handle.clone().expect("it is there");
        window.focus(&handle, cx);
    });
    fixture.settle();
    page.update(&mut fixture.cx, |page, cx| {
        page.focus_handle = None;
        cx.notify();
    });
    fixture.settle();
    assert_eq!(fixture.pane(), None);
    fixture.keys("delete f2");
    assert_eq!(fixture.current(|tab| (tab.deleted, tab.renamed)), (0, 0));
    fixture.keys("escape");
    assert!(!fixture.shown("dialog.test"));
    assert_eq!(fixture.pane(), Some(Pane::Content));
}

#[gpui::test]
fn a_press_between_the_buttons_leaves_the_keyboard_in_the_dialog(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.update(|window, cx| {
        let dialog = Dialog::new("test", "Properties", "Close").without_cancel();
        show_dialog(dialog, window, cx);
    });
    fixture.settle();
    let focused = |fixture: &mut Fixture| fixture.cx.update(|window, cx| window.focused(cx));
    let before = focused(&mut fixture);
    let button = fixture.cx.debug_bounds("dialog.primary").expect("Close");
    let below = gpui::point(button.center().x, button.bottom() + px(6.));
    for pressed in [MouseButton::Left, MouseButton::Right] {
        fixture
            .cx
            .simulate_mouse_down(below, pressed, Modifiers::none());
        fixture
            .cx
            .simulate_mouse_up(below, pressed, Modifiers::none());
        fixture.settle();
        assert!(fixture.shown("dialog.test"), "that was beside the dialog");
        assert_eq!(focused(&mut fixture), before, "{pressed:?}");
    }
    fixture.keys("escape");
    assert!(!fixture.shown("dialog.test"));
}

#[gpui::test]
fn a_dialog_waits_until_it_is_ready(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let ready = Rc::new(Cell::new(false));
    let answers = Rc::new(RefCell::new(Vec::new()));
    let (is_ready, told) = (ready.clone(), answers.clone());
    let page = fixture.cx.update(|window, cx| {
        let page = cx.new(|cx| Vanishing {
            focus_handle: Some(cx.focus_handle()),
        });
        let dialog = Dialog::new("test", "New folder", "Create")
            .content(page.clone())
            .ready_when(move |_| is_ready.get())
            .on_answer(move |answer, _, _| told.borrow_mut().push(answer));
        show_dialog(dialog, window, cx);
        page
    });
    fixture.settle();
    fixture.cx.update(|window, cx| {
        let handle = page.read(cx).focus_handle.clone().expect("it is there");
        window.focus(&handle, cx);
    });
    fixture.settle();
    fixture.keys("enter");
    let button = fixture.center("dialog.primary");
    fixture.cx.simulate_click(button, Modifiers::none());
    fixture.settle();
    assert!(fixture.shown("dialog.test"));
    assert_eq!(*answers.borrow(), []);

    ready.set(true);
    page.update(&mut fixture.cx, |_, cx| cx.notify());
    fixture.settle();
    fixture.cx.simulate_click(button, Modifiers::none());
    fixture.settle();
    assert!(!fixture.shown("dialog.test"));
    assert_eq!(*answers.borrow(), [DialogAnswer::Primary]);
}

/// What a dialog asks with: a name, a check box and radio buttons.
struct Form {
    name: Entity<TextField>,
    all: bool,
    choice: usize,
    stops: [FocusHandle; 2],
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            name: cx.new(|cx| TextField::new("form.name", "Name", window, cx)),
            all: false,
            choice: 0,
            stops: [(); 2].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)),
        }
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .child(self.name.clone())
            .child(
                Checkbox::new("form.all", "Do this for all", self.all)
                    .track_focus(&self.stops[0])
                    .on_change(cx.processor(|form: &mut Form, all, _, cx| {
                        form.all = all;
                        cx.notify();
                    })),
            )
            .child(
                RadioGroup::new("form.choice", "Choice", Some(self.choice))
                    .option("form.one", "One")
                    .option("form.two", "Two")
                    .track_focus(&self.stops[1])
                    .on_select(cx.processor(|form: &mut Form, choice, _, cx| {
                        form.choice = choice;
                        cx.notify();
                    })),
            )
    }
}

/// Opens a dialog with a form that is ready when it has a name.
fn show_form(
    fixture: &mut Fixture,
    more: impl FnOnce(Dialog, &Form) -> Dialog,
) -> (Entity<Form>, Rc<RefCell<Vec<DialogAnswer>>>) {
    let answers = Rc::new(RefCell::new(Vec::new()));
    let told = answers.clone();
    let form = fixture.cx.update(|window, cx| {
        let form = cx.new(|cx| Form::new(window, cx));
        let name = form.read(cx).name.clone();
        let dialog = Dialog::new("test", "New folder", "Create")
            .content(form.clone())
            .ready_when(move |cx| !name.read(cx).text().is_empty())
            .on_answer(move |answer, _, _| told.borrow_mut().push(answer));
        let dialog = more(dialog, form.read(cx));
        show_dialog(dialog, window, cx);
        form
    });
    fixture.settle();
    (form, answers)
}

#[gpui::test]
fn a_dialog_starts_where_the_answer_goes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let (form, answers) = show_form(&mut fixture, |dialog, _| dialog);
    fixture.type_text("Holiday");
    let name = form.read_with(&fixture.cx, |form, cx| form.name.read(cx).text().clone());
    assert_eq!(name, "Holiday");
    fixture.keys("enter");
    assert_eq!(*answers.borrow(), [DialogAnswer::Primary]);

    // In something else than the first field, if the owner says so.
    let (form, answers) = show_form(&mut fixture, |dialog, form| dialog.start_on(&form.stops[1]));
    fixture.keys("down");
    assert_eq!(form.read_with(&fixture.cx, |form, _| form.choice), 1);
    fixture.keys("escape");
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);

    // On Cancel, if a wrong Enter would do harm, also with fields.
    let (_, answers) = show_form(&mut fixture, |dialog, _| dialog.start_on_cancel());
    fixture.keys("enter");
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);

    // Never on a button that is greyed out.
    let answers = Rc::new(RefCell::new(Vec::new()));
    let told = answers.clone();
    fixture.cx.update(|window, cx| {
        let dialog = Dialog::new("test", "Wait", "Go on")
            .ready_when(|_| false)
            .on_answer(move |answer, _, _| told.borrow_mut().push(answer));
        show_dialog(dialog, window, cx);
    });
    fixture.settle();
    fixture.keys("enter");
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);
    assert_eq!(fixture.pane(), Some(Pane::Content));

    // Nor behind the dialog, when it has nothing for the keyboard yet.
    let ready = Rc::new(Cell::new(false));
    let is_ready = ready.clone();
    let page = fixture.cx.update(|window, cx| {
        let page = cx.new(|_| Vanishing { focus_handle: None });
        let dialog = Dialog::new("test", "Wait", "Close")
            .content(page.clone())
            .without_cancel()
            .ready_when(move |_| is_ready.get());
        show_dialog(dialog, window, cx);
        page
    });
    fixture.settle();
    fixture.keys("delete");
    assert_eq!(fixture.current(|tab| tab.deleted), 0);
    ready.set(true);
    page.update(&mut fixture.cx, |_, cx| cx.notify());
    fixture.settle();
    fixture.keys("enter");
    assert!(!fixture.shown("dialog.test"));
}

#[gpui::test]
fn tab_goes_around_in_a_dialog(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let (form, answers) = show_form(&mut fixture, |dialog, _| dialog);
    fixture.type_text("a");
    // Check box, radio buttons, Create, Cancel, and the name again. Shift+Tab goes back to the check box.
    fixture.keys("tab tab tab tab tab b tab tab shift-tab space");
    let (name, all) = form.read_with(&fixture.cx, |form, cx| {
        (form.name.read(cx).text().clone(), form.all)
    });
    assert!(name.contains('b') && all, "{name} {all}");
    assert_eq!(*answers.borrow(), []);
}

#[gpui::test]
fn enter_on_a_check_box_answers_the_dialog(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    for stop in 0..2 {
        let (form, answers) = show_form(&mut fixture, |dialog, form| {
            dialog.start_on(&form.stops[stop])
        });
        // Not yet: there is no name. And Enter does not check the box instead.
        fixture.keys("enter");
        assert_eq!(*answers.borrow(), []);
        assert!(!form.read_with(&fixture.cx, |form, _| form.all));

        let name = form.read_with(&fixture.cx, |form, _| form.name.clone());
        name.update(&mut fixture.cx, |name, cx| name.set_text("a", cx));
        fixture.settle();
        fixture.keys("space enter");
        assert_eq!(form.read_with(&fixture.cx, |form, _| form.all), stop == 0);
        assert_eq!(*answers.borrow(), [DialogAnswer::Primary]);
    }
}

#[gpui::test]
fn a_dialog_fades_for_the_mouse_and_not_for_the_keyboard(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "busy"], cx);
    fixture.keys("ctrl-2 ctrl-w");
    assert_eq!(fixture.overlays_drawn(), 1);
    fixture.cx.simulate_keystrokes("escape");
    fixture.cx.run_until_parked();
    assert_eq!(fixture.overlays_drawn(), 0, "at once");
    fixture.settle();

    fixture.keys("ctrl-w");
    let cancel = fixture.center("dialog.cancel");
    fixture.cx.simulate_click(cancel, Modifiers::none());
    fixture.cx.run_until_parked();
    assert_eq!(fixture.overlays_drawn(), 1, "it fades out");
    fixture.wait(bex_ui::motion::DURATION_DIALOG_OUT);
    assert_eq!(fixture.overlays_drawn(), 0);
}

#[gpui::test]
fn a_dialog_that_is_answered_while_it_opens_leaves_from_where_it_is(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "busy"], cx);
    let frames = |fixture: &mut Fixture, count: usize| {
        for _ in 0..count {
            fixture.cx.run_until_parked();
            fixture.cx.platform_window().simulate_scheduled_frame();
            let frame = std::time::Duration::from_millis(8);
            fixture.cx.scheduler().advance_clock(frame);
        }
    };
    let progress = |fixture: &mut Fixture| {
        fixture
            .cx
            .update(|window, cx| OverlayStack::of(window, cx).read(cx).progress())
            .expect("it is drawn")
    };
    let tab = fixture.center("tabs.tab:2");
    let none = Modifiers::none();
    let middle = MouseButton::Middle;
    fixture.cx.simulate_mouse_down(tab, middle, none);
    fixture.cx.simulate_mouse_up(tab, middle, none);
    frames(&mut fixture, 4);
    let halfway = progress(&mut fixture);
    assert!(halfway > 0.1 && halfway < 0.95, "{halfway}");
    let cancel = fixture.center("dialog.cancel");
    fixture.cx.simulate_click(cancel, none);
    frames(&mut fixture, 2);
    assert_eq!(fixture.overlays_drawn(), 1);
    let left = progress(&mut fixture);
    assert!(left >= halfway && left < 1., "it does not flash: {left}");
    fixture.wait(bex_ui::motion::DURATION_DIALOG_OUT);
    assert_eq!(fixture.overlays_drawn(), 0);
}

#[gpui::test]
fn a_double_click_never_answers_the_question_it_opened(cx: &mut TestAppContext) {
    let time = std::time::Duration::from_millis(500);
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.update(|_, cx| set_double_click_time(time, cx));
    fixture.click("tabs.tab:1");
    let (_, answers) = show_form(&mut fixture, |dialog, _| dialog);
    fixture.click("dialog.cancel");
    assert_eq!(*answers.borrow(), [], "nobody has read it yet");
    assert!(fixture.shown("dialog.test"));
    fixture.wait(time);
    fixture.click("dialog.cancel");
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);

    // No click opened this one, so the pointer is not in the middle of anything.
    fixture.keys("ctrl-1");
    let (_, answers) = show_form(&mut fixture, |dialog, _| dialog);
    fixture.click("dialog.cancel");
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);
}

/// Each click that comes too early puts the end of the pause off. Six of them last longer than one pause.
#[gpui::test]
fn a_row_of_clicks_never_answers_the_question_it_opened(cx: &mut TestAppContext) {
    let time = std::time::Duration::from_millis(500);
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.update(|_, cx| set_double_click_time(time, cx));
    fixture.click("tabs.tab:1");
    let (_, answers) = show_form(&mut fixture, |dialog, _| dialog);
    for _ in 0..6 {
        fixture.wait(time * 3 / 10);
        fixture.click("dialog.cancel");
    }
    assert_eq!(*answers.borrow(), [], "nobody has read it yet");
    fixture.wait(time);
    fixture.click("dialog.cancel");
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);
}

/// The button is gone by the time of the second press, and what was behind it must not get that one.
#[gpui::test]
fn a_double_click_on_an_answer_goes_no_further(cx: &mut TestAppContext) {
    let time = std::time::Duration::from_millis(500);
    let mut fixture = Fixture::new(&["a", "b"], cx);
    fixture.cx.update(|_, cx| set_double_click_time(time, cx));
    fixture.keys("ctrl-1");
    let (_, answers) = show_form(&mut fixture, |dialog, _| dialog);
    let button = fixture.center("dialog.cancel");
    let behind = fixture.center("tabs.tab:2");
    fixture.cx.simulate_click(button, Modifiers::none());
    assert_eq!(*answers.borrow(), [DialogAnswer::Cancel]);
    let second = |fixture: &mut Fixture| {
        let button = MouseButton::Left;
        let position = behind;
        fixture.cx.simulate_event(MouseDownEvent {
            button,
            position,
            click_count: 2,
            ..Default::default()
        });
        fixture.cx.simulate_event(MouseUpEvent {
            button,
            position,
            click_count: 2,
            ..Default::default()
        });
        fixture.settle();
    };
    second(&mut fixture);
    assert_eq!(fixture.active(), 0);
    fixture.wait(time);
    second(&mut fixture);
    assert_eq!(fixture.active(), 1);
}

#[gpui::test]
fn several_busy_tabs_ask_one_after_the_other(cx: &mut TestAppContext) {
    let tabs = ["a", "busy1", "b", "busy2", "busy3"];
    let mut fixture = Fixture::new(&tabs, cx);
    let others = fixture.ids()[1..].to_vec();
    fixture.act(|workbench, window, cx| workbench.close_tabs(others, window, cx));
    assert_eq!(fixture.titles(), ["a", "busy1", "busy2", "busy3"]);
    assert_eq!(fixture.overlays_drawn(), 1, "one question at a time");
    assert_eq!(fixture.active(), 1, "the tab in question is in front");
    fixture.keys("enter");
    assert_eq!(fixture.titles(), ["a", "busy2", "busy3"]);
    assert!(fixture.shown("dialog.closetab"));
    fixture.keys("escape");
    assert_eq!(fixture.titles(), ["a", "busy2", "busy3"]);
    assert_eq!(fixture.overlays_drawn(), 0, "Cancel stops the rest");

    // The program of a tab ends while its question is open: the question has no meaning any more.
    let others = fixture.ids()[1..].to_vec();
    fixture.act(|workbench, window, cx| workbench.close_tabs(others, window, cx));
    fixture
        .tab(1)
        .update(&mut fixture.cx, |_, cx| cx.emit(TabEvent::CloseRequested));
    fixture.settle();
    assert_eq!(fixture.titles(), ["a", "busy3"]);
    assert_eq!(fixture.overlays_drawn(), 1, "the next one asks");
    fixture.keys("enter");
    assert_eq!(fixture.titles(), ["a"]);
}

/// What the question on the screen says: its title, its message and its main button.
fn question(fixture: &mut Fixture, id: &str) -> [String; 3] {
    let nodes = fixture.aria();
    let text = |wanted: &str, key: &str| {
        let node = nodes.iter().find(|(id, _)| id == wanted);
        let text = node.and_then(|(_, aria)| aria[key].as_str());
        text.unwrap_or_default().to_owned()
    };
    [
        text(id, "label"),
        text(id, "description"),
        text("dialog.primary", "label"),
    ]
}

#[gpui::test]
fn closing_the_window_asks_once_about_the_window(cx: &mut TestAppContext) {
    let tabs = ["a", "busy1", "b", "busy2", "busy3"];
    let mut fixture = Fixture::new(&tabs, cx);
    let close = |fixture: &mut Fixture| {
        assert!(!fixture.cx.simulate_close());
        fixture.settle();
    };
    close(&mut fixture);
    assert_eq!(
        fixture.active(),
        1,
        "one of the tabs in question is in front"
    );
    assert!(!fixture.shown("dialog.closetab"));
    let asked = question(&mut fixture, "dialog.closewindow");
    let message = "busy1 is busy. busy2 is busy. busy3 is busy.";
    assert_eq!(asked, ["Close this window?", message, "Close window"]);
    fixture.keys("escape");
    assert_eq!(fixture.titles(), tabs, "Cancel closes nothing");
    assert_eq!(fixture.overlays_drawn(), 0);

    // The program of the first one ends. The others are still busy.
    close(&mut fixture);
    fixture
        .tab(1)
        .update(&mut fixture.cx, |_, cx| cx.emit(TabEvent::CloseRequested));
    fixture.settle();
    assert_eq!(fixture.titles(), ["a", "b", "busy2", "busy3"]);
    let asked = question(&mut fixture, "dialog.closewindow");
    assert_eq!(asked[1], "busy2 is busy. busy3 is busy.", "it still asks");
    fixture.click("dialog.primary");
    assert!(!fixture.window_exists(), "one answer is enough");
}

#[gpui::test]
fn closing_the_last_tab_asks_about_the_tab(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["busy"], cx);
    fixture.keys("ctrl-w");
    let asked = question(&mut fixture, "dialog.closetab");
    assert_eq!(asked, ["Close this tab?", "busy is busy.", "Close tab"]);
}

#[gpui::test]
fn a_window_asks_its_tabs_and_then_the_other_crates(cx: &mut TestAppContext) {
    let running = Rc::new(Cell::new(true));
    let guard = running.clone();
    let mut fixture = Fixture::with(&["busy"], cx, |cx| {
        register_close_guard(
            0,
            move |_, _, _| {
                if guard.get() {
                    CloseDecision::Ask {
                        title: "Close Bex?".into(),
                        message: "2 file operations are still running.".into(),
                        confirm: "Close anyway".into(),
                    }
                } else {
                    CloseDecision::Close
                }
            },
            cx,
        );
    });
    // Ctrl+W on the last tab is closing the window.
    fixture.keys("ctrl-w");
    assert!(fixture.shown("dialog.closetab"));
    fixture.keys("enter");
    assert!(fixture.shown("dialog.closewindow"));
    fixture.keys("escape");
    assert_eq!(fixture.titles(), ["busy"], "nothing was closed on the way");

    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    fixture.keys("enter");
    assert!(fixture.shown("dialog.closewindow"));
    // The title bar works above a dialog. A second press on Close is not a second question.
    assert!(!fixture.cx.simulate_close());
    fixture.settle();
    assert_eq!(fixture.overlays_drawn(), 1);
    fixture.keys("enter");
    assert!(!fixture.window_exists());
}

#[gpui::test]
fn a_window_can_wait_for_what_runs_in_it(cx: &mut TestAppContext) {
    let mut fixture = Fixture::with(&["a"], cx, |cx| {
        register_close_guard(
            0,
            |_, _, _| CloseDecision::AskOrWait {
                title: "2 operations are still running.".into(),
                message: "What is done stays.".into(),
                wait: "Finish, then close".into(),
                on_wait: OnWait(|window, _| window.set_window_title("waits")),
                confirm: "Cancel them and close".into(),
                stay: "Keep Bex open".into(),
            },
            cx,
        );
    });
    let title = |fixture: &mut Fixture| fixture.cx.window_title();
    fixture.keys("ctrl-w escape");
    assert!(fixture.window_exists());
    assert_ne!(title(&mut fixture).as_deref(), Some("waits"));
    fixture.keys("ctrl-w enter");
    assert!(fixture.window_exists(), "not yet");
    assert_eq!(title(&mut fixture).as_deref(), Some("waits"));
    fixture.keys("ctrl-w tab enter");
    assert!(!fixture.window_exists());
}

#[gpui::test]
fn a_program_that_ends_in_the_last_tab_closes_the_window(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["busy"], cx);
    fixture
        .tab(0)
        .update(&mut fixture.cx, |_, cx| cx.emit(TabEvent::CloseRequested));
    fixture.settle();
    assert!(!fixture.window_exists(), "the tab is not asked again");
}

#[gpui::test]
fn a_window_that_goes_while_it_asks_leaves_nothing_behind(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["busy"], cx);
    fixture.keys("ctrl-w");
    assert!(fixture.shown("dialog.closetab"));
    let workbench: WeakEntity<Workbench> = fixture.workbench.downgrade();
    let tab = fixture.tab(0).downgrade();
    fixture.cx.update(|window, _| window.remove_window());
    let app: TestAppContext = (*fixture.cx).clone();
    drop(fixture);
    app.run_until_parked();
    app.update(|cx| cx.refresh_windows());
    app.run_until_parked();
    assert!(tab.upgrade().is_none());
    assert!(workbench.upgrade().is_none());
}

// Menus

#[gpui::test]
fn the_menu_key_opens_the_menu_of_what_has_the_keyboard(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a/b", "c", "d"], cx);
    fixture.keys("shift-f10 menu");
    assert_eq!(fixture.current(|tab| tab.menus), 2, "the list has its own");

    // In the address it is the crumb's.
    fixture.go_to(Pane::Address);
    fixture.keys("left left menu enter");
    let copied = fixture
        .cx
        .update(|_, cx| cx.read_clipboard(ClipboardKind::Standard));
    assert_eq!(
        copied.and_then(|item| item.text()).as_deref(),
        Some(r"C:\a")
    );

    fixture.go_to(Pane::Tabs);
    fixture.keys("right menu");
    let tab = fixture.cx.debug_bounds("tabs.tab:2").expect("tab");
    let menu = fixture.cx.debug_bounds("menu").expect("the menu of a tab");
    assert_eq!(menu.left(), tab.left());
    // It is about the tab that has the keyboard and not about the current one.
    fixture.keys("escape");
    assert_eq!(
        fixture.pane(),
        Some(Pane::Tabs),
        "and the keyboard comes back"
    );
    fixture.keys("menu down down down down enter");
    assert_eq!(fixture.titles(), ["c"], "Close other tabs");

    fixture.go_to(Pane::Navigation);
    fixture.keys("shift-f10");
    let nodes = fixture.accessibility();
    let item = nodes.iter().find(|node| node.0 == "menu.of");
    assert_eq!(item.expect("a row's menu").2, "Of nav.home");
    fixture.keys("escape");
}

#[gpui::test]
fn verbs_stand_side_by_side_and_items_can_come_later(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let chosen: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let asked = Rc::new(Cell::new(0));
    let open = |fixture: &mut Fixture| {
        let item = |id: &'static str| {
            let chosen = chosen.clone();
            MenuItem::new(id, id)
                .icon(IconName::Copy)
                .on_choose(move |_, _| chosen.borrow_mut().push(id))
        };
        let asked = asked.clone();
        let later = item("later");
        let entries = vec![
            MenuEntry::IconRow(vec![item("cut"), item("copy"), item("rename")]),
            MenuEntry::Separator,
            item("open").into(),
            MenuItem::new("with", "With")
                .kind(MenuItemKind::LazySubmenu(Rc::new(move |_, cx| {
                    asked.set(asked.get() + 1);
                    let later = later.clone();
                    let time = cx
                        .background_executor()
                        .timer(std::time::Duration::from_secs(1));
                    cx.spawn(async move |_| {
                        time.await;
                        vec![later.into()]
                    })
                })))
                .into(),
        ];
        fixture.cx.update(|window, cx| {
            let options = MenuOptions {
                name: "Test".into(),
                placement: Placement::At(point(px(400.), px(300.))),
                by_keyboard: true,
            };
            show_menu(entries, options, window, cx);
        });
        fixture.settle();
    };
    open(&mut fixture);
    let (cut, copy) = (fixture.center("menu.cut"), fixture.center("menu.copy"));
    assert_eq!(cut.y, copy.y);
    fixture.keys("right right right left enter");
    assert_eq!(*chosen.borrow(), ["copy"]);
    open(&mut fixture);
    fixture.keys("down enter");
    assert_eq!(*chosen.borrow(), ["copy", "open"]);

    open(&mut fixture);
    assert_eq!(
        asked.get(),
        0,
        "nothing is looked up before the submenu opens"
    );
    fixture.keys("up right");
    assert_eq!(asked.get(), 1);
    fixture.wait(bex_ui::motion::SUBMENU_NOTE);
    assert!(fixture.shown("menu.loading"));
    fixture.wait(std::time::Duration::from_secs(1));
    assert!(!fixture.shown("menu.loading"));
    fixture.keys("enter");
    assert_eq!(*chosen.borrow(), ["copy", "open", "later"]);
}

#[gpui::test]
fn a_command_and_its_variants(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.click("commands.terminal");
    assert_eq!(fixture.current(|tab| tab.renamed), 1);
    fixture.click("commands.terminal.menu");
    assert!(fixture.shown("menu.wsl"));
}

// Where the keyboard lands

#[gpui::test]
fn the_tab_key_lands_on_what_is_current(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "downloads", "c"], cx);
    // The keyboard was on the first tab, and on the first row.
    fixture.keys("f6 left f6 f6 f6 home f6 ctrl-2");
    let (strip, pane) = fixture.workbench.read_with(&fixture.cx, |workbench, _| {
        let (strip, _, pane) = workbench.parts();
        (strip.clone(), pane.clone())
    });
    let mut reached = None;
    for _ in 0..40 {
        fixture.keys("tab");
        if fixture.pane() == Some(Pane::Tabs) {
            reached = fixture
                .cx
                .update(|window, cx| strip.read(cx).focused_tab(window));
            break;
        }
    }
    assert_eq!(reached, Some(1));
    let row = pane.read_with(&fixture.cx, |pane, _| pane.focused_id().map(str::to_owned));
    assert_eq!(row.as_deref(), Some("nav.pinned:Downloads"));
}

#[gpui::test]
fn the_current_tab_stays_in_sight(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..9).map(|index| format!("tab{index}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut fixture = Fixture::new(&names, cx);
    fixture.keys("ctrl-9");
    fixture.cx.simulate_resize(size(px(700.), px(600.)));
    fixture.settle();
    let in_sight = |fixture: &mut Fixture| {
        let tab = fixture.cx.debug_bounds("tabs.tab:9").expect("tab");
        let end = fixture.cx.debug_bounds("tabs.scrollright").expect("button");
        tab.right() <= end.left()
    };
    assert!(in_sight(&mut fixture));
    // Scrolled away with the wheel, the same key brings it back.
    for _ in 0..3 {
        fixture.click("tabs.scrollleft");
    }
    assert!(!in_sight(&mut fixture));
    fixture.keys("ctrl-9");
    assert!(in_sight(&mut fixture));

    // The preview pane and the width of a pane have nothing to do with the tabs.
    fixture.cx.simulate_resize(size(px(1000.), px(600.)));
    fixture.settle();
    for index in 9..20 {
        let name = format!("tab{index}");
        fixture.act(|workbench, window, cx| {
            workbench.open_location(place(&name), None, OpenIn::NewTab, window, cx);
        });
    }
    fixture.keys("ctrl-9");
    let last = |fixture: &mut Fixture| {
        let tab = fixture.cx.debug_bounds("tabs.tab:20").expect("tab");
        let end = fixture.cx.debug_bounds("tabs.scrollright").expect("button");
        tab.right() <= end.left()
    };
    assert!(last(&mut fixture));
    fixture.keys("alt-p");
    assert!(fixture.shown("preview"));
    assert!(last(&mut fixture));
    fixture.cx.update(|_, cx| {
        ShellLayout::update(cx, |layout| layout.nav_width += px(20.));
    });
    fixture.settle();
    assert!(last(&mut fixture));
    // To the side and back.
    fixture.keys("ctrl-shift-,");
    let side = fixture.cx.debug_bounds("tabs.tab:20").expect("tab");
    assert!(side.top() >= px(0.) && side.bottom() <= px(600.));
    fixture.keys("ctrl-shift-,");
    assert!(last(&mut fixture));
}

#[gpui::test]
fn a_tab_is_dragged_to_another_place(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    let (start, width) = (
        fixture.center("tabs.tab:1"),
        fixture
            .cx
            .debug_bounds("tabs.tab:1")
            .expect("tab")
            .size
            .width,
    );
    let (less, more) = ((width * 0.4).floor(), (width * 0.6).floor());
    let drag = |fixture: &mut Fixture, x: Pixels, y: Pixels| {
        fixture
            .cx
            .simulate_mouse_move(start + point(x, y), MouseButton::Left, Modifiers::none());
        fixture.settle();
    };
    let press = |fixture: &mut Fixture| {
        fixture
            .cx
            .simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        fixture.settle();
    };
    let release = |fixture: &mut Fixture, x: Pixels, y: Pixels| {
        fixture
            .cx
            .simulate_mouse_up(start + point(x, y), MouseButton::Left, Modifiers::none());
        fixture.settle();
    };

    // It follows the pointer, and takes a place when it covers more than half of it.
    press(&mut fixture);
    drag(&mut fixture, less, px(3.));
    assert_eq!(fixture.titles(), ["a", "b", "c"]);
    let dragged = fixture.center("tabs.tab:1");
    assert_eq!(dragged.x - start.x, less);
    drag(&mut fixture, more, px(3.));
    assert_eq!(fixture.titles(), ["b", "a", "c"]);
    assert_eq!(fixture.center("tabs.tab:2").x - start.x, more);
    drag(&mut fixture, width * 9., px(3.));
    assert_eq!(fixture.titles(), ["b", "c", "a"]);
    assert_eq!(fixture.center("tabs.tab:3").x - start.x, width * 2.);

    // Away from the strip it is back where it was, and stays there.
    drag(&mut fixture, width * 2., px(200.));
    assert_eq!(fixture.titles(), ["a", "b", "c"]);
    release(&mut fixture, width * 2., px(200.));
    drag(&mut fixture, width * 2., px(0.));
    assert_eq!(
        fixture.titles(),
        ["a", "b", "c"],
        "nothing is held any more"
    );

    press(&mut fixture);
    drag(&mut fixture, width, px(0.));
    release(&mut fixture, width, px(0.));
    assert_eq!(fixture.titles(), ["b", "a", "c"]);
    assert_eq!(fixture.active(), 1);
    assert_eq!(fixture.pane(), Some(Pane::Content));

    // A click with an unsteady hand is a click.
    press(&mut fixture);
    drag(&mut fixture, px(3.), px(2.));
    assert_eq!(fixture.center("tabs.tab:1"), start);
    release(&mut fixture, px(3.), px(2.));
    assert_eq!(fixture.titles(), ["b", "a", "c"]);
    assert_eq!(fixture.active(), 0);

    // The last tab of a strip that scrolls: the strip stays where it is.
    for _ in 0..12 {
        fixture.keys("ctrl-t");
    }
    let scrolled = |fixture: &mut Fixture| {
        fixture.workbench.read_with(&fixture.cx, |workbench, cx| {
            workbench.parts().0.read(cx).scroll_offset()
        })
    };
    let (before, last) = (scrolled(&mut fixture), fixture.center("tabs.tab:15"));
    fixture
        .cx
        .simulate_mouse_down(last, MouseButton::Left, Modifiers::none());
    fixture.settle();
    fixture.cx.simulate_mouse_move(
        last - point(px(70.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    fixture.settle();
    assert_eq!(fixture.active(), 13);
    assert_eq!(fixture.center("tabs.tab:14").x, last.x - px(70.));
    assert_eq!(scrolled(&mut fixture), before);
    fixture
        .cx
        .simulate_mouse_up(last, MouseButton::Left, Modifiers::none());
}

// Tabs that come and go

impl Fixture {
    /// Presses keys and draws the first frame after them. `frame` draws the next ones.
    fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    /// Lets 16 ms pass and draws a frame, if the window asked for one.
    fn frame(&mut self) -> bool {
        self.cx
            .scheduler()
            .advance_clock(std::time::Duration::from_millis(16));
        let drawn = self.cx.platform_window().simulate_scheduled_frame();
        self.cx.run_until_parked();
        drawn
    }

    fn bounds(&mut self, id: &'static str) -> gpui::Bounds<Pixels> {
        self.cx.debug_bounds(id).expect(id)
    }

    fn tabs_move(&mut self) -> bool {
        self.workbench.read_with(&self.cx, |workbench, cx| {
            workbench.parts().0.read(cx).is_moving()
        })
    }
}

#[gpui::test]
fn a_new_tab_grows_and_its_content_does_not_wait(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    assert!(!fixture.tabs_move());
    let full = fixture.bounds("tabs.tab:1").size.width;
    let end = fixture.bounds("tabs.tab:2").right();
    fixture.press("ctrl-t");
    assert_eq!(fixture.active(), 2);
    assert_eq!(fixture.pane(), Some(Pane::Content), "it takes keys at once");
    assert!(fixture.tabs_move());
    let first = fixture.bounds("tabs.tab:3").size.width;
    assert!(first > px(0.) && first < full * 0.5, "{first:?}");
    let button = fixture.bounds("tabs.new").left();
    let mut widest = first;
    for _ in 0..14 {
        fixture.frame();
        widest = widest.max(fixture.bounds("tabs.tab:3").size.width);
        assert_eq!(fixture.bounds("tabs.tab:3").left(), end);
    }
    assert!(!fixture.tabs_move());
    assert!(widest > full && widest < full * 1.06, "{widest:?}");
    assert_eq!(fixture.bounds("tabs.tab:3").size.width, full);
    assert!(fixture.bounds("tabs.new").left() > button);
}

#[gpui::test]
fn the_others_move_up_when_a_tab_closes(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    let places = ["tabs.tab:1", "tabs.tab:2"].map(|id| fixture.bounds(id));
    fixture.press("ctrl-w");
    assert_eq!(fixture.titles(), ["b", "c"]);
    let mut last = fixture.bounds("tabs.tab:1").left();
    assert!(last > places[0].left() && last < places[1].left());
    // What is left of the closed one is only a picture: pressing it does nothing.
    let picture = point(places[0].left() + px(4.), places[0].center().y);
    fixture
        .cx
        .simulate_mouse_down(picture, MouseButton::Middle, Modifiers::none());
    fixture
        .cx
        .simulate_mouse_up(picture, MouseButton::Middle, Modifiers::none());
    assert_eq!(fixture.titles(), ["b", "c"]);
    for _ in 0..9 {
        fixture.frame();
        let left = fixture.bounds("tabs.tab:1").left();
        assert!(left <= last);
        last = left;
    }
    assert!(!fixture.tabs_move());
    assert_eq!(fixture.bounds("tabs.tab:1"), places[0]);
    assert_eq!(fixture.bounds("tabs.tab:2"), places[1]);
}

#[gpui::test]
fn tabs_down_the_side_come_and_go_too(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    fixture.keys("ctrl-shift-,");
    let places = ["tabs.tab:1", "tabs.tab:2", "tabs.tab:3"].map(|id| fixture.bounds(id));
    let step = places[1].top() - places[0].top();
    fixture.press("ctrl-t");
    assert!(fixture.tabs_move());
    assert_eq!(fixture.bounds("tabs.tab:3"), places[2]);
    assert!(fixture.bounds("tabs.tab:4").left() < places[0].left());
    fixture.settle();
    let mut fourth = places[2];
    fourth.origin.y += step;
    assert_eq!(fixture.bounds("tabs.tab:4"), fourth);
    fixture.keys("ctrl-1");
    fixture.press("ctrl-w");
    let top = fixture.bounds("tabs.tab:1").top();
    assert!(top > places[0].top() && top < places[1].top(), "{top:?}");
    fixture.settle();
    assert_eq!(fixture.bounds("tabs.tab:1"), places[0]);
    assert_eq!(fixture.bounds("tabs.tab:3"), places[2]);
}

#[gpui::test]
fn many_tabs_open_and_close_faster_than_they_move(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    for _ in 0..30 {
        fixture.press("ctrl-t");
        fixture.frame();
        // The one in front is never out of sight, however far it has come.
        let count = fixture.titles().len();
        let id: &'static str = format!("tabs.tab:{count}").leak();
        let (tab, strip) = (fixture.bounds(id), fixture.bounds("tabs.new"));
        assert!(tab.right() <= strip.left() + px(0.5), "{count}: {tab:?}");
    }
    fixture.settle();
    assert_eq!(fixture.titles().len(), 31);
    assert_eq!(fixture.bounds("tabs.tab:31").size.width, px(100.));
    for left in (4..31).rev() {
        fixture.press("ctrl-w");
        fixture.frame();
        assert_eq!(fixture.titles().len(), left);
        let going = fixture.workbench.read_with(&fixture.cx, |workbench, cx| {
            workbench.parts().0.read(cx).pictures()
        });
        assert!(going <= 8, "{going} pictures of closed tabs");
    }
    fixture.act(|workbench, window, cx| {
        let ids = workbench.tabs().skip(1).map(|tab| tab.entity_id());
        workbench.close_tabs(ids.collect(), window, cx);
    });
    assert!(!fixture.tabs_move());
    assert_eq!(fixture.bounds("tabs.tab:1").left(), px(8.));
    assert_eq!(fixture.bounds("tabs.tab:1").size.width, px(208.));
    // Opened and closed again before it was there.
    fixture.press("ctrl-t ctrl-w ctrl-t");
    fixture.frame();
    fixture.press("ctrl-w");
    fixture.settle();
    assert_eq!(fixture.titles(), ["a"]);
    assert_eq!(fixture.bounds("tabs.new").left(), px(8. + 208. + 4.));
    fixture.wait(std::time::Duration::from_secs(20));
    assert!(!fixture.cx.platform_window().frame_scheduled());
}

#[gpui::test]
fn tabs_do_not_move_without_animations(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    let (first, second) = (fixture.bounds("tabs.tab:1"), fixture.bounds("tabs.tab:2"));
    fixture.cx.update(|_, cx| cx.set_reduce_motion(true));
    fixture.press("ctrl-t");
    assert!(!fixture.tabs_move());
    assert_eq!(fixture.bounds("tabs.tab:3").size, first.size);
    fixture.press("ctrl-1 ctrl-w");
    assert!(!fixture.tabs_move());
    assert_eq!(fixture.bounds("tabs.tab:1"), first);
    assert_eq!(fixture.bounds("tabs.tab:2"), second);
}

/// A quick hand is faster than the next frame, above all when the press shows a tab for the first time.
#[gpui::test]
fn a_tab_is_dragged_within_one_frame(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b", "c"], cx);
    let (first, last) = (fixture.center("tabs.tab:1"), fixture.center("tabs.tab:3"));
    let events = |to: gpui::Point<Pixels>| {
        let button = MouseButton::Left;
        [
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: first,
                click_count: 1,
                ..Default::default()
            }),
            PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(button),
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: to,
                click_count: 1,
                ..Default::default()
            }),
        ]
    };
    let send = |fixture: &mut Fixture, events: &[PlatformInput]| {
        fixture.cx.update(|window, cx| {
            for event in events {
                window.dispatch_event(event.clone(), cx);
            }
        });
        fixture.settle();
    };
    send(&mut fixture, &events(last));
    assert_eq!(fixture.titles(), ["b", "c", "a"]);
    // The release alone says where the tab goes, should the moves before it be lost.
    let [press, _, release] = events(last);
    send(&mut fixture, &[press, release]);
    assert_eq!(fixture.titles(), ["c", "a", "b"]);
}

#[gpui::test]
fn the_number_pad_opens_and_closes_rows(cx: &mut TestAppContext) {
    let changes: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
    struct Tree(Rc<RefCell<Vec<(String, bool)>>>);
    impl NavSection for Tree {
        fn nodes(&self, _: &App) -> Vec<NavNode> {
            let mut row = NavNode::new("nav.tree", "Tree", IconName::Folder);
            row.expanded = Some(self.0.borrow().last().is_some_and(|(_, open)| *open));
            vec![row]
        }
        fn set_expanded(
            &mut self,
            id: &SharedString,
            expanded: bool,
            _: &mut Window,
            cx: &mut Context<Self>,
        ) {
            self.0.borrow_mut().push((id.to_string(), expanded));
            cx.notify();
        }
        fn activate(
            &mut self,
            _: &SharedString,
            _: OpenIn,
            _: &Entity<Workbench>,
            _: &mut Window,
            _: &mut Context<Self>,
        ) {
        }
    }
    let log = changes.clone();
    let mut fixture = Fixture::with(&["a"], cx, move |cx| {
        let tree = cx.new(|_| Tree(log));
        register_nav_section(10, tree, cx);
    });
    fixture.keys("shift-f6 end + + - - *");
    let expected = [true, false, true].map(|open| ("nav.tree".to_owned(), open));
    assert_eq!(*changes.borrow(), expected);
}

// The address and the search box

/// Knows two places and one program.
struct TestAddresses {
    asked: Asked,
}

impl AddressResolver for TestAddresses {
    fn resolve(
        &self,
        text: &str,
        base: Option<&Location>,
        _: &mut App,
    ) -> Task<Result<Destination, SharedString>> {
        self.asked
            .borrow_mut()
            .push((text.to_owned(), base.map(path_of)));
        Task::ready(match text {
            "home" | "downloads" | "downloads/new" => Ok(Destination::Place {
                location: place(text),
                select: None,
            }),
            "code ." => Ok(Destination::Elsewhere),
            "test" => Ok(Destination::Tab(TabRequest::new(KIND))),
            "s3://bucket/" => Ok(Destination::Place {
                location: Location::parse(text).expect("a place"),
                select: None,
            }),
            _ => Err(not_found(text)),
        })
    }
    fn suggest(&self, text: &str, _: Option<&Location>, _: &mut App) -> Task<Vec<Suggestion>> {
        let all = ["downloads", "downloads/new"];
        Task::ready(
            all.into_iter()
                .filter(|path| path.starts_with(text) && *path != text)
                .map(suggestion)
                .collect(),
        )
    }
    fn recent(&self, _: &App) -> Vec<Suggestion> {
        vec![suggestion("home")]
    }
}

fn suggestion(path: &str) -> Suggestion {
    Suggestion {
        text: path.to_owned().into(),
        name: path.to_owned().into(),
        icon: IconName::Folder.into(),
        detail: None,
    }
}

type Asked = Rc<RefCell<Vec<(String, Option<String>)>>>;

fn with_addresses(tabs: &[&str], cx: &mut TestAppContext) -> (Fixture, Asked) {
    let asked = Asked::default();
    let log = asked.clone();
    let fixture = Fixture::with(tabs, cx, move |cx| {
        register_address_resolver(TestAddresses { asked: log }, cx);
    });
    (fixture, asked)
}

impl Fixture {
    /// What the address says while it is edited.
    fn address(&mut self) -> Option<String> {
        self.workbench.read_with(&self.cx, |workbench, cx| {
            let field = workbench.parts().1.read(cx).address_field()?;
            Some(field.read(cx).text().to_string())
        })
    }

    fn searched(&mut self) -> String {
        self.workbench.read_with(&self.cx, |workbench, cx| {
            let search = &workbench.parts().1.read(cx).search;
            search.read(cx).text().to_string()
        })
    }
}

#[gpui::test]
fn the_address_is_edited_in_place(cx: &mut TestAppContext) {
    let (mut fixture, asked) = with_addresses(&["users/sam"], cx);
    let before = fixture.cx.debug_bounds("address").expect("address");
    fixture.keys("ctrl-l");
    assert_eq!(fixture.address().as_deref(), Some("users/sam"));
    assert_eq!(fixture.cx.debug_bounds("address"), Some(before));
    assert!(!fixture.shown("address.crumb:0"));
    // All of it is selected, so typing replaces it.
    fixture.type_text(" \"home\" ");
    fixture.keys("enter");
    assert_eq!(asked.borrow()[0], ("home".into(), Some("users/sam".into())));
    assert_eq!(fixture.titles(), ["home"]);
    assert_eq!(fixture.address(), None);
    assert_eq!(fixture.pane(), Some(Pane::Content));

    fixture.keys("alt-d");
    fixture.type_text("downloads/new");
    fixture.keys("ctrl-enter");
    assert_eq!(fixture.titles(), ["home", "new"]);
    assert_eq!(fixture.active(), 1);

    // Esc puts everything back, and so does a click somewhere else.
    fixture.keys("alt-d x escape");
    assert_eq!(fixture.address(), None);
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("alt-d");
    fixture.click("status");
    assert_eq!(fixture.address(), None);
    assert_eq!(fixture.titles(), ["home", "new"]);
    assert_eq!(fixture.pane(), Some(Pane::Content));

    // Programs start and the address stays; a kind of tab opens as a tab.
    fixture.keys("alt-d");
    fixture.type_text("code .");
    fixture.keys("enter");
    assert_eq!((fixture.address(), fixture.titles().len()), (None, 2));
    fixture.keys("alt-d");
    fixture.type_text("test");
    fixture.keys("enter");
    assert_eq!(fixture.titles(), ["home (C:)", "new", "home (C:)"]);
}

#[gpui::test]
fn an_address_that_leads_nowhere_stays_to_be_corrected(cx: &mut TestAppContext) {
    let (mut fixture, _) = with_addresses(&["a"], cx);
    for wrong in ["dowloads", "s3://bucket/"] {
        fixture.keys("ctrl-l");
        fixture.type_text(wrong);
        fixture.keys("enter");
        assert_eq!(fixture.address().as_deref(), Some(wrong));
        let nodes = fixture.accessibility();
        let error = nodes.iter().find(|node| node.0 == "address.error");
        assert_eq!(
            error.expect("the reason").2,
            format!("Bex can't find \u{201C}{wrong}\u{201D}. Check the spelling and try again.")
        );
        fixture.keys("backspace");
        assert!(!fixture.shown("address.error"), "it is being corrected");
        fixture.keys("escape");
        assert_eq!(fixture.titles(), ["a"]);
    }
}

#[gpui::test]
fn suggestions_never_take_the_keyboard(cx: &mut TestAppContext) {
    let (mut fixture, _) = with_addresses(&["a"], cx);
    fixture.keys("ctrl-l");
    fixture.type_text("dow");
    assert!(fixture.shown("address.suggestion:0"));
    assert!(fixture.shown("address.suggestion:1"));
    let (field, list) = (
        fixture.cx.debug_bounds("address").expect("field"),
        fixture
            .cx
            .debug_bounds("address.suggestions")
            .expect("list"),
    );
    assert_eq!(
        list.top() - field.bottom(),
        px(5.),
        "4 and the line around the list"
    );
    assert_eq!(fixture.address().as_deref(), Some("dow"));
    // Tab takes the first one and stays in the field.
    fixture.keys("tab");
    assert_eq!(fixture.address().as_deref(), Some("downloads"));
    assert!(!fixture.shown("address.suggestions"));
    fixture.type_text("/");
    fixture.keys("down enter");
    assert_eq!(fixture.titles(), ["new"]);

    // With the mouse.
    fixture.keys("ctrl-l");
    fixture.type_text("dow");
    fixture.click("address.suggestion:0");
    assert_eq!(fixture.titles(), ["downloads"]);

    // F4 lists what was visited, and a second time puts the list away.
    fixture.keys("f4");
    assert_eq!(fixture.address().as_deref(), Some("downloads"));
    assert!(fixture.shown("address.suggestion:0"));
    fixture.keys("f4");
    assert!(!fixture.shown("address.suggestions"));
    fixture.keys("f4 down enter");
    assert_eq!(fixture.titles(), ["home"]);
    fixture.click("address.recent");
    assert!(fixture.shown("address.suggestion:0"));
    fixture.keys("ctrl-t");
    assert_eq!(fixture.address(), None, "another tab has its own address");
    assert_eq!(fixture.overlays_drawn(), 0);
}

/// The texts that were asked about, and where the answers go.
type Questions<T> = Rc<RefCell<Vec<(String, oneshot::Sender<T>)>>>;

/// Answers when the test says so, as a slow server does.
#[derive(Clone, Default)]
struct SlowAddresses {
    asked: Questions<Vec<Suggestion>>,
    going: Questions<Destination>,
}

impl AddressResolver for SlowAddresses {
    fn resolve(
        &self,
        text: &str,
        _: Option<&Location>,
        cx: &mut App,
    ) -> Task<Result<Destination, SharedString>> {
        let (sender, answer) = oneshot::channel();
        self.going.borrow_mut().push((text.to_owned(), sender));
        let text = text.to_owned();
        cx.spawn(async move |_| answer.await.map_err(|_| not_found(&text)))
    }
    fn suggest(&self, text: &str, _: Option<&Location>, cx: &mut App) -> Task<Vec<Suggestion>> {
        let (sender, answer) = oneshot::channel();
        self.asked.borrow_mut().push((text.to_owned(), sender));
        cx.spawn(async move |_| answer.await.unwrap_or_default())
    }
}

impl SlowAddresses {
    fn fixture(tabs: &[&str], cx: &mut TestAppContext) -> (Fixture, Self) {
        let slow = Self::default();
        let addresses = slow.clone();
        let mut fixture = Fixture::with(tabs, cx, move |cx| {
            register_address_resolver(addresses, cx);
        });
        // The waiting bar would move until there is an answer, and the window would not come to rest.
        fixture.cx.update(|_, cx| cx.set_reduce_motion(true));
        (fixture, slow)
    }

    /// Answers the last question, which was for this text. The ones before are not waited for any more.
    fn answer(&self, text: &str, paths: &[&str], fixture: &mut Fixture) {
        let (asked, sender) = self.asked.borrow_mut().pop().expect("a question");
        assert_eq!(asked, text);
        self.asked.borrow_mut().clear();
        let paths = paths.iter().map(|path| suggestion(path)).collect();
        assert!(sender.send(paths).is_ok(), "somebody waits for {text:?}");
        fixture.settle();
    }

    /// Where Enter led to.
    fn gone(&self) -> Vec<String> {
        self.going.borrow().iter().map(|(t, _)| t.clone()).collect()
    }
}

#[gpui::test]
fn tab_waits_for_the_suggestions(cx: &mut TestAppContext) {
    let (mut fixture, slow) = SlowAddresses::fixture(&["a"], cx);
    fixture.keys("ctrl-l");
    fixture.type_text("windows/sys");
    fixture.keys("tab");
    assert_eq!(fixture.address().as_deref(), Some("windows/sys"));
    slow.answer(
        "windows/sys",
        &["windows/system32", "windows/systemapps"],
        &mut fixture,
    );
    assert_eq!(fixture.address().as_deref(), Some("windows/system32"));
    assert!(!fixture.shown("address.suggestions"));
    // Nothing more to complete. The text is not thrown away for that.
    fixture.keys("tab");
    assert_eq!(fixture.address().as_deref(), Some("windows/system32"));

    // There is no such folder.
    fixture.type_text("/x");
    fixture.keys("tab");
    slow.answer("windows/system32/x", &[], &mut fixture);
    assert_eq!(fixture.address().as_deref(), Some("windows/system32/x"));

    // Another letter after Tab: the person goes on by hand.
    fixture.type_text("y");
    fixture.keys("tab");
    fixture.type_text("z");
    slow.answer(
        "windows/system32/xyz",
        &["windows/system32/xyz1"],
        &mut fixture,
    );
    assert_eq!(fixture.address().as_deref(), Some("windows/system32/xyz"));

    // Untouched, it is a field like others.
    fixture.keys("escape ctrl-l tab");
    assert_eq!(fixture.address(), None);
}

#[gpui::test]
fn only_what_fits_the_text_can_be_taken(cx: &mut TestAppContext) {
    let (mut fixture, slow) = SlowAddresses::fixture(&["a"], cx);
    fixture.keys("ctrl-l");
    fixture.type_text("windows/");
    slow.answer(
        "windows/",
        &["windows/addins", "windows/system32"],
        &mut fixture,
    );
    fixture.type_text("sys");
    assert!(fixture.shown("address.suggestion:0"));
    assert!(!fixture.shown("address.suggestion:1"), "addins is gone");
    fixture.keys("tab");
    assert_eq!(fixture.address().as_deref(), Some("windows/system32"));

    // Nothing in the old list fits: there is no list until the answer comes.
    fixture.keys("ctrl-a");
    fixture.type_text("w");
    slow.answer("w", &["windows"], &mut fixture);
    fixture.type_text("x");
    assert!(!fixture.shown("address.suggestions"));
    fixture.keys("tab");
    slow.answer("wx", &["wxyz"], &mut fixture);
    assert_eq!(fixture.address().as_deref(), Some("wxyz"));
}

#[gpui::test]
fn a_chosen_suggestion_stays_chosen(cx: &mut TestAppContext) {
    let (mut fixture, slow) = SlowAddresses::fixture(&["a"], cx);
    fixture.keys("ctrl-l");
    fixture.type_text("w");
    slow.answer("w", &["windows", "work", "world"], &mut fixture);
    fixture.type_text("o");
    fixture.keys("down down");
    assert_eq!(
        fixture.selected("address.suggestion:"),
        "address.suggestion:1"
    );
    slow.answer("wo", &["wolf", "work", "world"], &mut fixture);
    assert_eq!(
        fixture.selected("address.suggestion:"),
        "address.suggestion:2"
    );
    fixture.keys("enter");
    assert_eq!(slow.gone(), ["world"]);
    fixture.keys("escape");

    // It is not even in the new list.
    fixture.keys("ctrl-l");
    fixture.type_text("w");
    slow.answer("w", &["work"], &mut fixture);
    fixture.type_text("o");
    fixture.keys("down");
    slow.answer("wo", &[], &mut fixture);
    fixture.keys("enter");
    assert_eq!(slow.gone(), ["world", "work"]);
}

#[gpui::test]
fn a_separator_goes_on_inside_the_chosen_folder(cx: &mut TestAppContext) {
    let (mut fixture, slow) = SlowAddresses::fixture(&["a"], cx);
    for separator in ["\\", "/"] {
        fixture.keys("ctrl-l");
        fixture.type_text("C:/w");
        slow.answer("C:/w", &["C:/windows", "C:/work"], &mut fixture);
        fixture.keys("down down");
        assert_eq!(fixture.address().as_deref(), Some("C:/w"), "not yet");
        fixture.type_text(separator);
        let inside = format!("C:/work{separator}");
        assert_eq!(fixture.address().as_deref(), Some(inside.as_str()));
        fixture.type_text("s");
        slow.answer(&format!("{inside}s"), &[], &mut fixture);
        // Without a choice it is only a letter.
        fixture.type_text(separator);
        assert_eq!(fixture.address(), Some(format!("{inside}s{separator}")));
        fixture.keys("escape");
    }
}

#[gpui::test]
fn enter_shows_that_it_was_heard(cx: &mut TestAppContext) {
    let (mut fixture, slow) = SlowAddresses::fixture(&["a"], cx);
    fixture.keys("ctrl-l");
    fixture.type_text("server/x");
    slow.answer("server/x", &["server/xx"], &mut fixture);
    assert!(!fixture.shown("address.waiting"));
    fixture.keys("enter");
    assert!(!fixture.shown("address.suggestions"));
    // Most places are found at once, and a bar that comes and goes would only flicker.
    assert!(!fixture.shown("address.waiting"));
    let clock = fixture.cx.scheduler().clone();
    clock.advance_clock(std::time::Duration::from_millis(300));
    fixture.settle();
    assert!(fixture.shown("address.waiting"));
    // Again, because it takes long. That asks nobody a second time.
    fixture.keys("enter");
    assert_eq!(slow.gone(), ["server/x"]);
    // Dropping the sender is "not found".
    slow.going.borrow_mut().clear();
    fixture.settle();
    assert!(!fixture.shown("address.waiting"));
    assert!(fixture.shown("address.error"));
    fixture.keys("enter");
    assert_eq!(slow.gone(), ["server/x"], "now it is a new question");
    fixture.type_text("y");
    clock.advance_clock(std::time::Duration::from_millis(300));
    fixture.settle();
    assert!(!fixture.shown("address.waiting"), "it is being changed");
}

#[gpui::test]
fn the_menu_of_the_address_field_does_not_end_editing(cx: &mut TestAppContext) {
    let (mut fixture, _) = with_addresses(&["a"], cx);
    fixture.keys("ctrl-l");
    fixture.type_text("dow");
    fixture.keys("ctrl-a menu");
    assert!(fixture.shown("menu.selectall"));
    assert_eq!(fixture.address().as_deref(), Some("dow"));
    fixture.click("menu.cut");
    assert_eq!(fixture.address().as_deref(), Some(""));
    let copied = fixture
        .cx
        .update(|_, cx| cx.read_clipboard(ClipboardKind::Standard));
    assert_eq!(copied.and_then(|item| item.text()).as_deref(), Some("dow"));
    fixture.type_text("home");
    fixture.keys("enter");
    assert_eq!(fixture.titles(), ["home"]);
}

#[gpui::test]
fn the_search_box_belongs_to_the_tab(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a", "b"], cx);
    fixture.keys("ctrl-f");
    fixture.type_text("in");
    assert_eq!(
        fixture.current(|tab| tab.searched.clone()).as_deref(),
        Some("in")
    );
    fixture.type_text("v oi");
    assert_eq!(
        fixture.current(|tab| tab.searched.clone()).as_deref(),
        Some("inv oi")
    );
    fixture.keys("enter");
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("ctrl-tab");
    assert_eq!(fixture.searched(), "");
    fixture.keys("ctrl-tab");
    assert_eq!(fixture.searched(), "inv oi");
    fixture.keys("ctrl-f escape");
    assert_eq!(fixture.searched(), "");
    assert_eq!(fixture.current(|tab| tab.searched.clone()), None);
    assert_eq!(fixture.pane(), Some(Pane::Content));

    // Going somewhere else ends the search.
    fixture.keys("ctrl-e");
    fixture.type_text("x");
    fixture.click("nav.home");
    assert_eq!(fixture.searched(), "");
}

/// In a terminal the next Enter would run what is typed there.
#[gpui::test]
fn the_keyboard_stays_in_the_box_while_the_tab_goes_from_match_to_match(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    let steps = |fixture: &mut Fixture, keys: &str| {
        let tab = fixture.tab(0);
        tab.update(&mut fixture.cx, |tab, _| tab.steps = Some(Vec::new()));
        fixture.keys("ctrl-f");
        fixture.keys(keys);
        tab.update(&mut fixture.cx, |tab, _| tab.steps.take())
    };
    use SearchStep::*;
    assert_eq!(
        steps(&mut fixture, "enter enter shift-enter f3 shift-f3 down up"),
        Some(vec![Next, Next, Previous, Next, Previous, Down, Up])
    );
    assert_ne!(fixture.pane(), Some(Pane::Content));
    fixture.keys("escape");
    assert_eq!(fixture.pane(), Some(Pane::Content));

    // Other tabs show a list, and the keyboard goes there. F3 is the key of the box itself.
    fixture.keys("ctrl-f f3 shift-enter up");
    assert_ne!(fixture.pane(), Some(Pane::Content));
    for key in ["enter", "down"] {
        fixture.keys("ctrl-f");
        fixture.keys(key);
        assert_eq!(fixture.pane(), Some(Pane::Content), "{key}");
    }
}

#[gpui::test]
fn a_narrow_window_searches_in_place_of_the_address(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a"], cx);
    fixture.cx.simulate_resize(size(px(740.), px(600.)));
    fixture.settle();
    let button = fixture.cx.debug_bounds("search").expect("search");
    assert_eq!(button.size.width, px(32.));
    fixture.click("search");
    let field = fixture.cx.debug_bounds("search").expect("search");
    assert!(field.size.width > px(400.));
    assert!(!fixture.shown("address"));
    fixture.type_text("x");
    assert_eq!(
        fixture.current(|tab| tab.searched.clone()).as_deref(),
        Some("x")
    );
    fixture.keys("escape");
    assert!(fixture.shown("address"));
    assert_eq!(fixture.cx.debug_bounds("search"), Some(button));
}

#[gpui::test]
fn back_shows_where_it_leads(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a/b/c"], cx);
    fixture.right_click("toolbar.back");
    assert!(!fixture.shown("menu"), "there is only one place");
    fixture.keys("alt-up alt-up");
    assert_eq!(fixture.titles(), ["a"]);
    fixture.right_click("toolbar.back");
    let nodes = fixture.accessibility();
    let names: Vec<_> = ["menu.history:2", "menu.history:1", "menu.history:0"]
        .iter()
        .map(|id| {
            nodes
                .iter()
                .find(|node| node.0 == *id)
                .expect("a place")
                .2
                .clone()
        })
        .collect();
    assert_eq!(names, ["a", "a/b", "a/b/c"]);
    fixture.click("menu.history:0");
    assert_eq!(fixture.titles(), ["c"]);

    // The same after a long press, which is no click.
    fixture.keys("alt-up");
    let back = fixture.center("toolbar.back");
    fixture
        .cx
        .simulate_mouse_down(back, MouseButton::Left, Modifiers::none());
    fixture.settle();
    fixture.wait(std::time::Duration::from_millis(400));
    assert!(fixture.shown("menu"));
    fixture
        .cx
        .simulate_mouse_up(back, MouseButton::Left, Modifiers::none());
    fixture.settle();
    assert!(fixture.shown("menu"));
    assert_eq!(fixture.titles(), ["b"]);
}

/// Pressed and released as a person does it: what the press did is on the screen before the button comes up.
#[gpui::test]
fn chevrons_in_the_address_list_folders(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a/b/c"], cx);
    for (chevron, next) in [
        ("address.crumb:0.menu", "address.crumb:1.menu"),
        ("address.crumb:1.menu", "address.crumb:0.menu"),
    ] {
        let at = fixture.center(chevron);
        fixture
            .cx
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        fixture.settle();
        assert!(fixture.shown(next), "{chevron}: still no text field");
        fixture
            .cx
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        fixture.settle();
        assert!(fixture.shown("menu.sub"), "{chevron}");
        fixture.keys("escape");
        assert!(!fixture.shown("menu"));
    }
}

/// Drives with long names, as network drives have.
struct TestDrives;

impl NavSection for TestDrives {
    fn nodes(&self, _: &App) -> Vec<NavNode> {
        let drive = |letter: char, name: &str| {
            let id = format!("nav.drive:{letter}");
            let mut node = NavNode::new(id, name.to_owned(), IconName::Folder);
            node.meter = Some(0.5);
            node.detail = Some("886 GB free".into());
            node
        };
        let away = |letter: char, name: &str| {
            let mut node = drive(letter, name);
            node.meter = None;
            node.detail = Some("Not connected".into());
            node
        };
        vec![
            drive('C', "Windows (C:)"),
            drive('P', r"names (\\fileserver.example.com\projects) (P:)"),
            away('S', r"fdopen (\\10.77.0.1) (S:)"),
            away(
                'H',
                "\u{5E6}\u{5D5}\u{5D5}\u{5EA} \u{5DE}\u{5DB}\u{5D9}\u{5E8}\u{5D5}\u{5EA} (H:)",
            ),
        ]
    }
    fn set_expanded(&mut self, _: &SharedString, _: bool, _: &mut Window, _: &mut Context<Self>) {}
    fn activate(
        &mut self,
        _: &SharedString,
        _: OpenIn,
        _: &Entity<Workbench>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }
    fn menu(
        &mut self,
        _: &SharedString,
        _: &Entity<Workbench>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        Vec::new()
    }
}

#[gpui::test]
fn a_drive_never_loses_its_letter(cx: &mut TestAppContext) {
    let mut fixture = Fixture::with(&["a"], cx, |cx| {
        let drives = cx.new(|_| TestDrives);
        register_nav_section(1, drives, cx);
    });
    let mut within = |part: &'static str, row: &'static str| {
        let row = fixture.cx.debug_bounds(row).expect(row);
        let part = fixture.cx.debug_bounds(part).expect(part);
        part.size.width > px(0.) && part.intersect(&row) == part
    };
    let (c, p) = ("nav.drive:C", "nav.drive:P");
    assert!(within("nav.drive:C.letter", c));
    assert!(within("nav.drive:P.letter", p));
    assert!(within("nav.drive:C.detail", c), "there is room for both");
    fixture
        .cx
        .update(|_, cx| ShellLayout::update(cx, |layout| layout.nav_width = px(180.)));
    fixture.settle();
    let mut bounds = |id: &'static str| fixture.cx.debug_bounds(id).expect(id);
    let row = bounds(p);
    let letter = bounds("nav.drive:P.letter");
    assert_eq!(letter.intersect(&row), letter);
    assert!(letter.right() > row.right() - px(20.), "it uses the room");
    let detail = bounds("nav.drive:P.detail");
    assert!(detail.top() >= letter.bottom(), "below what is seen");
}

#[gpui::test]
fn not_connected_is_never_printed_over_the_letter(cx: &mut TestAppContext) {
    let mut fixture = Fixture::with(&["a"], cx, |cx| {
        let drives = cx.new(|_| TestDrives);
        register_nav_section(1, drives, cx);
    });
    let rows = [
        ("nav.drive:S", "nav.drive:S.letter", "nav.drive:S.detail"),
        ("nav.drive:H", "nav.drive:H.letter", "nav.drive:H.detail"),
    ];
    for (width, scale, both) in [
        (248., 1., true),
        (248., 1.5, false),
        (248., 2., false),
        (480., 2., true),
        (180., 1., false),
        (180., 1.5, false),
        (180., 2.25, false),
    ] {
        fixture.cx.update(|_, cx| {
            ShellLayout::update(cx, |layout| layout.nav_width = px(width));
            let look = bex_ui::SystemLook {
                text_scale: scale,
                ..bex_ui::SystemLook::default()
            };
            bex_ui::Theme::set_system(look, cx);
        });
        fixture.settle();
        let mut bounds = |id: &'static str| fixture.cx.debug_bounds(id).expect(id);
        for (row, letter, detail) in rows {
            let (row, letter, detail) = (bounds(row), bounds(letter), bounds(detail));
            let at = format!("{width} wide, text {scale}: {row:?} {letter:?} {detail:?}");
            assert_eq!(letter.intersect(&row), letter, "{at}");
            if both {
                assert!(detail.left() >= letter.right(), "{at}");
                assert_eq!(detail.intersect(&row), detail, "{at}");
            } else {
                assert!(detail.top() >= letter.bottom(), "{at}");
            }
        }
    }
}

#[gpui::test]
fn crumbs_go_there_and_open_tabs(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(&["a/b/c"], cx);
    fixture.middle_click("address.crumb:0");
    assert_eq!(fixture.titles(), ["c", "a"]);
    assert_eq!(fixture.active(), 0);
    let crumb = fixture.center("address.crumb:1");
    fixture.cx.simulate_click(crumb, Modifiers::control());
    fixture.settle();
    assert_eq!(fixture.titles(), ["c", "a", "b"]);
    fixture.click("address.crumb:1");
    assert_eq!(fixture.titles(), ["b (a)", "a", "b (a)"]);
}
