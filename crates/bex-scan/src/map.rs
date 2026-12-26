//! Where the tiles of a treemap go: rectangles whose areas are in proportion to sizes, as square as possible.
//!
//! Everything here is arithmetic on a few hundred numbers and takes microseconds, so the main thread can do it on
//! every step of a resize: [`stretch`]. The same input always gives the same tiles: nothing depends on the time, on the
//! order in which a scan found things, or on what was drawn before.

use crate::{category::Category, tree::NodeId};

/// A rectangle in the units of the UI, y down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// From the left top corner and the size.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Whether a point is in it. The left and top edges belong to it, the others don't.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Measures of the map: design-language.md, section 8, "Storage tab".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapStyle {
    /// Height of a folder's name above its tiles.
    pub label: f32,
    /// Items whose tile would be narrower or lower than this join into one.
    pub least: f32,
    /// Space between two tiles.
    pub gap: f32,
    /// Device pixels per unit. Edges are on whole pixels, so that all gaps look the same.
    pub scale: f32,
}

impl Default for MapStyle {
    fn default() -> Self {
        Self {
            label: 22.0,
            least: 24.0,
            gap: 1.0,
            scale: 1.0,
        }
    }
}

/// What a tile stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileKind {
    /// A folder with a label, and the tiles of what is in it on top of it. Its text is
    /// [`Group::label`](crate::Group::label). Comes before its tiles, so painting in order is right.
    Group,
    /// A file or a folder.
    Item,
    /// The items of a folder that are too small to be seen by themselves: "88 smaller items".
    Rest {
        /// How many. Folders count as one.
        count: u32,
    },
}

/// A rectangle of the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    /// Where it is, gaps left out.
    pub rect: Rect,
    /// What it stands for.
    pub kind: TileKind,
    /// The item. Of [`TileKind::Rest`] the folder that has the small items, or in which they are further down.
    pub node: NodeId,
    /// Bytes.
    pub size: u64,
    /// Its colour: the category that most of it belongs to.
    pub category: Category,
}

/// The tile at a point: the innermost, so a [`TileKind::Group`] only where its label is.
///
/// The gap on the right of a tile and below it belongs to that tile. Otherwise the pointer would be on the folder around
/// them for a moment on its way from one tile to the next.
pub fn tile_at(tiles: &[Tile], x: f32, y: f32) -> Option<usize> {
    // More than any gap that was rounded to pixels. What is on the right or below comes later in `tiles`, so it wins
    // where this reaches into it.
    let reach = 2.0 * MapStyle::default().gap;
    tiles.iter().rposition(|tile| {
        let Rect {
            x: left,
            y: top,
            w,
            h,
        } = tile.rect;
        Rect::new(left, top, w + reach, h + reach).contains(x, y)
    })
}

/// A direction on the map, for the arrow keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// To smaller x.
    Left,
    /// To larger x.
    Right,
    /// To smaller y.
    Up,
    /// To larger y.
    Down,
}

/// The nearest tile in a direction. Labels are skipped. `None` at the edge of the map.
///
/// A tile straight ahead is preferred to a nearer one to the side. Of several straight ahead, the one that is next to
/// the middle of `from`.
pub fn tile_towards(tiles: &[Tile], from: usize, direction: Direction) -> Option<usize> {
    let start = tiles.get(from)?.rect;
    // Turned so that the direction is always to larger x.
    let turned = |r: Rect| match direction {
        Direction::Right => r,
        Direction::Left => Rect::new(-r.x - r.w, r.y, r.w, r.h),
        Direction::Down => Rect::new(r.y, r.x, r.h, r.w),
        Direction::Up => Rect::new(-r.y - r.h, r.x, r.h, r.w),
    };
    let start = turned(start);
    let middle = start.y + start.h / 2.0;
    let mut best: Option<((bool, f32, f32), usize)> = None;
    for (i, tile) in tiles.iter().enumerate() {
        let rect = turned(tile.rect);
        let ahead = rect.x - (start.x + start.w);
        if i == from || tile.kind == TileKind::Group || ahead < -0.5 {
            continue;
        }
        let beside = (rect.y - middle).max(middle - rect.y - rect.h).max(0.0);
        let overlaps = rect.y < start.y + start.h && start.y < rect.y + rect.h;
        let rank = if overlaps {
            (false, ahead, beside)
        } else {
            (true, ahead + 2.0 * beside, beside)
        };
        if best.is_none_or(|(least, _)| rank < least) {
            best = Some((rank, i));
        }
    }
    best.map(|(_, i)| i)
}

