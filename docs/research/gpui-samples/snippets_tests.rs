use super::*;
use gpui::{Modifiers, TestAppContext};
use std::cell::Cell;

struct Counter(Rc<Cell<usize>>);
impl Render for Counter {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().size_full()
    }
}
struct Panes(Entity<Counter>, bool);
impl Render for Panes {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let style = StyleRefinement::default().w_full().h(px(28.));
        div().size_full().child(if self.1 {
            self.0.clone().cached(style).into_any_element()
        } else {
            self.0.clone().into_any_element()
        })
    }
}

#[gpui::test]
fn only_cached_children_skip_their_parents_frame(cx: &mut TestAppContext) {
    for (cached, expected) in [(true, 0), (false, 1)] {
        let renders = Rc::new(Cell::new(0));
        let count = renders.clone();
        let (panes, mut cx) = cx.add_window_view(|_, cx| Panes(cx.new(|_| Counter(count)), cached));
        cx.run_until_parked_with_frame();
        let ticks = (0..100).take_while(|_| cx.run_frame()).count();
        println!(
            "cached {cached}: {ticks} follow-up ticks, {} renders",
            renders.get()
        );
        assert!(ticks < 5, "a settled window stops asking for frames");
        let before = renders.get();
        cx.update(|_, cx| panes.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked_with_frame();
        assert_eq!(renders.get() - before, expected, "cached: {cached}");
    }
}

#[test]
fn cubic_bezier_matches_css() {
    let linear = cubic_bezier(1. / 3., 1. / 3., 2. / 3., 2. / 3.);
    assert!((linear(0.3) - 0.3).abs() < 1e-3);
    // CSS `ease-in-out` is symmetric, and `ease` passes through (0.25, 0.4085).
    assert!((cubic_bezier(0.42, 0., 0.58, 1.)(0.5) - 0.5).abs() < 1e-3);
    assert!((cubic_bezier(0.25, 0.1, 0.25, 1.)(0.25) - 0.4085).abs() < 1e-3);
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}

#[gpui::test]
fn a_press_outside_closes_the_menu(cx: &mut TestAppContext) {
    let (host, mut cx) = cx.add_window_view(|_, _| Host { menu: None });
    cx.update(|window, cx| {
        host.update(cx, |host, cx| {
            host.open_menu(point(px(100.), px(100.)), window, cx)
        })
    });
    cx.run_until_parked_with_frame();
    cx.simulate_accessibility_activation();
    cx.run_until_parked_with_frame();
    println!(
        "{}",
        cx.update(|window, _| format!("{:?}", window.debug_a11y_tree_json()))
    );
    cx.simulate_mouse_down(
        point(px(110.), px(110.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    assert!(host.read_with(&cx, |host, _| host.menu.is_some()));
    cx.simulate_click(point(px(600.), px(500.)), Modifiers::default());
    assert!(host.read_with(&cx, |host, _| host.menu.is_none()));
}

#[gpui::test]
async fn navigation_streams_names_in(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = cx.update(|cx| {
        cx.new(|_| Folder {
            path: PathBuf::new(),
            names: Vec::new(),
            load: None,
        })
    });
    folder.update(cx, |folder, cx| {
        folder.navigate(env!("CARGO_MANIFEST_DIR").into(), cx)
    });
    let load = folder.update(cx, |folder, _| folder.load.take()).unwrap();
    load.await;
    assert!(folder.read_with(cx, |folder, _| {
        folder.names.iter().any(|name| name == "Cargo.toml")
    }));
}
