//! Above the map: how full the drive is, what the scan is doing, and how much of it is what.

use std::sync::Arc;

use bex_platform::{Format, VolumeInfo};
use bex_scan::Category;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, Label, ProgressBar, Roving, TooltipExt as _,
    TooltipPlacement, TypeExt as _, metrics,
};
use bex_workbench::{
    actions::{MoveFirst, MoveLast, MoveLeft, MoveRight},
    context,
};
use gpui::{
    Bounds, Context, Corners, Entity, EventEmitter, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, canvas, div, fill, point, prelude::FluentBuilder as _, px, size,
};

use crate::{
    map::{FADED, colors_of},
    picture::Picture,
};

/// A square of the legend.
const SQUARE: Pixels = px(10.);
/// Between two parts of the bar.
const GAP: Pixels = px(2.);
/// Less than this part of what is in use isn't worth an entry in the legend.
const WORTH_NAMING: f64 = 0.01;

/// The texts, made by the tab whenever the scan has something new to say.
#[derive(Clone, Default, PartialEq)]
pub struct Words {
    /// "405 GB used, 71.4 GB free".
    pub headline: SharedString,
    /// "Scanned 1,284,906 files in 6.2 seconds at 9:51 AM."
    pub facts: SharedString,
    /// "3 folders couldn't be read." It opens the list of them.
    pub missing: Option<SharedString>,
    /// Why there is less on the map than the drive has in use. `None` before all of it was read once.
    pub not_on_the_map: Option<SharedString>,
    /// A scan is running.
    pub busy: bool,
    /// Room on the drive, when a whole drive is shown, and by what the files take of it.
    pub volume: Option<VolumeInfo>,
}

pub enum HeaderEvent {
    /// The person wants to know which folders couldn't be read.
    ShowUnreadable,
}

pub struct Header {
    picture: Entity<Picture>,
    format: Arc<dyn Format>,
    words: Words,
    legend: Roving,
}

impl EventEmitter<HeaderEvent> for Header {}

impl Header {
    pub fn new(picture: Entity<Picture>, format: Arc<dyn Format>, cx: &mut Context<Self>) -> Self {
        let mut shown = 0;
        cx.observe(&picture, move |_, picture, cx| {
            let version = picture.read(cx).version();
            if version != shown {
                shown = version;
                cx.notify();
            }
        })
        .detach();
        Self {
            picture,
            format,
            words: Words::default(),
            legend: Roving::new(),
        }
    }

    pub fn set_words(&mut self, words: Words, cx: &mut Context<Self>) {
        if self.words != words {
            self.words = words;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn words(&self) -> &Words {
        &self.words
    }

    /// Bytes in use that the map has nothing about, for a whole drive.
    fn unseen(&self, seen: u64) -> u64 {
        let used = self.words.volume.as_ref();
        used.map_or(0, |volume| {
            volume
                .total
                .saturating_sub(volume.free)
                .saturating_sub(seen)
        })
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let picture = self.picture.read(cx);
        let categories = picture.board().map(|board| &board.categories[..]);
        let mut seen = 0;
        let mut parts: Vec<(u64, Hsla)> = Vec::new();
        for (category, bytes, _) in categories.unwrap_or(&[]) {
            let (color, _) = colors_of(*category, &colors);
            let lit = picture.is_lit(*category);
            parts.push((*bytes, if lit { color } else { color.opacity(FADED) }));
            seen += bytes;
        }
        let track = colors.control_alt_fill_color_quarternary;
        if let Some(volume) = &self.words.volume {
            parts.push((self.unseen(seen), colors.bex_category_other.opacity(0.5)));
            parts.push((volume.free, track));
        } else if parts.is_empty() {
            parts.push((1, track));
        }
        parts.retain(|(bytes, _)| *bytes > 0);
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| paint_bar(bounds, &parts, window),
        )
        .w_full()
        .h(metrics::METER_HEIGHT_LARGE)
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.legend.step(delta, window, cx);
        cx.notify();
    }

    fn legend(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let picture = self.picture.read(cx);
        let only = picture.only();
        let categories = picture.board().map(|board| board.categories.clone());
        let categories = categories.unwrap_or_default();
        let seen = categories.iter().map(|(_, bytes, _)| bytes).sum();
        let unseen = self.unseen(seen);
        let used = seen + unseen;
        let ids = categories.iter().map(|(category, ..)| id_of(*category));
        self.legend.set_items(ids, window, cx);
        let square = |color: Hsla| {
            div()
                .flex_none()
                .size(SQUARE)
                .rounded(metrics::TILE_CORNER_RADIUS)
                .bg(color)
        };
        let entry = || {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(metrics::SPACE_S - px(2.))
                .h(metrics::SMALL_BUTTON_SIZE)
        };
        let entries = categories.into_iter().map(|(category, _, size)| {
            let lit = only.is_none_or(|only| only == category);
            let (color, _) = colors_of(category, &colors);
            entry()
                .control(
                    format!("storage.category:{}", id_of(category)),
                    Role::Button,
                    format!("{}, {size}", category.title()),
                )
                .aria_toggled((only == Some(category)).into())
                .when_some(self.legend.handle(id_of(category)), |entry, handle| {
                    entry.track_focus(&handle)
                })
                .px(metrics::SPACE_XS)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .hover(|entry| entry.bg(colors.subtle_fill_color_secondary))
                .active(|entry| entry.bg(colors.subtle_fill_color_tertiary))
                .when(only == Some(category), |entry| {
                    entry.bg(colors.subtle_fill_color_secondary)
                })
                .focus_ring(&theme)
                .keep_focus_on_click()
                .child(square(if lit { color } else { color.opacity(FADED) }))
                .child(
                    div()
                        .text_color(if lit {
                            colors.text_fill_color_primary
                        } else {
                            colors.text_fill_color_secondary
                        })
                        .child(category.title()),
                )
                .child(
                    div()
                        .tabular_digits()
                        .text_color(colors.text_fill_color_secondary)
                        .child(size),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.legend.set_current(id_of(category));
                    this.picture
                        .update(cx, |picture, cx| picture.toggle_category(category, cx));
                }))
        });
        let row = div()
            .control("storage.legend", Role::Toolbar, "Categories")
            .key_context(context::TOOLBAR)
            .on_action(cx.listener(|this, _: &MoveLeft, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &MoveRight, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &MoveFirst, window, cx| {
                this.step(isize::MIN / 2, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLast, window, cx| {
                this.step(isize::MAX / 2, window, cx);
            }))
            .flex()
            .flex_wrap()
            // So that the first square is below the start of the bar.
            .ml(-metrics::SPACE_XS)
            .gap_x(metrics::SPACE_S)
            .min_h(metrics::SMALL_BUTTON_SIZE)
            .type_list(&theme.fonts)
            .children(entries);
        let why = self.words.not_on_the_map.clone();
        if let Some(why) = why.filter(|_| unseen as f64 > used as f64 * WORTH_NAMING) {
            let size: SharedString = self.format.size(unseen).into();
            row.child(
                entry()
                    .control(
                        "storage.notshown",
                        Role::Label,
                        format!("Not on the map, {size}. {why}"),
                    )
                    .tooltip_text("storage.notshown", why, TooltipPlacement::Below)
                    .px(metrics::SPACE_XS)
                    .child(square(colors.bex_category_other.opacity(0.5)))
                    .child(
                        div()
                            .text_color(colors.text_fill_color_secondary)
                            .child("Not on the map"),
                    )
                    .child(
                        div()
                            .tabular_digits()
                            .text_color(colors.text_fill_color_secondary)
                            .child(size),
                    ),
            )
        } else {
            row
        }
    }

    fn missing(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let text = self.words.missing.clone()?;
        let theme = cx.theme();
        let colors = theme.colors;
        Some(
            div()
                .flex_none()
                .control("storage.missing", Role::Button, text.clone())
                .tab_index(0)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .focus_ring(&theme)
                .keep_focus_on_click()
                .text_color(colors.accent_text_fill_color_primary)
                .hover(|link| link.text_color(colors.accent_text_fill_color_tertiary))
                .child(text)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HeaderEvent::ShowUnreadable))),
        )
    }
}