/// The same with more digits, so that hundreds of tiles in a row still end exactly at the edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The nearest edge of a pixel.
fn pixel(at: f64, style: &MapStyle) -> f64 {
    let scale = f64::from(style.scale.max(0.1));
    (at * scale).round() / scale
}

impl Area {
    /// What to divide so that the tiles fill `rect`. Every tile has a gap on its right and below it, and the last ones
    /// have theirs outside.
    pub fn around(rect: Rect, style: &MapStyle) -> Self {
        let gap = f64::from(style.gap);
        Self {
            x: rect.x.into(),
            y: rect.y.into(),
            w: f64::from(rect.w) + gap,
            h: f64::from(rect.h) + gap,
        }
        .on_pixels(style)
    }

    /// Both edges are rounded, not the size: neighbours have the same edge and keep it.
    fn on_pixels(self, style: &MapStyle) -> Self {
        let (x, y) = (pixel(self.x, style), pixel(self.y, style));
        Self {
            x,
            y,
            w: pixel(self.x + self.w, style) - x,
            h: pixel(self.y + self.h, style) - y,
        }
    }

    /// The part of a group that its tiles divide.
    pub fn below_label(self, style: &MapStyle) -> Self {
        let whole = self.on_pixels(style);
        let label = pixel(style.label.into(), style).min(whole.h);
        Self {
            y: whole.y + label,
            h: whole.h - label,
            ..whole
        }
    }

    /// On whole pixels, without the gap that belongs to it at the right and at the bottom.
    pub fn to_rect(self, style: &MapStyle) -> Rect {
        let whole = self.on_pixels(style);
        let gap = pixel(style.gap.into(), style);
        Rect {
            x: whole.x as f32,
            y: whole.y as f32,
            w: (whole.w - gap).max(0.0) as f32,
            h: (whole.h - gap).max(0.0) as f32,
        }
    }

    /// Where a tile was before [`to_rect`](Self::to_rect).
    fn from_rect(rect: Rect, style: &MapStyle) -> Self {
        let gap = pixel(style.gap.into(), style);
        Self {
            x: rect.x.into(),
            y: rect.y.into(),
            w: f64::from(rect.w) + gap,
            h: f64::from(rect.h) + gap,
        }
        .on_pixels(style)
    }
}

/// Divides an area among sizes. They should go from large to small, which makes the tiles square; the last one, which
/// stands for all that is left, may have any size.
///
/// The algorithm of Bruls, Huizing and van Wijk (2000): fill a strip along the shorter side for as long as that makes
/// its tiles more square, then start the next strip in the space that is left.
pub(crate) fn squarify(sizes: &[u64], area: Area, out: &mut Vec<Area>) {
    out.clear();
    let sum: f64 = sizes.iter().map(|size| *size as f64).sum();
    if sum <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
        out.resize(
            sizes.len(),
            Area {
                w: 0.0,
                h: 0.0,
                ..area
            },
        );
        return;
    }
    let per_byte = area.w * area.h / sum;
    let mut free = area;
    let mut start = 0;
    while start < sizes.len() {
        let side = free.w.min(free.h);
        let (mut end, mut strip, mut worst) = (start, 0.0, f64::INFINITY);
        let largest = |a: f64, b: f64| a.max(b);
        let (mut min, mut max) = (f64::INFINITY, 0.0);
        while end < sizes.len() {
            let tile = sizes[end] as f64 * per_byte;
            let with = strip + tile;
            (min, max) = (f64::min(min, tile), largest(max, tile));
            // The worst proportion of a tile in the strip, if it had this one as well.
            let ratio = largest(
                side * side * max / (with * with),
                with * with / (side * side * min),
            );
            if ratio > worst {
                break;
            }
            (end, strip, worst) = (end + 1, with, ratio);
        }
        let last = end == sizes.len();
        let wide = free.w >= free.h;
        let depth = match (last, wide) {
            (true, true) => free.w,
            (true, false) => free.h,
            (false, _) => (strip / side).min(free.w.max(free.h)),
        };
        let mut at = if wide { free.y } else { free.x };
        for size in &sizes[start..end] {
            let length = *size as f64 * per_byte / strip * side;
            out.push(if wide {
                Area {
                    x: free.x,
                    y: at,
                    w: depth,
                    h: length,
                }
            } else {
                Area {
                    x: at,
                    y: free.y,
                    w: length,
                    h: depth,
                }
            });
            at += length;
        }
        if wide {
            free = Area {
                x: free.x + depth,
                w: free.w - depth,
                ..free
            };
        } else {
            free = Area {
                y: free.y + depth,
                h: free.h - depth,
                ..free
            };
        }
        start = end;
    }
}

