//! "File operations": what is running, what waits for an answer, and what is over.
//!
//! It is an overlay that leaves the window alone. It takes the keyboard only when a key opened it, and it blocks nothing.
//! The stack places overlays by a rectangle, and this one grows upwards from the status bar with every operation, so it
//! hangs from an empty rectangle and places itself while it draws.

use std::collections::HashMap;

use bex_ops::{JobId, Phase};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Elevation, Icon, IconButton, IconName, Label, ProgressBar,
    Scrollbar, TooltipExt as _, TooltipPlacement, TypeExt as _, metrics, motion,
};
use bex_workbench::{
    OverlayId, OverlayOptions, OverlayStack, Placement, Workbench, actions, show_overlay,
};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Pixels, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};

use crate::{
    link::Link,
    model::{Operations, Row},
    questions, text,
};

/// The flyout of the design: 380 wide, 12 from the right edge, 8 above the status bar.
const WIDTH: Pixels = px(380.);
const HEADER_HEIGHT: Pixels = px(40.);
/// Space before the icon of a row, and above and below its lines.
const ROW_LEFT: Pixels = px(14.);
const ROW_BOTTOM: Pixels = px(10.);
/// From the end of the meter and of the lines to the edge, over the space the buttons keep.
const LINE_END: Pixels = px(6.);
/// Lines start under the title, behind the icon.
const LINE_LEFT: Pixels = px(24.);
/// Five rows with a meter. More of them scroll.
const LIST_HEIGHT: Pixels = px(5. * 74.);
/// How far it travels when it opens by itself.
const ARRIVES: Pixels = px(8.);
/// The same when it was asked for.
const OPENS: Pixels = px(4.);

/// Who opened it. That decides how it arrives and whether it has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenedBy {
    /// An operation that takes long.
    Itself,
    Pointer,
    Keyboard,
    /// A dialog that was put off. It takes the dialog's place, so it is there at once.
    Answer,
}

/// The stops of one row for the keyboard: pause, cancel, and the word at the end.
type Stops = [FocusHandle; 3];

pub(crate) struct Flyout {
    operations: Entity<Operations>,
    opened_by: OpenedBy,
    focus: FocusHandle,
    close: FocusHandle,
    stops: HashMap<JobId, Stops>,
    scroll: ScrollHandle,
    _changed: Subscription,
    _released: Subscription,
}

impl EventEmitter<DismissEvent> for Flyout {}

impl Focusable for Flyout {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens the flyout in this window.
pub(crate) fn open(
    operations: &Entity<Operations>,
    opened_by: OpenedBy,
    window: &mut Window,
    cx: &mut App,
) -> OverlayId {
    let view = cx.new(|cx| Flyout::new(operations, opened_by, cx));
    let mut options = OverlayOptions::panel(Placement::Fixed(Bounds::default()));
    options.closes_on_press_outside = false;
    // Its own, because the stack would draw it around the empty rectangle.
    options.elevation = None;
    if opened_by != OpenedBy::Keyboard {
        options = options.without_focus();
    }
    show_overlay(view, options, window, cx)
}

impl Flyout {
    fn new(operations: &Entity<Operations>, opened_by: OpenedBy, cx: &mut Context<Self>) -> Self {
        operations.update(cx, |operations, cx| {
            operations.watched += 1;
            operations.refresh(cx);
        });
        let stop = |cx: &App| cx.focus_handle().tab_index(0).tab_stop(true);
        Self {
            operations: operations.clone(),
            opened_by,
            focus: cx.focus_handle(),
            close: stop(cx),
            stops: HashMap::new(),
            scroll: ScrollHandle::new(),
            _changed: cx.observe(operations, |flyout: &mut Self, operations, cx| {
                if operations.read(cx).rows().next().is_none() {
                    // Nothing left to say.
                    cx.emit(DismissEvent);
                }
                let operations = operations.read(cx);
                flyout.stops.retain(|id, _| operations.row(*id).is_some());
                cx.notify();
            }),
            _released: cx.on_release(|flyout, cx| {
                flyout
                    .operations
                    .update(cx, |operations, _| operations.watched -= 1);
            }),
        }
    }

