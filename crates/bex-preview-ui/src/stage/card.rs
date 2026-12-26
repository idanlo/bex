//! What is there instead of content: the item's icon, why there is no preview, and what can be done about it.

use bex_core::Entry;
use bex_preview::{
    model::{CardAction, CardReason, InfoCard},
    pipeline::{Picture, State},
};
use bex_ui::{ActiveTheme as _, Button, ControlExt as _, IconName, Label, TextField, TypeExt as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Role,
    SharedString, Styled as _, Window, canvas, div, px,
};

use super::Stage;
use crate::{
    previews::{Pic, Place, Previews, Subject},
    words,
};

#[derive(Default)]
pub(super) struct CardView {
    password: Option<Entity<TextField>>,
    /// The item that the card is about. It stays for a moment after the next one is selected, and still says the same.
    about: Option<Entry>,
}

impl CardView {
    /// Whether the password is being typed.
    pub fn is_typing(&self, window: &Window, cx: &App) -> bool {
        let field = self.password.as_ref();
        field.is_some_and(|field| field.focus_handle(cx).is_focused(window))
    }
}

/// Nothing to show: nothing is selected, or it is not there yet. Then only the icon, and the rest a moment later.
pub(super) fn waiting(
    stage: &mut Stage,
    state: State,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    enum Say {
        Nothing,
        One(Entry),
        Several(usize, Vec<(SharedString, SharedString)>),
    }
    let say = {
        let previews = stage.previews.read(cx);
        match (previews.item_in(stage.place), previews.subject()) {
            (Some(item), _) => Say::One(item.entry.clone()),
            (None, Subject::Several(several)) => {
                let format = &Previews::environment(cx).services.format;
                Say::Several(several.count, several.summary(format.as_ref()))
            }
            _ => Say::Nothing,
        }
    };
    let theme = cx.theme();
    match say {
        Say::Nothing => message(None, "Select a file to preview it.".into(), &[], stage, cx),
        Say::One(entry) => {
            let icon = icon(stage, Some(&entry), large(stage.place), window, cx);
            // A folder says how much is in it, above its list.
            if state == State::Ready && !entry.kind.is_container() {
                return message(Some(icon), words::no_preview(&entry), &[], stage, cx);
            }
            centred().child(icon).into_any_element()
        }
        Say::Several(count, summary) => {
            let glyph = glyph(
                IconName::Copy.text(&theme.fonts),
                px(48.),
                theme.colors.text_fill_color_tertiary,
                cx,
            );
            centred()
                .child(glyph)
                .child(sentence(stage, words::selected(count), cx))
                .child(table(summary, cx))
                .into_any_element()
        }
    }
}

fn large(place: Place) -> Pixels {
    match place {
        Place::Pane => px(64.),
        Place::QuickLook => px(96.),
    }
}

fn centred() -> gpui::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .p(px(24.))
}

fn sentence(stage: &Stage, text: SharedString, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .max_w(px(320.))
        .type_body(&theme.fonts)
        .text_center()
        .text_color(theme.colors.text_fill_color_secondary)
        .child(text.clone())
        .control(stage.id("message"), Role::Label, text)
}

/// The total size of several items, and how many there are of each type.
fn table(rows: Vec<(SharedString, SharedString)>, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .w_full()
        .max_w(px(240.) * theme.fonts.scale)
        .type_list(&theme.fonts)
        .children(rows.into_iter().map(|(name, value)| {
            let whole = format!("{name}: {value}");
            let id = format!("preview.fact:{}", words::id_part(&name));
            div()
                .h(px(22.) * theme.fonts.scale)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .text_color(theme.colors.text_fill_color_secondary)
                .child(Label::new(name))
                .child(
                    div()
                        .flex_none()
                        .tabular_digits()
                        .text_color(theme.colors.text_fill_color_primary)
                        .child(value),
                )
                .control(id, Role::Label, whole)
        }))
}

fn message(
    picture: Option<AnyElement>,
    text: SharedString,
    buttons: &[(SharedString, CardAction)],
    stage: &Stage,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let previews = stage.previews.clone();
    centred()
        .children(picture)
        .child(sentence(stage, text, cx))
        .children(buttons.iter().enumerate().map(|(at, (name, action))| {
            let (previews, action) = (previews.clone(), *action);
            Button::new(stage.id(&format!("message.action:{at}")), name.clone()).on_press(
                move |_, _, cx| {
                    previews.update(cx, |previews, cx| {
                        if let Some(session) = previews.session() {
                            session.act(action);
                        }
                        cx.notify();
                    });
                },
            )
        }))
        .into_any_element()
}

