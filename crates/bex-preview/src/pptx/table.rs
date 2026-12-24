//! Tables. A cell's look comes from itself, then from the parts of the table's style that apply to its place: the
//! header row, the first column, the bands. Rows grow to fit their text, which the file does not always allow for.

use std::collections::HashMap;

use super::{
    deck::Part,
    geometry::{Matrix, Outline, Path, Rect},
    paint::{self, EMU, Scope},
    scene::{Cap, Fill, Item, Shape, Stroke, TextBody},
    slide::{Builder, Place},
    text::{self, Fixed, Inherited, Layer},
    theme::{Theme, Which},
    xml::{Doc, El},
};
use crate::api::{Cancel, Fail};

/// More cells than this are not worth drawing at slide size.
const MAX_CELLS: usize = 20_000;

struct Cell<'a> {
    row: usize,
    column: usize,
    rows: usize,
    columns: usize,
    body: Option<TextBody>,
    /// Left, top, right, bottom.
    margins: (f32, f32, f32, f32),
    turns: u8,
    fill: Fill,
    el: El<'a>,
}

/// The parts of a table style that apply to one cell, strongest first.
struct Look<'a> {
    parts: Vec<El<'a>>,
}

/// Adds a table's cells to the slide.
pub fn add(
    builder: &mut Builder<'_>,
    tbl: El<'_>,
    part: &Part,
    styles: Option<&Part>,
    place: Place,
    collect: bool,
) -> Result<(), Fail> {
    let props = tbl.child("tblPr");
    let on = |name| props.and_then(|el| el.flag(name)).unwrap_or(false);
    let widths: Vec<f32> = tbl
        .child("tblGrid")
        .into_iter()
        .flat_map(|grid| grid.all("gridCol"))
        .map(|column| column.num("w").unwrap_or(0.0).max(0.0) * EMU)
        .collect();
    let rows: Vec<El<'_>> = tbl.all("tr").collect();
    if widths.is_empty() || rows.is_empty() {
        return Ok(());
    }
    if widths.len() * rows.len() > MAX_CELLS {
        builder.scene.simplified = true;
        return Ok(());
    }

    // The style by its id: one the deck stores, else one of those that every PowerPoint knows.
    let id = props
        .and_then(|el| el.child("tableStyleId"))
        .map_or("", El::text)
        .trim();
    let stored = styles.and_then(|part| {
        part.doc
            .root()
            .all("tblStyle")
            .find(|style| style.attr("styleId") == Some(id))
    });
    let known = if stored.is_none() { built_in(id) } else { None };
    let style = stored.or(known.as_ref().map(Doc::root));
    // Somebody's own style, which the deck lost: its cells come out without colours and lines.
    builder.scene.simplified |= style.is_none() && !id.is_empty();

    let (sheets, deck) = (builder.sheets, builder.deck);
    let scope = Scope {
        palette: &sheets.palette,
        part,
        placeholder: None,
    };
    let look_at = |row: usize, column: usize, wide: usize| -> Look<'_> {
        let mut names: Vec<&str> = Vec::new();
        let first_row = on("firstRow") && row == 0;
        let last_row = on("lastRow") && row + 1 == rows.len();
        let first_column = on("firstCol") && column == 0;
        let last_column = on("lastCol") && column + wide == widths.len();
        match (first_row, last_row, first_column, last_column) {
            (true, _, true, _) => names.push("nwCell"),
            (true, _, _, true) => names.push("neCell"),
            (_, true, true, _) => names.push("swCell"),
            (_, true, _, true) => names.push("seCell"),
            _ => {}
        }
        let flags = [
            (first_row, "firstRow"),
            (last_row, "lastRow"),
            (first_column, "firstCol"),
            (last_column, "lastCol"),
        ];
        names.extend(flags.iter().filter(|flag| flag.0).map(|flag| flag.1));
        // Bands count from the first row or column that is not a header.
        let band = |index: usize, header: bool| (index - usize::from(header)).is_multiple_of(2);
        if on("bandRow") && !first_row && !last_row {
            let odd = band(row, on("firstRow"));
            names.push(if odd { "band1H" } else { "band2H" });
        }
        if on("bandCol") && !first_column && !last_column {
            let odd = band(column, on("firstCol"));
            names.push(if odd { "band1V" } else { "band2V" });
        }
        names.push("wholeTbl");
        Look {
            parts: names
                .iter()
                .filter_map(|name| style.and_then(|el| el.child(name)))
                .collect(),
        }
    };

    // First pass: what each cell holds and how much room it needs.
    let mut cells: Vec<Cell<'_>> = Vec::new();
    let mut words = String::new();
    for (row, tr) in rows.iter().enumerate() {
        if builder.cancel.is_cancelled() {
            return Err(Fail::Cancelled);
        }
        let line = words.len();
        for (column, tc) in tr.all("tc").take(widths.len()).enumerate() {
            // Covered by a merged neighbour.
            if tc.flag("hMerge") == Some(true) || tc.flag("vMerge") == Some(true) {
                continue;
            }
            let span = |name| {
                let span = tc.attr(name).and_then(|text| text.parse::<usize>().ok());
                span.unwrap_or(1).max(1)
            };
            let columns = span("gridSpan").min(widths.len() - column);
            let row_span = span("rowSpan").min(rows.len() - row);
            let look = look_at(row, column, columns);
            let props = tc.child("tcPr");
            let margin =
                |name, default: f32| props.and_then(|el| el.num(name)).unwrap_or(default) * EMU;
            let body = tc.child("txBody");
            if collect && let Some(body) = body {
                if words.len() > line {
                    words.push('\t');
                }
                let text = text::plain(body, builder.number);
                words.push_str(&text.trim_end().replace('\n', " "));
            }
            let inherited = body.map(|body| Inherited {
                layers: body
                    .child("lstStyle")
                    .map(Layer::Levels)
                    .into_iter()
                    .chain([Layer::Fixed(look.text(scope))])
                    .chain(
                        deck.presentation
                            .doc
                            .root()
                            .child("defaultTextStyle")
                            .map(Layer::Levels),
                    )
                    .collect(),
                // Cells keep their anchor and direction in their own properties.
                bodies: props.into_iter().chain(body.child("bodyPr")).collect(),
                scope,
                theme: &sheets.theme,
                number: builder.number,
            });
            let turns = inherited.as_ref().map_or(0, |i| i.frame().turns);
            let content = inherited
                .zip(body)
                .and_then(|(inherited, body)| inherited.read(body))
                .map(|body| TextBody { wrap: true, ..body });
            cells.push(Cell {
                row,
                column,
                rows: row_span,
                columns,
                body: content,
                margins: (
                    margin("marL", 91_440.0),
                    margin("marT", 45_720.0),
                    margin("marR", 91_440.0),
                    margin("marB", 45_720.0),
                ),
                turns,
                fill: props
                    .and_then(|el| paint::fill_in(el, scope, &Fill::None))
                    .or_else(|| look.fill(scope, &sheets.theme))
                    .unwrap_or_default(),
                el: tc,
            });
        }
        if words.len() > line {
            words.push('\n');
        }
    }
    builder.scene.text.push_str(&words);

    let mut heights: Vec<f32> = rows
        .iter()
        .map(|tr| tr.num("h").unwrap_or(0.0).max(0.0) * EMU)
        .collect();
    // Cells in one row first, then those that span several, which only push their last row down.
    for spanning in [false, true] {
        for cell in cells.iter().filter(|cell| (cell.rows > 1) == spanning) {
            let Some(body) = &cell.body else { continue };
            if builder.cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            let (l, t, r, b) = cell.margins;
            let width: f32 = widths[cell.column..cell.column + cell.columns].iter().sum();
            let range = cell.row..cell.row + cell.rows;
            let have: f32 = heights[range.clone()].iter().sum();
            let need = if cell.turns == 0 {
                builder.measure.measure(body, (width - l - r).max(1.0)).1 + t + b
            } else {
                // Turned text runs along the height it is given.
                have
            };
            if need > have {
                heights[range.end - 1] += need - have;
            }
        }
    }

    // Second pass: put everything where it goes.
    let from = (
        place.center.0 - place.size.0 / 2.0,
        place.center.1 - place.size.1 / 2.0,
    );
    let edges = |sizes: &[f32]| {
        let mut at = vec![0.0f32];
        at.extend(sizes.iter().scan(0.0, |sum, size| {
            *sum += size;
            Some(*sum)
        }));
        at
    };
    let (across, down) = (edges(&widths), edges(&heights));
    let total = (across[widths.len()], down[rows.len()]);
    // In a right-to-left table the first column is on the right.
    let mirrored = on("rtl");
    let rect_of = |cell: &Cell<'_>| {
        let (l, r) = (across[cell.column], across[cell.column + cell.columns]);
        let (l, r) = if mirrored {
            (total.0 - r, total.0 - l)
        } else {
            (l, r)
        };
        Rect::new(
            from.0 + l,
            from.1 + down[cell.row],
            from.0 + r,
            from.1 + down[cell.row + cell.rows],
        )
    };
    let plain = |rect: Rect, fill: Fill, stroke: Option<Stroke>, path: Path| {
        Item::Shape(Shape {
            matrix: Matrix::translate(rect.l, rect.t),
            size: (rect.width(), rect.height()),
            outlines: vec![Outline::plain(path)],
            fill,
            stroke,
            shadow: None,
        })
    };

    if let Some(background) = style.and_then(|el| el.child("tblBg")) {
        let fill = paint::fill_in(background, scope, &Fill::None)
            .or_else(|| style_fill(background, scope, &sheets.theme));
        if let Some(fill) = fill.filter(|fill| *fill != Fill::None) {
            let rect = Rect::sized(from.0, from.1, total.0, total.1);
            let path = Path::rect(Rect::new(0.0, 0.0, total.0, total.1));
            builder.scene.items.push(plain(rect, fill, None, path));
        }
    }
    // Two smooth edges that only just meet let a hairline of what is behind them through. So a cell reaches under
    // the neighbours that are drawn after it, where those hide everything.
    let solid: HashMap<(usize, usize), usize> = cells
        .iter()
        .enumerate()
        .filter(|(_, cell)| matches!(cell.fill, Fill::Solid(color) if color.a >= 1.0))
        .flat_map(|(at, cell)| {
            let columns = cell.column..cell.column + cell.columns;
            (cell.row..cell.row + cell.rows)
                .flat_map(move |row| columns.clone().map(move |column| ((row, column), at)))
        })
        .collect();
    let hides = |row, column, at| solid.get(&(row, column)).is_some_and(|by| *by > at);
    for (at, cell) in cells.iter().enumerate() {
        if cell.fill != Fill::None {
            let mut rect = rect_of(cell);
            if matches!(cell.fill, Fill::Solid(_)) {
                let (right, below) = (cell.column + cell.columns, cell.row + cell.rows);
                if (cell.row..below).all(|row| hides(row, right, at)) {
                    let more = widths[right] / 2.0;
                    if mirrored {
                        rect.l -= more;
                    } else {
                        rect.r += more;
                    }
                }
                if (cell.column..right).all(|column| hides(below, column, at)) {
                    rect.b += heights[below] / 2.0;
                }
            }
            let path = Path::rect(Rect::new(0.0, 0.0, rect.width(), rect.height()));
            let fill = cell.fill.clone();
            builder.scene.items.push(plain(rect, fill, None, path));
        }
    }

    // Lines, each at most once per edge: a cell's own win over its style's, and later cells over earlier ones.
    let mut lines: Vec<Option<(Edge, bool, Stroke)>> = Vec::new();
    let mut places: HashMap<Edge, usize> = HashMap::new();
    for cell in &cells {
        let look = look_at(cell.row, cell.column, cell.columns);
        let props = cell.el.child("tcPr");
        let rect = rect_of(cell);
        let outer_top = cell.row == 0;
        let outer_bottom = cell.row + cell.rows == rows.len();
        let outer_first = cell.column == 0;
        let outer_last = cell.column + cell.columns == widths.len();
        let (outer_left, outer_right) = if mirrored {
            (outer_last, outer_first)
        } else {
            (outer_first, outer_last)
        };
        let sides = [
            (
                "lnL",
                "left",
                "insideV",
                outer_left,
                Edge::new(rect.l, rect.t, rect.l, rect.b),
            ),
            (
                "lnR",
                "right",
                "insideV",
                outer_right,
                Edge::new(rect.r, rect.t, rect.r, rect.b),
            ),
            (
                "lnT",
                "top",
                "insideH",
                outer_top,
                Edge::new(rect.l, rect.t, rect.r, rect.t),
            ),
            (
                "lnB",
                "bottom",
                "insideH",
                outer_bottom,
                Edge::new(rect.l, rect.b, rect.r, rect.b),
            ),
        ];
        for (own, side, inside, outer, edge) in sides {
            let own = props.and_then(|el| el.child(own));
            let stroke = match own {
                Some(ln) => paint::stroke(Some(ln), None, scope),
                None => look.border(side, inside, outer, scope, &sheets.theme),
            };
            // A line the cell switches off removes its neighbour's too, as far as that one came from the style.
            let own = own.is_some();
            let line = stroke.map(|stroke| (edge, own, stroke));
            match places.get(&edge) {
                Some(&at) => {
                    if own || lines[at].as_ref().is_none_or(|line| !line.1) && line.is_some() {
                        lines[at] = line;
                    }
                }
                None => {
                    places.insert(edge, lines.len());
                    lines.push(line);
                }
            }
        }
        for (name, from, to) in [
            ("lnTlToBr", (rect.l, rect.t), (rect.r, rect.b)),
            ("lnBlToTr", (rect.l, rect.b), (rect.r, rect.t)),
        ] {
            let ln = props.and_then(|el| el.child(name));
            if let Some(stroke) = ln.and_then(|ln| paint::stroke(Some(ln), None, scope)) {
                lines.push(Some((Edge::new(from.0, from.1, to.0, to.1), true, stroke)));
            }
        }
    }
    // Wide lines go over thin ones, or a thin line's end would stick out into the wide line it meets.
    let mut lines: Vec<_> = lines.into_iter().flatten().collect();
    lines.sort_by(|a, b| a.2.width.total_cmp(&b.2.width));
    let slide = Rect::new(0.0, 0.0, builder.scene.size.0, builder.scene.size.1);
    for (edge, _, mut stroke) in lines {
        // Square ends close the corners.
        if stroke.dash.is_empty() {
            stroke.cap = Cap::Square;
        }
        let [x1, y1, x2, y2] = edge.0.map(|v| v as f32 / 100.0);
        let mut shifts = &[0.0][..];
        if stroke.double {
            stroke.width /= 3.0;
            shifts = &[-1.0, 1.0];
        }
        for shift in shifts {
            // Sideways from the line, which goes across or down.
            let by = shift * stroke.width;
            let (dx, dy) = if x1 == x2 { (by, 0.0) } else { (0.0, by) };
            let path = Path::polyline(&[(x1 + dx, y1 + dy), (x2 + dx, y2 + dy)]);
            let line = plain(slide, Fill::None, Some(stroke.clone()), path);
            builder.scene.items.push(line);
        }
    }

    for cell in cells {
        let rect = rect_of(&cell);
        let Some(body) = cell.body else { continue };
        let (l, t, r, b) = cell.margins;
        let inner = Rect::new(rect.l + l, rect.t + t, rect.r - r, rect.b - b);
        if cell.turns == 0 {
            builder.push_text(Matrix::IDENTITY, inner, body);
        } else {
            let (w, h) = (inner.width().max(1.0), inner.height().max(1.0));
            let matrix = Matrix::translate(-h / 2.0, -w / 2.0)
                .then(Matrix::rotate(90.0 * f32::from(cell.turns)))
                .then(Matrix::translate(inner.center().0, inner.center().1));
            builder.push_text(matrix, Rect::new(0.0, 0.0, h, w), body);
        }
    }
    Ok(())
}