/// The part of the automation id: `archives`.
fn id_of(category: Category) -> &'static str {
    match category {
        Category::Documents => "documents",
        Category::Pictures => "pictures",
        Category::Media => "media",
        Category::Archives => "archives",
        Category::Apps => "apps",
        Category::Code => "code",
        Category::Other => "other",
    }
}

/// One bar in several colours, round at its two ends.
fn paint_bar(bounds: Bounds<Pixels>, parts: &[(u64, Hsla)], window: &mut Window) {
    let whole: f64 = parts.iter().map(|(bytes, _)| *bytes as f64).sum();
    let room = bounds.size.width - GAP * parts.len().saturating_sub(1) as f32;
    if whole <= 0. || room <= px(0.) {
        return;
    }
    let scale = window.scale_factor();
    let snap = |x: Pixels| px((f32::from(x) * scale).round() / scale);
    let radius = bounds.size.height / 2.;
    let mut left = bounds.left();
    let last = parts.len() - 1;
    for (i, (bytes, color)) in parts.iter().enumerate() {
        let right = left + room * (*bytes as f64 / whole) as f32;
        // Something small is still to be seen, but nothing goes beyond the end.
        let from = snap(left).min(bounds.right() - px(1.));
        let to = snap(right).max(from + px(1.)).min(bounds.right());
        let part = Bounds::new(
            point(from, bounds.top()),
            size(to - from, bounds.size.height),
        );
        let round = |yes: bool| if yes { radius } else { px(0.) };
        window.paint_quad(fill(part, *color).corner_radii(Corners {
            top_left: round(i == 0),
            bottom_left: round(i == 0),
            top_right: round(i == last),
            bottom_right: round(i == last),
        }));
        left = right + GAP;
    }
}

impl Render for Header {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let words = self.words.clone();
        let legend = self.legend(window, cx);
        div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap_x(metrics::SPACE_L)
                    .child(
                        div()
                            .control("storage.summary", Role::Heading, words.headline.clone())
                            .min_w_0()
                            .type_subtitle(&theme.fonts)
                            .text_color(colors.text_fill_color_primary)
                            .child(Label::new(words.headline.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .gap_x(metrics::SPACE_XS)
                            .type_list(&theme.fonts)
                            .child(
                                div()
                                    .control("storage.facts", Role::Label, words.facts.clone())
                                    .tabular_digits()
                                    .text_color(colors.text_fill_color_secondary)
                                    .child(words.facts.clone()),
                            )
                            .children(self.missing(cx)),
                    ),
            )
            .child(self.bar(cx))
            .child(legend)
            .when(words.busy, |header| {
                header.child(
                    div()
                        .absolute()
                        .top(-metrics::SPACE_M)
                        .left_0()
                        .w_full()
                        .child(ProgressBar::waiting("storage.progress", "Scanning")),
                )
            })
    }
}
