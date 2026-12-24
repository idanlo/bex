//! Word documents and Markdown: text that flows into the width there is.

use std::{collections::HashMap, ops::Range, sync::Arc};

use bex_preview::{
    Bitmap,
    model::{Align, Block, Marker, Rich, RunStyle},
};
use bex_ui::{ActiveTheme as _, Scrollbar, Theme, ThemeMode, metrics};
use gpui::{
    AnyElement, App, Context, Font, FontStyle, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ListAlignment, ListState, ParentElement as _, Pixels, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, StrikethroughStyle, Styled as _, StyledText, TextRun,
    UnderlineStyle, Window, canvas, div, list, prelude::FluentBuilder as _, px,
};

use super::Stage;
use crate::previews::{Pic, Place};

/// Longer lines are hard to follow.
const WIDEST: Pixels = px(720.);

pub(super) struct BlocksView {
    pub list: ListState,
    blocks: Option<Arc<[Block]>>,
    zoom: f32,
    /// The pictures in the text, by the address of their pixels, which are kept so that no other gets it.
    pictures: HashMap<usize, (Arc<Bitmap>, Pic)>,
}

impl Default for BlocksView {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            blocks: None,
            zoom: 1.,
            pictures: HashMap::new(),
        }
    }
}

impl BlocksView {
    pub fn reset(&mut self, cx: &mut App) {
        for (_, picture) in std::mem::take(&mut self.pictures).into_values() {
            cx.drop_image(picture.image, None);
        }
        *self = Self::default();
    }
}

pub(super) fn text_of(blocks: &[Block]) -> String {
    fn add(blocks: &[Block], text: &mut String) {
        for block in blocks {
            if text.len() > 4_000 {
                return;
            }
            match block {
                Block::Heading(_, rich)
                | Block::Paragraph(rich)
                | Block::ListItem { text: rich, .. } => {
                    text.push_str(&rich.text);
                    text.push('\n');
                }
                Block::Quote(inside) => add(inside, text),
                Block::InItem { block, .. } => add(std::slice::from_ref(block), text),
                Block::Code(_, code) => text.push_str(code),
                Block::Table { rows, .. } => {
                    for row in rows {
                        for cell in row {
                            text.push_str(&cell.text);
                            text.push('\t');
                        }
                        text.push('\n');
                    }
                }
                _ => {}
            }
        }
    }
    let mut text = String::new();
    add(blocks, &mut text);
    text
}

pub(super) fn render(
    stage: &mut Stage,
    blocks: Arc<[Block]>,
    _: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let zoom = stage.zoom_now(cx);
    let view = &mut stage.blocks;
    let same = view
        .blocks
        .as_ref()
        .is_some_and(|old| Arc::ptr_eq(old, &blocks));
    if !same {
        let count = view.list.item_count();
        // Pictures arrive later, in a second list of the same blocks. The place in the text stays.
        if count == blocks.len() {
            view.list.remeasure();
        } else {
            view.list.reset(blocks.len());
        }
        view.blocks = Some(blocks.clone());
    }
    if view.zoom != zoom {
        view.zoom = zoom;
        view.list.remeasure();
    }
    let this = cx.entity().downgrade();
    let place = stage.place;
    let state = stage.blocks.list.clone();
    let count = blocks.len();
    let flow = list(state.clone(), move |at, _, cx| {
        let (Some(block), Some(this)) = (blocks.get(at), this.upgrade()) else {
            return div().into_any_element();
        };
        this.update(cx, |stage, cx| {
            let theme = cx.theme();
            let mut look = Look {
                theme: &theme,
                zoom,
                pictures: &mut stage.blocks.pictures,
            };
            let content = look.block(block, at);
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(match place {
                    Place::Pane => px(16.),
                    Place::QuickLook => px(40.),
                })
                .when(at == 0, |first| first.pt(px(16.)))
                .when(at + 1 == count, |last| last.pb(px(24.)))
                .child(div().w_full().max_w(WIDEST * zoom).child(content))
                .into_any_element()
        })
    })
    .size_full();
    div()
        .size_full()
        .child(flow)
        .child(ListBar::new(stage.id("scroll"), &state))
        .into_any_element()
}

/// The scroll bar of a `list`, which has no [`ScrollHandle`] of its own: one stands in for it.
#[derive(IntoElement)]
struct ListBar {
    id: SharedString,
    state: ListState,
}

impl ListBar {
    fn new(id: SharedString, state: &ListState) -> Self {
        Self {
            id,
            state: state.clone(),
        }
    }
}

