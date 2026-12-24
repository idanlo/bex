//! The two things in the status bar: at the left what just happened, with "Undo", and at the right how many operations
//! are running, which opens the flyout.
//!
//! The right one also decides for its window when the flyout opens by itself and when a question is asked. It is the only
//! view of this crate that is always there.

use bex_ops::JobId;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, Icon, IconName, Label, Meter, TypeExt as _,
    metrics,
};
use bex_workbench::{
    MenuEntry, MenuItem, MenuOptions, OverlayId, OverlayStack, Placement, StatusItem, StatusSide,
    context, register_status_item, show_menu,
};
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    flyout::{self, OpenedBy},
    link::Link,
    model::{NoticeAction, Operations},
    questions, text,
};

/// The small meter beside "2 operations".
const METER_WIDTH: Pixels = px(64.);

/// Adds both to every window's status bar.
pub(crate) fn init(cx: &mut App) {
    register_status_item(
        StatusItem {
            side: StatusSide::Left,
            order: 0,
            create: std::rc::Rc::new(|_, window, cx| -> AnyView {
                cx.new(|cx| NoticeView::new(window, cx)).into()
            }),
        },
        cx,
    );
    register_status_item(
        StatusItem {
            side: StatusSide::Right,
            order: 0,
            create: std::rc::Rc::new(|_, window, cx| -> AnyView {
                cx.new(|cx| OperationsButton::new(window, cx)).into()
            }),
        },
        cx,
    );
}

/// "Moved 12 items", and "Undo".
struct NoticeView {
    operations: Option<Entity<Operations>>,
    focus: FocusHandle,
    _changed: Option<Subscription>,
}

impl NoticeView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let operations = crate::operations(cx);
        let id = window.window_handle().window_id();
        let mut shown = None;
        Self {
            _changed: operations.as_ref().map(|operations| {
                cx.observe(operations, move |_, operations, cx| {
                    let now = operations
                        .read(cx)
                        .notice_in(id)
                        .map(|notice| (notice.text.clone(), notice.action));
                    // Progress changes many times a second, and this line hardly ever.
                    if now != shown {
                        shown = now;
                        cx.notify();
                    }
                })
            }),
            operations,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }
}

impl Render for NoticeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let id = window.window_handle().window_id();
        let notice = self
            .operations
            .as_ref()
            .and_then(|operations| operations.read(cx).notice_in(id).cloned());
        let Some((notice, operations)) = notice.zip(self.operations.clone()) else {
            return div();
        };
        let link = notice.action.map(|action| {
            let word = match action {
                NoticeAction::Undo(_) => "Undo",
                NoticeAction::Redo => "Redo",
                NoticeAction::Show => "Show",
            };
            Link::new("status.notice.action", word, move |_, window, cx| {
                let at = window.window_handle().window_id();
                match action {
                    NoticeAction::Undo(job) => {
                        operations.update(cx, |operations, cx| {
                            operations.undo(Some(job), Some(at), cx);
                        });
                    }
                    NoticeAction::Redo => {
                        operations.update(cx, |operations, cx| {
                            operations.redo(Some(at), cx);
                        });
                    }
                    NoticeAction::Show => {
                        crate::show_operations(window, cx);
                    }
                }
            })
            .name(format!("{word}: {}", notice.text))
            .track_focus(&self.focus)
        });
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(metrics::SPACE_S)
            .when(notice.failed, |line| {
                line.child(
                    Icon::new(IconName::Warning)
                        .size(metrics::CHEVRON_SIZE)
                        .color(colors.system_fill_color_caution),
                )
            })
            .child(
                div()
                    // A screen reader reads it out when it appears.
                    .control("status.notice", Role::Status, notice.text.clone())
                    .min_w_0()
                    .text_color(colors.text_fill_color_primary)
                    .child(Label::new(notice.text)),
            )
            .children(link)
    }
}

