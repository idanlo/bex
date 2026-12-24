//! A number in a table that goes on beyond the edge of the view.

use std::panic::Location;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, TextAlign, TextRun, Window, point, px,
};

/// Shows a number, or `#` as in Excel where the edge of the view goes through its place: without its last digits it would
/// look like another one.
pub(super) struct Whole {
    number: AnyElement,
    /// How the `#` look.
    run: TextRun,
    size: Pixels,
    row_height: Pixels,
}

impl Whole {
    pub fn new(number: AnyElement, run: TextRun, size: Pixels, row_height: Pixels) -> Self {
        Self {
            number,
            run,
            size,
            row_height,
        }
    }
}

impl Element for Whole {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.number.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.number.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let seen = window.content_mask().bounds;
        // The layout may put either on a whole pixel.
        if bounds.left() + px(1.) >= seen.left() && bounds.right() <= seen.right() + px(1.) {
            self.number.paint(window, cx);
            return;
        }
        let (left, right) = (
            bounds.left().max(seen.left()),
            bounds.right().min(seen.right()),
        );
        let signs = |count: usize| {
            let run = TextRun {
                len: count,
                ..self.run.clone()
            };
            let system = window.text_system();
            system.shape_line("#".repeat(count).into(), self.size, &[run], None)
        };
        let line = (1..=4).rev().map(signs);
        let line = line.into_iter().find(|line| line.width() <= right - left);
        if let Some(line) = line {
            let at = window.pixel_snap_point(point(left, bounds.top()));
            let drawn = line.paint(at, self.row_height, TextAlign::Left, None, window, cx);
            if let Err(error) = drawn {
                log::warn!("a number that is cut off could not be marked: {error}");
            }
        }
    }
}
