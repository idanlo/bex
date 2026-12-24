//! Lines, blocks and dots that have to meet the next cell without a gap: box drawing, block elements, Braille, and the
//! arrows between the parts of a Powerline prompt.
//!
//! A font draws these for its own line height, so tables get gaps and bars get stripes. Here they are made for the cell
//! that is really there, mostly of rectangles in whole device pixels. The arrows are in no font that Windows has.

use smallvec::SmallVec;

/// A filled part of a cell. In device pixels from the cell's top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    /// A rectangle: left, top, right, bottom, and how much of the colour it has.
    Rect([i32; 4], f32),
    /// A quarter of a round corner, as wide as a line, in a rectangle.
    Arc([i32; 4], Corner),
    /// The triangle between three points, or only the line through them.
    Triangle([[f32; 2]; 3], Drawn),
    /// Half an ellipse as high as the cell. It is flat on the left, or on the right.
    Half { flat_left: bool, drawn: Drawn },
}

/// What is drawn of a shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// All of it.
    Filled,
    /// A thin line.
    Line,
}

/// Which corner of its rectangle an [`Piece::Arc`] rounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    /// `╭`
    TopLeft,
    /// `╮`
    TopRight,
    /// `╯`
    BottomRight,
    /// `╰`
    BottomLeft,
}

/// The parts of one character.
pub type Pieces = SmallVec<[Piece; 4]>;

/// A cell to draw in: its size and the width of a thin line, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellBox {
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
    /// Thickness of `─`.
    pub line: i32,
}

/// The arms of U+2500 to U+257F, two bits each from the lowest: left, right, up, down. 1 is a thin line, 2 a thick one
/// and 3 a double one. 0 where there are none: dashes and diagonals.
///
/// Made from the Unicode names of the characters.
#[rustfmt::skip]
const ARMS: [u8; 128] = [
    0x05, 0x0A, 0x50, 0xA0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x44, 0x48, 0x84, 0x88,
    0x41, 0x42, 0x81, 0x82, 0x14, 0x18, 0x24, 0x28, 0x11, 0x12, 0x21, 0x22, 0x54, 0x58, 0x64, 0x94,
    0xA4, 0x68, 0x98, 0xA8, 0x51, 0x52, 0x61, 0x91, 0xA1, 0x62, 0x92, 0xA2, 0x45, 0x46, 0x49, 0x4A,
    0x85, 0x86, 0x89, 0x8A, 0x15, 0x16, 0x19, 0x1A, 0x25, 0x26, 0x29, 0x2A, 0x55, 0x56, 0x59, 0x5A,
    0x65, 0x95, 0xA5, 0x66, 0x69, 0x96, 0x99, 0x6A, 0x9A, 0xA6, 0xA9, 0xAA, 0x00, 0x00, 0x00, 0x00,
    0x0F, 0xF0, 0x4C, 0xC4, 0xCC, 0x43, 0xC1, 0xC3, 0x1C, 0x34, 0x3C, 0x13, 0x31, 0x33, 0x5C, 0xF4,
    0xFC, 0x53, 0xF1, 0xF3, 0x4F, 0xC5, 0xCF, 0x1F, 0x35, 0x3F, 0x5F, 0xF5, 0xFF, 0x44, 0x41, 0x11,
    0x14, 0x00, 0x00, 0x00, 0x01, 0x10, 0x04, 0x40, 0x02, 0x20, 0x08, 0x80, 0x09, 0x90, 0x06, 0x60,
];

/// How to draw a character in a cell. `None`: the font does it.
pub fn pieces(char: char, cell: CellBox) -> Option<Pieces> {
    match char {
        '\u{2500}'..='\u{257F}' => lines(char, cell),
        '\u{2580}'..='\u{259F}' => Some(blocks(char, cell)),
        '\u{2800}'..='\u{28FF}' => Some(dots(char as u32 as u8, cell)),
        '\u{E0B0}'..='\u{E0BF}' => Some(Pieces::from_iter([arrow(char as u32 as u8, cell)])),
        _ => None,
    }
}

