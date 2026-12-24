use std::{collections::HashMap, time::Instant};

use gpui::{
    Anchor, App, AppContext as _, Bounds, Context, Entity, Global, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, Role, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, WindowId, anchored, div, point, prelude::FluentBuilder as _, px,
};

use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Elevation,
    ElevationExt as _, TypeExt as _, metrics,
    motion::{self, Side},
};

/// The gap between a control and its tooltip, and the distance the tooltip travels while it fades in.
const GAP: Pixels = px(4.);
const TRAVEL: Pixels = px(2.);

/// Which side of its control a tooltip prefers. It takes the other side when there is no room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TooltipPlacement {
    /// Below, centred. For everything in the bars at the top.
    #[default]
    Below,
    /// Above, centred. For the status bar.
    Above,
    /// To the right, for tabs down the side.
    Right,
}

/// Gives an element a tooltip.
pub trait TooltipExt:
    StatefulInteractiveElement + ParentElement + Styled + InteractiveElement + Sized
{
    /// Shows `text` when the pointer rests on this element.
    ///
    /// `id` is the element's automation id; the layer uses it to tell one control from the next. The window must
    /// draw its [`TooltipLayer`], which every workbench window does.
    fn tooltip_text(
        self,
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        placement: TooltipPlacement,
    ) -> Self {
        let id = id.into();
        let text = text.into();
        let probe = BoundsProbe::new();
        let target = probe.clone();
        // An element takes one `on_hover`, and that one belongs to whoever uses this: menu items highlight with it.
        // So the tooltip listens on a sheet of its own over the element, which lets everything through.
        let sheet =
            div()
                .id("tooltip")
                .absolute()
                .inset_0()
                .on_hover(move |hovered, window, cx| {
                    let layer = TooltipLayer::of(window, cx);
                    layer.update(cx, |layer, cx| {
                        if *hovered {
                            layer.enter(id.clone(), text.clone(), target.bounds(), placement, cx);
                        } else {
                            layer.leave(&id, cx);
                        }
                    });
                });
        self.probe_bounds(&probe)
            .child(sheet)
            // Pressing a control answers the question the tooltip was about to.
            .capture_any_mouse_down(|_, window, cx| {
                TooltipLayer::of(window, cx).update(cx, |layer, cx| {
                    layer.dismiss(cx);
                });
            })
    }
}

impl<E: StatefulInteractiveElement + ParentElement + Styled> TooltipExt for E {}

struct Target {
    id: SharedString,
    text: SharedString,
    bounds: Bounds<Pixels>,
    placement: TooltipPlacement,
}

/// The one tooltip of a window.
///
/// The window draws this view above everything else. Controls reach it through [`TooltipExt`], so nobody else
/// needs to know that it exists.
#[derive(Default)]
pub struct TooltipLayer {
    target: Option<Target>,
    visible: bool,
    animated: bool,
    /// When the last visible tooltip went away. The next one is then instant for a while.
    hidden_at: Option<Instant>,
    /// Counts tooltips, so that each one gets its own animation.
    generation: usize,
    delay: Option<Task<()>>,
}

#[derive(Default)]
struct Layers {
    by_window: HashMap<WindowId, Entity<TooltipLayer>>,
    window_closed: Option<Subscription>,
}
impl Global for Layers {}

impl TooltipLayer {
    /// The layer of `window`. It is made when it is first asked for and goes away with the window.
    pub fn of(window: &Window, cx: &mut App) -> Entity<Self> {
        let id = window.window_handle().window_id();
        if let Some(layer) = cx
            .try_global::<Layers>()
            .and_then(|layers| layers.by_window.get(&id))
        {
            return layer.clone();
        }
        let layer = cx.new(|_| Self::default());
        let layers = cx.default_global::<Layers>();
        layers.by_window.insert(id, layer.clone());
        if layers.window_closed.is_none() {
            let subscription = cx.on_window_closed(|cx, id| {
                cx.global_mut::<Layers>().by_window.remove(&id);
            });
            cx.global_mut::<Layers>().window_closed = Some(subscription);
        }
        layer
    }

