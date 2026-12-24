//! Draws the grid: letters at their exact cells, colours behind them, lines, the cursor.
//!
//! A letter is shaped once and then painted wherever it is needed. What a row needs is worked out once for each time it
//! changes, in units of the row, so a frame in which one row changed only walks through what is ready.

use std::{collections::HashMap, ops::Range};

use bex_term::{Cursor, CursorShape, Rgb, Row, Screen, Size, Style};
use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, Edges, Font, FontFeatures, FontId, FontStyle,
    FontWeight, GlyphId, Hsla, PathBuilder, Pixels, Point, SharedString, TextRun, UnderlineStyle,
    Window, fill, outline, point, px, quad, rgb, size, transparent_black,
};
use smallvec::SmallVec;

use crate::{
    bidi,
    boxes::{self, CellBox, Corner, Drawn, Piece, Pieces},
    colors::readable,
};

/// How letters look: the font and its size.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The fixed-width font.
    pub font: Font,
    /// Its size.
    pub size: Pixels,
    /// Height of a row, before it is rounded to device pixels.
    pub line_height: Pixels,
}

/// The size of a cell on this screen.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// Width and height, whole device pixels.
    pub cell: gpui::Size<Pixels>,
    /// From the top of a row to the line that letters stand on.
    baseline: Pixels,
    /// The same cell in device pixels, for lines and blocks.
    boxed: CellBox,
    scale: f32,
}

/// A letter that is ready to be painted.
#[derive(Clone, Copy, Debug)]
struct Glyph {
    font: FontId,
    id: GlyphId,
    size: Pixels,
    /// From the left edge of the cell and the baseline.
    offset: Point<Pixels>,
    emoji: bool,
}

/// Mostly one. More for a letter with an accent that the font has no single drawing for.
type Glyphs = SmallVec<[Glyph; 1]>;

/// What one row paints. Places are columns, so that it stays valid when the terminal moves.
#[derive(Default)]
struct Painted {
    stamp: u64,
    backgrounds: Vec<(Range<u16>, Hsla)>,
    glyphs: Vec<(u16, Glyph, Hsla)>,
    boxes: Vec<(u16, Pieces, Hsla)>,
    lines: Vec<(Range<u16>, LineKind, Hsla)>,
    /// Where cells are drawn, for a row with right-to-left text. See [`bidi::places`].
    places: Option<Box<[u16]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineKind {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
    Strikeout,
}

/// Colours that do not come from the program.
#[derive(Clone, Copy, Debug)]
pub struct Overlays {
    /// Behind selected text, translucent.
    pub selection: Hsla,
    /// Behind text that was searched for.
    pub found: Hsla,
}

/// How the cursor is drawn now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorState {
    /// The terminal has the keyboard.
    Shown,
    /// It has, but the cursor is in the dark half of a blink.
    Hidden,
    /// The keyboard is somewhere else.
    Away,
}

/// The letters and rows of one terminal.
pub struct Painter {
    look: Option<Look>,
    fonts: [Font; 4],
    primary: [Option<FontId>; 4],
    metrics: Option<Metrics>,
    ascii: Box<[[Option<Glyph>; 128]; 4]>,
    others: HashMap<(SharedString, u8), Glyphs>,
    rows: Vec<Painted>,
    /// The background that was left out of the rows.
    background: Rgb,
}

/// So many different letters are kept. Text in Chinese has thousands.
const MAX_LETTERS: usize = 8_192;

impl Painter {
    pub fn new() -> Self {
        Self {
            look: None,
            fonts: std::array::from_fn(|_| gpui::font("")),
            primary: [None; 4],
            metrics: None,
            ascii: Box::new([[None; 128]; 4]),
            others: HashMap::new(),
            rows: Vec::new(),
            background: Rgb::default(),
        }
    }

    /// The size of a cell with this look on this window's screen.
    pub fn measure(&mut self, look: &Look, window: &Window) -> Metrics {
        let scale = window.scale_factor();
        if let Some(metrics) = self.metrics
            && metrics.scale == scale
            && self.look.as_ref() == Some(look)
        {
            return metrics;
        }
        self.rows.clear();
        self.others.clear();
        *self.ascii = [[None; 128]; 4];
        self.fonts =
            [(false, false), (true, false), (false, true), (true, true)].map(|(bold, italic)| {
                Font {
                    features: FontFeatures::disable_ligatures(),
                    weight: if bold {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    },
                    style: if italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    },
                    ..look.font.clone()
                }
            });
        self.primary = [None; 4];