/// U+E0B0 to U+E0BF, by the last byte. These places are for private use, and Powerline's symbols are what they are used
/// for.
fn arrow(low: u8, cell: CellBox) -> Piece {
    let (right, bottom) = (cell.width as f32, cell.height as f32);
    let (middle, half) = (right / 2., bottom / 2.);
    // Each shape is followed by its line.
    let drawn = if low & 1 == 0 {
        Drawn::Filled
    } else {
        Drawn::Line
    };
    let points = match low {
        0xB0 | 0xB1 => [[0., 0.], [right, half], [0., bottom]],
        0xB2 | 0xB3 => [[right, 0.], [0., half], [right, bottom]],
        0xB4..=0xB7 => {
            return Piece::Half {
                flat_left: low < 0xB6,
                drawn,
            };
        }
        0xB8 => [[0., 0.], [right, bottom], [0., bottom]],
        0xBA => [[right, 0.], [right, bottom], [0., bottom]],
        0xBC => [[0., 0.], [right, 0.], [0., bottom]],
        0xBE => [[0., 0.], [right, 0.], [right, bottom]],
        0xB9 | 0xBF => [[0., 0.], [middle, half], [right, bottom]],
        _ => [[right, 0.], [middle, half], [0., bottom]],
    };
    Piece::Triangle(points, drawn)
}

fn lines(char: char, cell: CellBox) -> Option<Pieces> {
    if let Some(corner) = match char {
        '╭' => Some(Corner::TopLeft),
        '╮' => Some(Corner::TopRight),
        '╯' => Some(Corner::BottomRight),
        '╰' => Some(Corner::BottomLeft),
        _ => None,
    } {
        let (x, y) = ((cell.width - cell.line) / 2, (cell.height - cell.line) / 2);
        let across = match corner {
            Corner::TopLeft | Corner::BottomLeft => (x, cell.width),
            Corner::TopRight | Corner::BottomRight => (0, x + cell.line),
        };
        let down = match corner {
            Corner::TopLeft | Corner::TopRight => (y, cell.height),
            Corner::BottomLeft | Corner::BottomRight => (0, y + cell.line),
        };
        return Some(
            [Piece::Arc([across.0, down.0, across.1, down.1], corner)]
                .into_iter()
                .collect(),
        );
    }
    let dashes = |count, thick, upright| {
        let line = if thick { cell.line * 2 } else { cell.line };
        let (length, width) = if upright {
            (cell.height, cell.width)
        } else {
            (cell.width, cell.height)
        };
        let side = (width - line) / 2;
        (0..count)
            .map(|dash| {
                let (start, end) = (dash * length / count, (dash + 1) * length / count);
                let gap = ((end - start) / 3).max(1);
                rect(upright, (start, end - gap), (side, side + line))
            })
            .collect()
    };
    Some(match char {
        '┄' => dashes(3, false, false),
        '┅' => dashes(3, true, false),
        '┆' => dashes(3, false, true),
        '┇' => dashes(3, true, true),
        '┈' => dashes(4, false, false),
        '┉' => dashes(4, true, false),
        '┊' => dashes(4, false, true),
        '┋' => dashes(4, true, true),
        '╌' => dashes(2, false, false),
        '╍' => dashes(2, true, false),
        '╎' => dashes(2, false, true),
        '╏' => dashes(2, true, true),
        _ => {
            let arms = ARMS[(char as usize) - 0x2500];
            if arms == 0 {
                return None;
            }
            let arm = |at: u8| arms >> (2 * at) & 3;
            let (left, right, up, down) = (arm(0), arm(1), arm(2), arm(3));
            let mut out = Pieces::new();
            for (upright, near, far, sides) in [
                (false, left, right, (up, down)),
                (true, up, down, (left, right)),
            ] {
                axis(upright, near, far, sides, cell, &mut out);
            }
            out
        }
    })
}

