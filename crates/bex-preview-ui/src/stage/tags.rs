//! The form for the tags of an MP3, in the place of its player.

use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, FocusExt as _, IconButton, IconName, InfoBar,
    ScrollPane, Scrollbar, Severity, Theme, TypeExt as _, metrics, motion,
};
use bex_workbench::{MenuOptions, Placement, show_menu, take_dropped_paths};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Role, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, Window, div, point, prelude::FluentBuilder as _, px, size,
};

use super::Stage;
use crate::{
    actions,
    forms::close_button,
    tags::{GENRES, Part, TagForm},
};

/// The form gets no wider than this in Quick Look.
const WIDEST: Pixels = px(480.);

/// The column of the form, and the side of the picture at its top.
pub(super) fn head(room: Size<Pixels>) -> (Bounds<Pixels>, Pixels) {
    // In a low window the fields need the room more than the picture does.
    let side = if room.height < px(420.) {
        px(56.)
    } else {
        px(96.)
    };
    let width = (room.width - metrics::SPACE_L * 2.).min(WIDEST);
    let origin = point((room.width - width) / 2., metrics::SPACE_L);
    (Bounds::new(origin, size(width, side)), side)
}

pub(super) fn render(
    stage: &Stage,
    form: Entity<TagForm>,
    cover: AnyElement,
    washes: Vec<AnyElement>,
    room: Size<Pixels>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    let (column, side) = head(room);
    let previews = stage.previews.clone();
    let save = {
        let previews = previews.clone();
        move |cx: &mut App| previews.update(cx, |previews, cx| previews.save_tags(cx))
    };
    let leave = {
        let previews = previews.clone();
        move |cx: &mut App| previews.update(cx, |previews, cx| previews.leave_form(cx))
    };
    let paste = {
        let form = form.clone();
        move |cx: &mut App| form.update(cx, |form, cx| form.paste_picture(cx))
    };
    let (by_action, by_enter) = (save.clone(), save.clone());
    let by_button = std::rc::Rc::new(save);
    let (entered, erased, released) = (form.clone(), form.clone(), form.clone());
    let pasted = paste.clone();
    let clipboard = crate::Previews::environment(cx).services.clipboard.clone();
    let body = div()
        .size_full()
        .flex()
        .flex_col()
        .pt(column.top() + side + metrics::SPACE_M)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(fields(&form, column, window, cx)),
        )
        .child(footer(&form, column, by_button, previews, &theme, cx));
    let body = match cx.reduce_motion() {
        true => body.into_any_element(),
        false => motion::fade_in_place(
            ("tags-come", stage.sound.moves()),
            motion::DURATION_DRILL,
            Vec::new(),
            body,
        ),
    };
    div()
        .key_context(actions::TAGS)
        .size_full()
        .relative()
        .on_action(move |_: &actions::SaveTags, _, cx| by_action(cx))
        .on_action(move |_: &actions::EnterInTags, window, cx| {
            if !entered.update(cx, |form, cx| form.enter(window, cx)) {
                by_enter(cx);
            }
        })
        .on_action(move |_: &actions::LeaveTags, _, cx| leave(cx))
        .on_action(move |_: &actions::PastePicture, _, cx| pasted(cx))
        // A picture on the clipboard has no text that a field could take.
        .capture_action(move |edit: &bex_ui::EditText, window, cx| {
            if *edit == bex_ui::EditText::Erase(bex_ui::CaretStep::Left)
                && erased.update(cx, |form, cx| form.backspace(window, cx))
            {
                cx.stop_propagation();
            }
            if *edit == bex_ui::EditText::Paste && clipboard.has_picture() && !clipboard.has_text()
            {
                cx.stop_propagation();
                paste(cx);
            }
        })
        .capture_key_up(move |_, _, cx| released.update(cx, |form, _| form.key_is_up()))
        .child(watch_button(stage.previews.clone()))
        .children(washes)
        .child(body)
        .child(cover)
        .child(over_cover(
            &form,
            stage.previews.clone(),
            column.origin,
            side,
            &theme,
            window,
            cx,
        ))
        .child(beside_cover(&form, column, side, cx))
        .control("tags", Role::Form, "Edit tags")
        .into_any_element()
}

