//! The pieces every control is made of: its identity, its focus ring, how it treats focus on a click, and
//! where it is on the screen.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, BoxShadow, Element, InteractiveElement, MouseButton, ParentElement, Pixels, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, canvas, px,
};

use crate::{Theme, metrics};

/// Identity for anything a person or a test can point at.
pub trait ControlExt: InteractiveElement + Sized {
    /// Sets the element id, the role, the accessible name and the automation id in one call.
    ///
    /// `id` is the automation id from `docs/design/ux-spec.md` section 21, such as `tabs.new`. It is unique in
    /// the window, so it is the element id too. `name` is what a screen reader says and what a tooltip starts
    /// with. Without all four, GPUI leaves the element out of the accessibility tree and the VM tests cannot
    /// find it, which is why there is no separate method for each.
    fn control(
        self,
        id: impl Into<SharedString>,
        role: Role,
        name: impl Into<SharedString>,
    ) -> Stateful<Self>
    where
        Stateful<Self>: StatefulInteractiveElement,
    {
        let id = id.into();
        let name = name.into();
        let element = self
            .id(id.clone())
            .role(role)
            .aria_label(name.clone())
            .accessibility_id(id.clone())
            // In tests this is the name `VisualTestContext::debug_bounds` finds the element by.
            .debug_selector(move || id.to_string());
        // What a piece of text says is its value. AccessKit does not look at its label, and Windows would report
        // a text without a name.
        if role == Role::Label {
            element.aria_value(name)
        } else {
            element
        }
    }
}

impl<E: InteractiveElement> ControlExt for E {}

/// Focus behaviour shared by all controls.
pub trait FocusExt: InteractiveElement + Sized {
    /// Draws the focus ring while the control has the focus and the last input was the keyboard.
    ///
    /// The ring is 2 px of `focus-stroke-color-outer` on the control's edge with 1 px of
    /// `focus-stroke-color-inner` inside it. It is painted as inset shadows, so it follows the control's corner
    /// radius and moves nothing.
    fn focus_ring(self, theme: &Theme) -> Self {
        let ring = focus_ring_shadows(theme);
        self.focus_visible(move |style| style.shadow(ring))
    }

    /// Keeps the keyboard where it is when this control is clicked.
    ///
    /// Buttons in bars and tabs use this: after a click on Refresh, the arrow keys still belong to the list.
    /// The control can still be focused from the keyboard.
    fn keep_focus_on_click(self) -> Self {
        self.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
    }
}

impl<E: InteractiveElement> FocusExt for E {}

/// The two lines of the focus ring, for controls that decide by themselves when to show it.
pub fn focus_ring_shadows(theme: &Theme) -> Vec<BoxShadow> {
    let line = |width: Pixels, color| {
        BoxShadow::new(px(0.), px(0.), color)
            .spread_radius(width)
            .inset()
    };
    // The first one is painted first, so the outer line covers all but the innermost pixel of the inner one.
    vec![
        line(
            metrics::STROKE_WIDTH_THICK + metrics::STROKE_WIDTH,
            theme.colors.focus_stroke_color_inner,
        ),
        line(
            metrics::STROKE_WIDTH_THICK,
            theme.colors.focus_stroke_color_outer,
        ),
    ]
}

/// Where an element was drawn last, in window coordinates. Read it in an event handler.
#[derive(Clone, Debug, Default)]
pub struct BoundsProbe(Rc<Cell<Bounds<Pixels>>>);

impl BoundsProbe {
    /// A probe that has not been drawn yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The bounds of the element that carries this probe.
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.0.get()
    }

    /// An invisible child that fills its parent and remembers where that is.
    pub fn element(&self) -> impl Element {
        let probe = self.0.clone();
        canvas(move |bounds, _, _| probe.set(bounds), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
    }
}

/// Adds a [`BoundsProbe`] to an element.
pub trait BoundsProbeExt: ParentElement + Styled + Sized {
    /// Remembers where this element is drawn. Menus and tooltips open next to what they belong to.
    fn probe_bounds(self, probe: &BoundsProbe) -> Self {
        self.child(probe.element())
    }
}

impl<E: ParentElement + Styled> BoundsProbeExt for E {}
