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
//!
//! Quick Look is different: Up, F2 and Delete go on working in the list while it is open. Such a panel is opened with
//! [`OverlayOptions::without_focus`]. The keyboard stays where it is, and only the keys that the table in
//! [`crate::keymap`] has for `QuickLook` are offered to the panel first: Space and Esc close it, and the others arrive as
//! actions on its root element. While a name is edited they belong to the text.
//!
//! A panel that shows something of one tab says so with [`OverlayOptions::for_tab`], and goes away with it.

mod dialog;
mod menu;

pub use dialog::{Dialog, DialogAnswer, show_dialog};
pub(crate) use menu::present as present_menu;
pub use menu::{LazyEntries, Menu, MenuEntry, MenuItem, MenuItemKind, MenuOptions, show_menu};

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, Elevation, MenuKey, TooltipLayer, metrics,
    motion::{self, Entrance, Side},
};
use gpui::{
    Anchor, AnyElement, AnyView, App, AppContext as _, Bounds, Context, DismissEvent,
    DispatchPhase, Entity, EntityId, FocusHandle, Global, InteractiveElement as _, IntoElement,
    KeystrokeEvent, ManagedView, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _,
    Pixels, PlatformInput, Point, Render, SharedString, Size, Styled as _, Subscription, Window,
    WindowControlArea, WindowId, anchored, canvas, div, point, prelude::FluentBuilder as _, px,
};

use crate::{
    actions::{Dismiss, FocusNext, FocusPrevious},
    context, keymap,
};

/// Distance between a button and the menu it opens.
pub(crate) const MENU_GAP: Pixels = px(2.);
/// How far a menu travels while it fades in.
const MENU_TRAVEL: Pixels = px(4.);

/// Where an overlay goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Under a button, left edges aligned. Above it when there is no room below.
    Below(Bounds<Pixels>),
    /// With a corner at a point: a context menu at the pointer. It opens to the lower right, and to the other side where
    /// there is no room, as in Windows.
    At(Point<Pixels>),
    /// With its top left corner here, moved inwards as far as the window needs: the choices of a dropdown over its box.
    Over(Point<Pixels>),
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
    /// Fades in together with its smoke. For dialogs. One that a key opened or answered comes and goes at once: the stack
    /// looks at the last input itself.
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
    /// It gets the keyboard, and gives it back when it closes. Without this the keyboard stays where it is.
    pub takes_focus: bool,
    /// The tab it belongs to: it closes with that tab. One without the keyboard also closes when another tab comes to
    /// the front.
    pub tab: Option<EntityId>,
    /// The shadow around it, with the corners of an overlay. The stack draws it, because it has to fade in its own way;
    /// the view must not draw one too.
    pub elevation: Option<Elevation>,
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
            takes_focus: true,
            tab: None,
            elevation: Some(Elevation::Flyout),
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
            takes_focus: true,
            tab: None,
            elevation: Some(Elevation::Dialog),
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
            takes_focus: true,
            tab: None,
            elevation: Some(Elevation::Dialog),
        }
    }

    /// Leaves the keyboard where it is.
    pub fn without_focus(mut self) -> Self {
        self.takes_focus = false;
        self
    }

    /// Ties it to a tab: `tab.entity_id()`.
    pub fn for_tab(mut self, tab: EntityId) -> Self {
        self.tab = Some(tab);
        self
    }
}

/// Names one open overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OverlayId(usize);

/// Why an overlay goes away. It decides whether it fades.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// A key did it, or something was chosen: what was chosen is the feedback.
    Immediate,
    /// A press outside, or a button of a dialog.
    Fades,
}

impl Reason {
    /// Why an overlay closes that closes itself.
    fn of(options: &OverlayOptions, window: &Window) -> Self {
        match options.motion {
            OverlayMotion::Dialog if !window.last_input_was_keyboard() => Self::Fades,
            _ => Self::Immediate,
        }
    }
}

