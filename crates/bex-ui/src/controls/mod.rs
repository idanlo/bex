//! Controls. Each file is one control, built the way the crate documentation describes.

mod badge;
mod breadcrumb;
mod button;
mod column_header;
mod dialog_frame;
mod divider;
mod dropdown;
mod icon_button;
mod info_bar;
mod label;
mod lines;
mod menu;
mod meter;
mod progress_bar;
mod progress_ring;
mod radio;
mod scroll_pane;
mod scroll_rows;
mod scrollbar;
mod splitter;
mod text_area;
mod text_field;
mod toggles;
mod tooltip;
mod waiting;

pub use badge::{Badge, BadgeTone};
pub use breadcrumb::{Breadcrumb, BreadcrumbBar, BreadcrumbEvent, BreadcrumbMenu};
pub use button::Button;
pub use column_header::{Column, ColumnHeader, ColumnHeaderEvent, ColumnWidth};
pub use dialog_frame::DialogFrame;
pub use divider::Divider;
pub use dropdown::{Choice, Dropdown};
pub use icon_button::IconButton;
pub use info_bar::{InfoBar, Severity};
pub use label::{Label, Shorten, name_from_left};
pub use lines::{NameLine, Sentence, name_lines};
pub use menu::{
    LazyEntries, Menu, MenuCommands, MenuEntry, MenuItem, MenuItemKind, MenuKey, MenuPlace,
};
pub use meter::Meter;
pub use progress_bar::ProgressBar;
pub use progress_ring::ProgressRing;
pub use radio::RadioGroup;
pub use scroll_pane::ScrollPane;
pub use scroll_rows::ScrollRows;
pub use scrollbar::Scrollbar;
pub use splitter::Splitter;
pub use text_area::{EditLines, LineStep, TextArea, TextAreaEvent, TextDocument};
pub use text_field::{
    CaretStep, EditText, FieldLook, TextField, TextFieldEvent, TextMenu, TextMenuPlace,
    name_without_extension,
};
pub use toggles::{Checkbox, Switch};
pub use tooltip::{TooltipExt, TooltipLayer, TooltipPlacement};

use std::rc::Rc;

use gpui::{App, Bounds, ClickEvent, FocusHandle, Pixels, Styled, Subscription, Window, px};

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

/// The focus handle of a control that may be disabled.
///
/// A disabled control is no stop for the keyboard. But one that has the keyboard and is then disabled, because pressing
/// it left nothing more to do, keeps it: an element that drops its handle takes the focus of the window with it.
pub(crate) fn reachable(
    handle: Option<FocusHandle>,
    disabled: bool,
    window: &Window,
) -> Option<FocusHandle> {
    handle.filter(|handle| !disabled || handle.is_focused(window))
}

/// Calls `cancel` when Esc is pressed in this window, wherever the keyboard is, and nothing else gets the key.
///
/// For something that is being dragged: keep the subscription as long as the drag goes on. The keyboard is usually in the
/// list then, which would take Esc for itself.
pub(crate) fn on_escape(
    window: &Window,
    cx: &mut App,
    cancel: impl Fn(&mut Window, &mut App) + 'static,
) -> Subscription {
    let here = window.window_handle();
    cx.intercept_keystrokes(move |event, window, cx| {
        if event.keystroke.key == "escape" && window.window_handle() == here {
            cx.stop_propagation();
            cancel(window, cx);
        }
    })
}

/// The context of the controls that choose something and have no use for Enter. In a dialog Enter is the main button's.
pub(crate) const CHOICE: &str = "Choice";

/// Sends mouse events one right after the other, without a frame in between, as a busy window or a touch pad does.
#[cfg(test)]
pub(crate) fn at_once(
    events: impl IntoIterator<Item = gpui::PlatformInput>,
    cx: &mut gpui::VisualTestContext,
) {
    cx.platform_window().simulate_scheduled_frame();
    cx.update(|window, cx| {
        for event in events {
            window.dispatch_event(event, cx);
        }
    });
}

/// The events of the left button for [`at_once`]: down, a move to each place, and up at the last one if `up` says so.
#[cfg(test)]
pub(crate) fn press_and_move(places: &[gpui::Point<Pixels>], up: bool) -> Vec<gpui::PlatformInput> {
    use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    let mut events = Vec::new();
    for (index, position) in places.iter().copied().enumerate() {
        events.push(if index == 0 {
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                click_count: 1,
                ..Default::default()
            })
        } else {
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            })
        });
    }
    if let Some(position) = places.last().copied().filter(|_| up) {
        events.push(PlatformInput::MouseUp(MouseUpEvent {
            position,
            click_count: 1,
            ..Default::default()
        }));
    }
    events
}

/// Keeps the focus ring off a small box and its text, as in WinUI. The control takes no more room in its parent.
pub(crate) fn room_for_ring<E: Styled>(control: E) -> E {
    let (x, y) = (px(7.), px(3.));
    control.px(x).mx(-x).py(y).my(-y)
}