    fn render_row(&self, index: usize, row: &Row, stops: &Stops, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let words = &self.operations.read(cx).words;
        let id = row.id();
        let item = SharedString::from(format!("operations.item:{index}"));
        let title = row.title();
        let line = row.second_line(words);
        let phase = &row.status.phase;
        let over = row.is_over();

        let icon = match phase {
            Phase::Finished if row.has_problems() => {
                Icon::new(IconName::Warning).color(colors.system_fill_color_caution)
            }
            Phase::Finished
                if !(row.outcome.as_ref()).is_some_and(|outcome| {
                    text::nothing_done(outcome) || text::only_going(outcome)
                }) =>
            {
                Icon::new(IconName::Done)
            }
            _ => Icon::new(kind_icon(row.about.kind)),
        };
        let small = |id: String, icon: IconName, name: &'static str| {
            IconButton::new(id, icon, name)
                .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
        };
        let job = row.job.clone();
        let pause = match phase {
            Phase::Running | Phase::Waiting { .. } if row.status.progress.total_is_final => {
                let job = job.clone();
                Some(
                    small(format!("{item}.pause"), IconName::Pause, "Pause")
                        .track_focus(&stops[0])
                        .on_press(move |_, _, _| job.pause()),
                )
            }
            Phase::Paused => {
                let job = job.clone();
                Some(
                    small(format!("{item}.pause"), IconName::Play, "Resume")
                        .track_focus(&stops[0])
                        .on_press(move |_, _, _| job.resume()),
                )
            }
            _ => None,
        };
        let operations = self.operations.clone();
        let cancel = small(
            format!("{item}.cancel"),
            IconName::Close,
            if over { "Close" } else { "Cancel" },
        )
        .icon_size(metrics::DISMISS_GLYPH_SIZE)
        .track_focus(&stops[1])
        .on_press(move |_, _, cx| {
            if over {
                operations.update(cx, |operations, cx| operations.dismiss(id, cx));
            } else {
                job.cancel();
            }
        });

        let meter = (!over).then(|| {
            let progress = format!("{item}.progress");
            let bar = match (phase, row.status.fraction) {
                // How much there is is not known yet.
                (Phase::Running, None) => ProgressBar::waiting(progress, title.clone()),
                // It would stand at its beginning until all names are compared.
                (Phase::Running, _) if row.status.comparing.is_some() => {
                    ProgressBar::waiting(progress, title.clone())
                }
                (_, fraction) => {
                    ProgressBar::new(progress, title.clone(), fraction.unwrap_or_default())
                }
            };
            div().py(LINE_END).pl(LINE_LEFT).pr(LINE_END).child(bar)
        });

        let end = self.end_of_line(&item, row, &stops[2], cx);
        // The one sentence that says why something failed or doesn't go on is worth a second line. Numbers are not.
        let wraps = over && row.has_problems() || row.status.lost.is_some();
        let second = div()
            .flex()
            .items_start()
            .gap(metrics::SPACE_S)
            .pl(LINE_LEFT)
            .pr(LINE_END)
            .type_list(&theme.fonts)
            .tabular_digits()
            .text_color(colors.text_fill_color_secondary)
            .child(if wraps {
                div()
                    .flex_1()
                    .min_w_0()
                    .line_clamp(3)
                    .child(bex_ui::Sentence::new(line.clone()))
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(line.clone()))
                    .into_any_element()
            })
            .child(end);