impl gpui::RenderOnce for ListBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shared =
            window.use_keyed_state(self.id.clone(), cx, |_, _| (ScrollHandle::new(), px(0.)));
        let (handle, told) = shared.read(cx).clone();
        let state = self.state;
        // The layout may round the position by a part of a pixel.
        if (handle.offset().y - told).abs() >= px(1.) {
            // The bar was dragged.
            state.set_offset_from_scrollbar(handle.offset());
        }
        let hidden = state.max_offset_for_scrollbar().y;
        let mut now = state.scroll_px_offset_for_scrollbar();
        // After End the list says that all of it is above the edge. The layout would bring the handle back into its range,
        // and that would look like the bar being dragged to where the end was before the last blocks were measured.
        now.y = now.y.max(-hidden);
        handle.set_offset(now);
        shared.update(cx, |shared, _| shared.1 = now.y);
        let view = state.viewport_bounds().size.height;
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("bar-space")
                    .size_full()
                    .overflow_hidden()
                    .track_scroll(&handle)
                    .child(div().w(px(1.)).h(view + hidden)),
            )
            .child(Scrollbar::vertical(self.id, &handle))
    }
}

struct Look<'a> {
    theme: &'a Theme,
    zoom: f32,
    pictures: &'a mut HashMap<usize, (Arc<Bitmap>, Pic)>,
}

