//! Everything that floats above the window: menus, flyouts, dialogs, Quick Look, the palette.
//!
//! There is one [`OverlayStack`] per window and it draws last. It is generic: it knows where an overlay goes, whether it
//! blocks what is behind it, what closes it, and where the keyboard returns to. What an overlay shows and which keys it
//! understands is up to the view inside. A new kind of overlay therefore needs no change here: write a view that is a
//! [`ManagedView`] (`Render`, `Focusable`, and it emits [`DismissEvent`] when it wants to go), give its root a key
//! context, and hand it to [`show_overlay`] with the [`OverlayOptions`] that fit.
//!
//! [`show_menu`] and [`show_dialog`] are two such views that every part of Bex needs.
//!
//! While an overlay has the keyboard, the keys of the window do not work, because the stack is not inside the
//! `Workbench` key context. Tab goes around inside the topmost overlay. Esc closes it.

mod dialog;
mod menu;

pub use dialog::{Dialog, DialogAnswer, show_dialog};
pub use menu::{Menu, MenuEntry, MenuItem, MenuItemKind, MenuOptions, show_menu};

use std::{collections::HashMap, time::Duration};

use bex_ui::{ActiveTheme as _, TooltipLayer, metrics, motion};
use gpui::{
    Anchor, AnyElement, AnyView, App, AppContext as _, Bounds, Context, DismissEvent, Entity,
    FocusHandle, Global, InteractiveElement as _, IntoElement, ManagedView, ParentElement as _,
    Pixels, Point, Render, SharedString, Styled as _, Subscription, Window, WindowControlArea,
    WindowId, anchored, div, point, prelude::FluentBuilder as _, px,
};

use crate::actions::{Dismiss, FocusNext, FocusPrevious};

/// Distance between a button and the menu it opens.
const MENU_GAP: Pixels = px(2.);
/// How far a menu travels while it fades in.
const MENU_TRAVEL: Pixels = px(4.);

/// Where an overlay goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Under a button, left edges aligned. Above it when there is no room below.
    Below(Bounds<Pixels>),
    /// With its top left corner at a point: a context menu at the pointer.
    At(Point<Pixels>),
    /// Exactly here.
    Fixed(Bounds<Pixels>),
    /// In the middle of the window.
    Center,
    /// Centred from side to side, this far from the top: the palette.
    Top(Pixels),
}

/// How an overlay arrives and leaves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverlayMotion {
    /// At once. For everything the keyboard opened, and for Quick Look and the palette always.
    #[default]
    None,
    /// Fades in 4 px from its button. For menus and flyouts opened with the mouse.
    Menu,
    /// Fades in together with its smoke. For dialogs.
    Dialog,
}

/// How an overlay behaves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayOptions {
    /// Where it goes.
    pub placement: Placement,
    /// Nothing behind it reacts to the pointer.
    pub blocks_pointer: bool,
    /// Darkens what is behind it. Dialogs only.
    pub smoke: bool,
    /// A press outside closes it, and does nothing else.
    pub closes_on_press_outside: bool,
    /// It goes away when the window is resized or another window comes to the front, as menus do.
    pub transient: bool,
    /// How it arrives and leaves.
    pub motion: OverlayMotion,
}

impl OverlayOptions {
    /// A menu or a flyout.
    pub fn flyout(placement: Placement, motion: OverlayMotion) -> Self {
        Self {
            placement,
            blocks_pointer: true,
            smoke: false,
            closes_on_press_outside: true,
            transient: true,
            motion,
        }
    }

    /// A dialog that has to be answered.
    pub fn dialog() -> Self {
        Self {
            placement: Placement::Center,
            blocks_pointer: true,
            smoke: true,
            closes_on_press_outside: false,
            transient: false,
            motion: OverlayMotion::Dialog,
        }
    }

    /// A large panel over a window that stays alive: Quick Look, the palette.
    pub fn panel(placement: Placement) -> Self {
        Self {
            placement,
            blocks_pointer: false,
            smoke: false,
            closes_on_press_outside: true,
            transient: false,
            motion: OverlayMotion::None,
        }
    }
}

