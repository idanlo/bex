//! A sound: its cover, what it is called, and the controls that play it. The form for its tags is in [`super::tags`].

use std::{sync::Arc, time::Duration};

use bex_preview::{model::CardReason, player::Trouble};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Elevation, FocusExt as _, Icon, IconButton, IconName, Label,
    SUBTITLE, Theme, ThemeMode, TooltipPlacement, TypeExt as _, metrics, motion, with_shortcut,
    wrapped_lines,
};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Context, Corners, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rgba, Role, SharedString,
    Size, StatefulInteractiveElement as _, Styled as _, Window, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::FluentBuilder as _, px, size,
};

use super::{Stage, tags};
use crate::{
    forms::Editable,
    playback::{Playback, clock, spoken, volume},
    previews::Pic,
    slider::Slider,
    sounds::{Art, SoundNow},
    words,
};

/// From this width on the cover is beside the text.
const WIDE: Pixels = px(560.);
/// The largest side of the cover.
pub(crate) const COVER: Pixels = px(360.);
const LEAST_COVER: Pixels = px(96.);
const PLAY: Pixels = px(40.);
/// How long one cover takes to become the next.
const CROSS_FADE: Duration = motion::DURATION_DIALOG_IN;
/// One press of an arrow on the volume.
const VOLUME_STEP: f32 = 0.05;

#[derive(Default)]
pub(super) struct SoundView {
    /// What was drawn last, and what fades away over it.
    shown: Option<Look>,
    leaving: Option<Look>,
    /// Counts the covers, so that each fades once.
    turns: u64,
    /// Where the cover was drawn last, and whether that was in the form.
    cover: Option<(Bounds<Pixels>, bool)>,
    /// Where it came from when the form was opened or closed, and how often that was.
    from: Option<Bounds<Pixels>>,
    moves: u64,
    pub stops: Option<Stops>,
}

/// The places for the keyboard that have keys of their own.
#[derive(Clone)]
pub(super) struct Stops {
    pub seek: FocusHandle,
    pub volume: FocusHandle,
}

#[derive(Clone)]
struct Look {
    generation: u64,
    art: Option<Art>,
    follows: bool,
    tint: Option<[u8; 3]>,
}

/// A key that the player knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlayerKey {
    Toggle,
    Back,
    On,
    Start,
    Mute,
}

impl Stage {
    /// A key while the pane or something in it has the keyboard. False if it is for the control that has it.
    pub(crate) fn player_key(
        &mut self,
        key: PlayerKey,
        pane: &FocusHandle,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let stops = self.sound.stops.clone();
        let on = |stop: fn(&Stops) -> &FocusHandle| {
            stops
                .as_ref()
                .is_some_and(|stops| stop(stops).is_focused(window))
        };
        let on_volume = on(|stops| &stops.volume);
        if on_volume && matches!(key, PlayerKey::Back | PlayerKey::On) {
            let step = if key == PlayerKey::On {
                VOLUME_STEP
            } else {
                -VOLUME_STEP
            };
            self.previews
                .read(cx)
                .sounds
                .playback
                .clone()
                .update(cx, |playback, cx| {
                    playback.set_volume(volume(cx).0 + step, false, cx);
                });
            return true;
        }
        if key == PlayerKey::Toggle {
            // Space on a button presses that button.
            if !pane.is_focused(window) && !on_volume && !on(|stops| &stops.seek) {
                return false;
            }
            return self
                .previews
                .update(cx, |previews, cx| previews.toggle_sound(cx));
        }
        let Some(sound) = self.previews.read(cx).sound() else {
            return false;
        };
        let playback = self.previews.read(cx).sounds.playback.clone();
        playback.update(cx, |playback, cx| match key {
            PlayerKey::Start => playback.seek(Duration::ZERO, &sound.info, cx),
            PlayerKey::Mute => {
                let (loud, muted) = volume(cx);
                playback.set_volume(loud, !muted, cx);
            }
            _ => playback.jump(key == PlayerKey::On, &sound.info, cx),
        });
        true
    }

    /// The automation id of a part. The pane behind Quick Look shows the same player, and is not the one that is meant.
    pub(super) fn part(&self, id: &str, cx: &App) -> SharedString {
        match self.leads(cx) {
            true => id.to_owned().into(),
            false => format!("behind.{id}").into(),
        }
    }
}

