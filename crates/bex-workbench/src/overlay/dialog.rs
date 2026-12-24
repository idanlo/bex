use bex_ui::{ActiveTheme as _, Button, ControlExt as _, TypeExt as _, metrics};
use gpui::{
    AnyView, App, AppContext as _, Context, DismissEvent, EntityId, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};

use super::{OverlayId, OverlayOptions, show_overlay};
use crate::{
    actions::{ConfirmDialog, Dismiss},
    context,
};

/// How a dialog was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogAnswer {
    /// The main button.
    Primary,
    /// The other button.
    Secondary,
    /// Cancel, or Esc.
    Cancel,
}

type OnAnswer = Box<dyn FnOnce(DialogAnswer, &mut Window, &mut App)>;

/// A question that has to be answered before anything else in the window.
///
/// Say what will happen in the title, the consequences in the message, and put the verb on the button:
/// "Delete permanently", not "OK".
pub struct Dialog {
    id: SharedString,
    title: SharedString,
    message: Option<SharedString>,
    content: Option<AnyView>,
    primary: SharedString,
    secondary: Option<SharedString>,
    cancel: Option<SharedString>,
    start_on_cancel: bool,
    tab: Option<EntityId>,
    on_answer: Option<OnAnswer>,
}

impl Dialog {
    /// A dialog with a main button and "Cancel". Its automation id is `dialog.` and `id`.
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        primary: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            message: None,
            content: None,
            primary: primary.into(),
            secondary: None,
            cancel: Some("Cancel".into()),
            start_on_cancel: false,
            tab: None,
            on_answer: None,
        }
    }

    /// The text under the title.
    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// A view under the text: fields, a list of files. Enter in one of its fields presses the main button.
    pub fn content(mut self, content: impl Into<AnyView>) -> Self {
        self.content = Some(content.into());
        self
    }

    /// A second button between the main one and Cancel.
    pub fn secondary(mut self, name: impl Into<SharedString>) -> Self {
        self.secondary = Some(name.into());
        self
    }

    /// Leaves Cancel out, for a message that can only be acknowledged. Esc still closes it.
    pub fn without_cancel(mut self) -> Self {
        self.cancel = None;
        self
    }

    /// Starts the keyboard on Cancel. For everything that cannot be undone: Enter alone must not lose data.
    pub fn start_on_cancel(mut self) -> Self {
        self.start_on_cancel = true;
        self
    }

    /// Asks about something in one tab. When that tab goes away, so does the question.
    pub fn for_tab(mut self, tab: EntityId) -> Self {
        self.tab = Some(tab);
        self
    }

    /// Called with the answer, after the dialog is gone.
    ///
    /// It is dropped without being called when the dialog goes away unanswered, with its window or its tab. Hold views
    /// weakly in it: a question can stay open for a long time.
    pub fn on_answer(
        mut self,
        on_answer: impl FnOnce(DialogAnswer, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_answer = Some(Box::new(on_answer));
        self
    }
}

/// Opens a dialog. The main button has the keyboard, unless [`Dialog::start_on_cancel`] says otherwise.
pub fn show_dialog(dialog: Dialog, window: &mut Window, cx: &mut App) -> OverlayId {
    let mut options = OverlayOptions::dialog();
    options.tab = dialog.tab;
    let view = cx.new(|cx| DialogView {
        dialog,
        stops: [(); 3].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)),
    });
    show_overlay(view, options, window, cx)
}

struct DialogView {
    dialog: Dialog,
    /// Primary, secondary, cancel.
    stops: [FocusHandle; 3],
}

impl EventEmitter<DismissEvent> for DialogView {}

impl Focusable for DialogView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        let on_cancel = self.dialog.start_on_cancel && self.dialog.cancel.is_some();
        self.stops[if on_cancel { 2 } else { 0 }].clone()
    }
}

impl DialogView {
    fn answer(&mut self, answer: DialogAnswer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(on_answer) = self.dialog.on_answer.take() else {
            cx.emit(DismissEvent);
            return;
        };
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| on_answer(answer, window, cx));
    }
}

impl Render for DialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let dialog = &self.dialog;
        let button = |id: &'static str, name: &SharedString, stop: usize, answer: DialogAnswer| {
            Button::new(id, name.clone())
                .accent(answer == DialogAnswer::Primary)
                .fill_width()
                .track_focus(&self.stops[stop])
                .on_press(cx.listener(move |view, _, window, cx| view.answer(answer, window, cx)))
        };
        let buttons = div()
            .flex()
            .gap(metrics::SPACE_S)
            .p(metrics::SPACE_XL)
            .child(button(
                "dialog.primary",
                &dialog.primary,
                0,
                DialogAnswer::Primary,
            ))
            .when_some(dialog.secondary.as_ref(), |row, name| {
                row.child(button("dialog.secondary", name, 1, DialogAnswer::Secondary))
            })
            .when_some(dialog.cancel.as_ref(), |row, name| {
                row.child(button("dialog.cancel", name, 2, DialogAnswer::Cancel))
            });

        div()
            .control(
                format!("dialog.{}", dialog.id),
                Role::Dialog,
                dialog.title.clone(),
            )
            .key_context(context::DIALOG)
            .when_some(dialog.message.clone(), |view, message| {
                view.aria_description(message)
            })
            .on_action(cx.listener(|view, _: &ConfirmDialog, window, cx| {
                view.answer(DialogAnswer::Primary, window, cx);
            }))
            .on_action(cx.listener(|view, _: &Dismiss, window, cx| {
                view.answer(DialogAnswer::Cancel, window, cx);
            }))
            .flex()
            .flex_col()
            .min_w(metrics::DIALOG_MIN_WIDTH)
            .max_w(
                metrics::DIALOG_MAX_WIDTH
                    .min(window.viewport_size().width - metrics::OVERLAY_WINDOW_MARGIN * 2.),
            )
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_base)
            .border_1()
            .border_color(colors.surface_stroke_color_default)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_M)
                    .p(metrics::SPACE_XL)
                    // GPUI clips to rectangles, so the inner surface follows the dialog's corners itself.
                    .rounded_t(metrics::OVERLAY_CORNER_RADIUS - metrics::STROKE_WIDTH)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_b_1()
                    .border_color(colors.card_stroke_color_default)
                    .child(
                        div()
                            .type_subtitle(&theme.fonts)
                            .child(dialog.title.clone()),
                    )
                    .when_some(dialog.message.clone(), |body, message| {
                        body.child(div().type_body(&theme.fonts).child(message))
                    })
                    .when_some(dialog.content.clone(), |body, content| body.child(content)),
            )
            .child(buttons)
    }
}