/// Names one open overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OverlayId(usize);

/// Why an overlay goes away. It decides whether it fades.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// The view asked for it, or a key did.
    Immediate,
    /// A press outside, or Esc in something that came with an animation.
    Fades,
}

struct Layer {
    id: OverlayId,
    view: AnyView,
    options: OverlayOptions,
    /// Around the view. Focus is "in the overlay" when it is in here.
    container: FocusHandle,
    /// The view's own handle, which got the keyboard first.
    focus: FocusHandle,
    /// Where the keyboard was before.
    return_to: Option<FocusHandle>,
    closing: bool,
    _dismissed: Subscription,
}

/// The overlays of one window, bottom to top.
pub struct OverlayStack {
    layers: Vec<Layer>,
    next_id: usize,
    _subscriptions: [Subscription; 2],
}

#[derive(Default)]
struct Stacks {
    by_window: HashMap<WindowId, Entity<OverlayStack>>,
    window_closed: Option<Subscription>,
}
impl Global for Stacks {}

/// Opens `view` above the window and gives it the keyboard.
pub fn show_overlay<V: ManagedView>(
    view: Entity<V>,
    options: OverlayOptions,
    window: &mut Window,
    cx: &mut App,
) -> OverlayId {
    OverlayStack::of(window, cx).update(cx, |stack, cx| stack.show(view, options, window, cx))
}

