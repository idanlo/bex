//! Controls. Each file is one control, built the way the crate documentation describes.

mod button;
mod divider;
mod icon_button;
mod label;
mod meter;
mod splitter;
mod tooltip;

pub use button::Button;
pub use divider::Divider;
pub use icon_button::IconButton;
pub use label::{Label, Shorten};
pub use meter::Meter;
pub use splitter::Splitter;
pub use tooltip::{TooltipExt, TooltipLayer, TooltipPlacement};

use std::rc::Rc;

use gpui::{App, Bounds, ClickEvent, Pixels, Window};

/// A control was used: clicked, pressed with Enter or Space, or invoked by an accessibility tool.
#[derive(Clone, Debug)]
pub struct Press {
    /// What happened, with the modifier keys held at the time.
    pub event: ClickEvent,
    /// Where the control is, in window coordinates. A menu opens under it.
    pub bounds: Bounds<Pixels>,
}

impl Press {
    /// Whether the keyboard or an accessibility tool did it. Nothing opened this way is animated, and a menu
    /// opened this way starts with its first item highlighted.
    pub fn by_keyboard(&self) -> bool {
        matches!(self.event, ClickEvent::Keyboard(_))
    }
}

/// The look of a control under the pointer or the keyboard, drawn without either.
///
/// Only the gallery uses this, so that every state is on one screenshot. Real controls get these looks from GPUI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShowAs {
    /// Whatever the pointer and the keyboard say. The default.
    #[default]
    Live,
    /// As if the pointer were over it.
    Hovered,
    /// As if a button were held down on it.
    Pressed,
    /// As if the keyboard had just reached it.
    Focused,
}

/// What a control does when it is used.
pub(crate) type PressHandler = Rc<dyn Fn(&Press, &mut Window, &mut App)>;