        let view = div()
            .control(item.clone(), Role::ListItem, title.clone())
            .aria_description(line)
            .flex()
            .flex_col()
            .pl(ROW_LEFT)
            .pr(metrics::SPACE_S)
            .pt(metrics::SPACE_S)
            .pb(ROW_BOTTOM)
            .border_t_1()
            .border_color(colors.divider_stroke_color_default)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics::SPACE_S)
                    .h(metrics::SMALL_BUTTON_SIZE)
                    .type_list(&theme.fonts)
                    .child(icon.size(metrics::ICON_SIZE))
                    .child(
                        div()
                            .id(SharedString::from(format!("{item}.title")))
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(title))
                            .tooltip_text(
                                format!("{item}.title"),
                                full_title(row),
                                TooltipPlacement::Below,
                            ),
                    )
                    .children(pause)
                    .child(cancel),
            )
            .children(meter)
            .child(second);
        if row.is_leaving() && !cx.reduce_motion() {
            motion::fade_out(
                SharedString::from(format!("{item}.leaving")),
                motion::DURATION_DIALOG_OUT,
                Vec::new(),
                view,
            )
        } else {
            view.into_any_element()
        }
    }

    /// The time left, or what can be done.
    fn end_of_line(
        &self,
        item: &SharedString,
        row: &Row,
        stop: &FocusHandle,
        _: &App,
    ) -> AnyElement {
        let id = row.id();
        let job = row.job.clone();
        let operations = self.operations.clone();
        let choose = |text: SharedString| {
            Link::new(format!("{item}.choose"), text, move |_, window, cx| {
                questions::show(&operations, id, false, window, cx);
            })
            .track_focus(stop)
            .into_any_element()
        };
        match &row.status.phase {
            Phase::NeedsAnswer => choose("Choose…".into()),
            Phase::Waiting { .. } => {
                Link::new(format!("{item}.start"), "Start now", move |_, _, _| {
                    job.start_now();
                })
                .track_focus(stop)
                .into_any_element()
            }
            Phase::Running => match row.left.text() {
                Some(left) => div().flex_none().child(left).into_any_element(),
                None => div().into_any_element(),
            },
            // One problem is in the line itself.
            Phase::Finished | Phase::Cancelled
                if row
                    .outcome
                    .as_ref()
                    .is_some_and(|outcome| outcome.problem_count > 1) =>
            {
                let count = row
                    .outcome
                    .as_ref()
                    .map_or(0, |outcome| outcome.problem_count);
                choose(format!("Show {count} problems").into())
            }
            Phase::Finished | Phase::Cancelled if row.job.can_undo() => {
                let operations = self.operations.clone();
                Link::new(format!("{item}.undo"), "Undo", move |_, window, cx| {
                    let window = window.window_handle().window_id();
                    operations.update(cx, |operations, cx| {
                        operations.undo(Some(id), Some(window), cx);
                    });
                })
                .name(crate::text::undo_command(Some(row.about.kind)))
                .track_focus(stop)
                .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }
}

/// The title with the whole path, for the tooltip.
fn full_title(row: &Row) -> SharedString {
    match &row.about.to {
        Some(to) => format!("{} ({to})", row.title()).into(),
        None => row.title(),
    }
}

fn kind_icon(kind: bex_ops::JobKind) -> IconName {
    use bex_ops::JobKind as K;
    match kind {
        K::Copy => IconName::Copy,
        // The glyphs have no "move". Scissors would say cut.
        K::Move => IconName::Forward,
        K::Recycle | K::Delete => IconName::Delete,
        K::Rename => IconName::Rename,
        K::NewFolder | K::NewFile => IconName::NewFolder,
        K::Extract => IconName::Extract,
        K::Compress => IconName::Compress,
    }
}

impl Render for Flyout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let ids: Vec<_> = self.operations.read(cx).rows().map(Row::id).collect();
        for id in ids {
            self.stops
                .entry(id)
                .or_insert_with(|| [(); 3].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)));
        }
        let operations = self.operations.read(cx);
        let rows: Vec<_> = operations
            .rows()
            .enumerate()
            .filter_map(|(index, row)| {
                let stops = self.stops.get(&row.id())?;
                Some(self.render_row(index, row, stops, cx))
            })
            .collect();

        let header = div()
            .flex()
            .items_center()
            .h(HEADER_HEIGHT)
            .pl(ROW_LEFT)
            .pr(metrics::SPACE_S)
            .child(
                div()
                    .flex_1()
                    .type_body_strong(&theme.fonts)
                    .child("File operations"),
            )
            .child(
                IconButton::new("operations.close", IconName::Close, "Close")
                    .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
                    .icon_size(metrics::DISMISS_GLYPH_SIZE)
                    .track_focus(&self.close)
                    .on_press(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            );

        let surface = div()
            .control("operations", Role::Group, "File operations")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &actions::Dismiss, _, cx| cx.emit(DismissEvent)))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .flex()
            .flex_col()
            .w_full()
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_quarternary)
            .border_1()
            .border_color(colors.surface_stroke_color_flyout)
            .text_color(colors.text_fill_color_primary)
            .child(header)
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("operations.list")
                            .max_h(LIST_HEIGHT)
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .pb(metrics::SPACE_XS)
                            .children(rows),
                    )
                    .child(Scrollbar::vertical("operations.scrollbar", &self.scroll)),
            );
        let shadow = Elevation::Flyout.shadows(theme.mode);
        let surface = match self.opened_by {
            _ if cx.reduce_motion() => surface.shadow(shadow).into_any_element(),
            OpenedBy::Keyboard | OpenedBy::Answer => surface.shadow(shadow).into_any_element(),
            OpenedBy::Itself => motion::fade_in(
                "operations.arrives",
                motion::DURATION_DIALOG_IN,
                motion::Side::Below,
                ARRIVES,
                shadow,
                surface,
            ),
            OpenedBy::Pointer => motion::fade_in(
                "operations.opens",
                motion::DURATION_MENU_IN,
                motion::Side::Below,
                OPENS,
                shadow,
                surface,
            ),
        };

        // The card of the first start has buttons where the flyout would be.
        let offer =
            Workbench::of(window, cx).map_or(px(0.), |workbench| workbench.read(cx).offer_height());
        let viewport = window.viewport_size();
        let width = WIDTH.min(viewport.width - metrics::SPACE_M * 2.);
        div()
            .absolute()
            .left(viewport.width - width - metrics::SPACE_M)
            // Its bottom edge is measured from the rectangle in the corner of the window at which it hangs.
            .bottom(theme.sizes.statusbar_height + offer + metrics::SPACE_S - viewport.height)
            .w(width)
            .child(surface)
    }
}

/// Whether this overlay is still there.
pub(crate) fn is_open(id: OverlayId, window: &mut Window, cx: &mut App) -> bool {
    OverlayStack::of(window, cx).read(cx).is_open(id)
}
