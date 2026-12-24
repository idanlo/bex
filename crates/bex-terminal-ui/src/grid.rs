//! The element that all text of a terminal is drawn by.

use gpui::{
    App, Bounds, CursorStyle, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseMoveEvent, MouseUpEvent, Pixels,
    Style, Window, relative,
};

use crate::tab::TerminalTab;

/// Fills its parent with the terminal of a tab.
pub struct Grid(pub Entity<TerminalTab>);

impl Element for Grid {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.0.update(cx, |tab, cx| tab.lay_out(bounds, window, cx));
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (cursor_bounds, over_link, focus) = self.0.update(cx, |tab, cx| {
            let cursor = tab.draw(window, cx);
            (cursor, tab.mouse.link.is_some(), tab.focus.clone())
        });
        window.set_cursor_style(
            if over_link {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );
        // Windows puts the candidates of an input method beside this.
        window.handle_input(
            &focus,
            ElementInputHandler::new(cursor_bounds, self.0.clone()),
            cx,
        );
        // Not listeners of an element: a drag goes on outside of it.
        let tab = self.0.clone();
        let hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() {
                let over = hitbox.is_hovered(window);
                tab.update(cx, |tab, cx| tab.mouse_moved(event, over, window, cx));
            }
        });
        let tab = self.0.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase.bubble() {
                tab.update(cx, |tab, _| tab.mouse_up(event));
            }
        });
    }
}