/// A meter and "2 operations".
pub(crate) struct OperationsButton {
    operations: Option<Entity<Operations>>,
    focus: FocusHandle,
    flyout: Option<OverlayId>,
    /// It was opened with a key.
    flyout_has_keyboard: bool,
    /// The question on the screen, and the job it is about.
    question: Option<(JobId, OverlayId)>,
    _subscriptions: Vec<Subscription>,
}

/// Whose flyout is whose.
#[derive(Default)]
struct Buttons(std::collections::HashMap<gpui::WindowId, gpui::WeakEntity<OperationsButton>>);
impl gpui::Global for Buttons {}

/// The button of this window.
fn button_of(window: &Window, cx: &App) -> Option<Entity<OperationsButton>> {
    cx.try_global::<Buttons>()?
        .0
        .get(&window.window_handle().window_id())?
        .upgrade()
}

/// Opens the flyout in this window, or leaves it open.
pub(crate) fn show_flyout(opened_by: OpenedBy, window: &mut Window, cx: &mut App) {
    if let Some(button) = button_of(window, cx) {
        button.update(cx, |button, cx| button.open(opened_by, window, cx));
    }
}

/// Remembers the question that was opened, so that no second one covers it.
pub(crate) fn question_opened(job: JobId, id: OverlayId, window: &Window, cx: &mut App) {
    if let Some(button) = button_of(window, cx) {
        button.update(cx, |button, _| button.question = Some((job, id)));
    }
}

impl OperationsButton {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let operations = crate::operations(cx);
        let id = window.window_handle().window_id();
        let this = cx.weak_entity();
        cx.default_global::<Buttons>().0.insert(id, this);
        let mut subscriptions = Vec::new();
        if let Some(operations) = &operations {
            subscriptions.push(cx.observe_in(operations, window, |button, _, window, cx| {
                button.look(window, cx);
                cx.notify();
            }));
            // Something else was in the way of a question, and now it is gone.
            let stack = OverlayStack::of(window, cx);
            subscriptions.push(cx.observe_in(&stack, window, |button, _, window, cx| {
                if button.flyout.is_some() && !button.is_open(window, cx) {
                    button.flyout = None;
                    button.flyout_has_keyboard = false;
                    cx.notify();
                }
                button.look(window, cx);
            }));
        }
        Self {
            operations,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            flyout: None,
            flyout_has_keyboard: false,
            question: None,
            _subscriptions: subscriptions,
        }
    }

    fn is_open(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.flyout
            .is_some_and(|flyout| flyout::is_open(flyout, window, cx))
    }

    fn open(&mut self, opened_by: OpenedBy, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operations) = self.operations.clone() else {
            return;
        };
        if self.is_open(window, cx) || operations.read(cx).rows().next().is_none() {
            return;
        }
        self.flyout = Some(flyout::open(&operations, opened_by, window, cx));
        self.flyout_has_keyboard = opened_by == OpenedBy::Keyboard;
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(flyout) = self.flyout.take() {
            let stack = OverlayStack::of(window, cx);
            stack.update(cx, |stack, cx| stack.close(flyout, window, cx));
        }
        cx.notify();
    }

    fn toggle(&mut self, opened_by: OpenedBy, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open(window, cx) {
            self.close(window, cx);
        } else {
            self.open(opened_by, window, cx);
        }
    }

    /// Whether something that has the keyboard is open: a menu, another dialog. Nothing opens over it unasked.
    fn is_busy(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.question.is_some()
            || (OverlayStack::has_keyboard(window, cx) && !self.flyout_has_keyboard)
    }

    /// Opens what has to open by itself: the flyout for a long operation, the dialog for a question.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operations) = self.operations.clone() else {
            return;
        };
        if let Some((_, question)) = self.question
            && !flyout::is_open(question, window, cx)
        {
            self.question = None;
        }
        let here = window.window_handle().window_id();
        let asks = operations
            .read(cx)
            .rows()
            .find(|row| row.window == Some(here) && row.needs_answer() && !row.asked)
            .map(|row| (row.id(), row.is_fresh()));
        if let Some((job, fresh)) = asks
            && !self.is_busy(window, cx)
        {
            operations.update(cx, |operations, _| {
                if let Some(row) = operations.row_mut(job) {
                    row.asked = true;
                    row.opened = true;
                }
            });
            if fresh {
                // The dialog looks at this view's window while it opens.
                window.defer(cx, move |window, cx| {
                    questions::show(&operations, job, window, cx);
                });
            } else {
                self.open(OpenedBy::Itself, window, cx);
            }
            return;
        }
        let long = operations
            .read(cx)
            .rows()
            .find(|row| row.window == Some(here) && row.is_long() && !row.opened)
            .map(|row| row.id());
        if let Some(job) = long
            && !self.is_busy(window, cx)
        {
            operations.update(cx, |operations, _| {
                if let Some(row) = operations.row_mut(job) {
                    row.opened = true;
                }
            });
            self.open(OpenedBy::Itself, window, cx);
        }
    }
}