    /// Whether a tooltip is on the screen. Esc closes it before anything else.
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Hides the tooltip and forgets the control under the pointer. The pointer has to come back for it.
    ///
    /// Returns whether there was something to hide.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        self.delay = None;
        self.target = None;
        let was_visible = std::mem::take(&mut self.visible);
        if was_visible {
            self.hidden_at = Some(cx.background_executor().now());
            cx.notify();
        }
        was_visible
    }

    /// Shows a tooltip at once, for something that is no element of its own, such as a cell in a list of thousands. Who
    /// calls this has waited for the pointer to rest, and calls [`dismiss`](Self::dismiss) when it moves on.
    pub fn show_text(
        &mut self,
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        bounds: Bounds<Pixels>,
        placement: TooltipPlacement,
        cx: &mut Context<Self>,
    ) {
        self.target = Some(Target {
            id: id.into(),
            text: text.into(),
            bounds,
            placement,
        });
        self.show(true, cx);
    }

    fn enter(
        &mut self,
        id: SharedString,
        text: SharedString,
        bounds: Bounds<Pixels>,
        placement: TooltipPlacement,
        cx: &mut Context<Self>,
    ) {
        if self.visible {
            self.dismiss(cx);
        }
        let now = cx.background_executor().now();
        let follows_another = self.hidden_at.is_some_and(|hidden| {
            now.saturating_duration_since(hidden) < motion::TOOLTIP_SKIP_WINDOW
        });
        self.target = Some(Target {
            id,
            text,
            bounds,
            placement,
        });
        if follows_another {
            self.show(false, cx);
        } else {
            self.delay = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(motion::TOOLTIP_DELAY).await;
                this.update(cx, |this, cx| this.show(true, cx)).ok();
            }));
        }
    }

    fn leave(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        // Hover events of two neighbours can arrive in either order.
        if self.target.as_ref().is_some_and(|target| target.id == *id) {
            self.dismiss(cx);
        }
    }

    fn show(&mut self, animated: bool, cx: &mut Context<Self>) {
        self.visible = self.target.is_some();
        self.animated = animated;
        self.generation += 1;
        self.delay = None;
        cx.notify();
    }
}

impl Render for TooltipLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let target = self.target.as_ref().filter(|_| self.visible);
        div().when_some(target, |layer, target| {
            let tip = div()
                .control("tooltip", Role::Tooltip, target.text.clone())
                .max_w(metrics::TOOLTIP_MAX_WIDTH)
                .pl(px(9.))
                .pt(px(6.))
                .pr(px(9.))
                .pb(px(8.))
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .bg(colors.solid_background_fill_color_quarternary)
                .border_1()
                .border_color(colors.surface_stroke_color_flyout)
                .type_list(&theme.fonts)
                .text_color(colors.text_fill_color_primary)
                .child(target.text.clone());
            let (corner, anchor, offset, side) = match target.placement {
                TooltipPlacement::Below => (
                    Anchor::BottomCenter,
                    Anchor::TopCenter,
                    point(px(0.), GAP),
                    Side::Above,
                ),
                TooltipPlacement::Above => (
                    Anchor::TopCenter,
                    Anchor::BottomCenter,
                    point(px(0.), -GAP),
                    Side::Below,
                ),
                TooltipPlacement::Right => (
                    Anchor::RightCenter,
                    Anchor::LeftCenter,
                    point(GAP, px(0.)),
                    Side::Above,
                ),
            };
            let tip = if self.animated {
                motion::fade_in(
                    ("tooltip", self.generation),
                    motion::DURATION_TOOLTIP_IN,
                    side,
                    TRAVEL,
                    Elevation::Tooltip.shadows(theme.mode),
                    tip,
                )
            } else {
                tip.elevation(Elevation::Tooltip, &theme).into_any_element()
            };
            layer.child(
                anchored()
                    .attach(target.bounds, corner)
                    .anchor(anchor)
                    .offset(offset)
                    .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                    .child(tip),
            )
        })
    }
}