/// A line between two points, in hundredths of a point so that neighbours' edges compare equal.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Edge([i32; 4]);

impl Edge {
    fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Edge {
        Edge([x1, y1, x2, y2].map(|v| (v * 100.0).round() as i32))
    }
}

/// A fill given as a reference to one of the theme's.
fn style_fill(parent: El<'_>, scope: Scope<'_>, theme: &Theme) -> Option<Fill> {
    if let Some(fill) = parent.child("fill") {
        return paint::fill_in(fill, scope, &Fill::None);
    }
    let reference = parent.child("fillRef")?;
    let index = reference.attr("idx")?.parse().ok()?;
    Some(theme.fill(index, scope.color(reference), scope.palette))
}

impl<'a> Look<'a> {
    fn fill(&self, scope: Scope<'_>, theme: &Theme) -> Option<Fill> {
        self.parts
            .iter()
            .find_map(|part| style_fill(part.child("tcStyle")?, scope, theme))
    }

    fn text(&self, scope: Scope<'_>) -> Fixed {
        let styles = || self.parts.iter().filter_map(|part| part.child("tcTxStyle"));
        let flag = |name| {
            styles().find_map(|style| match style.attr(name)? {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            })
        };
        Fixed {
            color: styles().find_map(|style| {
                scope
                    .color(style)
                    .or_else(|| scope.color(style.child("fontRef")?))
            }),
            font: styles().find_map(|style| match style.child("fontRef")?.attr("idx")? {
                "major" => Some(Which::Major),
                "minor" => Some(Which::Minor),
                _ => None,
            }),
            bold: flag("b"),
            italic: flag("i"),
            size: None,
        }
    }