impl Render for OperationsButton {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let open = self.is_open(window, cx);
        let Some(operations) = &self.operations else {
            return div().into_any_element();
        };
        let operations = operations.read(cx);
        let (running, problems) = (operations.unfinished(), operations.problems());
        if running == 0 && problems == 0 && !open {
            return div().into_any_element();
        }
        let fraction = (running > 0).then(|| operations.fraction()).flatten();
        let words: SharedString = match (running, problems) {
            (0, 0) => "File operations".into(),
            (0, 1) => "1 problem".into(),
            (0, problems) => format!("{problems} problems").into(),
            (running, _) => text::operations(running).into(),
        };
        let name = match fraction {
            Some(fraction) => format!("{words}, {}%", text::percent(fraction)).into(),
            None => words.clone(),
        };
        div()
            .control("status.operations", Role::Button, name)
            .aria_expanded(open)
            .flex()
            .flex_none()
            .items_center()
            .gap(metrics::SPACE_S)
            .h_full()
            .px(metrics::SPACE_XS)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(colors.text_fill_color_primary)
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| style.bg(colors.subtle_fill_color_tertiary))
            .track_focus(&self.focus)
            .focus_ring(&theme)
            .keep_focus_on_click()
            .key_context(context::TOOLBAR)
            .when(running > 0, |button| {
                button.child(
                    div()
                        .w(METER_WIDTH)
                        .child(Meter::new(fraction.unwrap_or_default())),
                )
            })
            .when(running == 0 && problems > 0, |button| {
                button.child(
                    Icon::new(IconName::Warning)
                        .size(metrics::CHEVRON_SIZE)
                        .color(colors.system_fill_color_caution),
                )
            })
            .child(div().tabular_digits().child(Label::new(words)))
            .on_click(cx.listener(|button, event: &gpui::ClickEvent, window, cx| {
                let by = match event {
                    gpui::ClickEvent::Keyboard(_) => OpenedBy::Keyboard,
                    _ => OpenedBy::Pointer,
                };
                button.toggle(by, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |button, event: &gpui::MouseDownEvent, window, cx| {
                    button.show_menu(Placement::At(event.position), window, cx);
                }),
            )
            .into_any_element()
    }
}

impl OperationsButton {
    /// "Pause all" and "Cancel all".
    fn show_menu(&mut self, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operations) = &self.operations else {
            return;
        };
        let read = operations.read(cx);
        let overview = read.engine.overview();
        if overview.jobs == 0 {
            return;
        }
        let engine = read.engine.clone();
        let paused = overview.paused == overview.jobs;
        let (pause, cancel) = (engine.clone(), engine);
        let entries: Vec<MenuEntry> = vec![
            MenuItem::new("pauseall", if paused { "Resume all" } else { "Pause all" })
                .icon(if paused {
                    IconName::Play
                } else {
                    IconName::Pause
                })
                .on_choose(move |_, _| pause.pause_all(!paused))
                .into(),
            MenuItem::new("cancelall", "Cancel all")
                .icon(IconName::Close)
                .on_choose(move |_, _| cancel.cancel_all())
                .into(),
        ];
        show_menu(
            entries,
            MenuOptions {
                name: "Context menu".into(),
                placement,
                by_keyboard: false,
            },
            window,
            cx,
        );
    }
}