impl Look<'_> {
    fn scale(&self) -> f32 {
        self.zoom * self.theme.fonts.scale
    }

    fn block(&mut self, block: &Block, at: usize) -> AnyElement {
        let colors = &self.theme.colors;
        match block {
            Block::Heading(level, rich) => {
                let size = match level {
                    0 | 1 => 26.,
                    2 => 20.,
                    3 => 17.,
                    _ => 14.,
                };
                let above = if at == 0 { 0. } else { 14. };
                div()
                    .pt(px(above) * self.zoom)
                    .pb(px(6.) * self.zoom)
                    .child(self.rich(rich, size, FontWeight::SEMIBOLD))
                    .into_any_element()
            }
            Block::Paragraph(rich) => div()
                .pb(px(8.) * self.zoom)
                .child(self.rich(rich, 14., FontWeight::NORMAL))
                .into_any_element(),
            Block::ListItem {
                depth,
                marker,
                text,
            } => {
                let sign: SharedString = match marker {
                    Marker::Bullet => {
                        ["\u{2022}", "\u{25E6}", "\u{25AA}"][usize::from(*depth) % 3].into()
                    }
                    Marker::Number(number) => number.to_string().into(),
                    Marker::Task(true) => "\u{2611}".into(),
                    Marker::Task(false) => "\u{2610}".into(),
                };
                let sign = Rich {
                    text: sign.to_string(),
                    ..Rich::default()
                };
                let sign = div()
                    .flex_none()
                    .min_w(px(20.) * self.zoom)
                    .child(self.rich(&sign, 14., FontWeight::NORMAL));
                let words =
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.rich(text, 14., FontWeight::NORMAL));
                let inset = px(20.) * f32::from((*depth).min(8)) * self.zoom;
                div()
                    .flex()
                    .when(text.rtl, |row| row.flex_row_reverse().pr(inset))
                    .when(!text.rtl, |row| row.pl(inset))
                    .gap(px(4.) * self.zoom)
                    .pb(px(4.) * self.zoom)
                    .child(sign)
                    .child(words)
                    .into_any_element()
            }
            Block::InItem { depth, block } => div()
                .pl(px(20.) * (f32::from((*depth).min(8)) + 1.2) * self.zoom)
                .child(self.block(block, at + 1))
                .into_any_element(),
            Block::Quote(blocks) => div()
                .mb(px(8.) * self.zoom)
                .pl(px(12.) * self.zoom)
                .border_l_2()
                .border_color(colors.control_strong_stroke_color_default)
                .text_color(colors.text_fill_color_secondary)
                .children(
                    blocks
                        .iter()
                        .map(|block| self.block(block, at + 1))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
            Block::Code(_, code) => {
                let size = px(13.) * self.scale();
                div()
                    .mb(px(8.) * self.zoom)
                    .p(px(10.) * self.zoom)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .bg(colors.subtle_fill_color_secondary)
                    .font(self.theme.fonts.mono.clone())
                    .text_size(size)
                    .line_height((size * 1.4).round())
                    .text_color(colors.text_fill_color_primary)
                    .overflow_hidden()
                    .child(code.trim_end().replace('\t', "    "))
                    .into_any_element()
            }
            Block::Table {
                rows,
                header_rows,
                rtl,
            } => self.table(rows, *header_rows, *rtl),
            Block::Picture { bitmap, size, .. } => {
                // Points of the page: 96 of the screen are 72 of them.
                let wide = px(size.0 * 4. / 3.) * self.zoom;
                self.picture(bitmap, wide, size.0 / size.1.max(0.1))
            }
            Block::PictureSpace(size) => div()
                .mb(px(8.) * self.zoom)
                .max_w_full()
                .w(px(size.0 * 4. / 3.) * self.zoom)
                .h(px(size.1 * 4. / 3.) * self.zoom)
                .bg(colors.subtle_fill_color_secondary)
                .into_any_element(),
            Block::PictureFile { alt, path } => {
                self.missing(if alt.is_empty() { path } else { alt })
            }
            Block::PictureMissing(reason) => self.missing(reason),
            Block::Rule => div()
                .my(px(12.) * self.zoom)
                .h(px(1.))
                .bg(colors.divider_stroke_color_default)
                .into_any_element(),
            Block::PageBreak => div()
                .my(px(16.) * self.zoom)
                .border_t_1()
                .border_dashed()
                .border_color(colors.control_strong_stroke_color_default)
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    fn missing(&self, text: &str) -> AnyElement {
        let colors = &self.theme.colors;
        div()
            .mb(px(8.) * self.zoom)
            .px(px(12.))
            .py(px(8.))
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .text_size(px(12.) * self.scale())
            .text_color(colors.text_fill_color_secondary)
            .child(format!("Picture: {text}"))
            .into_any_element()
    }

    fn picture(&mut self, bitmap: &Arc<Bitmap>, wide: Pixels, shape: f32) -> AnyElement {
        let picture = self
            .pictures
            .entry(Arc::as_ptr(bitmap) as usize)
            .or_insert_with(|| (bitmap.clone(), Pic::new(Bitmap::clone(bitmap))))
            .1
            .image
            .clone();
        div()
            .mb(px(8.) * self.zoom)
            .w(wide)
            .max_w_full()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let at = window.pixel_snap_bounds(bounds);
                        window
                            .paint_image(at, at, Default::default(), picture.clone(), 0, false)
                            .ok();
                    },
                )
                .w_full()
                .aspect_ratio(shape.clamp(0.02, 50.)),
            )
            .into_any_element()
    }

    fn table(&self, rows: &[Vec<Rich>], header_rows: u8, rtl: bool) -> AnyElement {
        let colors = &self.theme.colors;
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        // Shared out by how much is in them, so that a column of numbers does not get as much as one of sentences.
        let weights: Vec<f32> = (0..columns)
            .map(|column| {
                let longest = rows
                    .iter()
                    .take(60)
                    .filter_map(|row| row.get(column))
                    .map(|cell| cell.text.chars().count());
                (longest.max().unwrap_or(1) as f32).clamp(4., 40.)
            })
            .collect();
        let edge = colors.control_stroke_color_default;
        div()
            .mb(px(12.) * self.zoom)
            .w_full()
            .border_t_1()
            .border_l_1()
            .border_color(edge)
            .children(rows.iter().enumerate().map(|(number, row)| {
                let head = number < usize::from(header_rows);
                div()
                    .flex()
                    .when(rtl, |row| row.flex_row_reverse())
                    .when(head, |row| row.bg(colors.subtle_fill_color_secondary))
                    .children(weights.iter().enumerate().map(|(column, weight)| {
                        let mut cell = div()
                            .flex_basis(px(0.))
                            .min_w_0()
                            .border_r_1()
                            .border_b_1()
                            .border_color(edge)
                            .px(px(6.) * self.zoom)
                            .py(px(4.) * self.zoom)
                            .overflow_hidden();
                        cell.style().flex_grow = Some(*weight);
                        let strength = if head {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        };
                        cell.children(row.get(column).map(|text| self.rich(text, 13., strength)))
                    }))
            }))
            .into_any_element()
    }

    fn rich(&self, rich: &Rich, size: f32, weight: FontWeight) -> AnyElement {
        let size = px(size) * self.scale();
        let runs = self.runs(&rich.text, &rich.runs, weight);
        let to_right = match rich.align {
            Align::End => !rich.rtl,
            Align::Start | Align::Justify => rich.rtl,
            Align::Center => false,
        };
        let text = if rich.text.is_empty() {
            " ".to_owned()
        } else {
            rich.text.clone()
        };
        div()
            .w_full()
            .text_size(size)
            .line_height((size * 1.45).round())
            .when(to_right, |text| text.text_right())
            .when(rich.align == Align::Center, |text| text.text_center())
            .child(match runs {
                Some(runs) if !rich.text.is_empty() => {
                    StyledText::new(text).with_runs(runs).into_any_element()
                }
                _ => div().font(self.font(weight)).child(text).into_any_element(),
            })
            .into_any_element()
    }

    fn font(&self, weight: FontWeight) -> Font {
        let mut font = self.theme.fonts.text.clone();
        font.weight = weight;
        font
    }

    /// The styles as GPUI wants them: without gaps, on whole letters. `None` if they do not fit the text.
    fn runs(
        &self,
        text: &str,
        runs: &[(Range<u32>, RunStyle)],
        weight: FontWeight,
    ) -> Option<Vec<TextRun>> {
        let mut out = Vec::with_capacity(runs.len() * 2 + 1);
        let plain = RunStyle::default();
        let mut at = 0;
        for (range, style) in runs {
            let (start, end) = (range.start as usize, range.end as usize);
            if start < at || end > text.len() || start >= end {
                continue;
            }
            if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                return None;
            }
            if start > at {
                out.push(self.run(start - at, &plain, weight));
            }
            out.push(self.run(end - start, style, weight));
            at = end;
        }
        if at < text.len() {
            out.push(self.run(text.len() - at, &plain, weight));
        }
        Some(out)
    }

    fn run(&self, len: usize, style: &RunStyle, weight: FontWeight) -> TextRun {
        let colors = &self.theme.colors;
        let mut font = if style.code {
            self.theme.fonts.mono.clone()
        } else {
            self.font(weight)
        };
        if style.bold {
            font.weight = FontWeight::BOLD;
        }
        if style.italic {
            font.style = FontStyle::Italic;
        }
        let color = match (&style.link, style.color) {
            (Some(_), _) => colors.accent_text_fill_color_primary,
            (None, Some(color)) => {
                readable(color, self.theme.mode).unwrap_or(colors.text_fill_color_primary)
            }
            (None, None) => colors.text_fill_color_primary,
        };
        TextRun {
            len,
            font,
            color,
            background_color: style.code.then_some(colors.subtle_fill_color_secondary),
            underline: (style.underline || style.link.is_some()).then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: style.strike.then(|| StrikethroughStyle {
                thickness: px(1.),
                color: Some(color),
            }),
        }
    }
}