    fn border(
        &self,
        side: &str,
        inside: &str,
        outer: bool,
        scope: Scope<'_>,
        theme: &Theme,
    ) -> Option<Stroke> {
        let found = self.parts.iter().find_map(|part| {
            let borders = part.path(&["tcStyle", "tcBdr"])?;
            // Each part of a style covers several cells, and tells its outside from the lines between them.
            let level = matches!(side, "top" | "bottom");
            let at_edge = match part.name() {
                "wholeTbl" => outer,
                "firstRow" | "lastRow" | "band1H" | "band2H" => outer || level,
                "firstCol" | "lastCol" | "band1V" | "band2V" => outer || !level,
                _ => true,
            };
            let border = borders.child(if at_edge { side } else { inside })?;
            if let Some(ln) = border.child("ln") {
                // "No line" is an answer too, which weaker parts do not get to overrule.
                let says = ln.children().any(paint::is_fill);
                return says.then(|| paint::stroke(Some(ln), None, scope));
            }
            let reference = border.child("lnRef")?;
            let (line, part) = theme.line(reference.attr("idx")?.parse().ok()?)?;
            let scope = Scope {
                palette: scope.palette,
                part,
                placeholder: scope.color(reference),
            };
            Some(paint::stroke(None, Some((line, scope)), scope))
        });
        found.flatten()
    }
}