pub(super) fn render(
    stage: &mut Stage,
    sound: SoundNow,
    room: Size<Pixels>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    let leads = stage.leads(cx);
    let form = stage
        .previews
        .read(cx)
        .tags_form()
        .filter(|_| leads)
        .cloned();
    if leads {
        let side = super::device(COVER, window.scale_factor());
        stage.previews.update(cx, |previews, _| {
            if let Some(session) = previews.session() {
                session.set_cover(side);
            }
        });
    }
    turn(stage, &sound, cx);
    let art = match &form {
        // The picture that was chosen, or none.
        Some(form) => form.read(cx).art(sound.cover.clone()),
        None => sound.cover.clone(),
    };
    let plan = match &form {
        Some(_) => Plan::of_form(room),
        None => Plan::of_player(&sound, stage, room, &theme, window, cx),
    };
    let in_form = form.is_some();
    match stage.sound.cover {
        Some((at, was)) if was != in_form => {
            stage.sound.from = (!cx.reduce_motion()).then_some(at);
            stage.sound.moves += 1;
        }
        _ => {}
    }
    stage.sound.cover = Some((plan.cover, in_form));
    let cover = cover(
        stage,
        art,
        sound.cover_follows && !in_form,
        plan.cover,
        &theme,
    );
    let washes = washes(stage, &plan, &theme, cx);
    if let Some(form) = form {
        return tags::render(stage, form, cover, washes, room, window, cx);
    }
    let content = div()
        .relative()
        .w_full()
        .h(plan.height.max(room.height))
        .children(washes)
        .child(cover)
        .child(texts(stage, &sound, &plan, &theme, cx))
        .child(controls(stage, &sound, &plan, &theme, cx))
        .children(pencil(stage, cx));
    div()
        .id(stage.id("player"))
        .size_full()
        .overflow_y_scroll()
        .child(content)
        .into_any_element()
}

// --- Where everything is ---

/// The places of the parts, worked out from the room: the cover moves between two of these.
struct Plan {
    cover: Bounds<Pixels>,
    text: Bounds<Pixels>,
    controls: Bounds<Pixels>,
    /// How far down the wash goes.
    wash: Pixels,
    height: Pixels,
}

impl Plan {
    fn of_player(
        sound: &SoundNow,
        stage: &Stage,
        room: Size<Pixels>,
        theme: &Theme,
        window: &Window,
        cx: &App,
    ) -> Self {
        let scale = theme.fonts.scale;
        let title: SharedString = title(sound, stage, cx);
        let lines = |width: Pixels| {
            let style = SUBTITLE.scaled(scale);
            wrapped_lines(&title, &theme.fonts.display, style, width, window).min(2)
        };
        let text = |width: Pixels| {
            // The line of the album has its place even without one, so that the cover stays where it is from one track to
            // the next.
            px(28.) * scale * lines(width) as f32 + metrics::SPACE_XS + px(20.) * scale * 2.
        };
        let controls = metrics::SPACE_XL + px(16.) * scale + metrics::SPACE_S + PLAY;
        if room.width >= WIDE {
            // At first there is just enough for the volume, and later for more air.
            let (gap, edge) = match room.width < px(720.) {
                true => (metrics::SPACE_XL, metrics::SPACE_XL),
                false => (px(32.), px(40.)),
            };
            let side = COVER
                .min(room.height - metrics::SPACE_XL * 2.)
                .min((room.width - gap) * 0.42)
                .max(LEAST_COVER);
            let width = (room.width - side - gap - edge * 2.).min(px(420.));
            let text = text(width);
            let high = side.max(text + metrics::SPACE_L + controls);
            let left = (room.width - side - gap - width) / 2.;
            let top = ((room.height - high) / 2.).max(metrics::SPACE_L);
            let column = left + side + gap;
            return Self {
                cover: Bounds::new(point(left, top), size(side, side)),
                text: Bounds::new(point(column, top), size(width, text)),
                controls: Bounds::new(point(column, top + high - controls), size(width, controls)),
                wash: top + high - controls,
                height: top + high + metrics::SPACE_L,
            };
        }
        let top = metrics::SPACE_XS + metrics::ICON_BUTTON_SIZE + metrics::SPACE_XS;
        let widest = (room.width - metrics::SPACE_L * 2.)
            .min(COVER)
            .max(px(160.));
        let rest = metrics::SPACE_L + text(widest) + metrics::SPACE_M + controls + metrics::SPACE_L;
        let side = (room.height - top - rest).clamp(LEAST_COVER, widest);
        // With little height the cover is small, and a column as narrow as that has no room for the controls.
        let width = side.max(widest.min(px(280.)));
        let text = text(width);
        let left = (room.width - width) / 2.;
        let text_top = top + side + metrics::SPACE_L;
        let controls_top = text_top + text + metrics::SPACE_M;
        Self {
            cover: Bounds::new(point(left, top), size(side, side)),
            text: Bounds::new(point(left, text_top), size(width, text)),
            controls: Bounds::new(point(left, controls_top), size(width, controls)),
            wash: controls_top,
            height: controls_top + controls + metrics::SPACE_L,
        }
    }