pub(super) fn render(
    stage: &mut Stage,
    info: InfoCard,
    picture: Option<Picture<Pic>>,
    state: State,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    if state != State::Previous {
        let item = stage.previews.read(cx).item();
        stage.card.about = item.map(|item| item.entry.clone());
    }
    let entry = stage.card.about.clone();
    let services = &Previews::environment(cx).services;
    let format = services.format.clone();
    let reason = info.reason.as_ref();
    let text = reason.map(|reason| match reason {
        // The engine does not know about the setting: to it, nobody could read the file.
        CardReason::NoPreview | CardReason::Damaged if stage.previews.read(cx).is_turned_off() => {
            words::OFFICE_IS_OFF.into()
        }
        _ => words::reason(reason, entry.as_ref(), format.as_ref()),
    });
    let bare = picture.is_none() && stage.previews.read(cx).view().facts.is_empty();
    let picture = match picture {
        Some(picture) => poster(stage, picture, window, cx),
        None => icon(stage, entry.as_ref(), large(stage.place), window, cx),
    };
    let mut buttons = Vec::new();
    for action in &info.actions {
        let name = match (action, reason) {
            (CardAction::LoadAnyway, Some(CardReason::NotOnThisDevice(_))) => "Download",
            (CardAction::LoadAnyway, _) => "Preview anyway",
            (CardAction::ShowAsText, _) => "Show as text",
            (CardAction::ShowAsHex, _) => "Show the bytes",
            _ => continue,
        };
        buttons.push((name.into(), *action));
    }
    let asks = matches!(reason, Some(CardReason::NeedsPassword(_)))
        && info.actions.contains(&CardAction::EnterPassword);
    match text {
        Some(text) if asks => {
            let field = password_field(stage, window, cx);
            let previews = stage.previews.clone();
            let entered = field.clone();
            let unlock = move |_: &mut Window, cx: &mut App| {
                let password = entered.read(cx).text().clone();
                previews.update(cx, |previews, cx| {
                    if let Some(session) = previews.session() {
                        session.unlock(&password);
                    }
                    cx.notify();
                });
            };
            let by_key = unlock.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(
                    div()
                        .h(px(150.))
                        .child(message(Some(picture), text, &[], stage, cx)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .on_key_down(move |event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter" {
                                by_key(window, cx);
                                cx.stop_propagation();
                            }
                        })
                        .child(div().w(px(180.)).child(field))
                        .child(
                            Button::new(stage.id("unlock"), "Unlock")
                                .on_press(move |_, window, cx| unlock(window, cx)),
                        ),
                )
                .into_any_element()
        }
        Some(text) => message(Some(picture), text, &buttons, stage, cx),
        // A sound without a cover, and nothing known about it either.
        None if bare => match &entry {
            Some(entry) => message(Some(picture), words::no_preview(entry), &[], stage, cx),
            None => centred().child(picture).into_any_element(),
        },
        None => centred().child(picture).into_any_element(),
    }
}

fn password_field(
    stage: &mut Stage,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> Entity<TextField> {
    let id = stage.id("password");
    stage
        .card
        .password
        .get_or_insert_with(|| {
            cx.new(|cx| {
                TextField::new(id, "Password", window, cx)
                    .placeholder("Password")
                    .password()
            })
        })
        .clone()
}

/// A poster, a cover or a font sample, at most as large as the space.
fn poster(stage: &Stage, picture: Picture<Pic>, window: &Window, cx: &App) -> AnyElement {
    let scale = window.scale_factor();
    let space = stage.previews.read(cx).box_of(stage.place);
    let (w, h) = (picture.size.0 as f32, picture.size.1 as f32);
    // In the pane the facts below take a part of that space.
    let share = match stage.place {
        Place::Pane => 0.6,
        Place::QuickLook => 0.7,
    };
    let fit = (f32::from(space.0) / w)
        .min(f32::from(space.1) * share / h)
        .min(1.);
    let (w, h) = (px((w * fit).round() / scale), px((h * fit).round() / scale));
    drawn(picture.image, w, h)
}

fn drawn(picture: Pic, w: Pixels, h: Pixels) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = window.pixel_snap_bounds(bounds);
            window
                .paint_image(at, at, Default::default(), picture.image.clone(), 0, false)
                .ok();
        },
    )
    .flex_none()
    .w(w)
    .h(h)
    .into_any_element()
}

/// The icon Windows has for the item, or a sheet or a folder until that is there.
pub(crate) fn icon(
    stage: &Stage,
    entry: Option<&Entry>,
    side: Pixels,
    window: &Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let previews = stage.previews.clone();
    item_icon(&previews, entry, side, window, cx)
}

pub(crate) fn item_icon(
    previews: &Entity<Previews>,
    entry: Option<&Entry>,
    side: Pixels,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let device = (side.as_f32() * window.scale_factor()).round() as u32;
    let found = entry
        .and_then(|entry| previews.update(cx, |previews, cx| previews.icon(entry, device, cx)));
    if let Some(image) = found {
        return drawn(Pic { image, clear: true }, side, side);
    }
    let theme = cx.theme();
    let folder = entry.is_some_and(|entry| entry.kind.is_container());
    let text = if folder {
        IconName::Folder.text(&theme.fonts)
    } else {
        "\u{E7C3}".into()
    };
    let color = if side > px(24.) {
        theme.colors.text_fill_color_tertiary
    } else {
        theme.colors.text_fill_color_secondary
    };
    glyph(text, side, color, cx)
}

fn glyph(text: SharedString, side: Pixels, color: gpui::Hsla, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .flex_none()
        .size(side)
        .flex()
        .items_center()
        .justify_center()
        .font(theme.fonts.icons.clone())
        .font_weight(FontWeight::NORMAL)
        .text_size(side)
        .line_height(side)
        .text_color(color)
        .child(text)
        .into_any_element()
}
