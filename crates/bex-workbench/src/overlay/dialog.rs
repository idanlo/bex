use bex_ui::{Button, DialogFrame};
use gpui::{
    AnyView, App, AppContext as _, Context, DismissEvent, EntityId, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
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
type Ready = Box<dyn Fn(&App) -> bool>;

/// A question that has to be answered before anything else in the window.
///
/// Say what will happen in the title, the consequences in the message, and put the verb on the button:
/// "Delete permanently", not "OK".
pub struct Dialog {
    id: SharedString,
    title: SharedString,
    message: Option<SharedString>,
    content: Option<AnyView>,
    pinned: Option<AnyView>,
    primary: SharedString,
    secondary: Option<SharedString>,
    cancel: Option<SharedString>,
    start_on_cancel: bool,
    cancel_is_main: bool,
    start_on: Option<FocusHandle>,
    wide: bool,
    ready: Option<Ready>,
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
            pinned: None,
            primary: primary.into(),
            secondary: None,
            cancel: Some("Cancel".into()),
            start_on_cancel: false,
            cancel_is_main: false,
            start_on: None,
            wide: false,
            ready: None,
            tab: None,
            on_answer: None,
        }
    }

    /// Another automation id than the one it was made with.
    pub(crate) fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = id.into();
        self
    }

    /// The text under the title.
    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// A view under the text: fields, a list of files. The keyboard starts on the first thing in it that Tab reaches.
    /// Enter in one of its fields, on a check box or on a radio button presses the main button.
    pub fn content(mut self, content: impl Into<AnyView>) -> Self {
        self.content = Some(content.into());
        self
    }

    /// A view between the content and the buttons that stays in sight while the content scrolls.
    pub fn pinned(mut self, pinned: impl Into<AnyView>) -> Self {
        self.pinned = Some(pinned.into());
        self
    }

    /// A second button between the main one and Cancel.
    pub fn secondary(mut self, name: impl Into<SharedString>) -> Self {
        self.secondary = Some(name.into());
        self
    }

    /// What Cancel is called, where the plain word could mean two things: "Keep Bex open".
    pub fn cancel(mut self, name: impl Into<SharedString>) -> Self {
        self.cancel = Some(name.into());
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

    /// Makes Cancel the accent button, for something that is probably a mistake.
    pub fn cancel_is_main(mut self, yes: bool) -> Self {
        self.cancel_is_main = yes;
        self
    }

    /// Starts the keyboard here, in something of [`Dialog::content`] that is not the first: the name, when a list comes
    /// before it.
    pub fn start_on(mut self, handle: &FocusHandle) -> Self {
        self.start_on = Some(handle.clone());
        self
    }

    /// Makes room for a table: 680 px instead of at most 548.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    /// Greys the main button out, and ignores Enter, while `ready` says no: a name that is empty or wrong.
    ///
    /// It is asked whenever the dialog is drawn, which happens when the view in [`Dialog::content`] notifies.
    pub fn ready_when(mut self, ready: impl Fn(&App) -> bool + 'static) -> Self {
        self.ready = Some(Box::new(ready));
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

/// Opens a dialog.
///
/// The keyboard starts on the first field of [`Dialog::content`], so that a person can type at once, and without one on the
/// main button. [`Dialog::start_on_cancel`] and [`Dialog::start_on`] say otherwise. It never starts on a button that is
/// greyed out.
pub fn show_dialog(dialog: Dialog, window: &mut Window, cx: &mut App) -> OverlayId {
    let mut options = OverlayOptions::dialog();
    options.tab = dialog.tab;
    let view = cx.new(|cx| {
        let body = cx.focus_handle();
        DialogView {
            dialog,
            stops: [(); 3].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)),
            // What Tab reaches is known after the first frame. This runs at the end of it, before the next key.
            _enter: cx.on_focus(&body, window, DialogView::enter_content),
            body,
        }
    });
    show_overlay(view, options, window, cx)
}

struct DialogView {
    dialog: Dialog,
    /// Primary, secondary, cancel.
    stops: [FocusHandle; 3],
    /// Around the content. It has the keyboard only until the first thing inside takes it.
    body: FocusHandle,
    _enter: Subscription,
}

impl EventEmitter<DismissEvent> for DialogView {}

impl Focusable for DialogView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let dialog = &self.dialog;
        if dialog.cancel.is_some() && dialog.start_on_cancel {
            return self.stops[2].clone();
        }
        if let Some(handle) = &dialog.start_on {
            return handle.clone();
        }
        if dialog.content.is_some() {
            return self.body.clone();
        }
        let greyed_out = !self.is_ready(cx);
        self.stops[if greyed_out && dialog.cancel.is_some() {
            2
        } else {
            0
        }]
        .clone()
    }
}

impl DialogView {
    fn is_ready(&self, cx: &App) -> bool {
        self.dialog.ready.as_ref().is_none_or(|ready| ready(cx))
    }

    /// Goes on from the content as a whole to the first thing in it, or to the buttons if nothing in it takes the keyboard.
    fn enter_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus_next(cx);
        let inside = self.body.contains_focused(window, cx)
            || self.stops.iter().any(|stop| stop.is_focused(window));
        if !inside {
            // There is only a button that is greyed out. The keys must not go to the list behind the dialog.
            window.focus(&self.stops[0], cx);
        }
    }

    fn answer(&mut self, answer: DialogAnswer, window: &mut Window, cx: &mut Context<Self>) {
        if answer == DialogAnswer::Primary && !self.is_ready(cx) {
            return;
        }
        let Some(on_answer) = self.dialog.on_answer.take() else {
            cx.emit(DismissEvent);
            return;
        };
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| on_answer(answer, window, cx));
    }
}

impl Render for DialogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.is_ready(cx);
        let dialog = &self.dialog;
        let button = |id: &'static str, name: &SharedString, stop: usize, answer: DialogAnswer| {
            let main = answer == DialogAnswer::Primary;
            let accent = if dialog.cancel_is_main {
                DialogAnswer::Cancel
            } else {
                DialogAnswer::Primary
            };
            Button::new(id, name.clone())
                .accent(answer == accent)
                .disabled(main && !ready)
                .track_focus(&self.stops[stop])
                .on_press(cx.listener(move |view, _, window, cx| view.answer(answer, window, cx)))
        };
        let frame = DialogFrame::new(format!("dialog.{}", dialog.id), dialog.title.clone())
            .wide(dialog.wide)
            .when_some(dialog.message.clone(), DialogFrame::message)
            .children(dialog.content.clone().map(|content| {
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .track_focus(&self.body)
                    .child(content)
            }))
            .when_some(dialog.pinned.clone(), DialogFrame::pinned)
            .button(button(
                "dialog.primary",
                &dialog.primary,
                0,
                DialogAnswer::Primary,
            ))
            .when_some(dialog.secondary.as_ref(), |frame, name| {
                frame.button(button("dialog.secondary", name, 1, DialogAnswer::Secondary))
            })
            .when_some(dialog.cancel.as_ref(), |frame, name| {
                frame.button(button("dialog.cancel", name, 2, DialogAnswer::Cancel))
            });

        div()
            .key_context(context::DIALOG)
            .on_action(cx.listener(|view, _: &ConfirmDialog, window, cx| {
                view.answer(DialogAnswer::Primary, window, cx);
            }))
            .on_action(cx.listener(|view, _: &Dismiss, window, cx| {
                view.answer(DialogAnswer::Cancel, window, cx);
            }))
            .child(frame)
    }
}