/// Tells the previews when the mouse button goes down and up anywhere in the window. A press on a picture in the list
/// selects it, and may be the start of a drag to this form, which then has to be there still.
pub(super) fn watch_button(previews: Entity<crate::Previews>) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let of = previews.clone();
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, _, cx| {
                if phase.capture() && event.button == gpui::MouseButton::Left {
                    of.update(cx, |previews, _| previews.button_is_down());
                }
            });
            let of = previews.clone();
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                if phase.capture() && event.button == gpui::MouseButton::Left {
                    of.update(cx, |previews, cx| previews.button_is_up(false, cx));
                }
            });
            // Windows keeps the end of a drag for itself.
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase.capture() && event.pressed_button.is_none() {
                    previews.update(cx, |previews, cx| previews.button_is_up(true, cx));
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// The picture is a button itself, and takes a file that is dropped on it.
fn over_cover(
    form: &Entity<TagForm>,
    previews: Entity<crate::Previews>,
    at: gpui::Point<Pixels>,
    side: Pixels,
    theme: &Theme,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let colors = &theme.colors;
    let stop = form.read(cx).stops[0].clone();
    let focused = stop.is_focused(window) && window.last_input_was_keyboard();
    let (choose, drop) = (form.clone(), form.clone());
    let accent = colors.accent_fill_color_default;
    let shade = gpui::black().opacity(0.6);
    let button = div()
        .control("tags.picture", Role::Button, "Change picture…")
        .absolute()
        .left(at.x)
        .top(at.y)
        .size(side)
        .rounded(metrics::OVERLAY_CORNER_RADIUS)
        .track_focus(&stop)
        .group("tags.picture")
        .child(
            div()
                .size_full()
                .rounded(metrics::OVERLAY_CORNER_RADIUS)
                .flex()
                .items_center()
                .justify_center()
                .p(metrics::SPACE_XS)
                .type_list(&theme.fonts)
                .text_center()
                .text_color(gpui::white())
                .bg(shade)
                .when(!focused, |veil| {
                    veil.opacity(0.)
                        .group_hover("tags.picture", |style| style.opacity(1.))
                })
                .when(side > px(80.), |veil| veil.child("Change picture…")),
        )
        .focus_ring(theme)
        .keep_focus_on_click()
        .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| {
            style.border_2().border_color(accent)
        })
        .on_click(move |_, _, cx| choose.update(cx, |form, cx| form.choose_picture(cx)));
    take_dropped_paths(button, "Use as the picture", move |paths, _, cx| {
        if let Some(path) = paths.first() {
            let path = path.to_path_buf();
            drop.update(cx, |form, cx| form.take_picture_file(path, cx));
            previews.update(cx, |previews, cx| previews.picture_was_dropped(cx));
        }
    })
    .into_any_element()
}

fn beside_cover(
    form: &Entity<TagForm>,
    column: Bounds<Pixels>,
    side: Pixels,
    cx: &App,
) -> AnyElement {
    let now = form.read(cx);
    let (choose, remove) = (form.clone(), form.clone());
    let gap = metrics::SPACE_M;
    div()
        .absolute()
        .left(column.left() + side + gap)
        .top(column.top())
        .w(column.size.width - side - gap)
        .h(side)
        .flex()
        .flex_col()
        .items_start()
        .justify_center()
        .gap(metrics::SPACE_S)
        .child(
            Button::new("tags.change_picture", "Change picture…")
                .track_focus(&now.stops[1])
                .disabled(now.saving || now.reading)
                .on_press(move |_, _, cx| choose.update(cx, |form, cx| form.choose_picture(cx))),
        )
        .when(side > px(80.), |beside| {
            beside.child(
                Button::new("tags.remove_picture", "Remove picture")
                    .track_focus(&now.stops[2])
                    .disabled(now.saving || now.reading || !now.has_picture())
                    .on_press(move |_, _, cx| {
                        remove.update(cx, |form, cx| form.remove_picture(cx));
                    }),
            )
        })
        .into_any_element()
}