/// The least width and height of the tile for all that is left, gap included. It needs no room for a name, but it must
/// be possible to see it, to hit it, and to draw a focus ring in it.
const LEAST_REST: f64 = 9.0;

/// How many of `items`, which go from large to small, get a tile of their own, if the others join `rest`. Fills `out`
/// with their areas and, if anything is left and there is more than a sliver for it, that of the rest.
pub(crate) fn fit(items: &[u64], rest: u64, area: Area, least: f64, out: &mut Vec<Area>) -> usize {
    let sum = items.iter().sum::<u64>() + rest;
    let per_byte = area.w * area.h / (sum as f64).max(1.0);
    let too_small = |size: &u64| *size as f64 * per_byte < least * least;
    let mut count = items.iter().position(too_small).unwrap_or(items.len());
    let mut sizes = Vec::with_capacity(items.len() + 1);
    loop {
        sizes.clear();
        sizes.extend_from_slice(&items[..count]);
        let left = items[count..].iter().sum::<u64>() + rest;
        if left > 0 {
            sizes.push(left);
        }
        squarify(&sizes, area, out);
        // An eighth of a unit doesn't matter, and half the tiles in a strip shouldn't go because of it.
        let fits = |tile: &Area| tile.w.min(tile.h) >= least - 0.125;
        if let Some(first) = out[..count].iter().position(|tile| !fits(tile)) {
            // The strips it is in get thicker as the rest grows, so maybe not all of the following have to go.
            count -= ((count - first) / 4).max(1);
            continue;
        }
        let is_sliver = |tile: &Area| tile.w.min(tile.h) < LEAST_REST;
        if count == 0 || !out.get(count).is_some_and(is_sliver) {
            return count;
        }
        // It is less than a hundredth of the map, and the others can have that.
        squarify(&sizes[..count], area, out);
        if out.iter().all(fits) {
            return count;
        }
        count -= 1;
    }
}