impl OverlayStack {
    /// The stack of `window`.
    pub fn of(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let id = window.window_handle().window_id();
        if let Some(stack) = cx
            .try_global::<Stacks>()
            .and_then(|stacks| stacks.by_window.get(&id))
        {
            return stack.clone();
        }
        let stack = cx.new(|cx| Self::new(window, cx));
        let stacks = cx.default_global::<Stacks>();
        stacks.by_window.insert(id, stack.clone());
        if stacks.window_closed.is_none() {
            let subscription = cx.on_window_closed(|cx, id| {
                cx.global_mut::<Stacks>().by_window.remove(&id);
            });
            cx.global_mut::<Stacks>().window_closed = Some(subscription);
        }
        stack
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            layers: Vec::new(),
            next_id: 0,
            _subscriptions: [
                cx.observe_window_activation(window, |stack, window, cx| {
                    if !window.is_window_active() {
                        stack.close_transient(window, cx);
                    }
                }),
                cx.observe_window_bounds(window, |stack, window, cx| {
                    stack.close_transient(window, cx);
                }),
            ],
        }
    }

    /// Opens an overlay on top of the others. See [`show_overlay`].
    pub fn show<V: ManagedView>(
        &mut self,
        view: Entity<V>,
        options: OverlayOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> OverlayId {
        TooltipLayer::of(window, cx).update(cx, |tooltip, cx| {
            tooltip.dismiss(cx);
        });
        let id = OverlayId(self.next_id);
        self.next_id += 1;
        let dismissed = cx.subscribe_in(
            &view,
            window,
            move |stack, _, _: &DismissEvent, window, cx| {
                let reason = match options.motion {
                    OverlayMotion::Dialog => Reason::Fades,
                    // Choosing something in a menu: the command is the feedback.
                    _ => Reason::Immediate,
                };
                stack.remove(id, reason, window, cx);
            },
        );
        let return_to = window.focused(cx);
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.layers.push(Layer {
            id,
            focus,
            view: view.into(),
            options,
            container: cx.focus_handle(),
            return_to,
            closing: false,
            _dismissed: dismissed,
        });
        cx.notify();
        id
    }

    /// Closes one overlay at once and gives the keyboard back.
    pub fn close(&mut self, id: OverlayId, window: &mut Window, cx: &mut Context<Self>) {
        self.remove(id, Reason::Immediate, window, cx);
    }

    /// Whether this overlay is still open.
    pub fn is_open(&self, id: OverlayId) -> bool {
        self.layers
            .iter()
            .any(|layer| layer.id == id && !layer.closing)
    }

    /// Whether anything is open.
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(|layer| layer.closing)
    }

    fn close_transient(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .layers
            .iter()
            .filter(|layer| layer.options.transient && !layer.closing)
            .map(|layer| layer.id)
            .collect();
        for id in ids {
            self.remove(id, Reason::Immediate, window, cx);
        }
    }

    fn remove(
        &mut self,
        id: OverlayId,
        reason: Reason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .layers
            .iter()
            .position(|layer| layer.id == id && !layer.closing)
        else {
            return;
        };
        let fade = match self.layers[index].options.motion {
            _ if cx.reduce_motion() || reason == Reason::Immediate => None,
            OverlayMotion::None => None,
            OverlayMotion::Menu => Some(motion::DURATION_MENU_OUT),
            OverlayMotion::Dialog => Some(motion::DURATION_DIALOG_OUT),
        };
        let layer = &mut self.layers[index];
        // Someone else may have taken the keyboard on purpose since then. Leave it there.
        let had_focus = layer.container.contains_focused(window, cx)
            // Before its first frame the overlay is in no tree yet.
            || layer.focus.is_focused(window)
            || window.focused(cx).is_none();
        let return_to = layer.return_to.take();
        match fade {
            Some(duration) => {
                layer.closing = true;
                self.remove_after(id, duration, window, cx);
            }
            None => {
                self.layers.remove(index);
            }
        }
        if had_focus {
            match return_to {
                Some(handle) => window.focus(&handle, cx),
                None => window.blur(cx),
            }
        }
        cx.notify();
    }

    fn remove_after(
        &mut self,
        id: OverlayId,
        duration: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(duration).await;
            this.update(cx, |stack, cx| {
                stack.layers.retain(|layer| layer.id != id);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_layer(&self, layer: &Layer, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let options = layer.options;
        let id = layer.id;
        let content = div()
            .track_focus(&layer.container)
            .tab_group()
            .when(!layer.closing, |content| content.occlude())
            .when(
                !options.blocks_pointer && options.closes_on_press_outside,
                |content| {
                    content.on_mouse_down_out(cx.listener(move |stack, _, window, cx| {
                        stack.remove(id, Reason::Immediate, window, cx);
                    }))
                },
            )
            .on_action(cx.listener(move |stack, _: &Dismiss, window, cx| {
                // A dialog fades however it is answered. A menu closed from the keyboard goes at once.
                let reason = match options.motion {
                    OverlayMotion::Dialog => Reason::Fades,
                    _ => Reason::Immediate,
                };
                stack.remove(id, reason, window, cx);
            }))
            .on_action(cx.listener(move |stack, _: &FocusNext, window, cx| {
                stack.cycle_focus(id, true, window, cx);
            }))
            .on_action(cx.listener(move |stack, _: &FocusPrevious, window, cx| {
                stack.cycle_focus(id, false, window, cx);
            }));
        let content = match options.placement {
            Placement::Fixed(bounds) => content
                .w(bounds.size.width)
                .h(bounds.size.height)
                .child(layer.view.clone())
                .into_any_element(),
            _ => content.child(layer.view.clone()).into_any_element(),
        };

        let moving = options.motion == OverlayMotion::Menu;
        let content = match (moving, layer.closing) {
            (true, false) => motion::fade_in(
                ("overlay-in", id.0),
                motion::DURATION_MENU_IN,
                motion::Side::Above,
                MENU_TRAVEL,
                content,
            ),
            (true, true) => motion::fade_out(
                ("overlay-out", id.0),
                motion::DURATION_MENU_OUT,
                div().child(content),
            ),
            (false, _) => content,
        };

        let placed = match options.placement {
            Placement::Below(button) => anchored()
                .attach(button, Anchor::BottomLeft)
                .anchor(Anchor::TopLeft)
                .offset(point(px(0.), MENU_GAP))
                .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                .child(content)
                .into_any_element(),
            Placement::At(position) => anchored()
                .position(position)
                .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                .child(content)
                .into_any_element(),
            Placement::Fixed(bounds) => div()
                .absolute()
                .left(bounds.left())
                .top(bounds.top())
                .child(content)
                .into_any_element(),
            Placement::Center => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(content)
                .into_any_element(),
            Placement::Top(distance) => div()
                .size_full()
                .flex()
                .justify_center()
                .items_start()
                .pt(distance)
                .child(content)
                .into_any_element(),
        };

        let sheet = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .when(options.smoke, |sheet| {
                sheet.bg(cx.theme().colors.smoke_fill_color_default)
            })
            .when(options.blocks_pointer && !layer.closing, |sheet| {
                sheet
                    .occlude()
                    .on_any_mouse_down(cx.listener(move |stack, _, window, cx| {
                        // The keyboard stays in the overlay, whatever is under the pointer.
                        window.prevent_default();
                        cx.stop_propagation();
                        if options.closes_on_press_outside {
                            stack.remove(id, Reason::Fades, window, cx);
                        }
                    }))
            })
            // A window can still be moved while it waits for an answer.
            .when(options.smoke, |sheet| {
                sheet.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(window.viewport_size().width)
                        .h(metrics::TITLEBAR_HEIGHT)
                        .window_control_area(WindowControlArea::Drag),
                )
            })
            .child(placed);

        match (options.motion, layer.closing) {
            (OverlayMotion::Dialog, false) => {
                motion::fade_in_place(("overlay-in", id.0), motion::DURATION_DIALOG_IN, sheet)
            }
            (OverlayMotion::Dialog, true) => {
                motion::fade_out(("overlay-out", id.0), motion::DURATION_DIALOG_OUT, sheet)
            }
            _ => sheet.into_any_element(),
        }
    }

    /// Tab inside an overlay. It goes around instead of leaving.
    fn cycle_focus(
        &mut self,
        id: OverlayId,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(container) = self
            .layers
            .iter()
            .find(|layer| layer.id == id)
            .map(|layer| layer.container.clone())
        else {
            return;
        };
        if forward {
            window.focus_next(cx);
            if !container.contains_focused(window, cx) {
                window.focus(&container, cx);
                window.focus_next(cx);
            }
            return;
        }
        window.focus_prev(cx);
        if container.contains_focused(window, cx) && !container.is_focused(window) {
            return;
        }
        // Behind the first stop is the last one. GPUI has no way to ask for it, so walk there.
        window.focus(&container, cx);
        let mut last = None;
        for _ in 0..256 {
            window.focus_next(cx);
            if !container.contains_focused(window, cx) {
                break;
            }
            let current = window.focused(cx);
            if current == last {
                break;
            }
            last = current;
        }
        if let Some(last) = last {
            window.focus(&last, cx);
        }
    }
}

impl Render for OverlayStack {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layers: Vec<_> = self
            .layers
            .iter()
            .map(|layer| self.render_layer(layer, window, cx))
            .collect();
        div()
            .when(!layers.is_empty(), |stack| {
                stack.absolute().top_0().left_0().size_full()
            })
            .children(layers)
    }
}

/// Which button of a bar has its menu open.
///
/// A bar keeps one of these. It redraws the bar when the menu goes away, whoever closed it, so that the button stops
/// looking pressed.
pub(crate) struct OpenMenu {
    open: Option<(SharedString, OverlayId)>,
    _closed: Subscription,
}

impl OpenMenu {
    /// `this` finds the field in the view that owns it.
    pub(crate) fn new<V: 'static>(
        this: impl Fn(&mut V) -> &mut Self + 'static,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let stack = OverlayStack::of(window, cx);
        Self {
            open: None,
            _closed: cx.observe(&stack, move |view, stack, cx| {
                let menu = this(view);
                if menu
                    .open
                    .as_ref()
                    .is_some_and(|(_, id)| !stack.read(cx).is_open(*id))
                {
                    menu.open = None;
                    cx.notify();
                }
            }),
        }
    }

    /// Whether the menu of this button is open.
    pub(crate) fn is(&self, button: &str) -> bool {
        self.open.as_ref().is_some_and(|(open, _)| open == button)
    }

    /// Remembers the menu that was just opened.
    pub(crate) fn set(&mut self, button: impl Into<SharedString>, menu: Option<OverlayId>) {
        self.open = menu.map(|menu| (button.into(), menu));
    }
}