/// The looks PowerPoint's gallery has, each in black and in the six accents of the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Themed1,
    Themed2,
    Light1,
    Light2,
    Light3,
    Medium1,
    Medium2,
    Medium3,
    Medium4,
    Dark1,
    /// In pairs of accents, so there are only four.
    Dark2,
}

/// The ids of those styles: without an accent, then with the first to the sixth.
const BUILT_IN: [(Family, &[&str]); 11] = [
    (
        Family::Themed1,
        &[
            "2D5ABB26-0587-4C30-8999-92F81FD0307C",
            "3C2FFA5D-87B4-456A-9821-1D502468CF0F",
            "284E427A-3D55-4303-BF80-6455036E1DE7",
            "69C7853C-536D-4A76-A0AE-DD22124D55A5",
            "775DCB02-9BB8-47FD-8907-85C794F793BA",
            "35758FB7-9AC5-4552-8A53-C91805E547FA",
            "08FB837D-C827-4EFA-A057-4D05807E0F7C",
        ],
    ),
    (
        Family::Themed2,
        &[
            "5940675A-B579-460E-94D1-54222C63F5DA",
            "D113A9D2-9D6B-4929-AA2D-F23B5EE8CBE7",
            "18603FDC-E32A-4AB5-989C-0864C3EAD2B8",
            "306799F8-075E-4A3A-A7F6-7FBC6576F1A4",
            "E269D01E-BC32-4049-B463-5C60D7B0CCD2",
            "327F97BB-C833-4FB7-BDE5-3F7075034690",
            "638B1855-1B75-4FBE-930C-398BA8C253C6",
        ],
    ),
    (
        Family::Light1,
        &[
            "9D7B26C5-4107-4FEC-AEDC-1716B250A1EF",
            "3B4B98B0-60AC-42C2-AFA5-B58CD77FA1E5",
            "0E3FDE45-AF77-4B5C-9715-49D594BDF05E",
            "C083E6E3-FA7D-4D7B-A595-EF9225AFEA82",
            "D27102A9-8310-4765-A935-A1911B00CA55",
            "5FD0F851-EC5A-4D38-B0AD-8093EC10F338",
            "68D230F3-CF80-4859-8CE7-A43EE81993B5",
        ],
    ),
    (
        Family::Light2,
        &[
            "7E9639D4-E3E2-4D34-9284-5A2195B3D0D7",
            "69012ECD-51FC-41F1-AA8D-1B2483CD663E",
            "72833802-FEF1-4C79-8D5D-14CF1EAF98D9",
            "F2DE63D5-997A-4646-A377-4702673A728D",
            "17292A2E-F333-43FB-9621-5CBBE7FDCDCB",
            "5A111915-BE36-4E01-A7E5-04B1672EAD32",
            "912C8C85-51F0-491E-9774-3900AFEF0FD7",
        ],
    ),
    (
        Family::Light3,
        &[
            "616DA210-FB5B-4158-B5E0-FEB733F419BA",
            "BC89EF96-8CEA-46FF-86C4-4CE0E7609802",
            "5DA37D80-6434-44D0-A028-1B22A696006F",
            "8799B23B-EC83-4686-B30A-512413B5E67A",
            "ED083AE6-46FA-4A59-8FB0-9F97EB10719F",
            "BDBED569-4797-4DF1-A0F4-6AAB3CD982D8",
            "E8B1032C-EA38-4F05-BA0D-38AFFFC7BED3",
        ],
    ),
    (
        Family::Medium1,
        &[
            "793D81CF-94F2-401A-BA57-92F5A7B2D0C5",
            "B301B821-A1FF-4177-AEE7-76D212191A09",
            "9DCAF9ED-07DC-4A11-8D7F-57B35C25682E",
            "1FECB4D8-DB02-4DC6-A0A2-4F2EBAE1DC90",
            "1E171933-4619-4E11-9A3F-F7608DF75F80",
            "FABFCF23-3B69-468F-B69F-88F6DE6A72F2",
            "10A1B5D5-9B99-4C35-A422-299274C87663",
        ],
    ),
    (
        Family::Medium2,
        &[
            "073A0DAA-6AF3-43AB-8588-CEC1D06C72B9",
            "5C22544A-7EE6-4342-B048-85BDC9FD1C3A",
            "21E4AEA4-8DFA-4A89-87EB-49C32662AFE0",
            "F5AB1C69-6EDB-4FF4-983F-18BD219EF322",
            "00A15C55-8517-42AA-B614-E9B94910E393",
            "7DF18680-E054-41AD-8BC1-D1AEF772440D",
            "93296810-A885-4BE3-A3E7-6D5BEEA58F35",
        ],
    ),
    (
        Family::Medium3,
        &[
            "8EC20E35-A176-4012-BC5E-935CFFF8708E",
            "6E25E649-3F16-4E02-A733-19D2CDBF48F0",
            "85BE263C-DBD7-4A20-BB59-AAB30ACAA65A",
            "EB344D84-9AFB-497E-A393-DC336BA19D2E",
            "EB9631B5-78F2-41C9-869B-9F39066F8104",
            "74C1A8A3-306A-4EB7-A6B1-4F7E0EB9C5D6",
            "2A488322-F2BA-4B5B-9748-0D474271808F",
        ],
    ),
    (
        Family::Medium4,
        &[
            "D7AC3CCA-C797-4891-BE02-D94E43425B78",
            "69CF1AB2-1976-4502-BF36-3FF5EA218861",
            "8A107856-5554-42FB-B03E-39F5DBC370BA",
            "0505E3EF-67EA-436B-97B2-0124C06EBD24",
            "C4B1156A-380E-4F78-BDF5-A606A8083BF9",
            "22838BEF-8BB2-4498-84A7-C5851F593DF1",
            "16D9F66E-5EB9-4882-86FB-DCBF35E3C3E4",
        ],
    ),
    (
        Family::Dark1,
        &[
            "E8034E78-7F5D-4C2E-B375-FC64B27BC917",
            "125E5076-3810-47DD-B79F-674D7AD40C01",
            "37CE84F3-28C3-443E-9E96-99CF82512B78",
            "D03447BB-5D67-496B-8E87-E561075AD55C",
            "E929F9F4-4A8F-4326-A1B4-22849713DDAB",
            "8FD4443E-F989-4FC4-A0C8-D5A2AF1F390B",
            "AF606853-7671-496A-8E4F-DF71F8EC918B",
        ],
    ),
    (
        Family::Dark2,
        &[
            "5202B0CA-FC54-4496-8BCA-5EF66A818D29",
            "0660B408-B3CF-4A94-85FC-2B1E0A45F4A2",
            "91EBBBCC-DAD2-459C-BE2E-F6DE35CF9A28",
            "46F890A9-2807-4EBB-B81D-B2AA78EC7F39",
        ],
    ),
];

