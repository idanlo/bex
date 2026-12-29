//! The rows in the preview of a folder: each one that is pressed gets a list of `bex-browser` behind it, so that it acts
//! like a row of that. The two crates don't know each other.

use std::rc::Rc;

use bex_browser::FilesTab;
use bex_core::Location;
use bex_preview_ui::RowTabs;
use bex_workbench::{SelectedItem, TabHandle, Workbench};
use gpui::{
    AnyElement, App, Context, Div, Entity, Pixels, Point, Stateful, Subscription, WeakEntity,
    Window,
};

pub(crate) struct Lists;

fn list(tab: &dyn TabHandle) -> Option<Entity<FilesTab>> {
    tab.view().downcast().ok()
}

fn read<T: Default>(tab: &dyn TabHandle, cx: &App, read: impl FnOnce(&FilesTab) -> T) -> T {
    list(tab).map_or_else(T::default, |tab| read(tab.read(cx)))
}

fn update<T>(
    tab: &dyn TabHandle,
    cx: &mut App,
    update: impl FnOnce(&mut FilesTab, &mut Context<FilesTab>) -> T,
) -> Option<T> {
    Some(list(tab)?.update(cx, update))
}

impl RowTabs for Lists {
    fn make(
        &self,
        item: &SelectedItem,
        workbench: WeakEntity<Workbench>,
        changed: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(Box<dyn TabHandle>, Subscription)> {
        let tab = FilesTab::behind(item, workbench, window, cx)?;
        let follow = cx.observe(&tab, move |_, cx| changed(cx));
        Some((Box::new(tab), follow))
    }

    fn choose(&self, tab: &dyn TabHandle, item: &SelectedItem, cx: &mut App) -> bool {
        update(tab, cx, |tab, cx| tab.choose_item(item, cx)).unwrap_or(false)
    }

    fn is_settled(&self, tab: &dyn TabHandle, cx: &App) -> bool {
        read(tab, cx, FilesTab::is_settled)
    }

    fn changes(&self, tab: &dyn TabHandle, cx: &App) -> usize {
        read(tab, cx, FilesTab::changes)
    }

    fn show_menu(
        &self,
        tab: &dyn TabHandle,
        at: Point<Pixels>,
        by_keyboard: bool,
        extended: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        update(tab, cx, |tab, cx| {
            tab.show_item_menu(at, by_keyboard, extended, window, cx);
        });
    }

    fn drag(&self, tab: &dyn TabHandle, window: &mut Window, cx: &mut App) {
        update(tab, cx, |tab, cx| tab.drag_selected(window, cx));
    }

    fn keys(&self, tab: &dyn TabHandle, element: Stateful<Div>, cx: &mut App) -> Stateful<Div> {
        match list(tab) {
            Some(tab) => tab.update(cx, |tab, cx| tab.keys(element, cx)),
            None => element,
        }
    }

    fn name_editor(&self, tab: &dyn TabHandle, cx: &mut App) -> Option<(Location, AnyElement)> {
        update(tab, cx, |tab, cx| tab.name_editor(cx))?
    }

    fn is_renaming(&self, tab: &dyn TabHandle, cx: &App) -> bool {
        read(tab, cx, FilesTab::is_renaming)
    }

    fn let_go(&self, tab: &dyn TabHandle, window: &mut Window, cx: &mut App) {
        update(tab, cx, |tab, cx| tab.let_go(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use bex_core::{
        backend::Backend,
        location::Scheme,
        testing::{MemBackend, at},
    };
    use bex_workbench::{Pane, ShellLayout, TabRequest, WindowRequest, open_window};
    use gpui::{
        AnyWindowHandle, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
    };

    use super::*;

    /// A window at `C:\work`, where the folder `box` is selected and previewed. In that are the folder `sub`, with
    /// `deep.txt`, and `a.txt`, `b.txt` and `c.txt`.
    struct Fixture {
        cx: VisualTestContext,
        workbench: Entity<Workbench>,
        list: Entity<FilesTab>,
        disk: MemBackend,
        _data: tempfile::TempDir,
    }

    impl Fixture {
        fn new(cx: &mut TestAppContext) -> Self {
            let disk = MemBackend::new();
            for name in ["a.txt", "b.txt", "c.txt", r"sub\deep.txt"] {
                disk.add_file(&at(&format!(r"C:\work\box\{name}")), vec![0; 100]);
            }
            disk.add_file(&at(r"C:\work\z.txt"), vec![0; 100]);
            let (data, services) = crate::tabs::tests::start(cx);
            let shared: Arc<dyn Backend> = Arc::new(disk.clone());
            services
                .backends
                .register(Scheme::Local, move |_, _| Ok(shared.clone()));
            cx.update(|cx| {
                ShellLayout::update(cx, |layout| layout.preview = true);
            });
            let request = WindowRequest {
                tabs: vec![TabRequest::new(bex_browser::KIND).location(at(r"C:\work"))],
                ..WindowRequest::default()
            };
            let opening = cx.update(|cx| open_window(request, cx));
            cx.run_until_parked();
            let window = (cx.foreground_executor().block_on(opening)).expect("the window opens");
            let workbench = window.root(cx).expect("it has a workbench");
            let list = workbench.read_with(cx, |workbench, _| {
                let view = workbench.active_tab().expect("a tab").view();
                view.downcast::<FilesTab>().expect("a files tab")
            });
            let handle: AnyWindowHandle = window.into();
            let mut cx = VisualTestContext::from_window(handle, cx);
            cx.update(|window, _| window.activate_window());
            cx.simulate_resize(size(px(1500.), px(800.)));
            cx.simulate_accessibility_activation();
            let mut f = Self {
                cx,
                workbench,
                list,
                disk,
                _data: data,
            };
            f.keys("down");
            f.until("the list is there", |f| {
                f.keys("home");
                f.in_list() == ["box"]
            });
            f.until("the preview is there", |f| f.rows().len() == 4);
            f.until("what is in the folders is known too", |f| {
                let total = f.nodes().into_iter().find(|(id, _)| id == "preview.total");
                total.is_some_and(|(_, aria)| aria["label"] == "4 files, 1 folder, 400 bytes")
            });
            f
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

        fn until(&mut self, what: &str, mut is: impl FnMut(&mut Self) -> bool) {
            for _ in 0..1000 {
                self.settle();
                if is(self) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
                // The session waits a moment before it reads something again.
                self.cx.scheduler().advance_clock(Duration::from_millis(50));
            }
            panic!("never happens: {what}, with {:?}", self.rows());
        }

        fn keys(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.settle();
        }

        /// The names of what is selected in a tab.
        fn selected(&mut self, tab: &dyn TabHandle) -> Vec<String> {
            self.cx.update(|_, cx| {
                let items = tab.selection(cx).items().into_iter();
                items.map(|it| it.entry.name.display().into()).collect()
            })
        }

        fn in_list(&mut self) -> Vec<String> {
            let list = self.list.clone();
            self.selected(&list)
        }

        /// What commands would be about.
        fn meant(&mut self) -> Vec<String> {
            let workbench = self.workbench.clone();
            let scope = (self.cx).update(|window, cx| workbench.read(cx).command_scope(window, cx));
            self.selected(&*scope.tab.expect("a tab"))
        }

        fn nodes(&mut self) -> Vec<(String, serde_json::Value)> {
            self.cx.update(|window, _| window.refresh());
            self.settle();
            let tree = (self.cx).update(|window, _| window.debug_a11y_tree_json());
            let tree: serde_json::Value =
                serde_json::from_str(&tree.expect("it is read")).expect("json");
            let nodes = tree["nodes"].as_object().expect("nodes").values();
            nodes
                .filter_map(|node| {
                    let id = node["element_id"].as_str()?;
                    let id = id.strip_prefix("Name(\"")?.strip_suffix("\")")?;
                    Some((id.to_owned(), node["aria"].clone()))
                })
                .collect()
        }

        /// The rows of the preview, a star at those that look selected.
        fn rows(&mut self) -> Vec<String> {
            let nodes = self.nodes().into_iter();
            let mut rows: Vec<(usize, String)> = nodes
                .filter_map(|(id, aria)| {
                    let row = id.strip_prefix("preview.entry:")?.parse().ok()?;
                    let name = aria["label"].as_str()?.split(',').next()?;
                    let star = if aria["selected"] == true { "*" } else { "" };
                    Some((row, format!("{star}{name}")))
                })
                .collect();
            rows.sort();
            rows.into_iter().map(|(_, name)| name).collect()
        }

        fn has(&mut self, id: &str) -> bool {
            self.cx.update(|window, _| window.refresh());
            self.settle();
            self.cx
                .update(|window, _| window.debug_bounds(id).is_some())
        }

        /// The middle of a row of the preview.
        fn row(&mut self, row: usize) -> Point<Pixels> {
            let id = format!("preview.entry:{row}");
            let bounds = self.cx.update(|window, _| window.debug_bounds(&id));
            let bounds = bounds.expect("the row is drawn");
            point(bounds.left() + px(60.), bounds.center().y)
        }

        fn click(&mut self, row: usize) {
            let at = self.row(row);
            self.cx.simulate_click(at, Modifiers::none());
            self.settle();
        }

        fn pane(&mut self) -> Option<Pane> {
            let workbench = self.workbench.clone();
            (self.cx).update(|window, cx| workbench.read(cx).focused_pane(window, cx))
        }

        fn is_there(&self, at: Location) -> bool {
            self.disk.stat(&at).is_ok()
        }

        /// Clicks a row and waits for its list.
        fn pick(&mut self, row: usize, name: &str) {
            self.click(row);
            self.until("the item is found", |f| f.meant() == [name]);
        }
    }

    #[gpui::test]
    fn a_press_selects_a_row_and_gives_it_the_keyboard(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx);
        assert_eq!(f.rows(), ["sub", "a.txt", "b.txt", "c.txt"]);
        assert_eq!(f.meant(), ["box"]);
        let before = f.cx.update(|_, cx| FilesTab::all(cx).len());
        f.click(1);
        assert_eq!(f.rows(), ["sub", "*a.txt", "b.txt", "c.txt"], "at once");
        assert_eq!(f.pane(), Some(Pane::Preview));
        f.pick(1, "a.txt");
        assert_eq!(f.in_list(), ["box"], "the list keeps its own");
        // A folder also opens, and is selected all the same.
        f.pick(0, "sub");
        assert_eq!(f.rows(), ["*sub", "deep.txt", "a.txt", "b.txt", "c.txt"]);
        f.pick(1, "deep.txt");
        assert_eq!(f.rows(), ["sub", "*deep.txt", "a.txt", "b.txt", "c.txt"]);

        f.keys("escape");
        assert_eq!(f.pane(), Some(Pane::Content));
        assert_eq!(f.rows(), ["sub", "deep.txt", "a.txt", "b.txt", "c.txt"]);
        assert_eq!(f.meant(), ["box"]);
        let after = f.cx.update(|_, cx| FilesTab::all(cx).len());
        assert_eq!(after, before, "nothing is left behind");
    }

    #[gpui::test]
    fn keys_move_through_the_rows(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx);
        f.pick(1, "a.txt");
        f.keys("down");
        assert_eq!(f.meant(), ["b.txt"]);
        f.keys("end");
        assert_eq!(f.meant(), ["c.txt"]);
        f.keys("home right");
        assert_eq!(f.rows(), ["*sub", "deep.txt", "a.txt", "b.txt", "c.txt"]);
        f.keys("right");
        f.until("another folder is read", |f| f.meant() == ["deep.txt"]);
        f.keys("left left");
        assert_eq!(f.rows(), ["*sub", "a.txt", "b.txt", "c.txt"]);
        assert_eq!(f.in_list(), ["box"]);
        // Without the mouse: F6 to the pane, and Down.
        f.keys("escape");
        f.cx.update(|window, cx| {
            f.workbench.update(cx, |workbench, cx| {
                workbench.focus_pane(Pane::Preview, window, cx);
            });
        });
        f.keys("down");
        f.until("the first row is selected", |f| f.meant() == ["sub"]);
        // Enter goes there in the current tab, which has the keyboard again.
        f.keys("enter");
        f.until("the folder is open", |f| {
            let list = f.list.clone();
            f.cx.update(|_, cx| *list.read(cx).place() == at(r"C:\work\box\sub"))
        });
        assert_eq!(f.pane(), Some(Pane::Content));
        assert!(f.is_there(at(r"C:\work\box\a.txt")));
    }

    #[gpui::test]
    fn delete_is_about_the_row_that_has_the_keyboard(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx);
        f.pick(2, "b.txt");
        f.keys("shift-delete");
        f.until("it is asked", |f| f.has("dialog.delete"));
        // The question starts on Cancel.
        f.keys("shift-tab enter");
        f.until("the pane shows it", |f| {
            f.rows() == ["sub", "a.txt", "*c.txt"]
        });
        assert!(!f.is_there(at(r"C:\work\box\b.txt")));
        assert!(f.is_there(at(r"C:\work\box\c.txt")));
        assert_eq!(f.pane(), Some(Pane::Preview));
        assert_eq!(f.meant(), ["c.txt"]);
        // Back in the list it is about the folder there.
        f.keys("escape");
        assert_eq!(f.meant(), ["box"]);
        assert!(f.is_there(at(r"C:\work\box\c.txt")));
    }

    #[gpui::test]
    fn a_row_gets_another_name(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx);
        f.pick(0, "sub");
        f.pick(1, "deep.txt");
        f.keys("f2");
        assert!(f.has("files.rename"), "the field is in the row");
        f.keys("ctrl-a");
        f.cx.simulate_input("new.txt");
        f.keys("enter");
        f.until("the pane shows it", |f| {
            f.rows() == ["sub", "*new.txt", "a.txt", "b.txt", "c.txt"]
        });
        assert!(f.is_there(at(r"C:\work\box\sub\new.txt")));
        assert_eq!(f.pane(), Some(Pane::Preview));
        // A press in the list saves what was typed.
        f.keys("f2");
        assert!(f.has("files.rename"), "the field is there again");
        f.keys("ctrl-a");
        f.cx.simulate_input("last.txt");
        let workbench = f.workbench.clone();
        f.cx.update(|window, cx| {
            workbench.update(cx, |workbench, cx| {
                workbench.focus_pane(Pane::Content, window, cx);
            });
        });
        f.until("it is saved", |f| {
            f.rows() == ["sub", "last.txt", "a.txt", "b.txt", "c.txt"]
        });
        assert_eq!(f.meant(), ["box"]);
    }

    #[gpui::test]
    fn the_menu_is_the_one_of_the_list(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx);
        let at = f.row(1);
        let none = Modifiers::none();
        f.cx.simulate_mouse_down(at, MouseButton::Right, none);
        f.cx.simulate_mouse_up(at, MouseButton::Right, none);
        f.until("the menu is open", |f| f.has("menu.copypath"));
        assert_eq!(f.rows()[1], "*a.txt");
        assert_eq!(f.meant(), ["a.txt"]);
        for id in ["menu.open", "menu.copy", "menu.rename", "menu.delete"] {
            assert!(f.has(id), "{id}");
        }
        assert!(!f.has("menu.quicklook"), "it would show the list's own");
        f.keys("escape");
        assert_eq!(f.pane(), Some(Pane::Preview));
        assert_eq!(f.meant(), ["a.txt"]);

        // What is chosen there is done to the row, though the menu had the keyboard.
        f.keys("shift-f10");
        f.until("the menu is open", |f| f.has("menu.rename"));
        let bounds = f.cx.debug_bounds("menu.rename").expect("it is drawn");
        f.cx.simulate_click(bounds.center(), none);
        f.until("the name is edited", |f| f.has("files.rename"));
        assert_eq!(f.meant(), ["a.txt"]);
    }
}