/// The tiles of a [layout](crate::Overview::layout) in another area, with every tile where it was in relation to the
/// others. For while a person resizes the window: tiles that change places under the pointer can't be followed.
///
/// `tiles` are those that were laid out in `from`. Always start with them and not with stretched ones, because edges are
/// rounded to pixels every time. Tiles can get narrower than [`MapStyle::least`], so lay out anew when the size has
/// settled.
pub fn stretch(tiles: &[Tile], from: Rect, to: Rect, style: &MapStyle) -> Vec<Tile> {
    let map = (Area::around(from, style), Area::around(to, style));
    // An edge is as far along as it was. No tile gets out, also when rounding had moved its edge a little.
    let along = |at: f64, (old, old_size): (f64, f64), (new, new_size): (f64, f64)| {
        let share = (at - old) / old_size.max(f64::MIN_POSITIVE);
        new + share.clamp(0.0, 1.0) * new_size
    };
    let mut group: Option<(Rect, Area, Area)> = None;
    let mut out = Vec::with_capacity(tiles.len());
    for tile in tiles {
        // The tiles of a folder come right after its label.
        let r = tile.rect;
        group = group.filter(|(rect, ..)| rect.contains(r.x, r.y) && tile.kind != TileKind::Group);
        let (old, new) = group.map_or(map, |(_, old, new)| (old, new));
        let before = Area::from_rect(r, style);
        let x = |at: f64| along(at, (old.x, old.w), (new.x, new.w));
        let y = |at: f64| along(at, (old.y, old.h), (new.y, new.h));
        let after = Area {
            x: x(before.x),
            y: y(before.y),
            w: x(before.x + before.w) - x(before.x),
            h: y(before.y + before.h) - y(before.y),
        };
        if tile.kind == TileKind::Group {
            group = Some((r, before.below_label(style), after.below_label(style)));
        }
        out.push(Tile {
            rect: after.to_rect(style),
            ..*tile
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn area(w: f64, h: f64) -> Area {
        Area {
            x: 10.0,
            y: 20.0,
            w,
            h,
        }
    }

    fn overlap(a: &Area, b: &Area) -> f64 {
        let along = |a: f64, aw: f64, b: f64, bw: f64| ((a + aw).min(b + bw) - a.max(b)).max(0.0);
        along(a.x, a.w, b.x, b.w) * along(a.y, a.h, b.y, b.h)
    }

    /// The example of the paper: 6, 6, 4, 3, 2, 2, 1 in 6 by 4.
    #[test]
    fn as_in_the_paper() {
        let mut tiles = Vec::new();
        squarify(
            &[6, 6, 4, 3, 2, 2, 1],
            Area {
                x: 0.0,
                y: 0.0,
                w: 6.0,
                h: 4.0,
            },
            &mut tiles,
        );
        let rounded =
            |tile: &Area| [tile.x, tile.y, tile.w, tile.h].map(|v| (v * 100.0).round() / 100.0);
        let tiles: Vec<_> = tiles.iter().map(rounded).collect();
        assert_eq!(tiles[0], [0.0, 0.0, 3.0, 2.0]);
        assert_eq!(tiles[1], [0.0, 2.0, 3.0, 2.0]);
        assert_eq!(tiles[2], [3.0, 0.0, 1.71, 2.33]);
        assert_eq!(tiles[3], [4.71, 0.0, 1.29, 2.33]);
        assert_eq!(tiles[6][2], 0.6);
    }

    #[test]
    fn nothing_and_no_room() {
        let mut tiles = Vec::new();
        squarify(&[], area(100.0, 100.0), &mut tiles);
        assert!(tiles.is_empty());
        assert_eq!(fit(&[], 0, area(100.0, 100.0), 24.0, &mut tiles), 0);
        assert!(tiles.is_empty());
        for (w, h) in [(0.0, 50.0), (50.0, 0.0), (-3.0, 50.0), (0.5, 0.5)] {
            assert_eq!(fit(&[5, 3], 0, area(w, h), 24.0, &mut tiles), 0);
            assert_eq!(tiles.len(), 1, "{w} x {h}");
            let rect = tiles[0].to_rect(&MapStyle::default());
            assert!(rect.w >= 0.0 && rect.h >= 0.0, "{rect:?}");
        }
        // As large as numbers get.
        fit(&[u64::MAX / 4, 1], 7, area(1000.0, 500.0), 24.0, &mut tiles);
        assert!(tiles.iter().all(|t| t.w.is_finite() && t.h.is_finite()));
    }

    #[test]
    fn edges_are_on_pixels_and_gaps_are_equal() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let style = MapStyle {
                scale,
                ..MapStyle::default()
            };
            let mut tiles = Vec::new();
            squarify(&[13, 11, 7, 5, 3, 2], area(333.3, 217.7), &mut tiles);
            let rects: Vec<_> = tiles.iter().map(|tile| tile.to_rect(&style)).collect();
            for r in &rects {
                for edge in [r.x, r.y, r.x + r.w, r.y + r.h] {
                    assert!((edge * scale - (edge * scale).round()).abs() < 1e-3);
                }
            }
            // The first two are above each other.
            let between = (rects[1].y - rects[0].y - rects[0].h) * scale;
            assert!(
                (between - scale.round()).abs() < 1e-3,
                "{between} at {scale}"
            );
        }
    }

    #[test]
    fn a_sliver_for_the_rest_goes_to_the_others() {
        let mut tiles = Vec::new();
        let area = area(800.0, 600.0);
        // A thousandth of 800 by 600, which would be a strip that is not even a pixel wide.
        assert_eq!(fit(&[500, 499], 1, area, 24.0, &mut tiles), 2);
        assert_eq!(tiles.len(), 2);
        assert!((tiles[0].w + tiles[1].w - area.w).abs() < 1e-6, "{tiles:?}");
        assert_eq!(fit(&[500, 400], 100, area, 24.0, &mut tiles), 2);
        assert_eq!(tiles.len(), 3);
        // Nothing else to show.
        assert_eq!(fit(&[], 1, self::area(800.0, 3.0), 24.0, &mut tiles), 0);
        assert_eq!(tiles.len(), 1);
    }

    fn tile(x: f32, y: f32, w: f32, h: f32) -> Tile {
        Tile {
            rect: Rect::new(x, y, w, h),
            kind: TileKind::Item,
            node: NodeId::ROOT,
            size: 1,
            category: Category::Other,
        }
    }

    #[test]
    fn hitting_and_walking() {
        // A label over the whole width, below it one large tile on the left and three on the right.
        let mut tiles = vec![
            tile(0.0, 0.0, 201.0, 122.0),
            tile(0.0, 22.0, 100.0, 100.0),
            tile(101.0, 22.0, 100.0, 30.0),
            tile(101.0, 53.0, 100.0, 40.0),
            tile(101.0, 94.0, 100.0, 28.0),
        ];
        tiles[0].kind = TileKind::Group;
        assert_eq!(tile_at(&tiles, 50.0, 10.0), Some(0));
        assert_eq!(tile_at(&tiles, 50.0, 60.0), Some(1));
        assert_eq!(tile_at(&tiles, 150.0, 100.0), Some(4));
        // From one tile over the gap to the next, and never on the folder: sideways, and down.
        let sideways = (0..=20).map(|i| tile_at(&tiles, 99.0 + i as f32 / 8.0, 60.0));
        let mut seen: Vec<_> = sideways.collect();
        seen.dedup();
        assert_eq!(seen, [Some(1), Some(3)]);
        let down = (0..=20).map(|i| tile_at(&tiles, 150.0, 51.0 + i as f32 / 8.0));
        let mut seen: Vec<_> = down.collect();
        seen.dedup();
        assert_eq!(seen, [Some(2), Some(3)]);
        assert_eq!(tile_at(&tiles, 300.0, 60.0), None);

        use Direction::*;
        assert_eq!(
            tile_towards(&tiles, 1, Right),
            Some(3),
            "next to the middle"
        );
        for from in 2..5 {
            assert_eq!(tile_towards(&tiles, from, Left), Some(1));
            assert_eq!(tile_towards(&tiles, from, Right), None);
        }
        assert_eq!(tile_towards(&tiles, 2, Down), Some(3));
        assert_eq!(tile_towards(&tiles, 4, Up), Some(3));
        assert_eq!(tile_towards(&tiles, 1, Up), None);
        assert_eq!(tile_towards(&tiles, 9, Up), None);
    }

    proptest! {
        /// Tiles fill the area without covering each other, each as large as its share.
        #[test]
        fn a_fair_division(
            mut sizes in proptest::collection::vec(1u64..1_000_000_000, 1..120),
            w in 30.0f64..3000.0,
            h in 30.0f64..2000.0,
        ) {
            sizes.sort_unstable_by(|a, b| b.cmp(a));
            let whole = area(w, h);
            let mut tiles = Vec::new();
            squarify(&sizes, whole, &mut tiles);
            prop_assert_eq!(tiles.len(), sizes.len());
            let sum: f64 = sizes.iter().map(|s| *s as f64).sum();
            for (i, tile) in tiles.iter().enumerate() {
                let share = sizes[i] as f64 / sum * w * h;
                prop_assert!((tile.w * tile.h - share).abs() < 1e-6 * w * h);
                prop_assert!(tile.x > 10.0 - 1e-6 && tile.x + tile.w < 10.0 + w + 1e-6);
                prop_assert!(tile.y > 20.0 - 1e-6 && tile.y + tile.h < 20.0 + h + 1e-6);
                for other in &tiles[..i] {
                    prop_assert!(overlap(tile, other) < 1e-6 * w * h);
                }
            }
        }

        /// Nothing that is shown by itself is too small, and nothing gets lost.
        #[test]
        fn no_crumbs(
            mut sizes in proptest::collection::vec(1u64..1_000_000_000, 0..400),
            rest in 0u64..5_000_000_000,
            w in 1.0f64..3000.0,
            h in 1.0f64..2000.0,
        ) {
            sizes.sort_unstable_by(|a, b| b.cmp(a));
            let mut tiles = Vec::new();
            let count = fit(&sizes, rest, area(w, h), 24.0, &mut tiles);
            // Only a sliver of a rest may be left out, and only if there is something else.
            let left = rest + sizes[count..].iter().sum::<u64>();
            let sum = rest + sizes.iter().sum::<u64>();
            if tiles.len() == count {
                let sliver = LEAST_REST / w.min(h);
                prop_assert!(left == 0 || count > 0 && left as f64 / sum as f64 <= sliver);
            } else {
                prop_assert_eq!(tiles.len(), count + 1);
            }
            for tile in &tiles[..count] {
                prop_assert!(tile.w.min(tile.h) >= 23.8, "{:?}", tile);
            }
            if let Some(rest) = tiles.get(count).filter(|_| count > 0) {
                prop_assert!(rest.w.min(rest.h) >= LEAST_REST, "{:?}", rest);
            }
            let filled: f64 = tiles.iter().map(|tile| tile.w * tile.h).sum();
            prop_assert!(tiles.is_empty() || (filled / w / h - 1.0).abs() < 1e-6);
        }
    }
}