/// The styles that PowerPoint knows without the file storing them. PowerPoint itself stores every style a deck uses;
/// other programs name these and leave them out.
fn built_in(id: &str) -> Option<Doc> {
    let id = id.trim_matches(['{', '}']);
    let (look, number) = BUILT_IN.iter().find_map(|(look, ids)| {
        let number = ids
            .iter()
            .position(|known| known.eq_ignore_ascii_case(id))?;
        Some((*look, number))
    })?;
    let xml = Written::new(look, number).style();
    Doc::parse(xml.as_bytes(), &Cancel::new()).ok()
}

/// Writes a built-in style the way a deck would store it.
struct Written {
    look: Family,
    number: usize,
    /// The colour everything is in.
    main: String,
}

const EVERY_SIDE: [&str; 6] = ["left", "right", "top", "bottom", "insideH", "insideV"];
const OUTSIDE: [&str; 4] = ["left", "right", "top", "bottom"];

/// A theme colour, changed: `tint 20000`.
fn color(name: &str, change: &str) -> String {
    match change.split_once(' ') {
        Some((what, by)) => {
            format!("<schemeClr val='{name}'><{what} val='{by}'/></schemeClr>")
        }
        None => format!("<schemeClr val='{name}'/>"),
    }
}

fn fill(color: &str) -> String {
    format!("<fill><solidFill>{color}</solidFill></fill>")
}

