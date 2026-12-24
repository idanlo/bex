//! One picture, as large as fits and never larger than it is.

use bex_preview::pipeline::{Picture, State};
use bex_ui::{ActiveTheme as _, Scrollbar, ThemeMode};
use gpui::{
    AnyElement, Bounds, Context, Corners, InteractiveElement as _, IntoElement, ParentElement as _,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, Window, canvas, checkerboard, div,
    px, rgb, size,
};

use super::Stage;
use crate::previews::Pic;

/// Thumbnails that come from Windows are at most this large. They stand for a picture that is larger.
const THUMBNAIL: u32 = 512;

#[derive(Default)]
pub(super) struct PictureView {
    pub scroll: ScrollHandle,
    /// The size of the picture in the file, once it turned out to be smaller than the space for it.
    own_size: Option<(u32, u32)>,
}

pub(super) fn render(
    stage: &mut Stage,
    picture: Picture<Pic>,
    state: State,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let scale = window.scale_factor();
    let place = stage.place;
    let space = stage.previews.read(cx).box_of(place);
    let zoom = stage.zoom_now(cx);
    let (w, h) = (picture.size.0 as f32, picture.size.1 as f32);
    // In the other view's size, or in the size before a resize: that says nothing about the file.
    if state == State::Ready && stage.leads(cx) && w < f32::from(space.0) && h < f32::from(space.1)
    {
        stage.picture.own_size = Some(picture.size);
    }
    let fit = (f32::from(space.0) / w).min(f32::from(space.1) / h);
    let most = match stage.picture.own_size {
        Some((own, _)) => own as f32 / w,
        // Something small that is all there is so far is stretched, or the picture would grow a moment later. An icon
        // is no thumbnail: it stays as it is.
        None if picture.size.0.max(picture.size.1) < 96 => 1.,
        None if state == State::Ready || picture.size.0.max(picture.size.1) > THUMBNAIL => {
            fit.max(1.)
        }
        None => f32::INFINITY,
    };
    let shown = fit.min(most) * zoom;
    let on_screen = size(
        px((w * shown).round() / scale),
        px((h * shown).round() / scale),
    );
    let theme = cx.theme();
    let squares = match theme.mode {
        ThemeMode::Light => (rgb(0xFFFFFF), rgb(0xE6E6E6)),
        ThemeMode::Dark => (rgb(0x3A3A3A), rgb(0x2B2B2B)),
    };
    let image = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            // On whole pixels, and exactly as large as the picture: then no pixel of it is blended with the next.
            let at = Bounds {
                origin: window.pixel_snap_point(bounds.origin),
                size: on_screen,
            };
            if picture.image.clear {
                window.paint_quad(gpui::fill(at, squares.0));
                window.paint_quad(gpui::fill(at, checkerboard(squares.1, 8.)));
            }
            window
                .paint_image(
                    at,
                    at,
                    Corners::default(),
                    picture.image.image.clone(),
                    0,
                    false,
                )
                .ok();
        },
    )
    .flex_none()
    .w(on_screen.width)
    .h(on_screen.height);
    if zoom <= 1. {
        return div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(image)
            .into_any_element();
    }
    let scroll = &stage.picture.scroll;
    div()
        .size_full()
        .child(
            div()
                .id("picture")
                .size_full()
                .overflow_scroll()
                .track_scroll(scroll)
                .flex()
                .child(div().m_auto().flex_none().child(image)),
        )
        .child(Scrollbar::vertical(stage.id("scroll"), scroll))
        .child(Scrollbar::horizontal(stage.id("scroll_across"), scroll))
        .into_any_element()
}