fn fields(
    form: &Entity<TagForm>,
    column: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    let scroll = form.read(cx).scroll.clone();
    let left = column.left();
    keep_in_view(form, window, cx);
    let one = |part: Part| labelled(form, part, &theme, cx);
    let note = form.read(cx).slash_note(cx);
    let genre = div().relative().child(one(Part::Genre)).child(
        div()
            .absolute()
            .right(px(3.))
            .top(px(16.) * theme.fonts.scale + metrics::SPACE_XS + px(4.))
            .child(genres(form, cx)),
    );
    let content = div()
        .id("tags.fields")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .child(
            div()
                .w(column.size.width + left * 2.)
                .px(left)
                .pb(metrics::SPACE_M)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_M)
                .children(form.read(cx).picture_note(cx).map(|note| {
                    div()
                        .type_list(&theme.fonts)
                        .text_color(theme.colors.text_fill_color_secondary)
                        .child(note.clone())
                        .control("tags.picture_note", Role::Label, note)
                }))
                .child(one(Part::Title))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_XS)
                        .child(one(Part::Artist))
                        .children(note.map(|note| {
                            div()
                                .type_list(&theme.fonts)
                                .text_color(theme.colors.text_fill_color_secondary)
                                .child(note)
                                .control("tags.artist_note", Role::Label, note)
                        })),
                )
                .child(one(Part::Album))
                .child(one(Part::AlbumArtist))
                .child(
                    div()
                        .flex()
                        .gap(metrics::SPACE_M)
                        .child(div().flex_1().min_w_0().child(one(Part::Track)))
                        .child(div().flex_1().min_w_0().child(one(Part::Disc))),
                )
                .child(div().w(px(136.)).child(one(Part::Year)))
                .child(genre)
                .child(one(Part::Composer))
                .child(one(Part::Comment)),
        );
    ScrollPane::new(content, Scrollbar::vertical("tags.scroll", &scroll)).into_any_element()
}

/// Tab goes to fields that are out of sight, and then they come into it.
fn keep_in_view(form: &Entity<TagForm>, window: &mut Window, cx: &mut Context<Stage>) {
    let now = form.read(cx);
    let focused = now.focused(window, cx);
    let row = focused.map(|(part, at)| &now.rows(part)[at]);
    let on = focused.zip(row).map(|((part, _), row)| (part, row.number));
    // What is wrong with a text comes below its field, and is measured only once it has been drawn.
    let wrong = focused.is_some_and(|(part, _)| now.problem_of(part, cx).is_some());
    if (on, wrong) == now.seen {
        return;
    }
    let at = row.map(|row| row.at.bounds());
    // A field that has just been added has no place yet either.
    let is_undrawn = at.is_some_and(|at| at.size.height <= px(0.));
    if wrong && !now.seen.1 || is_undrawn {
        let form = form.clone();
        window.on_next_frame(move |_, cx| {
            form.update(cx, |form, cx| {
                form.seen = (None, wrong);
                cx.notify();
            });
        });
    }
    let scroll = now.scroll.clone();
    form.update(cx, |form, _| form.seen = (on, wrong));
    if let Some(at) = at.filter(|at| at.size.height > px(0.)) {
        let view = scroll.bounds();
        let mut offset = scroll.offset();
        let (above, below) = (view.top() - at.top(), at.bottom() - view.bottom());
        if above > px(0.) {
            offset.y += above + metrics::SPACE_S;
        } else if below > px(0.) {
            offset.y -= below + metrics::SPACE_S;
        }
        offset.y = offset.y.clamp(-scroll.max_offset().y, px(0.));
        scroll.set_offset(offset);
    }
}

/// A part of the tags: its name, and its field or fields.
fn labelled(form: &Entity<TagForm>, part: Part, theme: &Theme, cx: &App) -> AnyElement {
    let rows = form.read(cx).rows(part).len();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_XS)
        .children((0..rows).map(|at| row(form, part, at, theme, cx)))
        .into_any_element()
}

/// One field. The first has the name of the part above it.
fn row(form: &Entity<TagForm>, part: Part, at: usize, theme: &Theme, cx: &App) -> AnyElement {
    use bex_ui::BoundsProbeExt as _;
    let now = form.read(cx);
    let (rows, changed) = (now.rows(part), now.is_row_changed(part, at, cx));
    let (this, count) = (&rows[at], rows.len());
    let field = div()
        .relative()
        .child(this.input.clone())
        .when(changed, |field| {
            field.child(
                div()
                    .absolute()
                    .left(px(-6.))
                    .top(px(6.))
                    .w(metrics::STROKE_WIDTH_THICK)
                    .h(theme.sizes.control_height - px(12.))
                    .rounded(px(1.))
                    .bg(theme.colors.accent_fill_color_default),
            )
        })
        .when(part.is_list(), |field| {
            field.child(
                div()
                    .absolute()
                    .right(px(3.))
                    .top((theme.sizes.control_height - metrics::SMALL_BUTTON_SIZE) / 2.)
                    .flex()
                    .gap(metrics::SPACE_XS)
                    .when(at + 1 == count, |buttons| {
                        buttons.child(add_button(form, part, cx))
                    })
                    .when(count > 1, |buttons| {
                        buttons.child(remove_button(form, part, at, cx))
                    }),
            )
        });
    let row = div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_XS)
        .probe_bounds(&this.at)
        .when(at == 0, |row| {
            row.child(
                div()
                    .h(px(16.) * theme.fonts.scale)
                    .type_list(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(part.name()),
            )
        })
        .child(field);
    match now.is_new(this) && !cx.reduce_motion() {
        true => motion::fade_in_place(
            ("tags-row", this.number),
            motion::DURATION_MOVE,
            Vec::new(),
            row,
        ),
        false => row.into_any_element(),
    }
}