    fn of_form(room: Size<Pixels>) -> Self {
        let (column, side) = tags::head(room);
        Self {
            cover: Bounds::new(column.origin, size(side, side)),
            text: Bounds::default(),
            controls: Bounds::default(),
            wash: column.top() + side + metrics::SPACE_XL,
            height: room.height,
        }
    }
}

fn placed(at: Bounds<Pixels>) -> gpui::Div {
    div()
        .absolute()
        .left(at.left())
        .top(at.top())
        .w(at.size.width)
        .h(at.size.height)
}

// --- The cover and its colour ---

/// Keeps what was drawn until now while the next one fades in.
fn turn(stage: &mut Stage, sound: &SoundNow, cx: &mut Context<Stage>) {
    let look = Look {
        generation: stage.previews.read(cx).generation(),
        art: sound.cover.clone(),
        follows: sound.cover_follows,
        tint: sound.tint,
    };
    let view = &mut stage.sound;
    let before = view.shown.replace(look.clone());
    let Some(before) = before.filter(|it| it.generation != look.generation) else {
        return;
    };
    view.from = None; // it didn't come from the form
    view.turns += 1;
    let gone = view.leaving.take();
    let number = view.turns;
    if !cx.reduce_motion() {
        view.leaving = Some(before);
        cx.spawn(async move |stage, cx| {
            cx.background_executor().timer(CROSS_FADE).await;
            stage
                .update(cx, |stage, cx| {
                    if stage.sound.turns == number {
                        let gone = stage.sound.leaving.take();
                        stage.sound.drop_unused(gone, cx);
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }
    stage.sound.drop_unused(gone, cx);
}

impl SoundView {
    /// The session has given it back while it was still drawn here, which put it on the graphics card once more.
    fn drop_unused(&self, gone: Option<Look>, cx: &mut Context<Stage>) {
        let Some(art) = gone.and_then(|look| look.art) else {
            return;
        };
        let used = self.shown.as_ref().and_then(|look| look.art.as_ref());
        if !used.is_some_and(|used| Arc::ptr_eq(&used.image.image, &art.image.image)) {
            cx.drop_image(art.image.image, None);
        }
    }

    pub fn moves(&self) -> u64 {
        self.moves
    }

    /// No sound is shown any more.
    pub fn clear(&mut self, cx: &mut Context<Stage>) {
        let gone = self.leaving.take();
        self.shown = None;
        self.drop_unused(gone, cx);
        let turns = self.turns + 1;
        *self = Self {
            turns,
            moves: self.moves,
            stops: self.stops.take(),
            ..Self::default()
        };
    }
}

fn cover(
    stage: &Stage,
    art: Option<Art>,
    follows: bool,
    at: Bounds<Pixels>,
    theme: &Theme,
) -> AnyElement {
    let radius = metrics::OVERLAY_CORNER_RADIUS;
    let view = &stage.sound;
    let is_picture = art.is_some();
    let art = div()
        .size_full()
        .relative()
        .child(picture(art, follows, theme))
        .children(view.leaving.as_ref().map(|look| {
            motion::fade_out(
                ("cover-leaves", view.turns),
                CROSS_FADE,
                Vec::new(),
                div()
                    .absolute()
                    .inset_0()
                    .child(picture(look.art.clone(), look.follows, theme)),
            )
        }));
    let frame = placed(at)
        .rounded(radius)
        .when(is_picture, |frame| {
            frame.shadow(Elevation::Flyout.shadows(theme.mode))
        })
        .child(art);
    match view.from {
        None => frame.into_any_element(),
        Some(from) => frame
            .with_animation(
                ("cover-moves", view.moves),
                Animation::new(motion::DURATION_DRILL).with_easing(motion::ease_out),
                move |frame, t| {
                    let way = |from: Pixels, to: Pixels| from + (to - from) * t;
                    frame
                        .left(way(from.left(), at.left()))
                        .top(way(from.top(), at.top()))
                        .w(way(from.size.width, at.size.width))
                        .h(way(from.size.height, at.size.height))
                },
            )
            .into_any_element(),
    }
}

/// The picture fills the square, and what is too much of it is cut off at both sides alike.
fn picture(art: Option<Art>, follows: bool, theme: &Theme) -> AnyElement {
    let colors = &theme.colors;
    let radius = metrics::OVERLAY_CORNER_RADIUS;
    let ground = colors.solid_background_fill_color_tertiary;
    let square = div().size_full().rounded(radius);
    let Some(art) = art else {
        let glyph = canvas(|_, _, _| {}, {
            let font = theme.fonts.clone();
            let color = colors.text_fill_color_tertiary;
            move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
                // Drawn by hand, because its size follows the square, also while that moves.
                let side = (bounds.size.width / 3.).round();
                let text = IconName::Music.text(&font);
                let run = gpui::TextRun {
                    len: text.len(),
                    font: font.icons.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(text, side, &[run], None);
                let at = bounds.center() - point(line.width() / 2., side / 2.);
                line.paint(at, side, gpui::TextAlign::Left, None, window, cx)
                    .ok();
            }
        })
        .size_full();
        return square
            .bg(ground)
            .child(
                square_fill(colors.subtle_fill_color_secondary)
                    .when(!follows, |fill| fill.child(glyph)),
            )
            .into_any_element();
    };
    let (w, h) = (art.size.0.max(1) as f32, art.size.1.max(1) as f32);
    let Pic { image, clear } = art.image;
    square
        .when(clear, |square| square.bg(ground))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let bounds = window.pixel_snap_bounds(bounds);
                    let scale = (bounds.size.width / w).max(bounds.size.height / h);
                    let whole = Bounds::centered_at(bounds.center(), size(scale * w, scale * h));
                    let corners = Corners::all(radius);
                    window
                        .paint_image(bounds, whole, corners, image.clone(), 0, false)
                        .ok();
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn square_fill(color: Hsla) -> gpui::Div {
    div()
        .size_full()
        .rounded(metrics::OVERLAY_CORNER_RADIUS)
        .bg(color)
}

fn washes(stage: &Stage, plan: &Plan, theme: &Theme, cx: &App) -> Vec<AnyElement> {
    let view = &stage.sound;
    let wash = |tint: Option<[u8; 3]>| {
        tint.map(|tint| {
            let color = wash_color(tint, theme);
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(plan.wash)
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(color, 0.),
                    linear_color_stop(color.opacity(0.), 1.),
                ))
        })
    };
    let now = wash(view.shown.as_ref().and_then(|look| look.tint));
    let before = wash(view.leaving.as_ref().and_then(|look| look.tint));
    let fades = view.leaving.is_some() && !cx.reduce_motion();
    let now = now.map(|now| match fades {
        true => motion::fade_in_place(("wash-comes", view.turns), CROSS_FADE, Vec::new(), now),
        false => now.into_any_element(),
    });
    let before =
        before.map(|it| motion::fade_out(("wash-leaves", view.turns), CROSS_FADE, Vec::new(), it));
    now.into_iter().chain(before).collect()
}

/// The cover's colour, as strong as the text on it can bear.
fn wash_color(tint: [u8; 3], theme: &Theme) -> Hsla {
    let [r, g, b] = tint.map(|part| f32::from(part) / 255.);
    let tint = Rgba { r, g, b, a: 1. };
    let ground = Rgba::from(theme.colors.solid_background_fill_color_base);
    let text = Rgba::from(theme.colors.text_fill_color_secondary);
    Hsla::from(tint).opacity(strength(tint, ground, text, theme.mode))
}

/// How much of the colour is mixed in: 14 percent in light and 20 in dark, or less until the text has 4.5:1.
fn strength(tint: Rgba, ground: Rgba, text: Rgba, mode: ThemeMode) -> f32 {
    let most = match mode {
        ThemeMode::Light => 14,
        ThemeMode::Dark => 20,
    };
    let over = |below: Rgba, above: Rgba, a: f32| Rgba {
        r: below.r + (above.r - below.r) * a,
        g: below.g + (above.g - below.g) * a,
        b: below.b + (above.b - below.b) * a,
        a: 1.,
    };
    let steps = (0..=most).rev().map(|percent| percent as f32 / 100.);
    steps
        .into_iter()
        .find(|part| {
            let washed = over(ground, tint, *part);
            contrast(washed, over(washed, text, text.a)) >= 4.5
        })
        .unwrap_or(0.)
}

/// The contrast of two opaque colours, as WCAG has it.
fn contrast(a: Rgba, b: Rgba) -> f32 {
    let light = |color: Rgba| {
        let part = |c: f32| match c <= 0.04045 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

// --- What it is called ---

fn title(sound: &SoundNow, stage: &Stage, cx: &App) -> SharedString {
    if let Some(title) = &sound.tags.title {
        return title.clone().into();
    }
    let view = stage.previews.read(cx).view();
    let item = view.preview_of;
    item.map_or_else(SharedString::default, |item| {
        item.entry.name.display().to_string().into()
    })
}

/// "Album, 2019".
fn about(sound: &SoundNow) -> Option<SharedString> {
    let parts = [&sound.tags.album, &sound.tags.year];
    let parts: Vec<_> = parts.into_iter().flatten().map(String::as_str).collect();
    (!parts.is_empty()).then(|| parts.join(", ").into())
}

fn texts(stage: &Stage, sound: &SoundNow, plan: &Plan, theme: &Theme, cx: &App) -> AnyElement {
    let colors = &theme.colors;
    let title = title(sound, stage, cx);
    let artist: SharedString = match sound.tags.artists.as_slice() {
        [] => "Unknown artist".into(),
        artists => artists.join(", ").into(),
    };
    placed(plan.text)
        .flex()
        .flex_col()
        .child(
            div()
                .type_subtitle(&theme.fonts)
                .text_color(colors.text_fill_color_primary)
                .line_clamp(2)
                .text_ellipsis()
                .child(title.clone())
                .control(stage.part("player.title", cx), Role::Label, title),
        )
        .child(
            div()
                .mt(metrics::SPACE_XS)
                .type_body(&theme.fonts)
                .text_color(colors.text_fill_color_primary)
                .child(Label::new(artist.clone()))
                .control(stage.part("player.artist", cx), Role::Label, artist),
        )
        .children(about(sound).map(|about| {
            div()
                .type_body(&theme.fonts)
                .text_color(colors.text_fill_color_secondary)
                .child(Label::new(about.clone()))
                .control(stage.part("player.album", cx), Role::Label, about)
        }))
        .into_any_element()
}

fn pencil(stage: &Stage, cx: &mut Context<Stage>) -> Option<AnyElement> {
    let editable = stage.previews.read(cx).editable();
    if editable == Editable::Never {
        return None;
    }
    let previews = stage.previews.clone();
    let focus = previews.read(cx).forms.pencil(stage.place).clone();
    let mut button = IconButton::new(stage.part("player.edit", cx), IconName::Edit, "Edit tags")
        .track_focus(&focus)
        .tooltip_placement(TooltipPlacement::Below)
        .on_press(move |_, window, cx| {
            previews.update(cx, |previews, cx| previews.edit_tags(window, cx));
        });
    if let Editable::No(why) = editable {
        button = button.disabled(true).disabled_reason(Some(why));
    }
    let edge = metrics::SPACE_XS;
    Some(
        div()
            .absolute()
            .top(edge)
            .right(metrics::SPACE_S)
            .child(button)
            .into_any_element(),
    )
}

// --- The controls ---

fn controls(
    stage: &mut Stage,
    sound: &SoundNow,
    plan: &Plan,
    theme: &Theme,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let colors = &theme.colors;
    let stops = stage
        .sound
        .stops
        .get_or_insert_with(|| {
            let stop = || cx.focus_handle().tab_index(0).tab_stop(true);
            Stops {
                seek: stop(),
                volume: stop(),
            }
        })
        .clone();
    let previews = stage.previews.read(cx);
    let playback = previews.sounds.playback.clone();
    let (has_before, has_after) = previews.has_beside();
    let state = playback.read(cx);
    let info = &sound.info;
    let (at, length, plays) = (state.place(info), state.length(info), state.playing);
    let trouble = state.trouble(info).map(why);
    let says = match length {
        Some(length) => format!("{} of {}", spoken(at), spoken(length)),
        None => spoken(at),
    };
    let value = length.map_or(0., |length| {
        at.as_secs_f32() / length.as_secs_f32().max(0.001)
    });

    let seek = {
        let (playback, info) = (playback.clone(), info.clone());
        Slider::new(stage.part("player.seek", cx), "Position", value, says)
            .disabled(length.is_none())
            .track_focus(&stops.seek)
            .on_move(move |value, done, _, cx| {
                playback.update(cx, |playback, cx| {
                    let to = length.unwrap_or_default().mul_f32(value);
                    if done {
                        playback.seek(to, &info, cx);
                    } else {
                        playback.held = Some(to);
                        cx.notify();
                    }
                });
            })
    };
    let time = |id: &str, text: String, name: String| {
        div()
            .child(text)
            .control(stage.part(id, cx), Role::Label, name)
    };
    let left = length.map(|length| length.saturating_sub(at));
    let below = match trouble {
        Some(why) => div()
            .type_list(&theme.fonts)
            .text_color(colors.system_fill_color_critical)
            .child(Label::new(why.clone()))
            .control(stage.part("player.problem", cx), Role::Alert, why)
            .into_any_element(),
        None => div()
            .flex()
            .justify_between()
            .type_list(&theme.fonts)
            .tabular_digits()
            .text_color(colors.text_fill_color_secondary)
            .child(time(
                "player.elapsed",
                clock(at),
                format!("{} played", spoken(at)),
            ))
            .children(left.map(|left| {
                let name = format!("{} left", spoken(left));
                time("player.remaining", format!("-{}", clock(left)), name)
            }))
            .into_any_element(),
    };
    let step = |id: &str, icon, name: &'static str, by: isize, there: bool| {
        let previews = stage.previews.clone();
        IconButton::new(stage.part(id, cx), icon, name)
            .tooltip_placement(TooltipPlacement::Above)
            .disabled(!there)
            .on_press(move |_, _, cx| {
                previews.update(cx, |previews, cx| previews.step_sound(by, cx));
            })
    };
    let middle = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(metrics::SPACE_S)
        .child(step(
            "player.previous",
            IconName::Previous,
            "Previous track",
            -1,
            has_before,
        ))
        .child(play(stage, plays, theme, cx))
        .child(step(
            "player.next",
            IconName::Next,
            "Next track",
            1,
            has_after,
        ));
    placed(plan.controls)
        .flex()
        .flex_col()
        .child(seek)
        .child(div().h(px(16.) * theme.fonts.scale).child(below))
        .child(
            div()
                .relative()
                .mt(metrics::SPACE_S)
                .h(PLAY)
                .child(middle)
                .child(loudness(
                    stage,
                    &playback,
                    &stops,
                    plan.controls.size.width,
                    cx,
                )),
        )
        .into_any_element()
}

fn play(stage: &Stage, plays: bool, theme: &Theme, cx: &App) -> AnyElement {
    let colors = &theme.colors;
    let (icon, name) = match plays {
        true => (IconName::Pause, "Pause"),
        false => (IconName::Play, "Play"),
    };
    let id = stage.part("player.play", cx);
    let (hover, pressed) = (
        colors.accent_fill_color_secondary,
        colors.accent_fill_color_tertiary,
    );
    let previews = stage.previews.clone();
    let quick_look = stage.place == crate::previews::Place::QuickLook;
    let tip = with_shortcut(name, Some(if quick_look { "Space" } else { "K" }));
    use bex_ui::TooltipExt as _;
    div()
        .control(id.clone(), Role::Button, name)
        .flex_none()
        .size(PLAY)
        .rounded(PLAY / 2.)
        .flex()
        .items_center()
        .justify_center()
        .bg(colors.accent_fill_color_default)
        .text_color(colors.text_on_accent_fill_color_primary)
        .hover(|style| style.bg(hover))
        .active(|style| style.bg(pressed))
        .tab_index(0)
        .focus_ring(theme)
        .keep_focus_on_click()
        .tooltip_text(id, tip, TooltipPlacement::Above)
        .child(Icon::new(icon))
        .on_click(move |_, _, cx| {
            previews.update(cx, |previews, cx| previews.toggle_sound(cx));
        })
        .into_any_element()
}

/// Mute, and how loud. In a very narrow column only the button.
fn loudness(
    stage: &Stage,
    playback: &gpui::Entity<Playback>,
    stops: &Stops,
    column: Pixels,
    cx: &App,
) -> impl IntoElement + use<> {
    let (loud, muted) = volume(cx);
    let shown = if muted { 0. } else { loud };
    let percent = format!("{} percent", (shown * 100.).round());
    let (icon, name) = match shown > 0. {
        true => (IconName::Volume, "Mute"),
        false => (IconName::Mute, "Unmute"),
    };
    let (mute, slide) = (playback.clone(), playback.clone());
    // What is left beside the three buttons in the middle and this one.
    let room = ((column - px(120.)) / 2. - px(36.)).min(px(64.));
    div()
        .absolute()
        .right_0()
        .top_0()
        .h_full()
        .flex()
        .items_center()
        .child(
            IconButton::new(stage.part("player.mute", cx), icon, name)
                .shortcut((stage.place == crate::previews::Place::Pane).then_some("M"))
                .tooltip_placement(TooltipPlacement::Above)
                .on_press(move |_, _, cx| {
                    mute.update(cx, |playback, cx| {
                        // Pulled down to nothing, there is no volume to go back to.
                        let to = if shown == 0. && loud == 0. { 0.5 } else { loud };
                        playback.set_volume(to, shown > 0., cx);
                    });
                }),
        )
        .when(room >= px(32.), |row| {
            row.child(
                div().w(room).child(
                    Slider::new(stage.part("player.volume", cx), "Volume", shown, percent)
                        .track_focus(&stops.volume)
                        .on_move(move |value, _, _, cx| {
                            slide.update(cx, |playback, cx| playback.set_volume(value, false, cx));
                        }),
                ),
            )
        })
}

/// Why it doesn't play.
fn why(trouble: &Trouble) -> SharedString {
    match trouble {
        Trouble::Format => "Windows can't play this file.".into(),
        Trouble::NoDevice => "No speakers or headphones were found.".into(),
        Trouble::NoPlayer => "Windows needs the Media Feature Pack to play sound.".into(),
        Trouble::Reading(CardReason::ReadFailed(why)) => words::unreadable(*why, None),
        Trouble::Reading(_) => "This file can't be read.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(hex: u32) -> Rgba {
        gpui::rgba(hex)
    }

    #[test]
    fn the_text_on_the_wash_can_be_read() {
        let (light, dark) = (rgba(0xf3f3f3ff), rgba(0x202020ff));
        let (on_light, on_dark) = (rgba(0x0000009e), rgba(0xffffffc5));
        for tint in [
            0xff0000ff, 0x0000ffff, 0xffff00ff, 0x000000ff, 0xffffffff, 0x336699ff,
        ] {
            for (ground, text, mode, most) in [
                (light, on_light, ThemeMode::Light, 0.14),
                (dark, on_dark, ThemeMode::Dark, 0.20),
            ] {
                let part = strength(rgba(tint), ground, text, mode);
                assert!((0. ..=most).contains(&part), "{tint:x}: {part}");
            }
        }
        // A pale cover takes nothing from the contrast in light, and gets all of it.
        assert_eq!(
            strength(rgba(0xffffffff), light, on_light, ThemeMode::Light),
            0.14
        );
        // On a grey ground the text barely has its contrast, and a black cover may add little.
        let grey = rgba(0x909090ff);
        assert!(strength(rgba(0x000000ff), grey, on_light, ThemeMode::Light) < 0.14);
    }

    #[test]
    fn contrast_is_what_wcag_says() {
        assert!((contrast(rgba(0xffffffff), rgba(0x000000ff)) - 21.).abs() < 0.01);
        assert!((contrast(rgba(0xffffffff), rgba(0x767676ff)) - 4.54).abs() < 0.01);
    }
}
