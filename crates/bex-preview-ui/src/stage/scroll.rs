//! The scroll position of something with many equal rows.

use gpui::{Pixels, ScrollHandle, point, px};

/// GPUI's positions are `f32`: beyond this, rows would be a visible part of a pixel off. A log with a million lines is
/// 18 million pixels high.
const MOST: f64 = 1_000_000.;

/// Which row is at the top, in rows. The scroll bar and the wheel use a [`ScrollHandle`] over a space that is as high as
/// the rows, or a million pixels if they are higher; then a pixel of it is more than one row.
#[derive(Default)]
pub(crate) struct Rows {
    pub handle: ScrollHandle,
    pub count: u64,
    pub height: Pixels,
    /// How high the place is that they are drawn in. Whoever draws them says it: the handle only has it afterwards.
    pub view: Pixels,
    /// The space above and below the rows together.
    pub around: Pixels,
    top: f64,
    told: Pixels,
}

impl Rows {
    fn view(&self) -> f64 {
        f64::from(self.view.as_f32())
    }

    fn space_around(&self) -> f64 {
        f64::from(self.around.as_f32())
    }

    fn all(&self) -> f64 {
        self.count as f64 * f64::from(self.height.as_f32())
    }

    /// How high the space is that is scrolled.
    pub fn space(&self) -> Pixels {
        px(self.all().min(MOST) as f32)
    }

    /// Whether a wheel has to be handled here because the space is smaller than the rows.
    pub fn is_squeezed(&self) -> bool {
        self.all() > MOST
    }

    fn hidden(&self) -> f64 {
        (self.all() + self.space_around() - self.view()).max(0.)
            / f64::from(self.height.as_f32().max(1.))
    }

    fn hidden_space(&self) -> f64 {
        (self.all().min(MOST) + self.space_around() - self.view()).max(0.)
    }

    /// The first row on the screen, with the part of it that is above the edge. Call it while drawing.
    pub fn top(&mut self) -> f64 {
        let now = self.handle.offset().y;
        if now != self.told {
            // The wheel, the bar or the size of the window moved it.
            self.told = now;
            let space = self.hidden_space();
            self.top = if space > 0. {
                f64::from(-now.as_f32()) / space * self.hidden()
            } else {
                0.
            };
        }
        self.top = self.top.clamp(0., self.hidden());
        self.top
    }

    pub fn scroll_to(&mut self, top: f64) {
        self.top = top.clamp(0., self.hidden());
        let hidden = self.hidden();
        let part = if hidden > 0. { self.top / hidden } else { 0. };
        let y = px((-part * self.hidden_space()) as f32);
        self.told = y;
        self.handle.set_offset(point(self.handle.offset().x, y));
    }

    /// Whether the last row is on the screen and there is more than fits. Call it while drawing.
    pub fn is_at_end(&mut self) -> bool {
        let hidden = self.hidden();
        hidden > 0. && self.top() >= hidden
    }

    pub fn scroll_by(&mut self, rows: f64) {
        let top = self.top() + rows;
        self.scroll_to(top);
    }

    /// How many rows fit on the screen.
    pub fn rows_visible(&self) -> f64 {
        self.view() / f64::from(self.height.as_f32().max(1.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_million_rows_are_reached_to_the_last() {
        let mut rows = Rows {
            count: 3_000_000,
            height: px(18.),
            ..Rows::default()
        };
        assert!(rows.is_squeezed());
        assert_eq!(rows.space(), px(1_000_000.));
        rows.scroll_to(1_234_567.);
        assert!((rows.top() - 1_234_567.).abs() < 0.001);
        rows.scroll_by(3.);
        assert!((rows.top() - 1_234_570.).abs() < 0.001);
        rows.scroll_to(f64::MAX);
        assert_eq!(rows.top(), 3_000_000.);
        // The bar is dragged to the middle.
        rows.handle.set_offset(point(px(0.), px(-500_000.)));
        assert!((rows.top() - 1_500_000.).abs() < 1.);
    }

    #[test]
    fn the_last_row_ends_where_the_view_does() {
        let mut rows = Rows {
            count: 100,
            height: px(20.),
            view: px(200.),
            around: px(16.),
            ..Rows::default()
        };
        assert!(!rows.is_at_end());
        rows.scroll_to(f64::MAX);
        assert_eq!(rows.top(), 90.8);
        assert!(rows.is_at_end());
        // A bar came at the bottom. The rows go on under it until they are scrolled again.
        rows.view = px(184.);
        assert_eq!(rows.top(), 90.8);
        assert!(!rows.is_at_end());
        rows.scroll_to(f64::MAX);
        assert_eq!(rows.top(), 91.6);
        // Everything fits: that is no end to stay at.
        rows.view = px(4_000.);
        assert_eq!(rows.top(), 0.);
        assert!(!rows.is_at_end());
    }
}