fn add_button(form: &Entity<TagForm>, part: Part, cx: &App) -> impl IntoElement + use<> {
    let now = form.read(cx);
    let (id, name) = match part {
        Part::AlbumArtist => ("tags.album_artist.add", "Add album artist"),
        _ => ("tags.artist.add", "Add artist"),
    };
    let form = form.clone();
    IconButton::new(id, IconName::Add, name)
        .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
        .track_focus(now.add_stop(part))
        .disabled(now.saving)
        .on_press(move |_, window, cx| {
            form.update(cx, |form, cx| form.add_name(part, window, cx));
        })
}

fn remove_button(
    form: &Entity<TagForm>,
    part: Part,
    at: usize,
    cx: &App,
) -> impl IntoElement + use<> {
    let now = form.read(cx);
    let (id, name) = match part {
        Part::AlbumArtist => ("tags.album_artist.remove", "Remove album artist"),
        _ => ("tags.artist.remove", "Remove artist"),
    };
    let form = form.clone();
    IconButton::new(format!("{id}:{at}"), IconName::Close, name)
        .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
        .track_focus(&now.rows(part)[at].remove)
        .disabled(now.saving)
        .on_press(move |_, window, cx| {
            form.update(cx, |form, cx| form.remove_name(part, at, at, window, cx));
        })
}

fn genres(form: &Entity<TagForm>, cx: &App) -> impl IntoElement + use<> {
    let now = form.read(cx);
    let form = form.clone();
    IconButton::new("tags.genres", IconName::ChevronDown, "Usual genres")
        .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
        .track_focus(&now.stops[3])
        .disabled(now.saving)
        .on_press(move |press, window, cx| {
            let entries = GENRES.iter().enumerate().map(|(at, genre)| {
                let form = form.clone();
                bex_ui::MenuItem::new(format!("tags.genre:{at}"), *genre)
                    .on_choose(move |_, cx| form.update(cx, |form, cx| form.set_genre(genre, cx)))
                    .into()
            });
            let options = MenuOptions {
                name: "Genre".into(),
                placement: Placement::Below(press.bounds),
                by_keyboard: window.last_input_was_keyboard(),
            };
            let entries = entries.collect();
            window.defer(cx, move |window, cx| {
                show_menu(entries, options, window, cx);
            });
        })
}

fn footer(
    form: &Entity<TagForm>,
    column: Bounds<Pixels>,
    save: std::rc::Rc<dyn Fn(&mut App)>,
    previews: Entity<crate::Previews>,
    theme: &Theme,
    cx: &App,
) -> impl IntoElement + use<> {
    let now = form.read(cx);
    let problem = now.problem.clone().map(|problem| {
        let previews = previews.clone();
        // The button is below the sentence and not in the bar, where a narrow pane leaves no room beside it.
        let close = close_button(&problem.programs).map(|name| {
            div().flex().child(
                Button::new("tags.close_program", name)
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
                "tags.problem",
                Severity::Critical,
                problem.says,
            ))
            .children(close)
    });
    let name: SharedString = if now.saving { "Saving…" } else { "Save" }.into();
    div()
        .flex_none()
        .px(column.left())
        .py(metrics::SPACE_M)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_M)
        .border_t_1()
        .border_color(theme.colors.divider_stroke_color_default)
        .children(problem)
        .child(
            div()
                .flex()
                .justify_end()
                .gap(metrics::SPACE_S)
                .child(
                    Button::new("tags.save", name)
                        .accent(true)
                        .shortcut(Some("Ctrl+S"))
                        .track_focus(&now.stops[4])
                        .disabled(!now.can_save(cx))
                        .on_press(move |_, _, cx| save(cx)),
                )
                .child(
                    Button::new("tags.cancel", "Cancel")
                        .track_focus(&now.stops[5])
                        .disabled(now.saving)
                        .on_press(move |_, _, cx| {
                            previews.update(cx, |previews, cx| previews.close_form(true, cx));
                        }),
                ),
        )
}
