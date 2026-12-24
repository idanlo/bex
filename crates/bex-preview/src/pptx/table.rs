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
use crate::api::Cancel;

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
) {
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
        return;
    }
    if widths.len() * rows.len() > MAX_CELLS {
        builder.scene.simplified = true;
        return;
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
    for cell in &cells {
        if cell.fill != Fill::None {
            let rect = rect_of(cell);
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
    for (edge, _, mut stroke) in lines.into_iter().flatten() {
        // Square ends close the corners.
        if stroke.dash.is_empty() {
            stroke.cap = Cap::Square;
        }
        let [x1, y1, x2, y2] = edge.0.map(|v| v as f32 / 100.0);
        let slide = Rect::new(0.0, 0.0, builder.scene.size.0, builder.scene.size.1);
        let path = Path::polyline(&[(x1, y1), (x2, y2)]);
        builder
            .scene
            .items
            .push(plain(slide, Fill::None, Some(stroke), path));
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
        self.parts.iter().find_map(|part| {
            let borders = part.path(&["tcStyle", "tcBdr"])?;
            // The style of the whole table tells its outside from its inside. Its parts name sides only.
            let border = if outer || part.name() != "wholeTbl" {
                borders.child(side)?
            } else {
                borders.child(inside)?
            };
            if let Some(ln) = border.child("ln") {
                return paint::stroke(Some(ln), None, scope);
            }
            let reference = border.child("lnRef")?;
            let (line, part) = theme.line(reference.attr("idx")?.parse().ok()?)?;
            let scope = Scope {
                palette: scope.palette,
                part,
                placeholder: scope.color(reference),
            };
            paint::stroke(None, Some((line, scope)), scope)
        })
    }
}

/// The styles that PowerPoint knows without the file storing them, as far as they are common: the default "Medium
/// Style 2" in all its colours, and the two plain ones. PowerPoint itself stores every style a deck uses; other
/// programs name these and leave them out.
fn built_in(id: &str) -> Option<Doc> {
    let accent = match id {
        "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}" => "accent1",
        "{21E4AEA4-8DFA-4A89-87EB-49C32662AFE0}" => "accent2",
        "{F5AB1C69-6EDB-4FF4-983F-18BD219EF322}" => "accent3",
        "{00A15C55-8517-42AA-B614-E9B94910E393}" => "accent4",
        "{7DF18680-E054-41AD-8BC1-D1AEF772440D}" => "accent5",
        "{93296810-A885-4BE3-A3E7-6D5BEEA58F35}" => "accent6",
        "{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}" => "dk1",
        "{5940675A-B579-460E-94D1-54222C63F5DA}" => {
            let line = "<ln w='12700'><solidFill><schemeClr val='tx1'/></solidFill></ln>";
            let sides: String = ["left", "right", "top", "bottom", "insideH", "insideV"]
                .iter()
                .map(|side| format!("<{side}>{line}</{side}>"))
                .collect();
            return parse(&format!(
                "<tblStyle><wholeTbl><tcTxStyle><fontRef idx='minor'/><schemeClr val='tx1'/></tcTxStyle>\
                 <tcStyle><tcBdr>{sides}</tcBdr></tcStyle></wholeTbl></tblStyle>"
            ));
        }
        _ => return None,
    };
    let line = |side: &str, width: u32| {
        format!(
            "<{side}><ln w='{width}'><solidFill><schemeClr val='lt1'/></solidFill></ln></{side}>"
        )
    };
    let all: String = ["left", "right", "top", "bottom", "insideH", "insideV"]
        .iter()
        .map(|side| line(side, 12_700))
        .collect();
    let solid = format!("<fill><solidFill><schemeClr val='{accent}'/></solidFill></fill>");
    let tint = |tint: u32| {
        format!(
            "<fill><solidFill><schemeClr val='{accent}'><tint val='{tint}'/></schemeClr></solidFill></fill>"
        )
    };
    let strong = "<tcTxStyle b='on'><fontRef idx='minor'/><schemeClr val='lt1'/></tcTxStyle>";
    parse(&format!(
        "<tblStyle><wholeTbl><tcTxStyle><fontRef idx='minor'/><schemeClr val='dk1'/></tcTxStyle>\
         <tcStyle><tcBdr>{all}</tcBdr>{}</tcStyle></wholeTbl>\
         <band1H><tcStyle><tcBdr/>{}</tcStyle></band1H><band1V><tcStyle><tcBdr/>{}</tcStyle></band1V>\
         <lastCol>{strong}<tcStyle><tcBdr/>{solid}</tcStyle></lastCol>\
         <firstCol>{strong}<tcStyle><tcBdr/>{solid}</tcStyle></firstCol>\
         <lastRow>{strong}<tcStyle><tcBdr>{}</tcBdr>{solid}</tcStyle></lastRow>\
         <firstRow>{strong}<tcStyle><tcBdr>{}</tcBdr>{solid}</tcStyle></firstRow></tblStyle>",
        tint(20_000),
        tint(40_000),
        tint(40_000),
        line("top", 38_100),
        line("bottom", 38_100),
    ))
}

fn parse(xml: &str) -> Option<Doc> {
    Doc::parse(xml.as_bytes(), &Cancel::new()).ok()
}