struct Layer {
    id: OverlayId,
    view: AnyView,
    options: OverlayOptions,
    is_menu: bool,
    /// Around the view. Focus is "in the overlay" when it is in here.
    container: FocusHandle,
    /// The view's own handle, which got the keyboard first.
    focus: FocusHandle,
    /// Where the keyboard was before.
    return_to: Option<FocusHandle>,
    /// A key opened it, so it does not fade in.
    at_once: bool,
    /// Until then a press can be the second one of a double click whose first one opened this question. Nobody has read it
    /// yet, so such a press answers nothing, and the pause begins again with it.
    unread_until: Option<Instant>,
    entrance: Entrance,
    /// Where it was drawn last.
    drawn_at: BoundsProbe,
    closing: bool,
    _dismissed: Subscription,
}

impl Layer {
    /// The side it comes from: that of its button or of the pointer. A menu goes to the other side where there is no
    /// room, and only the window knows that. It tells with the first frame, in which the menu can't be seen yet.
    fn comes_from(&self) -> Side {
        let opener = match self.options.placement {
            Placement::Below(button) => button.center().y,
            Placement::At(pointer) => pointer.y,
            _ => return Side::Above,
        };
        let drawn_at = self.drawn_at.bounds();
        if drawn_at.size.height > px(0.) && drawn_at.center().y < opener {
            Side::Below
        } else {
            Side::Above
        }
    }
}

/// A right press that closed an overlay, on its way to what was behind the overlay.
struct Repeat {
    press: MouseDownEvent,
    /// The button is up again. A tap on a touchpad takes no time at all.
    release: Option<MouseUpEvent>,
}

/// The overlays of one window, bottom to top.
pub struct OverlayStack {
    layers: Vec<Layer>,
    next_id: usize,
    repeat: Option<Repeat>,
    /// Until then the second press of a double click can belong to a first one that answered a question. It would open what
    /// happens to be behind the button.
    answered_until: Option<Instant>,
    _subscriptions: [Subscription; 2],
}

#[derive(Default)]
struct Stacks {
    by_window: HashMap<WindowId, Entity<OverlayStack>>,
    window_closed: Option<Subscription>,
}
impl Global for Stacks {}

/// How far apart two clicks may be to make a double click.
#[derive(Clone, Copy, Default)]
struct DoubleClickTime(Duration);
impl Global for DoubleClickTime {}

/// Says how far apart two clicks may be to make a double click. For that long a question doesn't listen to the pointer after
/// a click opened it, or the second half of a double click would answer what nobody has read. Without this call it listens
/// at once.
pub fn set_double_click_time(time: Duration, cx: &mut App) {
    cx.set_global(DoubleClickTime(time));
}