        let text = window.text_system();
        let font = text.resolve_font(&self.fonts[0]);
        // Whole device pixels, or there are seams between the backgrounds of two cells.
        let device = |length: Pixels| (f32::from(length) * scale).round().max(1.);
        let advance = text
            .advance(font, look.size, '0')
            .map_or(look.size * 0.6, |advance| advance.width);
        let (width, height) = (device(advance), device(look.line_height));
        let (ascent, descent) = (
            text.ascent(font, look.size),
            text.descent(font, look.size).abs(),
        );
        let baseline = (look.line_height - ascent - descent) / 2. + ascent;
        let metrics = Metrics {
            cell: size(px(width / scale), px(height / scale)),
            baseline: px(device(baseline) / scale),
            boxed: CellBox {
                width: width as i32,
                height: height as i32,
                line: (scale.round() as i32).max(1),
            },
            scale,
        };
        self.look = Some(look.clone());
        self.metrics = Some(metrics);
        metrics
    }

    /// The size of a cell, once it was [measured](Self::measure).
    pub fn cell(&self) -> Option<gpui::Size<Pixels>> {
        Some(self.metrics?.cell)
    }

    /// Works out the rows that changed.
    pub fn prepare(&mut self, screen: &Screen, window: &Window) {
        if self.background != screen.background() {
            self.background = screen.background();
            self.rows.clear();
        }
        self.rows.resize_with(screen.rows().len(), Painted::default);
        for (at, row) in screen.rows().iter().enumerate() {
            if self.rows[at].stamp != row.stamp() {
                let mut painted = std::mem::take(&mut self.rows[at]);
                self.build(row, screen.background(), &mut painted, window);
                self.rows[at] = painted;
            }
        }
    }

    fn build(&mut self, row: &Row, background: Rgb, painted: &mut Painted, window: &Window) {
        painted.stamp = row.stamp();
        painted.glyphs.clear();
        painted.boxes.clear();
        painted.lines.clear();
        painted.backgrounds.clear();
        let cells = row.cells();
        painted.places = bidi::places(cells);
        let place = |column: usize| {
            painted
                .places
                .as_ref()
                .map_or(column as u16, |places| places[column])
        };
        for (range, color) in row.backgrounds(background) {
            let color = hsla(color);
            if painted.places.is_none() {
                painted
                    .backgrounds
                    .push((range.start as u16..range.end as u16, color));
            } else {
                for column in range {
                    let at = place(column);
                    painted.backgrounds.push((at..at + 1, color));
                }
            }
        }
        let Some(metrics) = self.metrics else {
            return;
        };
        // Neighbours mostly share their colour.
        let mut last = (Rgb::default(), Rgb::default());
        let mut colors = (hsla(last.0), hsla(last.0));
        for (column, cell) in cells.iter().enumerate() {
            let style = cell.style;
            let lined = style.intersects(Style::ANY_UNDERLINE | Style::STRIKEOUT);
            if cell.char == ' ' && !lined && !style.contains(Style::EXTRA) {
                continue;
            }
            if last != (cell.text, cell.background) {
                last = (cell.text, cell.background);
                colors = (hsla(cell.text), hsla(readable(cell.text, cell.background)));
            }
            // Lines and blocks have exactly the colour that was asked for: they are often next to a background.
            let (exact, color) = colors;
            let at = place(column);
            let extra = style
                .contains(Style::EXTRA)
                .then(|| row.extra(column))
                .flatten();
            if lined {
                let underline = extra.and_then(|extra| extra.underline).map_or(color, hsla);
                for (flag, kind, color) in [
                    (Style::UNDERLINE, LineKind::Single, underline),
                    (Style::DOUBLE_UNDERLINE, LineKind::Double, underline),
                    (Style::CURLY_UNDERLINE, LineKind::Curly, underline),
                    (Style::DOTTED_UNDERLINE, LineKind::Dotted, underline),
                    (Style::DASHED_UNDERLINE, LineKind::Dashed, underline),
                    (Style::STRIKEOUT, LineKind::Strikeout, color),
                ] {
                    if !style.contains(flag) {
                        continue;
                    }
                    let joined = painted
                        .lines
                        .iter_mut()
                        .rev()
                        .take(2)
                        .find(|line| line.0.end == at && line.1 == kind && line.2 == color);
                    match joined {
                        Some(line) => line.0.end = at + 1,
                        None => painted.lines.push((at..at + 1, kind, color)),
                    }
                }
            }
            if style.contains(Style::WIDE_REST) || cell.char == ' ' && extra.is_none() {
                continue;
            }
            let look = style.contains(Style::BOLD) as u8 + 2 * style.contains(Style::ITALIC) as u8;
            let combining = extra.map_or("", |extra| extra.combining.as_str());
            if combining.is_empty()
                && let Some(pieces) = boxes::pieces(cell.char, metrics.boxed)
            {
                if !pieces.is_empty() {
                    painted.boxes.push((at, pieces, exact));
                }
                continue;
            }
            let char = if painted.places.is_some() && at != column as u16 {
                bidi::mirrored(cell.char)
            } else {
                cell.char
            };
            if char.is_ascii() && combining.is_empty() {
                if let Some(glyph) = self.ascii(char, look, window) {
                    painted.glyphs.push((at, glyph, color));
                }
                continue;
            }
            let wide = style.contains(Style::WIDE);
            for glyph in self.letter(char, combining, look, wide, window) {
                painted.glyphs.push((at, *glyph, color));
            }
        }
    }

    fn ascii(&mut self, char: char, look: u8, window: &Window) -> Option<Glyph> {
        let known = &mut self.ascii[look as usize][char as usize];
        if known.is_none() {
            let mut text = [0; 4];
            let glyphs = self.shape(char.encode_utf8(&mut text), look, false, window);
            self.ascii[look as usize][char as usize] = glyphs.first().copied();
        }
        self.ascii[look as usize][char as usize]
    }

    fn letter(
        &mut self,
        char: char,
        combining: &str,
        look: u8,
        wide: bool,
        window: &Window,
    ) -> &[Glyph] {
        let mut text = String::with_capacity(char.len_utf8() + combining.len());
        text.push(char);
        text.push_str(combining);
        let key = (SharedString::from(text), look | (wide as u8) << 2);
        if !self.others.contains_key(&key) {
            if self.others.len() >= MAX_LETTERS {
                self.others.clear();
            }
            let glyphs = self.shape(&key.0, look, wide, window);
            self.others.insert(key.clone(), glyphs);
        }
        &self.others[&key]
    }

    fn shape(&mut self, text: &str, look: u8, wide: bool, window: &Window) -> Glyphs {
        let (Some(metrics), Some(size)) = (self.metrics, self.look.as_ref().map(|look| look.size))
        else {
            return Glyphs::new();
        };
        let system = window.text_system();
        let font = self.fonts[look as usize].clone();
        let primary =
            *self.primary[look as usize].get_or_insert_with(|| system.resolve_font(&font));
        let lay_out = |size: Pixels| {
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            system.layout_line(text, size, &[run], None)
        };
        let room = metrics.cell.width * if wide { 2. } else { 1. };
        let mut line = lay_out(size);
        let mut used = size;
        // Letters of another font are made for another width. Too wide ones are made smaller, narrow ones go in the
        // middle, as in Hebrew, where the letters have different widths.
        let foreign = line.runs.iter().any(|run| run.font_id != primary);
        if foreign && line.width > room + px(0.5) {
            used = (size * (room / line.width)).max(size * 0.5);
            line = lay_out(used);
        }
        let indent = if foreign && line.width < room {
            (room - line.width) / 2.
        } else {
            px(0.)
        };
        line.runs
            .iter()
            .flat_map(|run| {
                run.glyphs.iter().map(move |glyph| Glyph {
                    font: run.font_id,
                    id: glyph.id,
                    size: used,
                    offset: point(glyph.position.x + indent, glyph.position.y),
                    emoji: glyph.is_emoji,
                })
            })
            .collect()
    }

    /// The columns and rows that fit in a space.
    pub fn grid_size(&self, space: gpui::Size<Pixels>) -> Option<Size> {
        let metrics = self.metrics?;
        let count = |space: Pixels, cell: Pixels| (space / cell).floor().clamp(1., 1_000.) as u16;
        Some(Size {
            cell: (metrics.boxed.width as u16, metrics.boxed.height as u16),
            ..Size::new(
                count(space.width, metrics.cell.width).max(2),
                count(space.height, metrics.cell.height),
            )
        })
    }

    /// Where a cell of the screen is drawn: its column on the glass.
    pub fn place_of(&self, row: usize, column: usize) -> usize {
        self.rows
            .get(row)
            .and_then(|row| row.places.as_ref())
            .and_then(|places| places.get(column))
            .map_or(column, |place| *place as usize)
    }

    /// The cell that is drawn at a column on the glass.
    pub fn cell_at(&self, row: usize, place: usize) -> usize {
        self.rows
            .get(row)
            .and_then(|row| row.places.as_ref())
            .map_or(place, |places| bidi::cell_at(places, place))
    }

    /// The rectangle of a cell. `origin` is the top left corner of the grid.
    pub fn cell_bounds(&self, cursor: Cursor, origin: Point<Pixels>) -> Option<Bounds<Pixels>> {
        let cell = self.metrics?.cell;
        let column = self.place_of(cursor.row, cursor.column);
        Some(Bounds::new(
            origin + point(cell.width * column as f32, cell.height * cursor.row as f32),
            size(cell.width * if cursor.wide { 2. } else { 1. }, cell.height),
        ))
    }

    /// Paints everything. `link` are the cells of the link under the pointer.
    pub fn paint(
        &self,
        screen: &Screen,
        origin: Point<Pixels>,
        overlays: Overlays,
        cursor_state: CursorState,
        link: &[(usize, Range<usize>)],
        window: &mut Window,
    ) {
        let Some(metrics) = self.metrics else {
            return;
        };
        let cell = metrics.cell;
        let line = px(metrics.boxed.line as f32 / metrics.scale);
        let at = |column: u16, row: usize| {
            origin + point(cell.width * column as f32, cell.height * row as f32)
        };
        let span = |range: &Range<u16>, row: usize| {
            Bounds::new(
                at(range.start, row),
                size(cell.width * range.len() as f32, cell.height),
            )
        };

        // What is in a layer has one place in the drawing order, so nothing in it may overlap. Without layers each
        // of these thousands of shapes would look for its own place.
        window.paint_layer(|window| {
            for (row, painted) in self.rows.iter().enumerate() {
                for (range, color) in &painted.backgrounds {
                    window.paint_quad(fill(span(range, row), *color));
                }
            }
        });
        window.paint_layer(|window| {
            for row in 0..self.rows.len() {
                for range in screen.matches(row) {
                    self.each_place(row, range, |range| {
                        window.paint_quad(fill(span(&range, row), overlays.found));
                    });
                }
            }
        });
        window.paint_layer(|window| {
            for row in 0..self.rows.len() {
                if let Some(range) = screen.selected(row) {
                    self.each_place(row, range, |range| {
                        window.paint_quad(fill(span(&range, row), overlays.selection));
                    });
                }
            }
        });

        let cursor = screen.cursor();
        let bounds = cursor.and_then(|cursor| self.cell_bounds(cursor, origin));
        // A letter under a full block is drawn in the colour of the background.
        let mut under_block = None;
        if let (Some(cursor), Some(bounds)) = (cursor, bounds)
            && cursor_state != CursorState::Hidden
        {
            let color = hsla(screen.cursor_color());
            let shape = match (cursor.shape, cursor_state) {
                (CursorShape::Block, CursorState::Away) => {
                    outline(bounds, color, BorderStyle::Solid)
                }
                (CursorShape::Block, _) => {
                    under_block =
                        Some((cursor.row, self.place_of(cursor.row, cursor.column) as u16));
                    fill(bounds, color)
                }
                (CursorShape::Underline, state) => {
                    let thick = line * 2.;
                    let top = bounds.bottom() - thick;
                    fill(
                        Bounds::new(point(bounds.left(), top), size(bounds.size.width, thick)),
                        dim_away(color, state),
                    )
                }
                (CursorShape::Bar | CursorShape::Default, state) => fill(
                    Bounds::new(bounds.origin, size(line, bounds.size.height)),
                    dim_away(color, state),
                ),
            };
            window.paint_layer(|window| window.paint_quad(shape));
        }

        window.paint_layer(|window| {
            for (row, painted) in self.rows.iter().enumerate() {
                for (column, pieces, color) in &painted.boxes {
                    let origin = at(*column, row);
                    for piece in pieces {
                        paint_piece(piece, origin, *color, metrics, window);
                    }
                }
                for (range, kind, color) in &painted.lines {
                    paint_line(*kind, span(range, row), *color, metrics, window);
                }
            }
            for (row, range) in link {
                let Some(cell) = screen
                    .rows()
                    .get(*row)
                    .and_then(|r| r.cells().get(range.start))
                else {
                    continue;
                };
                let color = hsla(cell.text);
                self.each_place(*row, range.clone(), |range| {
                    paint_line(LineKind::Single, span(&range, *row), color, metrics, window);
                });
            }
        });

        let background = hsla(screen.background());
        window.paint_layer(|window| {
            for (row, painted) in self.rows.iter().enumerate() {
                for (column, glyph, color) in &painted.glyphs {
                    let origin = at(*column, row) + point(px(0.), metrics.baseline) + glyph.offset;
                    let result = if glyph.emoji {
                        window.paint_emoji(origin, glyph.font, glyph.id, glyph.size)
                    } else {
                        let color = if under_block == Some((row, *column)) {
                            background
                        } else {
                            *color
                        };
                        window.paint_glyph(origin, glyph.font, glyph.id, glyph.size, color)
                    };
                    if let Err(error) = result {
                        log::debug!("a letter of the terminal cannot be drawn: {error:#}");
                    }
                }
            }
        });
    }

    /// Text that an input method is still working on, over the cells from the cursor on.
    pub fn paint_composition(
        &mut self,
        text: &str,
        screen: &Screen,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let (Some(metrics), Some(look), Some(cursor)) =
            (self.metrics, self.look.clone(), screen.cursor())
        else {
            return;
        };
        let Some(bounds) = self.cell_bounds(cursor, origin) else {
            return;
        };
        let run = TextRun {
            len: text.len(),
            font: self.fonts[0].clone(),
            color: hsla(screen.cursor_color()),
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.to_owned().into(), look.size, &[run], None);
        let space = Bounds::new(bounds.origin, size(line.width(), metrics.cell.height));
        window.paint_layer(|window| {
            window.paint_quad(fill(space, hsla(screen.background())));
        });
        window.paint_layer(|window| {
            line.paint(
                bounds.origin,
                metrics.cell.height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
        });
    }

    /// Calls `with` for the places of a stretch of cells: once, or for each cell of a row where they are mixed up.
    fn each_place(&self, row: usize, range: Range<usize>, mut with: impl FnMut(Range<u16>)) {
        match self.rows.get(row).and_then(|row| row.places.as_ref()) {
            None => with(range.start as u16..range.end as u16),
            Some(places) => {
                for column in range {
                    if let Some(place) = places.get(column) {
                        with(*place..*place + 1);
                    }
                }
            }
        }
    }
}