/// A rectangle whose first pair is along a line and whose second is across it.
fn rect(upright: bool, along: (i32, i32), across: (i32, i32)) -> Piece {
    Piece::Rect(
        if upright {
            [across.0, along.0, across.1, along.1]
        } else {
            [along.0, across.0, along.1, across.1]
        },
        1.,
    )
}

/// The two arms of one direction. `near` goes to the left or up, `far` to the right or down. `sides` are the arms that
/// cross them: up and down, or left and right.
fn axis(upright: bool, near: u8, far: u8, sides: (u8, u8), cell: CellBox, out: &mut Pieces) {
    let line = cell.line;
    let (length, width) = if upright {
        (cell.height, cell.width)
    } else {
        (cell.width, cell.height)
    };
    // Where the thin line in the middle begins, along this direction and across it. A double line has one line before
    // that and one after it.
    let (middle, side) = ((length - line) / 2, (width - line) / 2);
    let thickness = |weight: u8| if weight == 2 { line * 2 } else { line };
    let crossing = if sides.0 == 2 || sides.1 == 2 {
        line * 2
    } else {
        line
    };
    let doubles = (sides.0 == 3, sides.1 == 3);

    for (weight, opposite, is_far) in [(near, far, false), (far, near, true)] {
        // From how far on the other side of the middle the arm starts, for each of its lines: (across, start, end).
        // Everything is computed for the far arm; the near arm is its mirror image.
        let mut lay = |across: (i32, i32), start: i32| {
            let along = if is_far {
                (start, length)
            } else {
                // `middle * 2 + line` may be one less than the length.
                (0, middle * 2 + line - start)
            };
            if along.0 < along.1 {
                out.push(rect(upright, along, across));
            }
        };
        match weight {
            0 => {}
            3 => {
                for (own, other, offset) in [(sides.0, sides.1, -line), (sides.1, sides.0, line)] {
                    let start = match (own, other) {
                        (3, _) => middle + line,
                        (0, 3) => middle - line,
                        _ => middle,
                    };
                    lay((side + offset, side + offset + line), start);
                }
            }
            _ => {
                let own = thickness(weight);
                let start = match doubles {
                    (false, false) => (length - crossing.max(own)) / 2,
                    _ if opposite != 0 => middle,
                    (true, true) => middle + line,
                    _ => middle - line,
                };
                let across = (width - own) / 2;
                lay((across, across + own), start);
            }
        }
    }
}

fn blocks(char: char, cell: CellBox) -> Pieces {
    let (width, height) = (cell.width, cell.height);
    let part = |of: i32, eighths: i32| (of * eighths + 4) / 8;
    let (half_x, half_y) = (part(width, 4), part(height, 4));
    let one = |rect: [i32; 4], alpha: f32| Pieces::from_iter([Piece::Rect(rect, alpha)]);
    let quarters = |upper_left, upper_right, lower_left, lower_right| {
        [
            (upper_left, [0, 0, half_x, half_y]),
            (upper_right, [half_x, 0, width, half_y]),
            (lower_left, [0, half_y, half_x, height]),
            (lower_right, [half_x, half_y, width, height]),
        ]
        .into_iter()
        .filter(|(there, _)| *there)
        .map(|(_, rect)| Piece::Rect(rect, 1.))
        .collect()
    };
    match char {
        '▀' => one([0, 0, width, half_y], 1.),
        '▁'..='█' => {
            let eighths = char as i32 - '▀' as i32;
            one([0, height - part(height, eighths), width, height], 1.)
        }
        '▉'..='▏' => {
            let eighths = 8 - (char as i32 - '█' as i32);
            one([0, 0, part(width, eighths).max(1), height], 1.)
        }
        '▐' => one([half_x, 0, width, height], 1.),
        '░' => one([0, 0, width, height], 0.25),
        '▒' => one([0, 0, width, height], 0.5),
        '▓' => one([0, 0, width, height], 0.75),
        '▔' => one([0, 0, width, part(height, 1).max(1)], 1.),
        '▕' => one([width - part(width, 1).max(1), 0, width, height], 1.),
        '▖' => quarters(false, false, true, false),
        '▗' => quarters(false, false, false, true),
        '▘' => quarters(true, false, false, false),
        '▙' => quarters(true, false, true, true),
        '▚' => quarters(true, false, false, true),
        '▛' => quarters(true, true, true, false),
        '▜' => quarters(true, true, false, true),
        '▝' => quarters(false, true, false, false),
        '▞' => quarters(false, true, true, false),
        _ => quarters(false, true, true, true),
    }
}

