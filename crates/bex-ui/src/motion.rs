//! Durations, easing curves and the entrance animations of `docs/design/design-language.md` section 10.
//!
//! Four rules decide everything here. Nothing moves that is done all day: a menu, a submenu and a flyout that was asked
//! for are complete in their first frame. Nothing moves in answer to a key press, except a tab that opens or closes.
//! Hover and press change on the next frame. Leaving is faster than arriving.
//!
//! Animations made with this module stop by themselves, so an idle window draws nothing, and they finish at
//! once when Windows has "Animation effects" turned off ([`crate::Theme::set_system`]).

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, BoxShadow, ElementId, IntoElement,
    ParentElement as _, Pixels, Styled, div,
};

/// The first tooltip. The next one within [`TOOLTIP_SKIP_WINDOW`] has no animation.
pub const DURATION_TOOLTIP_IN: Duration = Duration::from_millis(120);
/// A dialog and its smoke.
pub const DURATION_DIALOG_IN: Duration = Duration::from_millis(160);
/// The same, closing.
pub const DURATION_DIALOG_OUT: Duration = Duration::from_millis(100);
/// Going into a folder of the storage map with the mouse.
pub const DURATION_DRILL: Duration = Duration::from_millis(180);
/// Going back out of it.
pub const DURATION_DRILL_OUT: Duration = Duration::from_millis(140);
/// A tab that makes room, a toggle's knob.
pub const DURATION_MOVE: Duration = Duration::from_millis(120);
/// A new tab grows into the strip.
pub const DURATION_TAB_IN: Duration = Duration::from_millis(180);
/// A closed tab shrinks out of it, and the others move up.
pub const DURATION_TAB_OUT: Duration = Duration::from_millis(120);

/// How long the pointer is on a control before its tooltip appears. As long as Windows itself waits until it says that a
/// pointer rests (`SPI_GETMOUSEHOVERTIME`), and several times what crossing a button takes.
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(400);
/// After a tooltip closes, the next one appears without delay or animation for this long.
pub const TOOLTIP_SKIP_WINDOW: Duration = Duration::from_secs(1);

/// How long the pointer is still on a menu item before its submenu opens, or on it before the submenu of another item
/// closes.
pub const SUBMENU_REST: Duration = Duration::from_millis(120);
/// How long it may stop on another item on its way into an open submenu. Longer than [`SUBMENU_REST`]: closing what the
/// person is about to reach costs more than closing it late.
pub const SUBMENU_HOLD: Duration = Duration::from_millis(200);
/// How long a submenu waits for entries that are being looked up before it says "Loading…". Most lookups take less, and
/// a line that is gone again at once is only a flash.
pub const SUBMENU_NOTE: Duration = Duration::from_millis(150);

/// CSS `cubic-bezier(x1, y1, x2, y2)`: an easing curve through (0, 0) and (1, 1).
///
/// GPUI has no equivalent. The curve gives y for a parameter, so the parameter for a given x is found by
/// bisection; 16 steps are exact to 1/65,536, far below a pixel for anything on a screen.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> impl Fn(f32) -> f32 + Copy {
    let axis = |a: f32, b: f32, t: f32| {
        ((1. - 3. * b + 3. * a) * t + (3. * b - 6. * a)) * t * t + 3. * a * t
    };
    move |x| {
        if x <= 0. || x >= 1. {
            return x.clamp(0., 1.);
        }
        let (mut low, mut high) = (0f32, 1f32);
        for _ in 0..16 {
            let middle = (low + high) / 2.;
            if axis(x1, x2, middle) < x {
                low = middle;
            } else {
                high = middle;
            }
        }
        axis(y1, y2, (low + high) / 2.)
    }
}

/// `bex-ease-out`: for everything that arrives or leaves. Starts at once and settles.
pub fn ease_out(t: f32) -> f32 {
    cubic_bezier(0.23, 1., 0.32, 1.)(t)
}

/// `bex-ease-in-out`: for things that move from one place on the screen to another.
pub fn ease_in_out(t: f32) -> f32 {
    cubic_bezier(0.77, 0., 0.175, 1.)(t)
}

/// `bex-ease-pop`: for a tab that arrives. It goes 5% too far and comes back.
pub fn ease_pop(t: f32) -> f32 {
    cubic_bezier(0.3, 1.4, 0.6, 1.)(t)
}

/// Where an overlay comes from. It starts a few pixels towards that side and moves into place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The overlay is below what opened it.
    Above,
    /// The overlay is above what opened it.
    Below,
}

impl Side {
    /// How far below its place something starts that comes from here. Negative is above.
    pub fn travel(self, distance: Pixels) -> Pixels {
        match self {
            Self::Above => -distance,
            Self::Below => distance,
        }
    }
}