fn dim_away(color: Hsla, state: CursorState) -> Hsla {
    if state == CursorState::Away {
        color.opacity(0.4)
    } else {
        color
    }
}

fn paint_piece(
    piece: &Piece,
    origin: Point<Pixels>,
    color: Hsla,
    metrics: Metrics,
    window: &mut Window,
) {
    let length = |device: i32| px(device as f32 / metrics.scale);
    let bounds = |[left, top, right, bottom]: [i32; 4]| {
        Bounds::new(
            origin + point(length(left), length(top)),
            size(length(right - left), length(bottom - top)),
        )
    };
    match *piece {
        Piece::Rect(rect, alpha) => {
            window.paint_quad(fill(bounds(rect), color.opacity(alpha)));
        }
        Piece::Arc(rect, corner) => {
            let bounds = bounds(rect);
            let line = length(metrics.boxed.line);
            let radius = bounds.size.width.min(bounds.size.height);
            let (mut corners, mut edges) = (Corners::default(), Edges::default());
            match corner {
                Corner::TopLeft => {
                    (corners.top_left, edges.top, edges.left) = (radius, line, line);
                }
                Corner::TopRight => {
                    (corners.top_right, edges.top, edges.right) = (radius, line, line);
                }
                Corner::BottomRight => {
                    (corners.bottom_right, edges.bottom, edges.right) = (radius, line, line);
                }
                Corner::BottomLeft => {
                    (corners.bottom_left, edges.bottom, edges.left) = (radius, line, line);
                }
            }
            window.paint_quad(quad(
                bounds,
                corners,
                transparent_black(),
                edges,
                color,
                BorderStyle::Solid,
            ));
        }
        Piece::Triangle(points, drawn) => {
            let mut path = path_of(drawn, length(metrics.boxed.line));
            let points =
                points.map(|[x, y]| origin + point(px(x / metrics.scale), px(y / metrics.scale)));
            path.add_polygon(&points, drawn == Drawn::Filled);
            paint_path(path, origin, color, metrics, window);
        }
        Piece::Half { flat_left, drawn } => {
            let mut path = path_of(drawn, length(metrics.boxed.line));
            let flat = if flat_left {
                px(0.)
            } else {
                metrics.cell.width
            };
            let radii = point(metrics.cell.width, metrics.cell.height / 2.);
            path.move_to(origin + point(flat, px(0.)));
            path.arc_to(
                radii,
                px(0.),
                false,
                flat_left,
                origin + point(flat, metrics.cell.height),
            );
            paint_path(path, origin, color, metrics, window);
        }
    }
}