/// A colour of the document, unless it was made for white paper and nobody could read it here.
fn readable([r, g, b]: [u8; 3], mode: ThemeMode) -> Option<Hsla> {
    let light = (f32::from(r) * 0.3 + f32::from(g) * 0.59 + f32::from(b) * 0.11) / 255.;
    let fits = match mode {
        ThemeMode::Light => light < 0.65,
        ThemeMode::Dark => light > 0.4,
    };
    let value = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    fits.then(|| gpui::rgb(value).into())
}

#[cfg(test)]
mod tests {
    use bex_ui::ThemeChoice;
    use gpui::{Render, TestAppContext};

    use super::*;

    struct Document(ListState);

    impl Render for Document {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(300.))
                .h(px(400.))
                .child(
                    list(self.0.clone(), |_, _, _| {
                        div().h(px(90.)).into_any_element()
                    })
                    .size_full(),
                )
                .child(ListBar::new("bar".into(), &self.0))
        }
    }

    #[gpui::test]
    fn end_goes_to_the_end_and_stays_there(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        // Blocks far below are not measured until they come near.
        let list = ListState::new(100, ListAlignment::Top, px(100.));
        let state = list.clone();
        let (document, mut cx) = cx.add_window_view(|_, _| Document(state));
        let mut top_after = |act: &dyn Fn()| {
            act();
            // The bar takes part in the second picture.
            for _ in 0..3 {
                document.update(&mut cx, |_, cx| cx.notify());
                cx.run_until_parked_with_frame();
            }
            list.logical_scroll_top()
        };
        let top = top_after(&|| list.scroll_by(px(360.)));
        assert_eq!((top.item_ix, top.offset_in_item), (4, px(0.)));
        // 400 of 9,000 pixels are visible: four blocks and 40 pixels of the one before.
        let top = top_after(&|| list.scroll_to_end());
        assert_eq!((top.item_ix, top.offset_in_item), (95, px(50.)));
        let top = top_after(&|| list.scroll_to(Default::default()));
        assert_eq!((top.item_ix, top.offset_in_item), (0, px(0.)));
    }
}