/// Lines of a width in EMU. `kind` is `sng` or `dbl`.
fn lines(sides: &[&str], width: u32, kind: &str, color: &str) -> String {
    let line = |side: &&str| {
        format!(
            "<{side}><ln w='{width}' cmpd='{kind}'><solidFill>{color}</solidFill></ln></{side}>"
        )
    };
    sides.iter().map(line).collect()
}

/// Lines in one of the theme's styles.
fn theme_lines(sides: &[&str], index: u32, color: &str) -> String {
    let line = |side: &&str| format!("<{side}><lnRef idx='{index}'>{color}</lnRef></{side}>");
    sides.iter().map(line).collect()
}

/// One part of a style: whether its text is bold and in what colour, its lines, and its fill.
fn part(name: &str, bold: bool, text: &str, lines: &str, fill: &str) -> String {
    let bold = if bold { " b='on'" } else { "" };
    let font = if text.is_empty() {
        ""
    } else {
        "<fontRef idx='minor'/>"
    };
    format!(
        "<{name}><tcTxStyle{bold}>{font}{text}</tcTxStyle>\
         <tcStyle><tcBdr>{lines}</tcBdr>{fill}</tcStyle></{name}>"
    )
}

impl Written {
    fn new(look: Family, number: usize) -> Written {
        let accent = |number: usize| format!("accent{number}");
        let main = match (look, number) {
            (
                Family::Light1
                | Family::Light2
                | Family::Light3
                | Family::Themed1
                | Family::Themed2,
                0,
            ) => "tx1".into(),
            (_, 0) => "dk1".into(),
            (Family::Dark2, pair) => accent(pair * 2 - 1),
            (_, number) => accent(number),
        };
        Written { look, number, main }
    }