fn path_of(drawn: Drawn, line: Pixels) -> PathBuilder {
    match drawn {
        Drawn::Filled => PathBuilder::fill(),
        Drawn::Line => PathBuilder::stroke(line),
    }
}

/// Only in the cell: half of a line along its edge, or the tip of an angle, would be over the next one.
fn paint_path(
    path: PathBuilder,
    origin: Point<Pixels>,
    color: Hsla,
    metrics: Metrics,
    window: &mut Window,
) {
    match path.build() {
        Ok(path) => {
            let bounds = Bounds::new(origin, metrics.cell);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_path(path, color);
            });
        }
        Err(error) => log::debug!("a shape of the terminal cannot be drawn: {error:#}"),
    }
}

fn paint_line(
    kind: LineKind,
    span: Bounds<Pixels>,
    color: Hsla,
    metrics: Metrics,
    window: &mut Window,
) {
    let line = px(metrics.boxed.line as f32 / metrics.scale);
    let under = span.top() + metrics.baseline + line * 2.;
    let mut stroke = |left: Pixels, top: Pixels, width: Pixels| {
        window.paint_quad(fill(
            Bounds::new(point(left, top), size(width, line)),
            color,
        ));
    };
    match kind {
        LineKind::Single => stroke(span.left(), under, span.size.width),
        LineKind::Double => {
            stroke(span.left(), under - line, span.size.width);
            stroke(span.left(), under + line, span.size.width);
        }
        LineKind::Strikeout => {
            let cell = metrics.boxed;
            let middle = px(((cell.height * 9 / 16) as f32) / metrics.scale);
            stroke(span.left(), span.top() + middle, span.size.width);
        }
        LineKind::Dotted | LineKind::Dashed => {
            let (length, step) = if kind == LineKind::Dotted {
                (line, line * 3.)
            } else {
                (metrics.cell.width * 0.6, metrics.cell.width)
            };
            let mut left = span.left();
            while left + length <= span.right() {
                stroke(left, under, length);
                left += step;
            }
        }
        LineKind::Curly => window.paint_underline(
            point(span.left(), under - line),
            span.size.width,
            &UnderlineStyle {
                thickness: line,
                color: Some(color),
                wavy: true,
            },
        ),
    }
}

/// A colour of the engine for GPUI.
pub fn hsla(color: Rgb) -> Hsla {
    rgb(u32::from_be_bytes([0, color.0, color.1, color.2])).into()
}
