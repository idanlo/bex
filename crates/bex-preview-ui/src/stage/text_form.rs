//! A text that is being edited, in the place of its preview, with Save and Cancel below it.

use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, IconButton, IconName, InfoBar, Label, ProgressBar,
    Severity, TooltipPlacement, TypeExt as _, metrics,
};
use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, SharedString, Styled as _, div, prelude::FluentBuilder as _,
};

use super::{Stage, tags::watch_button};
use crate::{
    Previews, actions,
    forms::{Editable, close_button},
    previews::Place,
    text_edit::TextForm,
};

/// The button that begins it, for the header over the preview. `None` where there is nothing to edit.
pub(crate) fn pencil(
    id: &'static str,
    place: Place,
    previews: &Entity<Previews>,
    cx: &App,
) -> Option<IconButton> {
    let now = previews.read(cx);
    let editable = now.text_editable();
    if editable == Editable::Never || now.text_form().is_some() {
        return None;
    }
    let focus = now.forms.pencil(place).clone();
    let previews = previews.clone();
    let button = IconButton::new(id, IconName::Edit, "Edit text")
        .track_focus(&focus)
        .tooltip_placement(TooltipPlacement::Above)
        .on_press(move |_, window, cx| {
            previews.update(cx, |previews, cx| previews.edit_text(window, cx));
        });
    Some(match editable {
        Editable::No(why) => button.disabled(true).disabled_reason(Some(why)),
        _ => button,
    })
}

/// The form around `content`: the text that is edited, or the preview until the file has been read.
pub(super) fn render(
    stage: &Stage,
    form: &Entity<TextForm>,
    content: AnyElement,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let has_footer = {
        let form = form.read(cx);
        form.area.is_some() || form.problem.is_some()
    };
    let footer = has_footer.then(|| footer(stage, form, cx));
    let now = form.read(cx);
    let theme = cx.theme();
    let (saved, left) = (stage.previews.clone(), stage.previews.clone());
    let has_changed = now.is_dirty(cx);
    div()
        .key_context(actions::TEXT)
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .on_action(move |_: &actions::SaveText, _, cx| {
            saved.update(cx, |previews, cx| previews.save_text(cx));
        })
        .on_action(move |_: &actions::LeaveText, _, cx| {
            left.update(cx, |previews, cx| previews.leave_form(cx));
        })
        .child(watch_button(stage.previews.clone()))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(content)
                // As beside a field of the tags that is another one than in the file.
                .when(has_changed, |place| {
                    place.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(metrics::STROKE_WIDTH_THICK)
                            .bg(theme.colors.accent_fill_color_default),
                    )
                })
                .when(now.opening && now.slow, |place| {
                    place.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .child(ProgressBar::waiting("textedit.opening", "Opening the text")),
                    )
                }),
        )
        .children(footer)
        .control("textedit", Role::Form, "Edit text")
        .into_any_element()
}

fn footer(
    stage: &Stage,
    form: &Entity<TextForm>,
    cx: &mut Context<Stage>,
) -> impl IntoElement + use<> {
    let now = form.read(cx);
    let theme = cx.theme();
    let previews = stage.previews.clone();
    let problem = now.problem.clone().map(|problem| {
        let previews = previews.clone();
        let close = close_button(&problem.programs).map(|name| {
            div().flex().child(
                Button::new("textedit.close_program", name)
                    .disabled(now.saving)
                    .on_press(move |_, _, cx| {
                        previews.update(cx, |previews, cx| previews.close_programs(cx));
                    }),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .child(InfoBar::new(
                "textedit.problem",
                Severity::Critical,
                problem.says,
            ))
            .children(close)
    });
    let is_open = now.area.is_some();
    let state: Option<SharedString> = now.is_dirty(cx).then(|| "Not saved".into());
    let save = previews.clone();
    let saves: SharedString = if now.saving { "Saving…" } else { "Save" }.into();
    div()
        .flex_none()
        .px(metrics::SPACE_M)
        .py(metrics::SPACE_S)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_S)
        .border_t_1()
        .border_color(theme.colors.divider_stroke_color_default)
        .children(problem)
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .child(div().flex_1().min_w_0().children(state.map(|state| {
                    div()
                        .type_list(&theme.fonts)
                        .text_color(theme.colors.text_fill_color_secondary)
                        .child(Label::new(state.clone()))
                        .control("textedit.state", Role::Label, state)
                })))
                .when(is_open, |buttons| {
                    buttons.child(
                        Button::new("textedit.save", saves)
                            .accent(true)
                            .shortcut(Some("Ctrl+S"))
                            .track_focus(&now.stops[0])
                            .disabled(!now.can_save(cx))
                            .on_press(move |_, _, cx| {
                                save.update(cx, |previews, cx| previews.save_text(cx));
                            }),
                    )
                })
                .child(
                    Button::new("textedit.cancel", if is_open { "Cancel" } else { "Close" })
                        .track_focus(&now.stops[1])
                        .disabled(now.saving)
                        .on_press(move |_, _, cx| {
                            previews.update(cx, |previews, cx| previews.leave_form(cx));
                        }),
                ),
        )
}