/// How far something that fades in has come.
///
/// Whoever shows a dialog keeps one of these for it and uses it for both animations. One that leaves before it
/// has arrived then goes on from what is on the screen, and does not flash to its full strength first.
#[derive(Clone, Debug)]
pub struct Entrance(Rc<Cell<f32>>);

impl Default for Entrance {
    fn default() -> Self {
        Self::new()
    }
}

impl Entrance {
    /// Of something that will fade in.
    pub fn new() -> Self {
        Self(Rc::new(Cell::new(0.)))
    }

    /// Of something that is there at once and may still fade out.
    pub fn complete() -> Self {
        Self(Rc::new(Cell::new(1.)))
    }

    /// The opacity it had in the last frame of its entrance, from 0 to 1.
    pub fn progress(&self) -> f32 {
        self.0.get()
    }

    /// Fades `element` in. With `travel` it starts that far below its place, see [`Side::travel`]; without, it stays
    /// where it is and is laid out as if there were no animation.
    ///
    /// `id` and `shadow` are those of [`fade_in`].
    pub fn fade_in<E: Styled + IntoElement + 'static>(
        &self,
        id: impl Into<ElementId>,
        duration: Duration,
        travel: Option<Pixels>,
        shadow: Vec<BoxShadow>,
        element: E,
    ) -> AnyElement {
        let progress = self.0.clone();
        Moving {
            element,
            top: travel,
        }
        .with_animation(
            id,
            Animation::new(duration).with_easing(ease_out),
            move |arriving, t| {
                progress.set(t);
                Moving {
                    element: faded(arriving.element, t, &shadow),
                    top: arriving.top.map(|top| top * (1. - t)),
                }
            },
        )
        .into_any_element()
    }

    /// Fades `element` out where it is, from the opacity it has come to.
    pub fn fade_out<E: Styled + IntoElement + 'static>(
        &self,
        id: impl Into<ElementId>,
        duration: Duration,
        shadow: Vec<BoxShadow>,
        element: E,
    ) -> AnyElement {
        let from = self.progress();
        Moving { element, top: None }
            .with_animation(
                id,
                Animation::new(duration).with_easing(ease_out),
                move |leaving, t| Moving {
                    element: faded(leaving.element, from * (1. - t), &shadow),
                    top: None,
                },
            )
            .into_any_element()
    }
}

/// Fades `element` in while it moves `distance` away from `from`.
///
/// `id` must change when the overlay should animate again; an element that keeps its id animates once.
///
/// `shadow` is what [`crate::Elevation::shadows`] gives. Pass it here and not to the element: GPUI paints a shadow
/// behind the whole element, so through a half transparent flyout it shows as a dark flash. This function keeps it away
/// until the element covers it.
pub fn fade_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    duration: Duration,
    from: Side,
    distance: Pixels,
    shadow: Vec<BoxShadow>,
    element: E,
) -> AnyElement {
    Entrance::new().fade_in(id, duration, Some(from.travel(distance)), shadow, element)
}

/// Fades `element` in where it is. For dialogs, which pass their shadow as in [`fade_in`], and for their smoke, which
/// has none.
pub fn fade_in_place<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    duration: Duration,
    shadow: Vec<BoxShadow>,
    element: E,
) -> AnyElement {
    Entrance::new().fade_in(id, duration, None, shadow, element)
}

/// Fades `element` out where it is. The caller removes it after `duration`: GPUI has no exit animations. The shadow
/// goes first, for the reason given at [`fade_in`]. For something that may leave before it has arrived, use an
/// [`Entrance`].
pub fn fade_out<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    duration: Duration,
    shadow: Vec<BoxShadow>,
    element: E,
) -> AnyElement {
    Entrance::complete().fade_out(id, duration, shadow, element)
}

/// The element at `opacity`, with as much of its shadow as it can hide.
fn faded<E: Styled>(element: E, opacity: f32, shadow: &[BoxShadow]) -> E {
    let element = element.opacity(opacity);
    let strength = shadow_strength(opacity);
    if shadow.is_empty() || strength == 0. {
        return element;
    }
    element.shadow(
        shadow
            .iter()
            .map(|shadow| BoxShadow {
                color: shadow.color.opacity(strength),
                ..shadow.clone()
            })
            .collect(),
    )
}

/// How much of the shadow is drawn under an element of this opacity.
///
/// Where the two overlap, the element darkens by shadow x opacity x (1 - opacity). Starting at 60% keeps that under
/// three of 255 levels for a flyout; starting at once would make it nine.
fn shadow_strength(opacity: f32) -> f32 {
    const COVERS: f32 = 0.6;
    ((opacity - COVERS) / (1. - COVERS)).clamp(0., 1.)
}

/// An element with an offset that takes part in no layout, or just the element.
struct Moving<E> {
    element: E,
    top: Option<Pixels>,
}