    /// The colour everything is in, changed.
    fn main(&self, change: &str) -> String {
        color(&self.main, change)
    }

    /// Every other row, and every other column.
    fn bands(fill: &str) -> String {
        part("band1H", false, "", "", fill) + &part("band1V", false, "", "", fill)
    }

    /// The first and the last column.
    fn columns(text: &str, fill: &str) -> String {
        part("firstCol", true, text, "", fill) + &part("lastCol", true, text, "", fill)
    }

    fn style(&self) -> String {
        let plain = self.main("");
        let [dark, light] = ["dk1", "lt1"].map(|name| color(name, ""));
        let text = color("tx1", "");
        let whole =
            |text: &str, lines: &str, fill: &str| part("wholeTbl", false, text, lines, fill);
        let first_row =
            |text: &str, lines: &str, fill: &str| part("firstRow", true, text, lines, fill);
        let last_row =
            |text: &str, lines: &str, fill: &str| part("lastRow", true, text, lines, fill);
        // What closes a table off above its totals.
        let double = |color: &str| lines(&["top"], 50_800, "dbl", color);
        let single = |sides: &[&str], width: u32, color: &str| lines(sides, width, "sng", color);
        let parts = match self.look {
            // "No Style, No Grid" and "No Style, Table Grid".
            Family::Themed1 if self.number == 0 => vec![whole(&text, "", "")],
            Family::Themed2 if self.number == 0 => {
                vec![whole(&text, &single(&EVERY_SIDE, 12_700, &text), "")]
            }
            Family::Themed1 => vec![
                whole(&dark, &theme_lines(&EVERY_SIDE, 1, &plain), ""),
                Self::bands(&fill(&self.main("alpha 40000"))),
                part(
                    "firstCol",
                    true,
                    "",
                    &theme_lines(&["right"], 2, &plain),
                    "",
                ),
                part("lastCol", true, "", &theme_lines(&["left"], 2, &plain), ""),
                last_row("", &theme_lines(&["top"], 2, &plain), ""),
                first_row(&light, &theme_lines(&["bottom"], 2, &light), &fill(&plain)),
            ],
            Family::Themed2 => vec![
                format!("<tblBg><fillRef idx='3'>{plain}</fillRef></tblBg>"),
                whole(
                    &light,
                    &theme_lines(&OUTSIDE, 1, &self.main("tint 50000")),
                    "",
                ),
                Self::bands(&fill(&color("lt1", "alpha 20000"))),
                part(
                    "firstCol",
                    true,
                    "",
                    &theme_lines(&["right"], 2, &light),
                    "",
                ),
                part("lastCol", true, "", &theme_lines(&["left"], 2, &light), ""),
                last_row("", &theme_lines(&["top"], 2, &light), ""),
                first_row("", &theme_lines(&["bottom"], 3, &light), ""),
            ],
            Family::Light1 => vec![
                whole(&text, &single(&["top", "bottom"], 12_700, &plain), ""),
                Self::bands(&fill(&self.main("alpha 20000"))),
                Self::columns("", ""),
                last_row("", &single(&["top"], 12_700, &plain), ""),
                first_row("", &single(&["bottom"], 12_700, &plain), ""),
            ],
            Family::Light2 => {
                let level = theme_lines(&["top", "bottom"], 1, &plain);
                let upright = theme_lines(&["left", "right"], 1, &plain);
                vec![
                    whole(&text, &theme_lines(&OUTSIDE, 1, &plain), ""),
                    part("band1H", false, "", &level, ""),
                    part("band1V", false, "", &upright, ""),
                    part("band2V", false, "", &upright, ""),
                    Self::columns("", ""),
                    last_row("", &double(&plain), ""),
                    first_row(
                        &color("bg1", ""),
                        "",
                        &format!("<fillRef idx='1'>{plain}</fillRef>"),
                    ),
                ]
            }
            Family::Light3 => vec![
                whole(&text, &single(&EVERY_SIDE, 12_700, &plain), ""),
                Self::bands(&fill(&self.main("alpha 20000"))),
                Self::columns("", ""),
                last_row("", &double(&plain), ""),
                first_row(&plain, &single(&["bottom"], 25_400, &plain), ""),
            ],
            Family::Medium1 => {
                let sides = ["left", "right", "top", "bottom", "insideH"];
                vec![
                    whole(&dark, &single(&sides, 12_700, &plain), &fill(&light)),
                    Self::bands(&fill(&self.main("tint 20000"))),
                    Self::columns("", ""),
                    last_row("", &double(&plain), &fill(&light)),
                    first_row(&light, "", &fill(&plain)),
                ]
            }
            Family::Medium2 => vec![
                whole(
                    &dark,
                    &single(&EVERY_SIDE, 12_700, &light),
                    &fill(&self.main("tint 20000")),
                ),
                Self::bands(&fill(&self.main("tint 40000"))),
                Self::columns(&light, &fill(&plain)),
                last_row(&light, &single(&["top"], 38_100, &light), &fill(&plain)),
                first_row(&light, &single(&["bottom"], 38_100, &light), &fill(&plain)),
            ],
            Family::Medium3 => vec![
                whole(
                    &dark,
                    &single(&["top", "bottom"], 25_400, &dark),
                    &fill(&light),
                ),
                Self::bands(&fill(&color("dk1", "tint 20000"))),
                Self::columns(&light, &fill(&plain)),
                last_row("", &double(&dark), &fill(&light)),
                // The columns' light text would be lost on the last row's light fill.
                part("swCell", true, &dark, "", ""),
                part("seCell", true, &dark, "", ""),
                first_row(&light, &single(&["bottom"], 25_400, &dark), &fill(&plain)),
            ],
            Family::Medium4 => {
                let pale = fill(&self.main("tint 20000"));
                vec![
                    whole(&dark, &single(&EVERY_SIDE, 12_700, &plain), &pale),
                    Self::bands(&fill(&self.main("tint 40000"))),
                    Self::columns("", ""),
                    last_row("", &single(&["top"], 25_400, &plain), &pale),
                    first_row("", "", &pale),
                ]
            }
            Family::Dark1 => {
                // Without an accent the shades are of grey, and light enough for dark text.
                let (text, shades) = if self.number == 0 {
                    (
                        &dark,
                        ["tint 20000", "tint 40000", "tint 60000", "tint 60000"],
                    )
                } else {
                    (&light, ["", "shade 60000", "shade 60000", "shade 40000"])
                };
                let [body, band, columns, last] = shades.map(|change| fill(&self.main(change)));
                vec![
                    whole(text, "", &body),
                    Self::bands(&band),
                    part(
                        "firstCol",
                        true,
                        "",
                        &single(&["right"], 25_400, &light),
                        &columns,
                    ),
                    part(
                        "lastCol",
                        true,
                        "",
                        &single(&["left"], 25_400, &light),
                        &columns,
                    ),
                    last_row("", &single(&["top"], 25_400, &light), &last),
                    first_row(&light, &single(&["bottom"], 25_400, &light), &fill(&dark)),
                ]
            }
            Family::Dark2 => {
                let pale = fill(&self.main("tint 20000"));
                let header = match self.number {
                    0 => color("dk1", ""),
                    pair => color(&format!("accent{}", pair * 2), ""),
                };
                vec![
                    whole(&dark, "", &pale),
                    Self::bands(&fill(&self.main("tint 40000"))),
                    Self::columns("", ""),
                    last_row("", &double(&dark), &pale),
                    first_row(&light, "", &fill(&header)),
                ]
            }
        };
        format!("<tblStyle>{}</tblStyle>", parts.concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_style_can_be_read() {
        let mut seen = std::collections::HashSet::new();
        for (look, ids) in BUILT_IN {
            for id in ids {
                assert!(seen.insert(*id), "{id} twice");
                let doc = built_in(&format!("{{{id}}}")).unwrap();
                let whole = doc.root().child("wholeTbl").unwrap();
                assert!(
                    whole.path(&["tcTxStyle", "schemeClr"]).is_some(),
                    "{look:?}"
                );
            }
        }
        assert_eq!(seen.len(), 10 * 7 + 4);
        assert!(built_in("{00000000-0000-0000-0000-000000000000}").is_none());
        assert!(built_in("").is_none());
    }
}
