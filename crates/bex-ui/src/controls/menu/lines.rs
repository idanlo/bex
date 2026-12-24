//! How high the lines of a menu are and where each one is.
//!
//! The heights are known before anything is drawn. That is what lets a menu with thousands of lines draw only those on
//! the screen, bring an item into view before its first frame, and put the current choice of a dropdown over its box.

use std::ops::Range;

use gpui::{Pixels, px};

use super::{MenuEntry, MenuLook};
use crate::{Sizes, metrics};

/// The places of the lines, from the upper edge of the space inside the menu's frame.
pub(super) struct Lines {
    /// Where each line starts, and behind the last one where it ends.
    edges: Vec<Pixels>,
}

impl Lines {
    pub(super) fn new(entries: &[MenuEntry], look: MenuLook, sizes: &Sizes) -> Self {
        let mut edge = metrics::MENU_ITEM_MARGIN_Y;
        let mut edges = Vec::with_capacity(entries.len() + 1);
        edges.push(edge);
        for entry in entries {
            edge += match entry {
                MenuEntry::Item(_) => look.item_height(sizes),
                MenuEntry::IconRow(_) => {
                    metrics::MENU_VERB_HEIGHT + metrics::MENU_ITEM_MARGIN_Y * 2.
                }
                MenuEntry::Separator => metrics::STROKE_WIDTH + metrics::MENU_SEPARATOR_MARGIN * 2.,
            };
            edges.push(edge);
        }
        Self { edges }
    }

    fn count(&self) -> usize {
        self.edges.len() - 1
    }

    /// Everything, with the space above the first line and below the last.
    pub(super) fn height(&self) -> Pixels {
        self.edges[self.count()] + metrics::MENU_ITEM_MARGIN_Y
    }

    /// Where a line starts and ends. A line that does not exist is at the end.
    pub(super) fn extent(&self, line: usize) -> Range<Pixels> {
        let last = self.count();
        self.edges[line.min(last)]..self.edges[(line + 1).min(last)]
    }

    /// The line at this place.
    pub(super) fn at(&self, y: Pixels) -> Option<usize> {
        let line = self
            .edges
            .partition_point(|edge| *edge <= y)
            .checked_sub(1)?;
        (line < self.count()).then_some(line)
    }

    /// The lines that show when `scrolled` is hidden above and `view` is the height there is.
    pub(super) fn visible(&self, scrolled: Pixels, view: Pixels) -> Range<usize> {
        let first = self.edges.partition_point(|edge| *edge <= scrolled);
        let last = self.edges.partition_point(|edge| *edge < scrolled + view);
        first.saturating_sub(1)..last.min(self.count())
    }

    /// How far to scroll so that `line` shows, starting from `scrolled` and going no further than needed. The first and
    /// the last line bring the edge of the menu with them.
    pub(super) fn reveal(&self, line: usize, scrolled: Pixels, view: Pixels) -> Pixels {
        let extent = self.extent(line);
        let top = extent.start - metrics::MENU_ITEM_MARGIN_Y;
        let bottom = extent.end + metrics::MENU_ITEM_MARGIN_Y;
        let to = if top < scrolled {
            top
        } else if bottom > scrolled + view {
            bottom - view
        } else {
            scrolled
        };
        self.limit(to, view)
    }

    /// The nearest place that can be scrolled to.
    pub(super) fn limit(&self, scrolled: Pixels, view: Pixels) -> Pixels {
        scrolled.min(self.height() - view).max(px(0.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Density, MenuItem};

    fn lines(items: usize) -> Lines {
        let mut entries = vec![
            MenuEntry::IconRow(vec![MenuItem::new("cut", "Cut")]),
            MenuEntry::Separator,
        ];
        entries.extend((0..items).map(|index| MenuItem::new(format!("{index}"), "Name").into()));
        Lines::new(
            &entries,
            MenuLook::Commands,
            &Sizes::new(Density::Default, 1.),
        )
    }

    #[test]
    fn lines_have_the_heights_of_the_design() {
        let lines = lines(2);
        assert_eq!(lines.extent(0), px(2.)..px(54.));
        assert_eq!(lines.extent(1), px(54.)..px(61.));
        assert_eq!(lines.extent(2), px(61.)..px(93.));
        assert_eq!(lines.height(), px(127.));
        assert_eq!(lines.extent(9), px(125.)..px(125.));
    }

    #[test]
    fn a_place_is_in_one_line() {
        let lines = lines(2);
        assert_eq!(lines.at(px(1.)), None);
        assert_eq!(lines.at(px(2.)), Some(0));
        assert_eq!(lines.at(px(60.9)), Some(1));
        assert_eq!(lines.at(px(61.)), Some(2));
        assert_eq!(lines.at(px(124.9)), Some(3));
        assert_eq!(lines.at(px(125.)), None);
    }

    #[test]
    fn only_what_shows_is_drawn() {
        let lines = lines(10_000);
        assert_eq!(lines.visible(px(0.), px(200.)), 0..7);
        let far = lines.visible(px(32_000.), px(320.));
        assert_eq!(far.len(), 11);
        let everything = lines.height();
        assert_eq!(lines.visible(px(0.), everything), 0..10_002);
        assert_eq!(lines.visible(everything - px(100.), px(100.)).end, 10_002);
    }

    #[test]
    fn an_item_is_brought_into_view_and_no_further() {
        let lines = lines(100);
        let view = px(300.);
        assert_eq!(lines.reveal(3, px(0.), view), px(0.), "it shows already");
        let down = lines.reveal(20, px(0.), view);
        assert_eq!(down + view, lines.extent(20).end + px(2.));
        assert_eq!(lines.reveal(19, down, view), down);
        assert_eq!(lines.reveal(0, down, view), px(0.));
        let end = lines.reveal(101, px(0.), view);
        assert_eq!(end + view, lines.height());
    }
}