impl<E: IntoElement> IntoElement for Moving<E> {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        match self.top {
            Some(top) => div()
                .relative()
                .top(top)
                .child(self.element)
                .into_any_element(),
            None => self.element.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_straight_bezier_is_linear() {
        let linear = cubic_bezier(0.25, 0.25, 0.75, 0.75);
        for step in 0..=20 {
            let x = step as f32 / 20.;
            assert!((linear(x) - x).abs() < 1e-3, "{x}: {}", linear(x));
        }
    }

    #[test]
    fn curves_match_css() {
        // Reference values from a 64-bit solver of the CSS definition, written separately in Python.
        for (curve, x, expected) in [
            (ease_out as fn(f32) -> f32, 0.1, 0.39812),
            (ease_out, 0.5, 0.96598),
            (ease_in_out, 0.25, 0.05289),
            (ease_in_out, 0.5, 0.59597),
        ] {
            let actual = curve(x);
            assert!(
                (actual - expected).abs() < 1e-3,
                "{x}: {actual} != {expected}"
            );
        }
    }

    #[test]
    fn a_fading_flyout_never_flashes_dark() {
        // White on white with the flyout's shadow, the case where the flash was visible.
        let shadow = 0.14;
        let mut last = 0f32;
        for step in 0..=100 {
            let opacity = step as f32 / 100.;
            let strength = shadow_strength(opacity);
            assert!(strength >= last, "the shadow flickers");
            last = strength;
            let darkening = shadow * strength * opacity * (1. - opacity);
            assert!(darkening * 255. < 3., "{opacity}: {darkening}");
        }
        assert_eq!(shadow_strength(1.), 1.);
    }

    /// Section 10 of the design language is where the durations are decided, so it must have those that are here.
    #[test]
    fn the_design_language_has_these_durations() {
        let text = include_str!("../../../docs/design/design-language.md");
        let section = text.split("\n## 10. Motion\n").nth(1).expect("section 10");
        let section = section.split("\n## ").next().expect("its end");
        let row = |name: &str| {
            let mut rows = section.lines().filter(|line| line.contains(name));
            rows.next().unwrap_or_else(|| panic!("no row with {name}"))
        };
        for (name, duration) in [
            ("tooltip-in", DURATION_TOOLTIP_IN),
            ("dialog-in", DURATION_DIALOG_IN),
            ("dialog-out", DURATION_DIALOG_OUT),
            ("drill", DURATION_DRILL),
            ("drill-out", DURATION_DRILL_OUT),
            ("move", DURATION_MOVE),
            ("tab-in", DURATION_TAB_IN),
            ("tab-out", DURATION_TAB_OUT),
            ("tooltip-delay", TOOLTIP_DELAY),
            ("submenu-rest", SUBMENU_REST),
            ("submenu-hold", SUBMENU_HOLD),
            ("submenu-note", SUBMENU_NOTE),
        ] {
            let name = format!("`bex-duration-{name}`");
            let expected = format!("{name} {} ms", duration.as_millis());
            assert!(row(&name).contains(&expected), "{expected}: {}", row(&name));
        }
        assert!(!section.contains("bex-duration-menu"), "menus do not move");
    }

    #[test]
    fn nothing_makes_anybody_wait() {
        // What the interface guidelines call the end of "at once" for something that moves.
        const MOST: Duration = Duration::from_millis(200);
        for duration in [
            DURATION_TOOLTIP_IN,
            DURATION_DIALOG_IN,
            DURATION_DIALOG_OUT,
            DURATION_DRILL,
            DURATION_DRILL_OUT,
            DURATION_MOVE,
            DURATION_TAB_IN,
            DURATION_TAB_OUT,
            SUBMENU_REST,
            SUBMENU_HOLD,
            SUBMENU_NOTE,
        ] {
            assert!(duration <= MOST, "{duration:?}");
        }
        assert!(DURATION_DIALOG_OUT < DURATION_DIALOG_IN && DURATION_DRILL_OUT < DURATION_DRILL);
        assert!(DURATION_TAB_OUT < DURATION_TAB_IN);
        assert!(SUBMENU_REST < SUBMENU_HOLD);
        assert!(DURATION_TOOLTIP_IN < TOOLTIP_DELAY && TOOLTIP_DELAY < TOOLTIP_SKIP_WINDOW);
    }

    #[test]
    fn a_pop_goes_a_little_too_far_and_comes_back() {
        assert_eq!((ease_pop(0.), ease_pop(1.)), (0., 1.));
        let most = (0..=200).map(|step| ease_pop(step as f32 / 200.));
        let most = most.fold(0., f32::max);
        assert!((1.04..1.06).contains(&most), "{most}");
    }

    #[test]
    fn curves_never_go_back() {
        for curve in [ease_out as fn(f32) -> f32, ease_in_out] {
            let mut last = 0.;
            for step in 0..=200 {
                let value = curve(step as f32 / 200.);
                assert!(value + 1e-4 >= last);
                last = value;
            }
            assert_eq!(curve(0.), 0.);
            assert_eq!(curve(1.), 1.);
        }
    }
}
