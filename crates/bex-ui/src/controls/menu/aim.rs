//! Whether the pointer is on its way into an open submenu.

use gpui::{Bounds, Pixels, Point, px};

/// The submenu's edge is made this much longer at both ends. A hand that aims for the first item often starts a little
/// too high.
const SLACK: Pixels = px(8.);

/// The way of the pointer since it left the item whose submenu is open.
///
/// The straight way from that item to the submenu crosses other items. While the pointer stays inside the triangle
/// between the place where it left and the near edge of the submenu, and does not turn back, it is taken to be on that
/// way, and the items it crosses leave the submenu open.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Aim {
    left_at: Option<Point<Pixels>>,
    last: Option<Point<Pixels>>,
}

impl Aim {
    /// The pointer is on the item the submenu belongs to.
    pub(super) fn on_owner(&mut self, at: Point<Pixels>) {
        self.left_at = Some(at);
        self.last = Some(at);
    }

    /// The pointer has moved to `to`, which is not that item. Says whether it is on its way to `submenu`.
    pub(super) fn heads_for(&mut self, to: Point<Pixels>, submenu: Bounds<Pixels>) -> bool {
        let (Some(from), Some(last)) = (self.left_at, self.last.replace(to)) else {
            return false;
        };
        let edge = if submenu.left() > from.x {
            submenu.left()
        } else if submenu.right() < from.x {
            submenu.right()
        } else {
            return false;
        };
        let to_the_right = edge > from.x;
        let turned_back = if to_the_right {
            to.x < last.x
        } else {
            to.x > last.x
        };
        let way = (to.x - from.x) / (edge - from.x);
        if turned_back || !(0. ..=1.).contains(&way) || way == 0. {
            return false;
        }
        let top = from.y + (submenu.top() - SLACK - from.y) * way;
        let bottom = from.y + (submenu.bottom() + SLACK - from.y) * way;
        (top..=bottom).contains(&to.y)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, size};

    use super::*;

    /// A submenu of four items to the right of a menu that is 270 wide. The pointer leaves the item at (100, 110).
    fn aim() -> (Aim, Bounds<Pixels>) {
        let mut aim = Aim::default();
        aim.on_owner(point(px(100.), px(110.)));
        let submenu = Bounds::new(point(px(270.), px(96.)), size(px(150.), px(134.)));
        (aim, submenu)
    }

    fn goes(aim: &mut Aim, submenu: Bounds<Pixels>, way: &[(f32, f32)]) -> Vec<bool> {
        way.iter()
            .map(|(x, y)| aim.heads_for(point(px(*x), px(*y)), submenu))
            .collect()
    }

    #[test]
    fn a_diagonal_is_a_way_into_the_submenu() {
        let (mut aim, submenu) = aim();
        let way = [(130., 130.), (170., 150.), (220., 180.), (268., 210.)];
        assert_eq!(goes(&mut aim, submenu, &way), [true; 4]);
    }

    #[test]
    fn straight_down_is_not() {
        let (mut aim, submenu) = aim();
        let way = [(100., 120.), (101., 130.), (102., 160.)];
        assert_eq!(goes(&mut aim, submenu, &way), [false; 3]);
    }

    #[test]
    fn turning_back_ends_it() {
        let (mut aim, submenu) = aim();
        assert_eq!(
            goes(&mut aim, submenu, &[(170., 140.), (160., 142.)]),
            [true, false]
        );
    }

    #[test]
    fn a_submenu_on_the_left_works_the_same() {
        let mut aim = Aim::default();
        aim.on_owner(point(px(500.), px(110.)));
        let submenu = Bounds::new(point(px(200.), px(96.)), size(px(150.), px(134.)));
        assert_eq!(
            goes(
                &mut aim,
                submenu,
                &[(450., 130.), (400., 150.), (430., 150.)]
            ),
            [true, true, false]
        );
    }

    #[test]
    fn a_submenu_over_its_menu_gives_no_direction() {
        let (mut aim, mut submenu) = aim();
        submenu.origin.x = px(40.);
        assert_eq!(goes(&mut aim, submenu, &[(120., 130.)]), [false]);
    }
}