fn dots(bits: u8, cell: CellBox) -> Pieces {
    // The bit of each dot, by row and column.
    const BITS: [[u8; 2]; 4] = [[0, 3], [1, 4], [2, 5], [6, 7]];
    let size = (cell.width / 4).min(cell.height / 8).max(1);
    let mut out = Pieces::new();
    for (row, bits_of_row) in (0..).zip(BITS) {
        for (column, bit) in (0..).zip(bits_of_row) {
            if bits & (1 << bit) != 0 {
                let x = (2 * column + 1) * cell.width / 4 - size / 2;
                let y = (2 * row + 1) * cell.height / 8 - size / 2;
                out.push(Piece::Rect([x, y, x + size, y + size], 1.));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: CellBox = CellBox {
        width: 9,
        height: 18,
        line: 1,
    };

    /// Draws the character with letters, a cell of 9 by 9.
    fn drawn(char: char) -> Vec<String> {
        let cell = CellBox { height: 9, ..CELL };
        let mut grid = vec![vec![' '; 9]; 9];
        for piece in pieces(char, cell).expect("it is drawn") {
            let Piece::Rect([left, top, right, bottom], _) = piece else {
                panic!("a round corner");
            };
            for row in &mut grid[top as usize..bottom as usize] {
                row[left as usize..right as usize].fill('#');
            }
        }
        grid.into_iter()
            .map(|row| row.into_iter().collect())
            .collect()
    }

    #[test]
    fn corners_and_crossings() {
        let light = [
            "         ",
            "         ",
            "         ",
            "         ",
            "    #####",
            "    #    ",
            "    #    ",
            "    #    ",
            "    #    ",
        ];
        assert_eq!(drawn('┌'), light);
        let double = [
            "         ",
            "         ",
            "         ",
            "   ######",
            "   #     ",
            "   # ####",
            "   # #   ",
            "   # #   ",
            "   # #   ",
        ];
        assert_eq!(drawn('╔'), double);
        let crossing = [
            "   # #   ",
            "   # #   ",
            "   # #   ",
            "#### ####",
            "         ",
            "#### ####",
            "   # #   ",
            "   # #   ",
            "   # #   ",
        ];
        assert_eq!(drawn('╬'), crossing);
        let mixed = [
            "   # #   ",
            "   # #   ",
            "   # #   ",
            "   # #   ",
            "   # ####",
            "   # #   ",
            "   # #   ",
            "   # #   ",
            "   # #   ",
        ];
        assert_eq!(drawn('╟'), mixed);
    }

    /// Lines have to reach the edge of the cell, and stay in it, whatever its size.
    #[test]
    fn nothing_leaves_the_cell_and_lines_reach_its_edges() {
        for (width, height, line) in [
            (8, 18, 1),
            (9, 19, 1),
            (12, 27, 2),
            (16, 36, 2),
            (15, 33, 3),
        ] {
            let cell = CellBox {
                width,
                height,
                line,
            };
            for char in '\u{2500}'..='\u{28FF}' {
                let Some(pieces) = pieces(char, cell) else {
                    continue;
                };
                for piece in &pieces {
                    let (Piece::Rect([left, top, right, bottom], _)
                    | Piece::Arc([left, top, right, bottom], _)) = *piece
                    else {
                        panic!("{char}: {piece:?}");
                    };
                    assert!(
                        left >= 0 && top >= 0 && right <= width && bottom <= height,
                        "{char}: {piece:?} in {cell:?}"
                    );
                    assert!(left < right && top < bottom, "{char}: {piece:?}");
                }
                let arms = (char as usize)
                    .checked_sub(0x2500)
                    .and_then(|at| ARMS.get(at))
                    .copied()
                    .unwrap_or_default();
                let reaches = |test: fn([i32; 4], CellBox) -> bool| {
                    pieces.iter().any(|piece| {
                        matches!(*piece, Piece::Rect(rect, _) | Piece::Arc(rect, _) if test(rect, cell))
                    })
                };
                let edges: [fn([i32; 4], CellBox) -> bool; 4] = [
                    |rect, _| rect[0] == 0,
                    |rect, cell| rect[2] == cell.width,
                    |rect, _| rect[1] == 0,
                    |rect, cell| rect[3] == cell.height,
                ];
                for (at, edge) in edges.into_iter().enumerate() {
                    if arms >> (2 * at) & 3 != 0 {
                        assert!(reaches(edge), "{char} does not reach edge {at} of {cell:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn blocks_fill_their_part() {
        let all = |char| pieces(char, CELL).unwrap()[0];
        assert_eq!(all('█'), Piece::Rect([0, 0, 9, 18], 1.));
        assert_eq!(all('▄'), Piece::Rect([0, 9, 9, 18], 1.));
        assert_eq!(all('▀'), Piece::Rect([0, 0, 9, 9], 1.));
        assert_eq!(pieces('▟', CELL).unwrap().len(), 3);
        assert_eq!(pieces('\u{28FF}', CELL).unwrap().len(), 8);
        assert_eq!(pieces('\u{2800}', CELL).unwrap().len(), 0);
        assert_eq!(pieces('a', CELL), None);
        assert_eq!(pieces('╱', CELL), None);
    }

    #[test]
    fn arrows_fill_the_cell() {
        let one = |char| {
            let pieces = pieces(char, CELL).expect("it is drawn");
            assert_eq!(pieces.len(), 1);
            pieces[0]
        };
        let right = [[0., 0.], [9., 9.], [0., 18.]];
        assert_eq!(one('\u{E0B0}'), Piece::Triangle(right, Drawn::Filled));
        assert_eq!(one('\u{E0B1}'), Piece::Triangle(right, Drawn::Line));
        let left = [[9., 0.], [0., 9.], [9., 18.]];
        assert_eq!(one('\u{E0B2}'), Piece::Triangle(left, Drawn::Filled));
        for (char, flat_left, drawn) in [
            ('\u{E0B4}', true, Drawn::Filled),
            ('\u{E0B5}', true, Drawn::Line),
            ('\u{E0B6}', false, Drawn::Filled),
            ('\u{E0B7}', false, Drawn::Line),
        ] {
            assert_eq!(one(char), Piece::Half { flat_left, drawn });
        }
        // The four corners: which one of the cell is not in the triangle.
        for (char, missing) in [
            ('\u{E0B8}', [9., 0.]),
            ('\u{E0BA}', [0., 0.]),
            ('\u{E0BC}', [9., 18.]),
            ('\u{E0BE}', [0., 18.]),
        ] {
            let Piece::Triangle(points, Drawn::Filled) = one(char) else {
                panic!("not a triangle");
            };
            assert!(!points.contains(&missing), "{:x}", char as u32);
        }
        assert_eq!(pieces('\u{E0A0}', CELL), None);
        assert_eq!(pieces('\u{E0C0}', CELL), None);
    }
}
