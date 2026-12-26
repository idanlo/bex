//! One picture, as large as fits and never larger than it is.

use bex_preview::pipeline::{Picture, State};
use bex_ui::{ActiveTheme as _, ScrollPane, Scrollbar, ThemeMode};
use gpui::{
    AnyElement, Bounds, Context, Corners, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, ScrollHandle, Size, StatefulInteractiveElement as _, Styled as _, Window, canvas,
    checkerboard, div, px, rgb, size,
};

use super::{Stage, device};
use crate::previews::Pic;

/// Thumbnails that come from Windows are at most this large. They stand for a picture that is larger.
const THUMBNAIL: u32 = 512;

#[derive(Default)]
pub(super) struct PictureView {
    pub scroll: ScrollHandle,
    /// The longer side of the picture in the file. What is decoded is as large as the space for it, or as the space in
    /// the other view, so that says nothing.
    own_side: Option<f32>,
}

/// Of "1800 × 1200", 1800. The two may be the other way round in a photo that lies on its side.
fn longer_side(size: &str) -> Option<f32> {
    let sides = size.split('×').map(|side| side.trim().parse::<f32>().ok());
    sides.flatten().reduce(f32::max)
}

pub(super) fn render(
    stage: &mut Stage,
    picture: Picture<Pic>,
    state: State,
    room: Size<Pixels>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let scale = window.scale_factor();
    // The facts below take their part of what it was made for. A high picture is drawn smaller then, not decoded again.
    let space = stage.previews.read(cx).box_of(stage.place);
    let space = (
        space.0.min(device(room.width, scale)),
        space.1.min(device(room.height, scale)),
    );
    let zoom = stage.zoom_now(cx);
    let (w, h) = (picture.size.0 as f32, picture.size.1 as f32);
    // The facts of the next item come before its picture.
    if state != State::Previous {
        let facts = stage.previews.read(cx).view().facts;
        let size = facts.iter().find(|(name, _)| name.as_ref() == "Dimensions");
        stage.picture.own_side = size.and_then(|(_, size)| longer_side(size));
    }
    let fit = (f32::from(space.0) / w).min(f32::from(space.1) / h);
    let most = match stage.picture.own_side {
        Some(own) => (own / w.max(h)).max(1.),
        // Something small that is all there is so far is stretched, or the picture would grow a moment later. An icon
        // is no thumbnail: it stays as it is.
        None if picture.size.0.max(picture.size.1) < 96 => 1.,
        None if picture.size.0.max(picture.size.1) > THUMBNAIL => fit.max(1.),
        None if state == State::Ready => 1.,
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
            // On whole pixels: where it is exactly as large as the picture, no pixel is blended with the next.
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
    let content = scrolled(scroll, on_screen, image);
    ScrollPane::new(content, Scrollbar::vertical(stage.id("scroll"), scroll))
        .across(
            Scrollbar::horizontal(stage.id("scroll_across"), scroll),
            on_screen.width,
        )
        .into_any_element()
}

/// A picture that can be scrolled, or that stands in the middle where it is smaller than the space for it.
fn scrolled(
    scroll: &ScrollHandle,
    picture: Size<Pixels>,
    image: impl IntoElement,
) -> impl IntoElement {
    // What holds the picture is at least as large. In something smaller it would stand in the middle all the same, with
    // its upper edge where nobody can scroll to.
    let around = div()
        .min_w_full()
        .min_h_full()
        .w(picture.width)
        .h(picture.height)
        .flex()
        .items_center()
        .justify_center();
    div()
        .id("picture")
        .size_full()
        .overflow_scroll()
        .track_scroll(scroll)
        .child(around.child(image))
}

#[cfg(test)]
mod tests {
    use gpui::{Render, TestAppContext, VisualTestContext, point};

    use super::*;

    struct Host {
        scroll: ScrollHandle,
        picture: Size<Pixels>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let Size { width, height } = self.picture;
            let image = div().flex_none().w(width).h(height);
            let image = image.debug_selector(|| "image".into());
            div()
                .size_full()
                .child(scrolled(&self.scroll, self.picture, image))
        }
    }

    #[gpui::test]
    fn every_edge_of_a_picture_can_be_scrolled_to(cx: &mut TestAppContext) {
        let scroll = ScrollHandle::new();
        let mut look = |picture| {
            let host = Host {
                scroll: scroll.clone(),
                picture,
            };
            let window = cx.add_window(|_, _| host);
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.simulate_resize(size(px(300.), px(200.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            (cx.debug_bounds("image").unwrap(), scroll.max_offset())
        };
        let (bounds, most) = look(size(px(700.), px(500.)));
        assert_eq!(bounds.origin, point(px(0.), px(0.)));
        assert_eq!((most.x, most.y), (px(400.), px(300.)));
        // Wider than the space and lower.
        let (bounds, most) = look(size(px(700.), px(100.)));
        assert_eq!(bounds.origin, point(px(0.), px(50.)));
        assert_eq!((most.x, most.y), (px(400.), px(0.)));
        let (bounds, _) = look(size(px(100.), px(100.)));
        assert_eq!(bounds.origin, point(px(100.), px(50.)));
    }

    #[test]
    fn the_longer_side_is_read_from_the_facts() {
        assert_eq!(longer_side("1800 × 1200"), Some(1800.));
        assert_eq!(longer_side("16 × 900"), Some(900.));
        assert_eq!(longer_side("unknown"), None);
    }
}