/// Opens `view` above the window and gives it the keyboard, unless `options` say otherwise.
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
                let stack = cx.global_mut::<Stacks>().by_window.remove(&id);
                // What is still open can hold on to the window's views, for example a question to the function that is
                // waiting for its answer.
                if let Some(stack) = stack {
                    stack.update(cx, |stack, _| stack.layers.clear());
                }
            });
            cx.global_mut::<Stacks>().window_closed = Some(subscription);
        }
        stack
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            layers: Vec::new(),
            next_id: 0,
            repeat: None,
            answered_until: None,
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
                stack.remove(id, Reason::of(&options, window), window, cx);
            },
        );
        let focus = view.read(cx).focus_handle(cx);
        let view = AnyView::from(view);
        let mut return_to = None;
        if options.takes_focus {
            return_to = window.focused(cx);
            window.focus(&focus, cx);
        }
        let is_question = options.motion == OverlayMotion::Dialog;
        let at_once = is_question && window.last_input_was_keyboard();
        let unread_until = (is_question && !at_once).then(|| Self::double_click_over(cx));
        self.layers.push(Layer {
            id,
            focus,
            is_menu: view.clone().downcast::<Menu>().is_ok(),
            view,
            options,
            container: cx.focus_handle(),
            return_to,
            at_once,
            unread_until,
            entrance: if at_once {
                Entrance::complete()
            } else {
                Entrance::new()
            },
            drawn_at: BoundsProbe::new(),
            closing: false,
            _dismissed: dismissed,
        });
        cx.notify();
        id
    }

    /// When a double click that begins now is over at the latest.
    pub(crate) fn double_click_over(cx: &App) -> Instant {
        let time = cx.try_global::<DoubleClickTime>().copied();
        cx.background_executor().now() + time.unwrap_or_default().0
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

    /// How many are drawn, those that are fading out included.
    #[cfg(test)]
    pub(crate) fn drawn(&self) -> usize {
        self.layers.len()
    }

    /// How much of the topmost one its entrance has shown.
    #[cfg(test)]
    pub(crate) fn progress(&self) -> Option<f32> {
        self.layers.last().map(|layer| layer.entrance.progress())
    }

    /// Something in the window itself was answered with the pointer and is gone or says something else now: the second
    /// press of a double click does nothing.
    pub(crate) fn was_answered(&mut self, cx: &mut Context<Self>) {
        self.answered_until = Some(Self::double_click_over(cx));
    }

    /// Whether something that is open has the keyboard, and will give it back.
    ///
    /// A field that is there only while it is edited, such as a name in a list, ends when it loses the keyboard. It asks
    /// this first, because its own context menu takes the keyboard for a moment.
    pub fn has_keyboard(window: &mut Window, cx: &mut App) -> bool {
        Self::of(window, cx)
            .read(cx)
            .layers
            .iter()
            .any(|layer| layer.options.takes_focus && !layer.closing)
    }

    fn close_transient(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_where(|options| options.transient, window, cx);
    }

    /// The tab is gone, and so is what belonged to it.
    pub(crate) fn tab_closed(
        &mut self,
        tab: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_where(|options| options.tab == Some(tab), window, cx);
    }

    /// Another tab is in front. A panel over the list it no longer belongs to goes; a question stays until it is answered.
    pub(crate) fn tab_hidden(
        &mut self,
        tab: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_where(
            |options| options.tab == Some(tab) && !options.takes_focus,
            window,
            cx,
        );
    }

    fn close_where(
        &mut self,
        closes: impl Fn(&OverlayOptions) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<_> = self
            .layers
            .iter()
            .filter(|layer| closes(&layer.options) && !layer.closing)
            .map(|layer| layer.id)
            .collect();
        for id in ids {
            self.remove(id, Reason::Immediate, window, cx);
        }
    }

    /// What had the keyboard is gone, for example a field inside a dialog. Gives it to the topmost overlay that takes it,
    /// and says whether there is one. Without this the keys would go to the list behind a dialog.
    pub(crate) fn catch_focus(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let layer = self
            .layers
            .iter()
            .rev()
            .find(|layer| layer.options.takes_focus && !layer.closing);
        if let Some(layer) = layer {
            // The view and not what is around it: the key context is inside the view.
            window.focus(&layer.focus, cx);
        }
        layer.is_some()
    }

    /// Gives the keyboard to something in the window. While something is open that has it, that waits until it closes: a
    /// question about a tab opens together with the tab it is about.
    pub(crate) fn focus_below(
        &mut self,
        target: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lowest = self
            .layers
            .iter_mut()
            .find(|layer| layer.options.takes_focus && !layer.closing);
        match lowest {
            Some(layer) => layer.return_to = Some(target),
            None => window.focus(&target, cx),
        }
    }

    /// Offers a key to a panel that is on top and has left the keyboard in the window.
    pub(crate) fn offer_key(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
        // The person is writing.
        if event
            .context_stack
            .iter()
            .any(|context| context.contains(context::TEXT_FIELD))
        {
            return;
        }
        let id = window.window_handle().window_id();
        let panel = cx
            .try_global::<Stacks>()
            .and_then(|stacks| stacks.by_window.get(&id))
            .and_then(|stack| stack.read(cx).layers.iter().rfind(|layer| !layer.closing))
            .filter(|layer| !layer.options.takes_focus)
            .map(|layer| layer.focus.clone());
        let Some(panel) = panel else {
            return;
        };
        let Some(command) = keymap::for_panel(&event.keystroke, cx) else {
            return;
        };
        // Left and Right belong to the list, unless Quick Look has several items to go through.
        if window.is_action_available_in(command.action(), &panel, cx) {
            cx.stop_propagation();
            window.defer(cx, move |window, cx| {
                panel.dispatch_action(command.action(), window, cx);
            });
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
        if self.layers[index].options.motion == OverlayMotion::Dialog && reason == Reason::Fades {
            self.answered_until = Some(Self::double_click_over(cx));
        }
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
        let fades = options.motion == OverlayMotion::Dialog && !layer.at_once;
        let theme = cx.theme();
        let shadow = options
            .elevation
            .map(|elevation| elevation.shadows(theme.mode))
            .unwrap_or_default();
        let content = div()
            .track_focus(&layer.container)
            .tab_group()
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .probe_bounds(&layer.drawn_at)
            .when(!layer.closing, |content| content.occlude())
            // A press between the buttons leaves the keyboard where it is. Around the view there are no keys: with the
            // keyboard there, neither Tab nor Esc would do anything.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .when(
                !options.blocks_pointer && options.closes_on_press_outside,
                |content| {
                    content.on_mouse_down_out(cx.listener(move |stack, _, window, cx| {
                        stack.remove(id, Reason::Immediate, window, cx);
                    }))
                },
            )
            .when(layer.is_menu, menu::with_keys)
            .on_action(cx.listener(move |stack, _: &Dismiss, window, cx| {
                // Esc closes the submenu it is in and leaves the menu.
                if window.is_action_available(&MenuKey::Dismiss, cx) {
                    window.dispatch_action(Box::new(MenuKey::Dismiss), cx);
                } else {
                    stack.remove(id, Reason::of(&options, window), window, cx);
                }
            }))
            .on_action(cx.listener(move |stack, _: &FocusNext, window, cx| {
                stack.cycle_focus(id, true, window, cx);
            }))
            .on_action(cx.listener(move |stack, _: &FocusPrevious, window, cx| {
                stack.cycle_focus(id, false, window, cx);
            }));
        let view = layer.view.clone();
        let content = match options.placement {
            Placement::Fixed(bounds) => content.w(bounds.size.width).h(bounds.size.height),
            _ => content,
        };
        let content = if options.takes_focus {
            content.child(view)
        } else {
            // A press inside leaves the keyboard in the window. Something in the view that wants it has already taken it
            // when the event gets here.
            content.child(
                div()
                    .size_full()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .child(view),
            )
        };

        let entrance = &layer.entrance;
        let travel = Some(layer.comes_from().travel(MENU_TRAVEL));
        let content = match (options.motion, layer.closing) {
            (OverlayMotion::Menu, false) => entrance.fade_in(
                ("overlay-in", id.0),
                motion::DURATION_MENU_IN,
                travel,
                shadow,
                content,
            ),
            (OverlayMotion::Menu, true) => entrance.fade_out(
                ("overlay-out", id.0),
                motion::DURATION_MENU_OUT,
                travel,
                shadow,
                content,
            ),
            (OverlayMotion::Dialog, false) if fades => entrance.fade_in(
                ("overlay-in", id.0),
                motion::DURATION_DIALOG_IN,
                None,
                shadow,
                content,
            ),
            (OverlayMotion::Dialog, true) => entrance.fade_out(
                ("overlay-out", id.0),
                motion::DURATION_DIALOG_OUT,
                None,
                shadow,
                content,
            ),
            _ => content.shadow(shadow).into_any_element(),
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
                .attach(Bounds::new(position, Size::default()), Anchor::BottomRight)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                .child(content)
                .into_any_element(),
            Placement::Over(corner) => anchored()
                .position(corner)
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

        let smoke = options.smoke.then(|| {
            let smoke = div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(theme.colors.smoke_fill_color_default);
            match layer.closing {
                true => entrance.fade_out(
                    ("smoke-out", id.0),
                    motion::DURATION_DIALOG_OUT,
                    None,
                    Vec::new(),
                    smoke,
                ),
                false if fades => entrance.fade_in(
                    ("smoke-in", id.0),
                    motion::DURATION_DIALOG_IN,
                    None,
                    Vec::new(),
                    smoke,
                ),
                false => smoke.into_any_element(),
            }
        });

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .when(options.blocks_pointer && !layer.closing, |sheet| {
                sheet.occlude().on_any_mouse_down(cx.listener(
                    move |stack, press: &MouseDownEvent, window, cx| {
                        // The keyboard stays in the overlay, whatever is under the pointer.
                        window.prevent_default();
                        cx.stop_propagation();
                        if options.closes_on_press_outside {
                            // The right button asks for the menu of what is there now.
                            let asks_again = press.button == MouseButton::Right;
                            let reason = if asks_again {
                                Reason::Immediate
                            } else {
                                Reason::Fades
                            };
                            stack.remove(id, reason, window, cx);
                            if asks_again {
                                stack.press_again(press.clone(), window, cx);
                            }
                        }
                    },
                ))
            })
            .children(smoke)
            // A window can still be moved while it waits for an answer. The strip hides the sheet below it, which would
            // take the press.
            .when(options.smoke, |sheet| {
                sheet.child(
                    div()
                        .occlude()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(window.viewport_size().width)
                        .h(metrics::TITLEBAR_HEIGHT)
                        .window_control_area(WindowControlArea::Drag),
                )
            })
            .child(placed)
            .into_any_element()
    }

    /// Repeats a press that an overlay took, for what was behind the overlay.
    fn press_again(&mut self, press: MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.repeat = Some(Repeat {
            press,
            release: None,
        });
        let stack = cx.weak_entity();
        // Until the next frame is drawn, the overlay is still what is under the pointer. The first call comes before that
        // frame and the second one after it.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let repeat = stack.update(cx, |stack, _| stack.repeat.take());
                let Ok(Some(Repeat { press, release })) = repeat else {
                    return;
                };
                window.dispatch_event(PlatformInput::MouseDown(press), cx);
                if let Some(release) = release {
                    window.dispatch_event(PlatformInput::MouseUp(release), cx);
                }
            });
        });
    }

    /// Keeps a release back that comes before its press is repeated. What opens its menu when the button comes up would
    /// get the two in the wrong order, and open nothing.
    ///
    /// It is always there, because a listener that a press adds hears only what comes after the next frame.
    fn catch_release(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let stack = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |release: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || release.button != MouseButton::Right {
                        return;
                    }
                    let caught = stack.update(cx, |stack, _| match &mut stack.repeat {
                        Some(repeat) => {
                            repeat.release = Some(release.clone());
                            true
                        }
                        None => false,
                    });
                    if caught.unwrap_or(false) {
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// Whether a press belongs to the clicks before it. The next one after that does too: whoever clicks three times or
    /// more in a row has not read what came up under the pointer.
    fn is_early(&mut self, press: &MouseDownEvent, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let over = Self::double_click_over(cx);
        let top = self.layers.iter_mut().rfind(|layer| !layer.closing);
        let unread = top.and_then(|layer| layer.unread_until.as_mut());
        let answered = self.answered_until.as_mut();
        let answered = answered.filter(|_| press.click_count > 1);
        let mut is_early = false;
        for until in [unread, answered].into_iter().flatten() {
            if now < *until {
                *until = over;
                is_early = true;
            }
        }
        is_early
    }

    /// Keeps a press from a question that opened a moment ago, and from what is behind one that was just answered: see
    /// [`Layer::unread_until`] and [`OverlayStack::answered_until`].
    fn catch_press(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let stack = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |press: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && stack
                            .update(cx, |stack, cx| stack.is_early(press, cx))
                            .unwrap_or(false)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_0()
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
            .child(Self::catch_release(cx))
            .child(Self::catch_press(cx))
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
