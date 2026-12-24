//! Charts, drawn from the values PowerPoint stores beside the workbook: columns, bars, lines, areas, pies, rings and
//! points, alone or combined on two value axes. Three-dimensional charts are drawn flat.
//!
//! The file leaves most of a chart's looks to the program that shows it, so spacing, automatic scales and default
//! colours follow what PowerPoint does as closely as could be told from its charts. Other kinds (radar, stock,
//! surface) are left to a stand-in.

use super::{
    color::{Color, Palette},
    deck::Part,
    geometry::{Matrix, Outline, Path, Rect, Step},
    numbers,
    paint::{self, EMU, Scope},
    scene::{Align, CharStyle, Fill, Item, Shape, Shrink, Stroke, TextBody},
    slide::{Builder, Place},
    text::{self, Fixed, Inherited, Layer},
    xml::El,
};

/// More points than this are not drawn: at slide size they would be a solid block anyway.
const MAX_POINTS: usize = 20_000;
/// Names and labels are cut to this many letters before anything measures them.
const LONGEST_LABEL: usize = 1000;
/// How far tick marks reach out from their axis.
const TICK: f32 = 3.6;
const MINOR_TICK: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bar {
        sideways: bool,
        gap: f32,
        overlap: f32,
    },
    Line,
    Area,
    Pie {
        hole: f32,
        start: f32,
    },
    Scatter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grouping {
    Apart,
    Stacked,
    Percent,
}

struct Series<'a> {
    el: El<'a>,
    /// Decides the automatic colour.
    index: usize,
    name: String,
    values: Vec<Option<f64>>,
    /// Horizontal positions, for points only.
    x: Vec<Option<f64>>,
    code: String,
    fill: Option<Fill>,
    line: Option<Stroke>,
}

struct Plot<'a> {
    kind: Kind,
    grouping: Grouping,
    /// One series whose points each have their own colour.
    varied: bool,
    series: Vec<Series<'a>>,
    labels: Option<El<'a>>,
    axes: Vec<&'a str>,
    el: El<'a>,
}

impl<'a> Plot<'a> {
    fn points_style(&self) -> &'a str {
        self.el.val("scatterStyle").unwrap_or("lineMarker")
    }

    /// Whether points are joined by lines.
    fn has_lines(&self) -> bool {
        self.kind != Kind::Scatter || self.points_style() != "marker"
    }

    /// Whether points have markers although their series does not say how those look.
    fn has_markers(&self) -> bool {
        if self.kind == Kind::Scatter {
            return !self.points_style().ends_with("line");
        }
        let marker = self.el.child("marker");
        marker.is_some_and(|el| el.flag("val") != Some(false))
    }
}

/// A value axis: which value is where.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scale {
    min: f64,
    max: f64,
    step: f64,
    log: Option<f64>,
    reversed: bool,
    /// The value where bars start and the other axis crosses.
    cross: f64,
}

impl Scale {
    /// Where a value is, from 0 at the start of the axis to 1 at its end.
    fn at(&self, value: f64) -> f32 {
        let part = match self.log {
            Some(base) => {
                let log = |v: f64| v.max(f64::MIN_POSITIVE).log(base);
                (log(value) - log(self.min)) / (log(self.max) - log(self.min))
            }
            None => (value - self.min) / (self.max - self.min),
        };
        let part = if part.is_finite() {
            part.clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if self.reversed { 1.0 - part } else { part }
    }

    fn ticks(&self) -> Vec<f64> {
        let mut ticks = Vec::new();
        if let Some(base) = self.log {
            let mut tick = self.min;
            while tick <= self.max * 1.0001 && ticks.len() < 40 {
                ticks.push(tick);
                tick *= base;
            }
            return ticks;
        }
        for i in 0..200 {
            let tick = self.min + self.step * f64::from(i);
            if tick > self.max + self.step * 1e-6 {
                break;
            }
            // Adding up 0.1s leaves dust that shows as -0.
            ticks.push(if tick.abs() < self.step * 1e-6 {
                0.0
            } else {
                tick
            });
        }
        ticks
    }

    /// Fits an axis to its values. `ax` can fix any part of it; `room` is how many labels fit.
    fn fit(ax: Option<El<'_>>, low: f64, high: f64, percent: bool, room: f32) -> Scale {
        let scale = Scale::fit_unchecked(ax, low, high, percent, room);
        // An axis can be told to end before it starts, or anywhere at all.
        let sane = [scale.min, scale.max, scale.step]
            .iter()
            .all(|v| v.is_finite())
            && scale.min < scale.max
            && scale.step > 0.0;
        if !sane {
            return Scale {
                min: 0.0,
                max: 1.0,
                step: 0.2,
                log: None,
                reversed: scale.reversed,
                cross: 0.0,
            };
        }
        let cross = match scale.log {
            Some(_) => scale.min,
            None => 0f64.clamp(scale.min, scale.max),
        };
        Scale { cross, ..scale }
    }

    fn fit_unchecked(ax: Option<El<'_>>, low: f64, high: f64, percent: bool, room: f32) -> Scale {
        let scaling = ax.and_then(|el| el.child("scaling"));
        let given = |name: &str| {
            let text = scaling.and_then(|el| el.val(name))?;
            text.parse::<f64>().ok().filter(|v| v.is_finite())
        };
        let reversed = scaling.and_then(|el| el.val("orientation")) == Some("maxMin");
        let (fixed_min, fixed_max) = (given("min"), given("max"));
        if let Some(base) = given("logBase").filter(|base| *base > 1.0) {
            let min = fixed_min
                .filter(|v| *v > 0.0)
                .unwrap_or_else(|| base.powf(low.max(1e-9).log(base).floor()));
            let max = fixed_max
                .filter(|v| *v > min)
                .unwrap_or_else(|| base.powf(high.max(min).log(base).ceil()));
            return Scale {
                min,
                max: if max > min { max } else { min * base },
                step: base,
                log: Some(base),
                reversed,
                cross: min,
            };
        }
        let (mut low, mut high) = (low, high);
        if low > high {
            (low, high) = (0.0, 1.0);
        }
        if percent {
            (low, high) = (low.min(0.0).floor(), if high > 0.0 { 1.0 } else { 0.0 });
        } else {
            // Values that are all close together get an axis of their own range, others start at zero.
            let spread = high - low;
            if low >= 0.0 && (spread >= high / 6.0 || spread == 0.0) {
                low = 0.0;
            } else if high <= 0.0 && (spread >= -low / 6.0 || spread == 0.0) {
                high = 0.0;
            } else if low > 0.0 || high < 0.0 {
                low -= spread / 2.0;
            }
            // A little air beyond the furthest value.
            let air = (high - low) * 0.05;
            if high > 0.0 {
                high += air;
            }
            if low < 0.0 {
                low -= air;
            }
        }
        let min = fixed_min.unwrap_or(low);
        let max = fixed_max.unwrap_or(high);
        let max = if max > min { max } else { min + 1.0 };
        let step = ax
            .and_then(|el| el.val("majorUnit"))
            .and_then(|text| text.parse::<f64>().ok())
            .filter(|step| *step > 0.0 && (max - min) / step < 200.0)
            .unwrap_or_else(|| nice((max - min) / f64::from(room.clamp(2.0, 10.0))));
        Scale {
            min: fixed_min.unwrap_or_else(|| (min / step + 1e-9).floor() * step),
            max: fixed_max.unwrap_or_else(|| (max / step - 1e-9).ceil() * step),
            step,
            log: None,
            reversed,
            cross: 0.0,
        }
    }

    /// Moves the crossing to where the other axis says it crosses this one.
    fn crossed_by(mut self, other: Option<El<'_>>) -> Scale {
        let given = |name: &str| other.and_then(|ax| ax.val(name));
        let at = given("crossesAt").and_then(|text| text.parse::<f64>().ok());
        self.cross = match (at.filter(|at| at.is_finite()), given("crosses")) {
            (Some(at), _) => at.clamp(self.min, self.max),
            (None, Some("min")) => self.min,
            (None, Some("max")) => self.max,
            _ => self.cross,
        };
        self
    }
}

/// The next step people like to count in: 1, 2 or 5 times a power of ten.
fn nice(step: f64) -> f64 {
    let power = 10f64.powf(step.log10().floor());
    let digit = step / power;
    let digit = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .find(|nice| digit <= nice * 1.000_001)
        .unwrap_or(10.0);
    digit * power
}

/// Draws a chart into its place. `false`, with nothing drawn, if it is of a kind or shape that is not covered.
pub fn add(builder: &mut Builder<'_>, part: &Part, place: Place, collect: bool) -> bool {
    let root = part.doc.root();
    let sheets = builder.sheets;
    let scope = Scope {
        palette: &sheets.palette,
        part,
        placeholder: None,
    };
    let Some((chart, area)) = root
        .child("chart")
        .and_then(|chart| Some((chart, chart.child("plotArea")?)))
    else {
        return false;
    };
    let mut plots = Vec::new();
    for el in area.children().filter(|el| el.name().ends_with("Chart")) {
        match plot(el, scope) {
            Some(plot) => plots.push(plot),
            None => return false,
        }
    }
    let points: usize = plots
        .iter()
        .flat_map(|plot| &plot.series)
        .map(|series| series.values.len())
        .sum();
    if points == 0 || points > MAX_POINTS {
        return false;
    }
    // Drawn without these: the picture is right but incomplete.
    if [
        "trendline",
        "errBars",
        "upDownBars",
        "hiLowLines",
        "dropLines",
    ]
    .iter()
    .any(|name| area.find(name).is_some())
    {
        builder.scene.simplified = true;
    }

    let frame = Rect::sized(
        place.center.0 - place.size.0 / 2.0,
        place.center.1 - place.size.1 / 2.0,
        place.size.0,
        place.size.1,
    );
    let names_code = area
        .children()
        .find(|el| matches!(el.name(), "catAx" | "dateAx"))
        .and_then(own_code);
    let categories = categories(&plots, names_code);
    let mut drawing = Drawing {
        frame,
        base: Fixed {
            size: Some(10.0),
            color: Some(sheets.palette.named("tx1")),
            ..Fixed::default()
        },
        root_text: root.child("txPr"),
        scope,
        builder,
    };
    drawing.chart(root, chart, area, &plots, &categories, collect);
    true
}

/// Reads one `barChart`, `lineChart` and so on.
fn plot<'a>(el: El<'a>, scope: Scope<'_>) -> Option<Plot<'a>> {
    let num = |name: &str, default: f32| {
        el.child(name)
            .and_then(|el| el.num("val"))
            .unwrap_or(default)
    };
    let grouping = match el.val("grouping") {
        Some("stacked") => Grouping::Stacked,
        Some("percentStacked") => Grouping::Percent,
        _ => Grouping::Apart,
    };
    let kind = match el.name() {
        "barChart" | "bar3DChart" => Kind::Bar {
            sideways: el.val("barDir") == Some("bar"),
            gap: num("gapWidth", 150.0).clamp(0.0, 500.0) / 100.0,
            overlap: match grouping {
                Grouping::Apart => num("overlap", 0.0).clamp(-100.0, 100.0) / 100.0,
                _ => 1.0,
            },
        },
        "lineChart" | "line3DChart" => Kind::Line,
        "areaChart" | "area3DChart" => Kind::Area,
        "pieChart" | "pie3DChart" => Kind::Pie {
            hole: 0.0,
            start: num("firstSliceAng", 0.0),
        },
        "doughnutChart" => Kind::Pie {
            hole: num("holeSize", 50.0).clamp(10.0, 90.0) / 100.0,
            start: num("firstSliceAng", 0.0),
        },
        "scatterChart" => Kind::Scatter,
        _ => return None,
    };
    let series: Vec<Series<'a>> = el
        .all("ser")
        .enumerate()
        .map(|(position, ser)| {
            let index = ser.val("idx").and_then(|text| text.parse().ok());
            let props = ser.child("spPr");
            let (values, code) = numbers_of(ser.child("val").or_else(|| ser.child("yVal")));
            Series {
                el: ser,
                index: index.unwrap_or(position),
                name: words_of(ser.child("tx"), None).join(" "),
                values,
                x: numbers_of(ser.child("xVal")).0,
                code,
                fill: props.and_then(|el| paint::fill_in(el, scope, &Fill::None)),
                line: props
                    .and_then(|el| el.child("ln"))
                    .and_then(|ln| paint::stroke(Some(ln), None, scope)),
            }
        })
        .collect();
    let vary = el.child("varyColors").map_or(
        // Left out, the standard's default is on, and PowerPoint only follows it for pies.
        matches!(kind, Kind::Pie { .. }),
        |el| el.flag("val").unwrap_or(true),
    );
    Some(Plot {
        kind,
        grouping,
        varied: vary && (series.len() == 1 || matches!(kind, Kind::Pie { .. })),
        series,
        labels: el.child("dLbls"),
        axes: el.all("axId").filter_map(|id| id.attr("val")).collect(),
        el,
    })
}

/// The stored points of a reference or literal, by their index.
fn points<'a>(el: El<'a>) -> impl Iterator<Item = (usize, El<'a>)> {
    el.all("pt").filter_map(|pt| {
        let index = pt.attr("idx")?.parse::<usize>().ok()?;
        (index < MAX_POINTS).then_some((index, pt))
    })
}

fn cache<'a>(el: Option<El<'a>>) -> Option<El<'a>> {
    [
        "strCache",
        "numCache",
        "multiLvlStrCache",
        "strLit",
        "numLit",
    ]
    .iter()
    .find_map(|name| el?.find(name))
}

fn count_of(cache: El<'_>) -> usize {
    let stated = cache.val("ptCount").and_then(|text| text.parse().ok());
    let last = points(cache).map(|(index, _)| index + 1).max();
    stated.unwrap_or(0).max(last.unwrap_or(0)).min(MAX_POINTS)
}

/// Stored numbers and their format.
fn numbers_of(el: Option<El<'_>>) -> (Vec<Option<f64>>, String) {
    let Some(cache) = cache(el) else {
        return (Vec::new(), String::new());
    };
    let mut values = vec![None; count_of(cache)];
    for (index, pt) in points(cache) {
        let value = pt
            .child("v")
            .and_then(|v| v.text().trim().parse::<f64>().ok());
        // Kept far enough from the largest number there is that adding values up cannot reach it.
        values[index] = value
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-1e290, 1e290));
    }
    let code = cache.child("formatCode").map_or("General", El::text);
    (values, code.to_owned())
}

/// Stored names. Numbers, which are mostly dates, are written in the axis's format if it has one, else in their own.
fn words_of(el: Option<El<'_>>, axis_code: Option<&str>) -> Vec<String> {
    let shortened = |text: &str| text.chars().take(LONGEST_LABEL).collect::<String>();
    if let Some(v) = el.and_then(|el| el.child("v")) {
        return vec![shortened(v.text())];
    }
    let Some(mut cache) = cache(el) else {
        return Vec::new();
    };
    let mut words = vec![String::new(); count_of(cache)];
    let numeric = matches!(cache.name(), "numCache" | "numLit");
    // With several levels, the first is the one next to the axis.
    if let Some(level) = cache.child("lvl") {
        cache = level;
    }
    let code = cache.child("formatCode").map_or("General", El::text);
    for (index, pt) in points(cache) {
        let text = pt.child("v").map_or("", El::text);
        let own = pt.attr("formatCode").unwrap_or(code);
        if let Some(word) = words.get_mut(index) {
            *word = match text.trim().parse::<f64>() {
                Ok(value) if numeric => numbers::format(value, axis_code.unwrap_or(own)),
                _ => shortened(text),
            };
        }
    }
    words
}

/// The number format an axis gives itself, rather than taking it from its data.
fn own_code(ax: El<'_>) -> Option<&str> {
    let format = ax
        .child("numFmt")
        .filter(|el| el.flag("sourceLinked") != Some(true))?;
    format
        .attr("formatCode")
        .filter(|code| !code.is_empty() && !code.eq_ignore_ascii_case("General"))
}

/// The names along the category axis: the first series that has any.
fn categories(plots: &[Plot<'_>], code: Option<&str>) -> Vec<String> {
    let series = || plots.iter().flat_map(|plot| &plot.series);
    let count = series().map(|s| s.values.len()).max().unwrap_or(0);
    let mut names = series()
        .map(|s| words_of(s.el.child("cat"), code))
        .find(|names| !names.is_empty())
        .unwrap_or_default();
    for index in names.len()..count {
        names.push((index + 1).to_string());
    }
    names
}

/// PowerPoint's automatic colour for the n-th series or slice: the six accents, then variations of them.
fn automatic(palette: &Palette, index: usize) -> Color {
    let name = [
        "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    ][index % 6];
    let color = palette.named(name);
    match (index / 6) % 4 {
        0 => color,
        1 => color.mix(Color::BLACK, 0.4),
        2 => color.mix(Color::WHITE, 0.4),
        _ => color.mix(Color::BLACK, 0.2),
    }
}

const GRID: Color = Color::rgb(0x868686);

struct Drawing<'d, 'b, 'a> {
    builder: &'d mut Builder<'b>,
    /// The whole chart. Nothing is drawn outside of it.
    frame: Rect,
    scope: Scope<'a>,
    base: Fixed,
    root_text: Option<El<'a>>,
}

/// One line of the legend.
struct Entry<'s, 'a> {
    name: String,
    /// `None` for what is drawn as a line or as points.
    fill: Option<Fill>,
    line: Option<Stroke>,
    /// The series whose markers are shown, and whether it has them without saying how they look.
    marked: Option<(&'s Series<'a>, bool)>,
}

/// How an axis stands in the plot. Places are parts of the plot's width from the left, or of its height from the
/// bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stand {
    /// Where its line is.
    line: f32,
    /// Where its labels are. At 1 they are to the right or above, else to the left or below.
    labels: f32,
}

impl Stand {
    /// `line`: where it crosses the other axis, which runs from `low` to `high`.
    fn new(ax: Option<El<'_>>, line: f32, (low, high): (f32, f32)) -> Stand {
        let labels = match ax.and_then(|ax| ax.val("tickLblPos")) {
            Some("low") => low,
            Some("high") => high,
            _ => line,
        };
        Stand { line, labels }
    }

    fn opposite(self) -> Stand {
        Stand {
            line: 1.0 - self.line,
            labels: 1.0 - self.labels,
        }
    }

    fn beyond(self) -> bool {
        self.labels >= 1.0
    }

    /// How much room labels of a size take outside of a plot this long, before and beyond it.
    fn room(self, size: f32, length: f32) -> (f32, f32) {
        if self.beyond() {
            (0.0, size)
        } else {
            ((size - self.labels * length).max(0.0), 0.0)
        }
    }
}

/// An axis, ready to draw.
struct Axis<'x> {
    el: Option<El<'x>>,
    stand: Stand,
    style: CharStyle,
    /// `None` if it has no line, and then it has no tick marks either.
    stroke: Option<Stroke>,
    labels: Vec<String>,
    /// The widest and the highest label.
    size: (f32, f32),
}

impl<'x> Axis<'x> {
    /// The distance from the edge of the plot to the labels.
    fn gap(&self) -> f32 {
        let next_to_line = self.stand.line == self.stand.labels && self.stroke.is_some();
        let ticks = self.el.is_some_and(|ax| marks(ax, "majorTickMark").1);
        self.style.size * 0.35 + if next_to_line && ticks { TICK } else { 0.0 }
    }

    fn is_shown(&self) -> bool {
        self.el.is_some_and(is_shown)
    }

    fn title(&self) -> Option<El<'x>> {
        self.el.filter(|ax| is_shown(*ax))?.child("title")
    }
}

/// Whether an axis is there to be seen. A chart always has its axes, but it can mark them as deleted.
fn is_shown(ax: El<'_>) -> bool {
    ax.child("delete").and_then(|el| el.flag("val")) != Some(true)
}

/// Whether an axis has tick marks inside the plot, and outside.
fn marks(ax: El<'_>, name: &str) -> (bool, bool) {
    // PowerPoint always says which. Its default for files that do not is to cross the line, but only every step.
    let default = if name == "majorTickMark" {
        "cross"
    } else {
        "none"
    };
    match ax.val(name).unwrap_or(default) {
        "in" => (true, false),
        "out" => (false, true),
        "cross" => (true, true),
        _ => (false, false),
    }
}

/// Where labels stand relative to the point they belong to.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Center,
    Above,
    Below,
    Left,
    Right,
}

impl<'a> Drawing<'_, '_, 'a> {
    fn inherited(&self, base: Fixed) -> Inherited<'_> {
        Inherited {
            layers: vec![Layer::Fixed(base)],
            bodies: Vec::new(),
            scope: self.scope,
            theme: &self.builder.sheets.theme,
            number: self.builder.number,
        }
    }

    /// How labels look: what the element says, on top of what the whole chart says.
    fn style(&self, el: Option<El<'_>>, larger: f32, bold: bool) -> CharStyle {
        let chart = self.inherited(self.base).plain_style(self.root_text);
        let base = Fixed {
            size: Some(chart.size * larger),
            color: chart.color,
            bold: Some(chart.bold || bold),
            italic: Some(chart.italic),
            font: None,
        };
        let style = self
            .inherited(base)
            .plain_style(el.and_then(|el| el.child("txPr")));
        CharStyle {
            latin: if self.root_text.is_some() && style.latin == self.default_font() {
                chart.latin
            } else {
                style.latin.clone()
            },
            ..style
        }
    }

    fn default_font(&self) -> std::sync::Arc<str> {
        self.builder.sheets.theme.font("+mn-lt")
    }

    fn shape(&mut self, path: Path, fill: Fill, stroke: Option<Stroke>) {
        let Some(bounds) = path.bounds() else {
            return;
        };
        if fill == Fill::None && stroke.is_none() {
            return;
        }
        self.builder.scene.items.push(Item::Shape(Shape {
            matrix: Matrix::translate(bounds.l, bounds.t),
            size: (bounds.width(), bounds.height()),
            outlines: vec![Outline::plain(
                path.mapped(Matrix::translate(-bounds.l, -bounds.t)),
            )],
            fill,
            stroke,
            shadow: None,
        }));
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), stroke: Stroke) {
        self.shape(Path::polyline(&[from, to]), Fill::None, Some(stroke));
    }

    fn size(&self, text: &str, style: &CharStyle) -> (f32, f32) {
        let body = text::label(text, style.clone(), Align::Left, false);
        self.builder.measure.measure(&body, f32::MAX)
    }

    fn text(&mut self, text: &str, style: &CharStyle, align: Align, rect: Rect, wrap: bool) {
        if text.is_empty() {
            return;
        }
        let body = text::label(text, style.clone(), align, wrap);
        self.builder.push_text(Matrix::IDENTITY, rect, body);
    }

    /// Moves a box inside the chart, as far as it is not larger than that.
    fn inside(&self, rect: Rect) -> Rect {
        let frame = self.frame;
        let x = (frame.r - rect.r).min(0.0).max(frame.l - rect.l);
        let y = (frame.b - rect.b).min(0.0).max(frame.t - rect.t);
        Rect::new(rect.l + x, rect.t + y, rect.r + x, rect.b + y)
    }

    /// As much of a text as fits into a width and a height, with how large that is and whether it takes several
    /// lines. One line always fits in height, if `room` is too low for it.
    fn fitted(
        &self,
        text: &str,
        style: &CharStyle,
        room: (f32, f32),
    ) -> (String, (f32, f32), bool) {
        let text: String = text.chars().take(LONGEST_LABEL).collect();
        let size = self.size(&text, style);
        // Two lines are a little less than twice as high as one, and rounding should not matter.
        let wrap = room.1 >= size.1 * 1.9;
        if size.0 <= room.0 || self.builder.cancel.is_cancelled() {
            return (text, size, false);
        }
        let measure = |text: &str| {
            let body = text::label(text, style.clone(), Align::Left, wrap);
            let width = if wrap { room.0 } else { f32::MAX };
            self.builder.measure.measure(&body, width)
        };
        let fits = |size: (f32, f32)| size.0 <= room.0 + 0.5 && (!wrap || size.1 <= room.1 + 0.5);
        let whole = measure(&text);
        if fits(whole) {
            return (text, (room.0, whole.1), wrap);
        }
        let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
        let cut = |letters: usize| {
            let end = ends.get(letters).copied().unwrap_or(text.len());
            format!("{}\u{2026}", text[..end].trim_end())
        };
        // Every shorter text fits as well, so halve the difference.
        let (mut most, mut too_many) = (0, ends.len());
        while most + 1 < too_many {
            let middle = (most + too_many) / 2;
            if fits(measure(&cut(middle))) {
                most = middle;
            } else {
                too_many = middle;
            }
        }
        let short = cut(most);
        let size = measure(&short);
        (short, (room.0, size.1), wrap)
    }

    /// Writes a label whose box hangs at a point. `by` says which part of the box is there, from 0 to 1 each way.
    /// The label is cut to its room and kept inside the chart.
    fn hang(
        &mut self,
        text: &str,
        style: &CharStyle,
        at: (f32, f32),
        by: (f32, f32),
        room: (f32, f32),
    ) {
        let (text, (w, h), wrap) = self.fitted(text, style, room);
        let rect = self.inside(Rect::sized(at.0 - by.0 * w, at.1 - by.1 * h, w, h));
        let align = match by.0 {
            0.0 => Align::Left,
            1.0 => Align::Right,
            _ => Align::Center,
        };
        self.text(&text, style, align, rect, wrap);
    }

    /// Text reading upwards.
    fn upward(&mut self, body: TextBody, rect: Rect) {
        let (w, h) = (rect.width(), rect.height());
        let matrix = Matrix::translate(-h / 2.0, -w / 2.0)
            .then(Matrix::rotate(270.0))
            .then(Matrix::translate(rect.center().0, rect.center().1));
        self.builder
            .push_text(matrix, Rect::new(0.0, 0.0, h, w), body);
    }

    /// A label beside a point.
    fn label(&mut self, text: &str, style: &CharStyle, at: (f32, f32), side: Side) {
        let gap = style.size * 0.25;
        let (at, by) = match side {
            Side::Center => (at, (0.5, 0.5)),
            Side::Above => ((at.0, at.1 - gap), (0.5, 1.0)),
            Side::Below => ((at.0, at.1 + gap), (0.5, 0.0)),
            Side::Left => ((at.0 - gap, at.1), (1.0, 0.5)),
            Side::Right => ((at.0 + gap, at.1), (0.0, 0.5)),
        };
        let room = (self.frame.width() * 0.4, self.frame.height() * 0.4);
        self.hang(text, style, at, by, room);
    }

    /// How high a title is at a width. One that would take over the chart is made to shrink.
    fn title_height(&self, body: &mut TextBody, width: f32, most: f32) -> f32 {
        let height = self.builder.measure.measure(body, width).1;
        if height > most {
            body.shrink = Shrink::Wanted;
        }
        height.min(most)
    }

    /// The words and look of a `title`. `fallback` is the title a chart gives itself.
    fn title(&self, el: El<'_>, fallback: &str, larger: f32) -> Option<TextBody> {
        let style = self.style(Some(el), larger, true);
        let base = Fixed {
            size: Some(style.size),
            color: style.color,
            bold: Some(style.bold),
            italic: Some(style.italic),
            font: None,
        };
        let mut body = match el.path(&["tx", "rich"]) {
            Some(rich) => self.inherited(base).read(rich)?,
            None => {
                let stored = words_of(el.child("tx"), None).join(" ");
                let words = if stored.is_empty() { fallback } else { &stored };
                if words.is_empty() {
                    return None;
                }
                text::label(words, style, Align::Center, true)
            }
        };
        for paragraph in &mut body.paragraphs {
            paragraph.align = Align::Center;
        }
        Some(body)
    }

    fn chart(
        &mut self,
        root: El<'_>,
        chart: El<'_>,
        area: El<'_>,
        plots: &[Plot<'_>],
        categories: &[String],
        collect: bool,
    ) {
        let frame = self.frame;
        if let Some(props) = root.child("spPr") {
            let fill = paint::fill_in(props, self.scope, &Fill::None).unwrap_or_default();
            let line = props.child("ln");
            let line = line.and_then(|ln| paint::stroke(Some(ln), None, self.scope));
            self.shape(Path::rect(frame), fill, line);
        }
        // Whatever the file's numbers add up to, it stays inside the chart.
        self.builder.scene.items.push(Item::Clip(Some(frame)));
        self.contents(chart, area, plots, categories, collect);
        self.builder.scene.items.push(Item::Clip(None));
    }

    fn contents(
        &mut self,
        chart: El<'_>,
        area: El<'_>,
        plots: &[Plot<'_>],
        categories: &[String],
        collect: bool,
    ) {
        let frame = self.frame;
        let pad = (frame.width().min(frame.height()) * 0.02).clamp(2.0, 10.0);
        let mut space = Rect::new(frame.l + pad, frame.t + pad, frame.r - pad, frame.b - pad);

        // A chart with one series carries that series' name as its title unless told not to.
        let series: Vec<&Series<'_>> = plots.iter().flat_map(|plot| &plot.series).collect();
        let automatic_title = match series[..] {
            [only] => only.name.as_str(),
            _ => "",
        };
        let deleted = chart
            .child("autoTitleDeleted")
            .is_some_and(|el| el.flag("val") != Some(false));
        let title = match chart.child("title") {
            Some(title) => {
                let overlay = title.child("overlay").and_then(|el| el.flag("val"));
                self.title(title, automatic_title, 1.2)
                    .map(|body| (body, overlay == Some(true)))
            }
            None if !deleted && !automatic_title.is_empty() => {
                let style = self.style(None, 1.2, true);
                Some((
                    text::label(automatic_title, style, Align::Center, true),
                    false,
                ))
            }
            None => None,
        };
        if collect {
            self.read_out(title.as_ref().map(|(body, _)| body), plots, categories);
        }
        if let Some((mut body, overlay)) = title {
            let height = self.title_height(&mut body, space.width(), space.height() * 0.4);
            let rect = Rect::sized(space.l, space.t, space.width(), height);
            self.builder.push_text(Matrix::IDENTITY, rect, body);
            if !overlay {
                space.t += height + pad;
            }
        }

        if let Some(legend) = chart.child("legend") {
            self.legend(legend, plots, categories, &mut space, pad);
        }
        if space.width() < 10.0 || space.height() < 10.0 {
            return;
        }
        let inner = manual(area, frame);
        if matches!(plots.first().map(|plot| plot.kind), Some(Kind::Pie { .. })) {
            for plot in plots {
                self.pie(plot, categories, inner.unwrap_or(space));
            }
        } else {
            self.axes(area, plots, categories, space, inner, pad);
        }
    }

    /// What a chart says, in words: its title, then each series with its values.
    fn read_out(&mut self, title: Option<&TextBody>, plots: &[Plot<'_>], categories: &[String]) {
        let mut out = String::new();
        for paragraph in title.iter().flat_map(|body| &body.paragraphs) {
            out.extend(paragraph.runs.iter().map(|run| run.text.as_str()));
            out.push('\n');
        }
        for series in plots.iter().flat_map(|plot| &plot.series) {
            let values: Vec<String> = series
                .values
                .iter()
                .enumerate()
                .take(100)
                .filter_map(|(index, value)| {
                    let name = categories.get(index).map_or("", String::as_str);
                    let value = numbers::format((*value)?, &series.code);
                    Some(format!("{name} {value}").trim().to_owned())
                })
                .collect();
            let name = if series.name.is_empty() {
                String::new()
            } else {
                format!("{}: ", series.name)
            };
            out.push_str(&format!("{name}{}\n", values.join(", ")));
        }
        self.builder.scene.text.push_str(&out);
    }

    fn series_fill(&self, plot: &Plot<'_>, series: &Series<'_>, point: usize) -> Fill {
        let own = series
            .el
            .all("dPt")
            .find(|pt| pt.val("idx").and_then(|text| text.parse().ok()) == Some(point));
        own.and_then(|pt| paint::fill_in(pt.child("spPr")?, self.scope, &Fill::None))
            .or_else(|| {
                (!plot.varied || series.fill.is_some())
                    .then(|| series.fill.clone())
                    .flatten()
            })
            .unwrap_or_else(|| {
                let index = if plot.varied { point } else { series.index };
                Fill::Solid(automatic(self.scope.palette, index))
            })
    }

    fn series_line(&self, series: &Series<'_>) -> Option<Stroke> {
        let hidden = series
            .el
            .path(&["spPr", "ln"])
            .is_some_and(|ln| ln.child("noFill").is_some());
        if hidden {
            return None;
        }
        // The width can be given without a colour.
        let width = series
            .el
            .path(&["spPr", "ln"])
            .and_then(|ln| ln.num("w"))
            .map_or(2.25, |w| w * EMU);
        Some(
            series.line.clone().unwrap_or_else(|| {
                Stroke::solid(automatic(self.scope.palette, series.index), width)
            }),
        )
    }

    fn legend(
        &mut self,
        legend: El<'_>,
        plots: &[Plot<'_>],
        categories: &[String],
        space: &mut Rect,
        pad: f32,
    ) {
        let frame = self.frame;
        let style = self.style(Some(legend), 1.0, false);
        let hidden: Vec<usize> = legend
            .all("legendEntry")
            .filter(|el| {
                el.child("delete")
                    .is_some_and(|el| el.flag("val") != Some(false))
            })
            .filter_map(|el| el.val("idx")?.parse().ok())
            .collect();
        // One entry per series, or per category where each has its own colour.
        let mut entries: Vec<Entry<'_, '_>> = Vec::new();
        for plot in plots {
            if plot.varied {
                if let Some(series) = plot.series.first() {
                    for (index, name) in categories.iter().enumerate().take(series.values.len()) {
                        entries.push(Entry {
                            name: name.clone(),
                            fill: Some(self.series_fill(plot, series, index)),
                            line: None,
                            marked: None,
                        });
                    }
                }
                continue;
            }
            for series in &plot.series {
                let as_points = matches!(plot.kind, Kind::Line | Kind::Scatter);
                entries.push(Entry {
                    name: series.name.clone(),
                    fill: (!as_points).then(|| self.series_fill(plot, series, usize::MAX)),
                    line: (as_points && plot.has_lines())
                        .then(|| self.series_line(series))
                        .flatten(),
                    marked: as_points.then(|| (series, plot.has_markers())),
                });
            }
        }
        let mut position = 0;
        entries.retain(|_| {
            position += 1;
            !hidden.contains(&(position - 1))
        });
        entries.retain(|entry| !entry.name.is_empty());
        // More lines than any legend has room for.
        entries.truncate(200);
        if entries.is_empty() {
            return;
        }
        let side = legend.val("legendPos").unwrap_or("r");
        // A legend at the side is in the order in which the eye meets the series, from the top down.
        let upwards = plots.iter().all(|plot| match (plot.kind, plot.grouping) {
            (Kind::Bar { sideways, .. }, grouping) => sideways == (grouping == Grouping::Apart),
            (Kind::Area, grouping) => grouping != Grouping::Apart,
            _ => false,
        });
        if upwards && !matches!(side, "t" | "b") {
            entries.reverse();
        }
        let key = style.size * 0.55;
        let key_width = if entries.iter().any(|entry| entry.fill.is_none()) {
            style.size * 1.6
        } else {
            key
        };
        let gap = style.size * 0.4;
        let overlay = legend.child("overlay").and_then(|el| el.flag("val")) == Some(true);
        let placed = manual(legend, frame);
        let across = matches!(side, "t" | "b");
        // How wide a name may be.
        let most = match placed {
            Some(rect) => rect.width() - key_width - gap,
            None if across => space.width() - key_width - gap,
            None => frame.width() * 0.4,
        };
        let sizes: Vec<(f32, f32)> = entries
            .iter()
            .map(|entry| self.size(&entry.name, &style))
            .map(|(w, h)| (w.min(most.max(style.size * 2.0)), h))
            .collect();
        let line_height = sizes.iter().map(|size| size.1).fold(1.0, f32::max);

        // Each entry's top left corner and the width its name may take.
        let mut spots: Vec<(f32, f32, f32)> = Vec::new();
        if across {
            let wide = placed.map_or(space.width(), Rect::width);
            let full = |size: &(f32, f32)| key_width + gap + size.0 + style.size * 1.2;
            let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
            let mut used = 0.0;
            for (index, size) in sizes.iter().enumerate() {
                if used + full(size) > wide && used > 0.0 {
                    rows.push(Vec::new());
                    used = 0.0;
                }
                used += full(size);
                if let Some(row) = rows.last_mut() {
                    row.push(index);
                }
            }
            rows.truncate(((space.height() * 0.4 / line_height) as usize).max(1));
            let height = rows.len() as f32 * line_height;
            let (left, top) = match placed {
                Some(rect) => (rect.l, rect.t),
                None if side == "b" => (space.l, space.b - height),
                None => (space.l, space.t),
            };
            for (number, row) in rows.iter().enumerate() {
                let used: f32 = row.iter().map(|index| full(&sizes[*index])).sum();
                let mut x = left + ((wide - used + style.size * 1.2) / 2.0).max(0.0);
                for index in row {
                    let room = (left + wide - x - key_width - gap).max(4.0);
                    let y = top + number as f32 * line_height;
                    spots.push((x, y, sizes[*index].0.min(room)));
                    x += full(&sizes[*index]);
                }
            }
            if !overlay && placed.is_none() {
                if side == "b" {
                    space.b -= height + pad;
                } else {
                    space.t += height + pad;
                }
            }
        } else {
            let names = sizes.iter().map(|size| size.0).fold(0.0, f32::max);
            let width = key_width + gap + names;
            // A place of its own is divided evenly, a little tighter if this font needs more than PowerPoint's.
            let step = placed.map_or(line_height * 1.15, |rect| {
                (rect.height() / sizes.len() as f32).max(line_height * 0.9)
            });
            let height = placed.map_or(space.height(), Rect::height);
            let fit = ((height / step + 0.01) as usize).max(1).min(sizes.len());
            let height = fit as f32 * step;
            let (left, top) = match (placed, side) {
                (Some(rect), _) => (rect.l, rect.t),
                (None, "l") => (space.l, space.center().1 - height / 2.0),
                (None, "tr") => (space.r - width, space.t),
                (None, _) => (space.r - width, space.center().1 - height / 2.0),
            };
            spots.extend((0..fit).map(|row| (left, top + row as f32 * step, names)));
            if !overlay && placed.is_none() {
                if side == "l" {
                    space.l += width + pad * 2.0;
                } else {
                    space.r -= width + pad * 2.0;
                }
            }
        }
        for (entry, (x, y, width)) in entries.into_iter().zip(spots) {
            let middle = y + line_height / 2.0;
            if let Some(fill) = entry.fill {
                let left = x + key_width - key;
                let rect = Rect::sized(left, middle - key / 2.0, key, key);
                self.shape(Path::rect(rect), fill, None);
            }
            if let Some(line) = entry.line {
                self.line((x, middle), (x + key_width, middle), line);
            }
            if let Some((series, wanted)) = entry.marked {
                let at = [(x + key_width / 2.0, middle)];
                self.markers(series, wanted, line_height * 0.7, at.into_iter());
            }
            let (name, ..) = self.fitted(&entry.name, &style, (width + 0.5, line_height));
            let rect = Rect::sized(x + key_width + gap, y, width + 1.0, line_height);
            let rect = self.inside(rect);
            self.text(&name, &style, Align::Left, rect, false);
        }
    }

    fn pie(&mut self, plot: &Plot<'_>, categories: &[String], space: Rect) {
        let Kind::Pie { hole, start } = plot.kind else {
            return;
        };
        let labelled = plot
            .series
            .iter()
            .any(|series| self.label_text(plot, series, 0, 1.0, categories).is_some());
        let outside = labelled
            && plot.series.iter().any(|series| {
                [series.el.child("dLbls"), plot.labels]
                    .into_iter()
                    .flatten()
                    .any(|el| el.val("dLblPos") == Some("outEnd"))
            });
        let air = if outside {
            self.style(None, 1.0, false).size * 1.8
        } else {
            0.0
        };
        // How far slices are pulled out, as a part of the radius. The pie shrinks so that the furthest stays inside.
        let pull_of = |series: &Series<'_>, point: Option<El<'_>>| {
            let own = point.and_then(|pt| pt.child("explosion"));
            own.or_else(|| series.el.child("explosion"))
                .and_then(|el| el.num("val"))
                .map_or(0.0, |percent| percent.clamp(0.0, 400.0) / 100.0)
        };
        let furthest = plot
            .series
            .iter()
            .flat_map(|series| {
                let points = series.el.all("dPt").map(Some).chain([None]);
                points.map(|point| pull_of(series, point))
            })
            .fold(0.0, f32::max);
        let radius = (space.width().min(space.height()) / 2.0 - air).max(4.0) / (1.0 + furthest);
        let center = space.center();
        let rings = if hole > 0.0 { plot.series.len() } else { 1 };
        for (ring, series) in plot.series.iter().take(rings.max(1)).enumerate() {
            let total: f64 = series.values.iter().flatten().map(|v| v.abs()).sum();
            if total <= 0.0 {
                continue;
            }
            let band = radius * (1.0 - hole) / rings as f32;
            let inner = radius * hole + band * ring as f32;
            let outer = if hole > 0.0 { inner + band } else { radius };
            let inner = if hole > 0.0 { inner } else { 0.0 };
            let mut angle = start - 90.0;
            let mut labels = Vec::new();
            for (index, value) in series.values.iter().enumerate() {
                let share = (value.unwrap_or(0.0).abs() / total) as f32;
                if share <= 0.0 {
                    continue;
                }
                let sweep = share * 360.0;
                let middle = (angle + sweep / 2.0).to_radians();
                let point = series
                    .el
                    .all("dPt")
                    .find(|pt| pt.val("idx").and_then(|text| text.parse().ok()) == Some(index));
                let pull = pull_of(series, point) * radius;
                let at = (
                    center.0 + middle.cos() * pull,
                    center.1 + middle.sin() * pull,
                );
                let edge = |radius: f32, angle: f32| {
                    let (sin, cos) = angle.to_radians().sin_cos();
                    (at.0 + radius * cos, at.1 + radius * sin)
                };
                let mut path = Path(vec![Step::Move(edge(outer, angle))]);
                path.arc(at, outer, outer, angle, sweep);
                if inner > 0.0 {
                    path.0.push(Step::Line(edge(inner, angle + sweep)));
                    path.arc(at, inner, inner, angle + sweep, -sweep);
                } else if share < 1.0 {
                    path.0.push(Step::Line(at));
                }
                path.0.push(Step::Close);
                let line = point
                    .and_then(|pt| paint::stroke(pt.path(&["spPr", "ln"]), None, self.scope))
                    .or_else(|| series.line.clone());
                let fill = self.series_fill(plot, series, index);
                self.shape(path, fill, line);
                if let Some((text, style)) =
                    self.label_text(plot, series, index, f64::from(share), categories)
                {
                    let reach = if outside {
                        outer + style.size * 0.9
                    } else if hole > 0.0 {
                        (inner + outer) / 2.0
                    } else {
                        outer * 0.68
                    };
                    let (sin, cos) = middle.sin_cos();
                    labels.push((text, style, (at.0 + cos * reach, at.1 + sin * reach)));
                }
                angle += sweep;
            }
            for (text, style, at) in labels {
                self.label(&text, &style, at, Side::Center);
            }
        }
    }

    /// What a point's label says and how, if it has one.
    fn label_text(
        &self,
        plot: &Plot<'_>,
        series: &Series<'_>,
        point: usize,
        share: f64,
        categories: &[String],
    ) -> Option<(String, CharStyle)> {
        let of_series = series.el.child("dLbls");
        let own = of_series.and_then(|el| {
            el.all("dLbl")
                .find(|el| el.val("idx").and_then(|text| text.parse().ok()) == Some(point))
        });
        // The nearest one that exists decides alone; they do not add up.
        let layers = [own, of_series, plot.labels];
        let el = layers.iter().flatten().next()?;
        if el
            .child("delete")
            .is_some_and(|el| el.flag("val") != Some(false))
        {
            return None;
        }
        let shows = |name: &str| {
            el.child(name)
                .is_some_and(|el| el.flag("val") != Some(false))
        };
        let find = |name: &str| layers.iter().flatten().find_map(|el| el.child(name));
        let value = (*series.values.get(point)?)?;
        let format = find("numFmt")
            .filter(|el| el.flag("sourceLinked") != Some(true))
            .and_then(|el| el.attr("formatCode"));
        let mut parts = Vec::new();
        if let Some(rich) = own.and_then(|el| el.path(&["tx", "rich"])) {
            parts.push(text::plain(rich, 0).trim().replace('\n', " "));
        } else {
            if shows("showSerName") {
                parts.push(series.name.clone());
            }
            if shows("showCatName") {
                parts.push(categories.get(point).cloned().unwrap_or_default());
            }
            if shows("showVal") {
                parts.push(numbers::format(value, format.unwrap_or(&series.code)));
            }
            if shows("showPercent") {
                let code = format.filter(|_| !shows("showVal")).unwrap_or("0%");
                parts.push(numbers::format(share, code));
            }
        }
        parts.retain(|part| !part.is_empty());
        if parts.is_empty() {
            return None;
        }
        let separator = find("separator").map_or("; ", El::text);
        let styled = layers
            .into_iter()
            .flatten()
            .find(|el| el.child("txPr").is_some());
        Some((
            parts.join(separator).replace('\n', "\u{2028}"),
            self.style(styled, 1.0, false),
        ))
    }

    /// Everything with axes: bars, lines, areas and points, on up to two value axes.
    fn axes(
        &mut self,
        area: El<'_>,
        plots: &[Plot<'_>],
        categories: &[String],
        space: Rect,
        placed: Option<Rect>,
        pad: f32,
    ) {
        let found: Vec<El<'_>> = area
            .children()
            .filter(|el| matches!(el.name(), "catAx" | "dateAx" | "valAx" | "serAx"))
            .collect();
        let of_plot = |plot: &Plot<'_>| -> Vec<El<'_>> {
            let axis = |id: &&str| found.iter().copied().find(|ax| ax.val("axId") == Some(id));
            plot.axes.iter().filter_map(axis).collect()
        };
        let points_only = plots.iter().all(|plot| plot.kind == Kind::Scatter);
        // Bars lying down swap the two axes for everything.
        let sideways = plots
            .iter()
            .any(|plot| matches!(plot.kind, Kind::Bar { sideways: true, .. }));
        let has_bars = plots
            .iter()
            .any(|plot| matches!(plot.kind, Kind::Bar { .. }));

        // The value axis of a plot, and the one along which its points follow each other.
        let value_el = |plot: &Plot<'_>| {
            let own = of_plot(plot);
            if plot.kind == Kind::Scatter {
                // Two value axes: the upright one holds y.
                let upright = |ax: &&El<'_>| matches!(ax.val("axPos"), Some("l" | "r"));
                return own.iter().find(upright).or(own.get(1)).copied();
            }
            own.into_iter().find(|ax| ax.name() == "valAx")
        };
        let base_el = |plot: &Plot<'_>| {
            let own = of_plot(plot);
            if points_only {
                let level = |ax: &&El<'_>| matches!(ax.val("axPos"), Some("b" | "t"));
                return own.iter().find(level).or(own.first()).copied();
            }
            own.into_iter().find(|ax| ax.name() != "valAx")
        };
        let base_ax = plots.first().and_then(base_el);
        let first_id = plots
            .first()
            .and_then(value_el)
            .and_then(|ax| ax.val("axId"));
        let on_second = |plot: &Plot<'_>| value_el(plot).and_then(|ax| ax.val("axId")) != first_id;

        let axis_line = |ax: El<'_>, scope| {
            let ln = ax.path(&["spPr", "ln"]);
            if !is_shown(ax) || ln.is_some_and(|ln| ln.child("noFill").is_some()) {
                return None;
            }
            Some(paint::stroke(ln, None, scope).unwrap_or_else(|| Stroke::solid(GRID, 0.75)))
        };
        let has_labels = |ax: El<'_>| is_shown(ax) && ax.val("tickLblPos") != Some("none");

        // Labels take room from the plot, and how many labels there are depends on the plot's room. A guess of the
        // room is good enough to choose the steps.
        let base_style = self.style(base_ax, 1.0, false);
        let mut x_scale = points_only.then(|| {
            let xs = || {
                let series = plots.iter().flat_map(|plot| &plot.series);
                series.flat_map(|series| series.x.iter().flatten().copied())
            };
            let (low, high) = xs().fold((f64::MAX, f64::MIN), |(low, high), x| {
                (low.min(x), high.max(x))
            });
            let room = space.width() * 0.8 / (base_style.size * 3.5);
            let scale = Scale::fit(base_ax, low, high, false, room);
            scale.crossed_by(plots.first().and_then(value_el))
        });

        // Where a category is along its axis, from 0 to 1: in the middle of its room, or with the first and the last
        // one at the ends.
        let value_of_first = plots.first().and_then(value_el);
        let mid = value_of_first.and_then(|ax| ax.val("crossBetween")) == Some("midCat")
            && !has_bars
            && categories.len() > 1;
        let count = categories.len().max(1);
        let center = |index: usize| {
            if mid {
                index as f32 / (count - 1) as f32
            } else {
                (index as f32 + 0.5) / count as f32
            }
        };
        let reversed = x_scale.is_none()
            && base_ax.and_then(|ax| ax.path(&["scaling"])?.val("orientation")) == Some("maxMin");
        let across = |c: f32| if reversed { 1.0 - c } else { c };

        // The value axes, each with the scale of what is drawn on it.
        let mut values: Vec<(Axis<'_>, Scale)> = Vec::new();
        for second in [false, true] {
            let mine: Vec<&Plot<'_>> = plots
                .iter()
                .filter(|plot| on_second(plot) == second)
                .collect();
            let Some(plot) = mine.first() else {
                continue;
            };
            let el = value_el(plot);
            let style = self.style(el, 1.0, false);
            let room = if sideways {
                space.width() * 0.8 / (style.size * 3.5)
            } else {
                space.height() * 0.8 / (style.size * 1.7)
            };
            let percent = mine.iter().any(|plot| plot.grouping == Grouping::Percent);
            let (low, high) = extent(&mine);
            let scale = Scale::fit(el, low, high, percent, room).crossed_by(base_el(plot));
            let line = match &x_scale {
                Some(x_scale) => x_scale.at(x_scale.cross),
                None => {
                    // Categories are counted from 1.
                    let at = el
                        .and_then(|ax| ax.child("crossesAt")?.num("val"))
                        .map(|at| (at - 1.0) / (count as f32 - if mid { 1.0 } else { 0.0 }));
                    let at = match (at, el.and_then(|ax| ax.val("crosses"))) {
                        (Some(at), _) => at.clamp(0.0, 1.0),
                        (None, Some("max")) => 1.0,
                        _ => 0.0,
                    };
                    across(at)
                }
            };
            let ends = match &x_scale {
                Some(x_scale) => (x_scale.at(x_scale.min), x_scale.at(x_scale.max)),
                None => (across(0.0), across(1.0)),
            };
            let mut stand = Stand::new(el, line, ends);
            // Two axes on one side would write over each other.
            if let Some((first, _)) = values.first()
                && first.is_shown()
                && first.stand.labels == stand.labels
            {
                stand = first.stand.opposite();
            }
            let labels = match el.filter(|ax| has_labels(*ax)) {
                Some(ax) => {
                    let code = value_code(ax, percent, &mine);
                    let ticks = scale.ticks().into_iter();
                    ticks.map(|tick| numbers::format(tick, &code)).collect()
                }
                None => Vec::new(),
            };
            let axis = Axis {
                el,
                stand,
                style,
                stroke: el.and_then(|ax| axis_line(ax, self.scope)),
                labels,
                size: (0.0, 0.0),
            };
            values.push((axis, scale));
        }
        let Some(scale) = values.first().map(|(_, scale)| *scale) else {
            return;
        };

        // How far up the names of the other axis stand. With bars on both sides of zero, "next to the axis" is in the
        // middle of the plot.
        let slot_guess = if sideways {
            space.height()
        } else {
            space.width()
        } / count as f32;
        // Names closer to each other than this cannot be read whichever way they are written.
        let sparse = (base_style.size * 0.6 / slot_guess).ceil().clamp(1.0, 1e6) as usize;
        let mut base = Axis {
            el: base_ax,
            stand: Stand::new(
                base_ax,
                scale.at(scale.cross),
                (scale.at(scale.min), scale.at(scale.max)),
            ),
            style: base_style,
            stroke: base_ax.and_then(|ax| axis_line(ax, self.scope)),
            labels: match (base_ax.filter(|ax| has_labels(*ax)), &x_scale) {
                (None, _) => Vec::new(),
                (Some(ax), Some(scale)) => {
                    let code = value_code(ax, false, &[]);
                    let ticks = scale.ticks().into_iter();
                    ticks.map(|tick| numbers::format(tick, &code)).collect()
                }
                (Some(_), None) => categories.to_vec(),
            },
            size: (0.0, 0.0),
        };

        // Make room: axis titles first, on the outside.
        let mut rest = space;
        let mut titles: Vec<(TextBody, Rect, bool)> = Vec::new();
        let upright = |is_value: bool| is_value != sideways;
        for (axis, is_value) in values
            .iter()
            .map(|(axis, _)| (axis, true))
            .chain([(&base, false)])
        {
            let Some(mut body) = axis.title().and_then(|el| self.title(el, "", 1.0)) else {
                continue;
            };
            let upright = upright(is_value);
            let (length, most) = if upright {
                (space.height(), space.width())
            } else {
                (space.width(), space.height())
            };
            // The plot will be shorter than the space, by about this much.
            let size = self.title_height(&mut body, length * 0.85, most * 0.25);
            let strip = match (upright, axis.stand.beyond()) {
                (true, false) => Rect::new(rest.l, space.t, rest.l + size, space.b),
                (true, true) => Rect::new(rest.r - size, space.t, rest.r, space.b),
                (false, false) => Rect::new(space.l, rest.b - size, space.r, rest.b),
                (false, true) => Rect::new(space.l, rest.t, space.r, rest.t + size),
            };
            match (upright, axis.stand.beyond()) {
                (true, false) => rest.l = strip.r + pad,
                (true, true) => rest.r = strip.l - pad,
                (false, false) => rest.b = strip.t - pad,
                (false, true) => rest.t = strip.b + pad,
            }
            titles.push((body, strip, upright));
        }

        // Then labels. No label may be longer than this.
        let longest = space.width() * 0.35;
        for (axis, sparse) in values
            .iter_mut()
            .map(|(axis, _)| (axis, 1))
            .chain([(&mut base, sparse)])
        {
            let labels = axis.labels.iter().step_by(sparse);
            axis.size = labels
                .map(|label| {
                    let label: String = label.chars().take(LONGEST_LABEL).collect();
                    self.size(&label, &axis.style)
                })
                .fold((0.0f32, 0.0f32), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        }
        if self.builder.cancel.is_cancelled() {
            return;
        }
        // Left, top, right, bottom.
        let mut room = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for (axis, _) in values.iter().filter(|(axis, _)| !axis.labels.is_empty()) {
            let (w, h) = (axis.size.0.min(longest), axis.size.1);
            // The labels at both ends stick out by half.
            if sideways {
                let (below, above) = axis.stand.room(h + axis.gap(), rest.height());
                room.3 = room.3.max(below);
                room.1 = room.1.max(above);
                room.0 = room.0.max(w / 2.0);
                room.2 = room.2.max(w / 2.0);
            } else {
                let (left, right) = axis.stand.room(w + axis.gap(), rest.width());
                room.0 = room.0.max(left);
                room.2 = room.2.max(right);
                room.1 = room.1.max(h / 2.0);
                room.3 = room.3.max(h / 2.0);
            }
        }
        // Where category names go: level, wrapped, or turned to read upwards.
        let mut turned = false;
        let mut names_height = base.size.1;
        if !base.labels.is_empty() && sideways {
            let width = base.size.0.min(longest);
            let (left, right) = base.stand.room(width + base.gap(), rest.width());
            room.0 = room.0.max(left);
            room.2 = room.2.max(right);
        } else if !base.labels.is_empty() {
            if x_scale.is_some() {
                let half = base.size.0.min(longest) / 2.0;
                room.0 = room.0.max(half);
                room.2 = room.2.max(half);
            }
            let width = placed.map_or(rest.width() - room.0 - room.2, Rect::width);
            let slot = width / base.labels.len() as f32 * 0.95;
            if x_scale.is_none() && base.size.0 > slot {
                let most = space.height() * 0.4;
                let labels = || base.labels.iter().step_by(sparse);
                let longest_word = labels()
                    .flat_map(|label| label.split_whitespace())
                    .map(|word| word.chars().take(LONGEST_LABEL).collect::<String>())
                    .map(|word| self.size(&word, &base.style).0)
                    .fold(0.0, f32::max);
                // A name of many words would still be a tower of them.
                let tower = labels()
                    .map(|label| {
                        let label: String = label.chars().take(LONGEST_LABEL).collect();
                        let body = text::label(&label, base.style.clone(), Align::Center, true);
                        self.builder.measure.measure(&body, slot.max(1.0)).1
                    })
                    .fold(0.0, f32::max);
                turned = longest_word > slot;
                names_height = if turned { base.size.0 } else { tower }.min(most);
            }
            if let Some(rect) = placed {
                // The plot stays where the file puts it, and what is left is for the names.
                let left = if base.stand.beyond() {
                    rect.t - self.frame.t
                } else {
                    self.frame.b - rect.b + base.stand.labels * rect.height()
                };
                names_height = names_height.min((left - base.gap()).max(base.size.1));
            }
            let (below, above) = base.stand.room(names_height + base.gap(), rest.height());
            room.3 = room.3.max(below);
            room.1 = room.1.max(above);
        }
        let mut rect = placed.unwrap_or(Rect::new(
            rest.l + room.0,
            rest.t + room.1,
            rest.r - room.2,
            rest.b - room.3,
        ));
        rect.r = rect.r.max(rect.l + 4.0);
        rect.b = rect.b.max(rect.t + 4.0);

        if let Some(props) = area.child("spPr") {
            let fill = paint::fill_in(props, self.scope, &Fill::None).unwrap_or_default();
            let line = paint::stroke(props.child("ln"), None, self.scope);
            self.shape(Path::rect(rect), fill, line);
        }

        // A point of the plot. `v` is from 0 to 1 along the value axis, `c` along the other.
        let spot = |c: f32, v: f32| {
            let c = across(c);
            if sideways {
                (rect.l + rect.width() * v, rect.b - rect.height() * c)
            } else {
                (rect.l + rect.width() * c, rect.b - rect.height() * v)
            }
        };

        let grid = |ax: El<'_>, scope| {
            let el = ax.child("majorGridlines")?;
            let ln = el.path(&["spPr", "ln"]);
            if ln.is_some_and(|ln| ln.child("noFill").is_some()) {
                return None;
            }
            Some(paint::stroke(ln, None, scope).unwrap_or_else(|| Stroke::solid(GRID, 0.75)))
        };
        for (axis, scale) in &values {
            if let Some(stroke) = axis.el.and_then(|ax| grid(ax, self.scope)) {
                for tick in scale.ticks() {
                    let v = scale.at(tick);
                    self.line(spot(0.0, v), spot(1.0, v), stroke.clone());
                }
            }
        }
        if let Some(scale) = &x_scale
            && let Some(stroke) = base.el.and_then(|ax| grid(ax, self.scope))
        {
            for tick in scale.ticks() {
                let c = scale.at(tick);
                self.line(spot(c, 0.0), spot(c, 1.0), stroke.clone());
            }
        }

        // Areas behind bars behind lines, whatever their order in the file.
        let order = |kind: Kind| match kind {
            Kind::Area => 0,
            Kind::Bar { .. } => 1,
            Kind::Line => 2,
            _ => 3,
        };
        let mut sorted: Vec<&Plot<'_>> = plots.iter().collect();
        sorted.sort_by_key(|plot| order(plot.kind));
        let mut labels: Vec<(String, CharStyle, (f32, f32), Side)> = Vec::new();
        for plot in sorted {
            let scale = match values.get(1) {
                Some((_, second)) if on_second(plot) => *second,
                _ => scale,
            };
            match plot.kind {
                Kind::Bar { gap, overlap, .. } => {
                    self.bars(plot, categories, scale, (gap, overlap), &spot, &mut labels);
                }
                Kind::Line | Kind::Area => {
                    self.lines(plot, categories, scale, &center, &spot, &mut labels);
                }
                Kind::Scatter => {
                    if let Some(x_scale) = &x_scale {
                        self.scatter(plot, categories, *x_scale, scale, &spot, &mut labels);
                    }
                }
                Kind::Pie { .. } => {}
            }
        }

        // Every how many categories have a name, and a mark.
        let slots = if x_scale.is_some() { 1 } else { count };
        let slot = if sideways {
            rect.height()
        } else {
            rect.width()
        } / slots as f32;
        let given = |name: &str| {
            let text = base.el.and_then(|ax| ax.val(name));
            text.and_then(|text| text.parse::<usize>().ok())
        };
        let least = if sideways || turned { base.size.1 } else { 0.0 };
        let every = given("tickLblSkip").unwrap_or_else(|| {
            let every = (least / slot).ceil().max(1.0) as usize;
            every.max(sparse)
        });
        let every = every.clamp(1, slots);

        // Axis lines and their marks last, over the bars' feet.
        for (axis, scale) in &values {
            self.scaled_axis(axis, scale, rect, upright(true));
        }
        match (&x_scale, base.el) {
            (Some(scale), _) => self.scaled_axis(&base, scale, rect, upright(false)),
            (None, Some(ax)) => {
                let every = given("tickMarkSkip").unwrap_or(every).max(1);
                // Marks stand between categories, or at them if those are on the edges.
                let last = if mid { count - 1 } else { count };
                let at: Vec<f32> = (0..=last)
                    .step_by(every)
                    .map(|index| across(index as f32 / last.max(1) as f32))
                    .collect();
                let marks = [(at, marks(ax, "majorTickMark"), TICK)];
                self.axis_line(&base, rect, upright(false), &marks);
            }
            (None, None) => {}
        }

        for (axis, scale) in &values {
            self.scale_labels(axis, scale, rect, upright(true), longest);
        }
        if let Some(scale) = x_scale.take() {
            self.scale_labels(&base, &scale, rect, upright(false), longest);
        } else {
            let gap = base.gap();
            let slot = slot * every as f32;
            let beyond = base.stand.beyond();
            for (index, label) in base.labels.iter().enumerate().step_by(every) {
                let c = across(center(index));
                if sideways {
                    let y = rect.b - rect.height() * c;
                    let x = rect.l + rect.width() * base.stand.labels;
                    let room = (longest, slot.max(base.size.1));
                    if beyond {
                        self.hang(label, &base.style, (x + gap, y), (0.0, 0.5), room);
                    } else {
                        self.hang(label, &base.style, (x - gap, y), (1.0, 0.5), room);
                    }
                    continue;
                }
                let x = rect.l + rect.width() * c;
                let y = rect.b - rect.height() * base.stand.labels;
                if turned {
                    let (label, (w, h), _) =
                        self.fitted(label, &base.style, (names_height, base.size.1));
                    let top = if beyond { y - gap - w } else { y + gap };
                    let place = self.inside(Rect::sized(x - h / 2.0, top, h, w));
                    // Read upwards, a name below the plot ends at it, and one above starts at it.
                    let align = if beyond { Align::Left } else { Align::Right };
                    let body = text::label(&label, base.style.clone(), align, false);
                    self.upward(body, place);
                    continue;
                }
                let room = (slot * 0.95, names_height);
                if beyond {
                    self.hang(label, &base.style, (x, y - gap), (0.5, 1.0), room);
                } else {
                    self.hang(label, &base.style, (x, y + gap), (0.5, 0.0), room);
                }
            }
        }
        for (text, style, at, side) in labels {
            if self.builder.cancel.is_cancelled() {
                return;
            }
            self.label(&text, &style, at, side);
        }
        for (body, strip, upright) in titles {
            if upright {
                self.upward(body, Rect::new(strip.l, rect.t, strip.r, rect.b));
            } else {
                let slot = Rect::new(rect.l, strip.t, rect.r, strip.b);
                self.builder.push_text(Matrix::IDENTITY, slot, body);
            }
        }
    }

    /// The line and the marks of an axis that shows numbers.
    fn scaled_axis(&mut self, axis: &Axis<'_>, scale: &Scale, rect: Rect, upright: bool) {
        let Some(ax) = axis.el else {
            return;
        };
        let at = |values: Vec<f64>| values.into_iter().map(|v| scale.at(v)).collect();
        let between = |scale: &Scale| {
            let step = ax
                .val("minorUnit")
                .and_then(|text| text.parse::<f64>().ok());
            let step = step
                .filter(|step| *step > 0.0 && (scale.max - scale.min) / step < 200.0)
                .unwrap_or(scale.step / 5.0);
            Scale { step, ..*scale }.ticks()
        };
        let minor = match scale.log {
            Some(_) => Vec::new(),
            None => between(scale),
        };
        let marks = [
            (at(minor), marks(ax, "minorTickMark"), MINOR_TICK),
            (at(scale.ticks()), marks(ax, "majorTickMark"), TICK),
        ];
        self.axis_line(axis, rect, upright, &marks);
    }

    /// Draws an axis's line and its marks: where along the axis, on which sides, and how long.
    fn axis_line(
        &mut self,
        axis: &Axis<'_>,
        rect: Rect,
        upright: bool,
        marks: &[(Vec<f32>, (bool, bool), f32)],
    ) {
        let Some(stroke) = &axis.stroke else {
            return;
        };
        let line = axis.stand.line;
        // `off`: away from the plot.
        let point = |along: f32, off: f32| {
            let off = if line >= 1.0 { off } else { -off };
            if upright {
                (
                    rect.l + rect.width() * line + off,
                    rect.b - rect.height() * along,
                )
            } else {
                (
                    rect.l + rect.width() * along,
                    rect.b - rect.height() * line - off,
                )
            }
        };
        self.line(point(0.0, 0.0), point(1.0, 0.0), stroke.clone());
        let mut steps = Vec::new();
        for (places, (inside, outside), length) in marks {
            if !inside && !outside {
                continue;
            }
            let reach = |on: bool| if on { *length } else { 0.0 };
            for along in places {
                steps.push(Step::Move(point(*along, -reach(*inside))));
                steps.push(Step::Line(point(*along, reach(*outside))));
            }
        }
        if !steps.is_empty() {
            self.shape(Path(steps), Fill::None, Some(stroke.clone()));
        }
    }

    /// The numbers along an axis, every n-th if they would run into each other.
    fn scale_labels(
        &mut self,
        axis: &Axis<'_>,
        scale: &Scale,
        rect: Rect,
        upright: bool,
        longest: f32,
    ) {
        let (ticks, gap) = (scale.ticks(), axis.gap());
        let steps = ticks.len().saturating_sub(1).max(1) as f32;
        let (step, size) = if upright {
            (rect.height() / steps, axis.size.1 * 0.8)
        } else {
            let gap = axis.style.size * 0.3;
            (rect.width() / steps, axis.size.0.min(longest) + gap)
        };
        let every = (size / step).ceil().clamp(1.0, 1000.0) as usize;
        let room = (longest, axis.size.1);
        for (tick, label) in ticks.into_iter().zip(&axis.labels).step_by(every) {
            let (along, across) = (scale.at(tick), axis.stand.labels);
            let (right, up) = if upright {
                (across, along)
            } else {
                (along, across)
            };
            let x = rect.l + rect.width() * right;
            let y = rect.b - rect.height() * up;
            let (at, by) = match (upright, axis.stand.beyond()) {
                (true, false) => ((x - gap, y), (1.0, 0.5)),
                (true, true) => ((x + gap, y), (0.0, 0.5)),
                (false, false) => ((x, y + gap), (0.5, 0.0)),
                (false, true) => ((x, y - gap), (0.5, 1.0)),
            };
            self.hang(label, &axis.style, at, by, room);
        }
    }

    fn bars(
        &mut self,
        plot: &Plot<'_>,
        categories: &[String],
        scale: Scale,
        (gap, overlap): (f32, f32),
        spot: &impl Fn(f32, f32) -> (f32, f32),
        labels: &mut Vec<(String, CharStyle, (f32, f32), Side)>,
    ) {
        let slots = categories.len().max(1) as f32;
        let side_by_side = match plot.grouping {
            Grouping::Apart => plot.series.len().max(1),
            _ => 1,
        };
        // Widths as parts of one category's room.
        let cluster = 1.0 + (side_by_side as f32 - 1.0) * (1.0 - overlap);
        let bar = 1.0 / (cluster + gap);
        let mut stack = Stack::new(plot);
        let Kind::Bar { sideways, .. } = plot.kind else {
            return;
        };
        for (number, series) in plot.series.iter().enumerate() {
            let place = if side_by_side > 1 { number as f32 } else { 0.0 };
            let offset = gap * bar / 2.0 + place * bar * (1.0 - overlap);
            for index in 0..series.values.len() {
                let Some((from, to)) = stack.next(series, index) else {
                    continue;
                };
                let from = if plot.grouping == Grouping::Apart {
                    scale.cross
                } else {
                    from
                };
                let c = (index as f32 + offset) / slots;
                let (v0, v1) = (scale.at(from), scale.at(to));
                let (a, b) = (spot(c, v0), spot(c + bar / slots, v1));
                let rect = Rect::new(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1));
                let fill = self.series_fill(plot, series, index);
                self.shape(Path::rect(rect), fill, series.line.clone());
                let share = stack.share(series, index);
                if let Some((text, style)) = self.label_text(plot, series, index, share, categories)
                {
                    let at_end = plot.grouping == Grouping::Apart
                        && !matches!(position(plot, series), Some("ctr" | "inEnd" | "inBase"));
                    let (at, side) = if !at_end {
                        (rect.center(), Side::Center)
                    } else {
                        match (sideways, to < from) {
                            (false, false) => ((rect.center().0, rect.t), Side::Above),
                            (false, true) => ((rect.center().0, rect.b), Side::Below),
                            (true, false) => ((rect.r, rect.center().1), Side::Right),
                            (true, true) => ((rect.l, rect.center().1), Side::Left),
                        }
                    };
                    labels.push((text, style, at, side));
                }
            }
        }
    }

    fn lines(
        &mut self,
        plot: &Plot<'_>,
        categories: &[String],
        scale: Scale,
        center: &impl Fn(usize) -> f32,
        spot: &impl Fn(f32, f32) -> (f32, f32),
        labels: &mut Vec<(String, CharStyle, (f32, f32), Side)>,
    ) {
        let mut stack = Stack::new(plot);
        for series in &plot.series {
            // Missing values leave a gap.
            let mut pieces: Vec<Vec<(f32, f32)>> = vec![Vec::new()];
            let mut feet: Vec<Vec<(f32, f32)>> = vec![Vec::new()];
            let mut at = Vec::new();
            for index in 0..series.values.len() {
                let Some((from, to)) = stack.next(series, index) else {
                    if pieces.last().is_some_and(|piece| !piece.is_empty()) {
                        pieces.push(Vec::new());
                        feet.push(Vec::new());
                    }
                    continue;
                };
                let c = center(index);
                let point = spot(c, scale.at(to));
                let foot = if plot.grouping == Grouping::Apart {
                    scale.cross
                } else {
                    from
                };
                if let (Some(piece), Some(feet)) = (pieces.last_mut(), feet.last_mut()) {
                    piece.push(point);
                    feet.push(spot(c, scale.at(foot)));
                }
                at.push((index, point));
            }
            if plot.kind == Kind::Area {
                for (mut piece, feet) in pieces.into_iter().zip(feet) {
                    piece.extend(feet.into_iter().rev());
                    let fill = self.series_fill(plot, series, usize::MAX);
                    self.shape(Path::polygon(&piece), fill, series.line.clone());
                }
            } else {
                let smooth = series
                    .el
                    .child("smooth")
                    .is_some_and(|el| el.flag("val") != Some(false));
                if let Some(stroke) = self.series_line(series) {
                    for piece in pieces.iter().filter(|piece| piece.len() > 1) {
                        self.shape(curve(piece, smooth), Fill::None, Some(stroke.clone()));
                    }
                }
                let points = at.iter().map(|(_, point)| *point);
                self.markers(series, plot.has_markers(), f32::MAX, points);
            }
            for (index, point) in at {
                let share = stack.share(series, index);
                if let Some((text, style)) = self.label_text(plot, series, index, share, categories)
                {
                    let side = match position(plot, series) {
                        Some("b") => Side::Below,
                        Some("l") => Side::Left,
                        Some("ctr") => Side::Center,
                        Some("r") => Side::Right,
                        _ => Side::Above,
                    };
                    labels.push((text, style, point, side));
                }
            }
        }
    }

    fn scatter(
        &mut self,
        plot: &Plot<'_>,
        categories: &[String],
        x_scale: Scale,
        scale: Scale,
        spot: &impl Fn(f32, f32) -> (f32, f32),
        labels: &mut Vec<(String, CharStyle, (f32, f32), Side)>,
    ) {
        let style = plot.points_style();
        for series in &plot.series {
            let points: Vec<(usize, (f32, f32))> = series
                .values
                .iter()
                .enumerate()
                .filter_map(|(index, y)| {
                    // Without x values, points are numbered.
                    let x = match series.x.get(index) {
                        Some(x) => (*x)?,
                        None => index as f64 + 1.0,
                    };
                    Some((index, spot(x_scale.at(x), scale.at((*y)?))))
                })
                .collect();
            let path: Vec<_> = points.iter().map(|(_, point)| *point).collect();
            let smooth = series
                .el
                .child("smooth")
                .map_or(style.starts_with("smooth"), |el| {
                    el.flag("val") != Some(false)
                });
            if plot.has_lines()
                && path.len() > 1
                && let Some(stroke) = self.series_line(series)
            {
                self.shape(curve(&path, smooth), Fill::None, Some(stroke));
            }
            self.markers(series, plot.has_markers(), f32::MAX, path.into_iter());
            for (index, point) in points {
                if let Some((text, style)) = self.label_text(plot, series, index, 0.0, categories) {
                    labels.push((text, style, point, Side::Right));
                }
            }
        }
    }

    /// Small shapes on each point. `wanted`: draw them although the series does not say how.
    fn markers(
        &mut self,
        series: &Series<'_>,
        wanted: bool,
        largest: f32,
        points: impl Iterator<Item = (f32, f32)>,
    ) {
        let marker = series.el.child("marker");
        let symbol = match marker.and_then(|el| el.val("symbol")) {
            Some("none") => return,
            Some("auto") | None if !wanted && marker.is_none() => return,
            Some("auto") | None => ["diamond", "square", "triangle", "circle"][series.index % 4],
            Some(symbol) => symbol,
        };
        let size = marker
            .and_then(|el| el.child("size"))
            .and_then(|el| el.num("val"))
            .unwrap_or(7.0)
            .clamp(2.0, 72.0)
            .min(largest);
        let props = marker.and_then(|el| el.child("spPr"));
        let color = automatic(self.scope.palette, series.index);
        let fill = props
            .and_then(|el| paint::fill_in(el, self.scope, &Fill::None))
            .unwrap_or_else(|| match &series.line {
                Some(line) => line.fill.clone(),
                None => Fill::Solid(color),
            });
        let line = props
            .and_then(|el| el.child("ln"))
            .and_then(|ln| paint::stroke(Some(ln), None, self.scope));
        let r = size / 2.0;
        for (x, y) in points {
            let path = match symbol {
                "square" => Path::rect(Rect::new(x - r, y - r, x + r, y + r)),
                "diamond" => Path::polygon(&[(x, y - r), (x + r, y), (x, y + r), (x - r, y)]),
                "triangle" => Path::polygon(&[(x, y - r), (x + r, y + r), (x - r, y + r)]),
                "dash" => Path::rect(Rect::new(x - r, y - r / 4.0, x + r, y + r / 4.0)),
                _ => Path::ellipse((x, y), r, r),
            };
            self.shape(path, fill.clone(), line.clone());
        }
    }
}

/// Where the file wants labels: `ctr`, `outEnd`, `t` and so on.
fn position<'a>(plot: &Plot<'a>, series: &Series<'a>) -> Option<&'a str> {
    [series.el.child("dLbls"), plot.labels]
        .into_iter()
        .flatten()
        .find_map(|el| el.val("dLblPos"))
}

/// A line through points, straight or rounded.
fn curve(points: &[(f32, f32)], smooth: bool) -> Path {
    if !smooth || points.len() < 3 {
        return Path::polyline(points);
    }
    let mut steps = vec![Step::Move(points[0])];
    for i in 0..points.len() - 1 {
        let before = points[i.saturating_sub(1)];
        let (from, to) = (points[i], points[i + 1]);
        let after = points[(i + 2).min(points.len() - 1)];
        steps.push(Step::Cubic(
            (
                from.0 + (to.0 - before.0) / 6.0,
                from.1 + (to.1 - before.1) / 6.0,
            ),
            (
                to.0 - (after.0 - from.0) / 6.0,
                to.1 - (after.1 - from.1) / 6.0,
            ),
            to,
        ));
    }
    Path(steps)
}

/// The number format of an axis: its own, or that of the values on it.
fn value_code(ax: El<'_>, percent: bool, plots: &[&Plot<'_>]) -> String {
    let own = ax.child("numFmt");
    let linked = own.is_none_or(|el| el.flag("sourceLinked") == Some(true));
    let code = own.and_then(|el| el.attr("formatCode"));
    if percent && (linked || code == Some("General")) {
        return "0%".into();
    }
    let source = plots
        .iter()
        .flat_map(|plot| &plot.series)
        .map(|series| series.code.as_str())
        .find(|code| !code.is_empty());
    match (linked, source, code) {
        (true, Some(source), _) => source.to_owned(),
        (_, _, Some(code)) => code.to_owned(),
        (_, source, None) => source.unwrap_or("General").to_owned(),
    }
}

/// The rectangle a `manualLayout` asks for, as parts of the chart. Only complete ones count.
fn manual(el: El<'_>, frame: Rect) -> Option<Rect> {
    let layout = el.path(&["layout", "manualLayout"])?;
    // Without this, the labels are part of the rectangle, and the drawing's own arithmetic does as well.
    if el.name() == "plotArea" && layout.val("layoutTarget") != Some("inner") {
        return None;
    }
    let value = |name: &str| {
        let value = layout.child(name)?.num("val")?;
        (0.0..=1.0).contains(&value).then_some(value)
    };
    if layout.val("xMode") != Some("edge") || layout.val("yMode") != Some("edge") {
        return None;
    }
    Some(Rect::sized(
        frame.l + value("x")? * frame.width(),
        frame.t + value("y")? * frame.height(),
        value("w")? * frame.width(),
        value("h")? * frame.height(),
    ))
}

/// The lowest and highest value plots reach, with stacks added up.
fn extent(plots: &[&Plot<'_>]) -> (f64, f64) {
    let mut range = (f64::MAX, f64::MIN);
    for plot in plots {
        let mut stack = Stack::new(plot);
        for series in &plot.series {
            for index in 0..series.values.len() {
                if let Some((_, to)) = stack.next(series, index) {
                    range = (range.0.min(to), range.1.max(to));
                }
            }
        }
    }
    range
}

/// Adds values up per category, positive ones upwards and negative ones downwards.
struct Stack {
    grouping: Grouping,
    /// Lines and areas add negative values to the same pile.
    one_pile: bool,
    up: Vec<f64>,
    down: Vec<f64>,
    totals: Vec<f64>,
}

impl Stack {
    fn new(plot: &Plot<'_>) -> Stack {
        let count = plot
            .series
            .iter()
            .map(|series| series.values.len())
            .max()
            .unwrap_or(0);
        let mut totals = vec![0.0; count];
        for series in &plot.series {
            for (total, value) in totals.iter_mut().zip(&series.values) {
                *total += value.unwrap_or(0.0).abs();
            }
        }
        Stack {
            grouping: plot.grouping,
            one_pile: !matches!(plot.kind, Kind::Bar { .. }),
            up: vec![0.0; count],
            down: vec![0.0; count],
            totals,
        }
    }

    /// Where a value starts and ends on the axis. `None` for a missing one.
    fn next(&mut self, series: &Series<'_>, index: usize) -> Option<(f64, f64)> {
        let value = (*series.values.get(index)?)?;
        let value = match self.grouping {
            Grouping::Apart => return Some((0.0, value)),
            Grouping::Stacked => value,
            Grouping::Percent if self.totals[index] > 0.0 => value / self.totals[index],
            Grouping::Percent => 0.0,
        };
        let pile = if value < 0.0 && !self.one_pile {
            &mut self.down[index]
        } else {
            &mut self.up[index]
        };
        let from = *pile;
        *pile += value;
        Some((from, *pile))
    }

    fn share(&self, series: &Series<'_>, index: usize) -> f64 {
        let total = self.totals.get(index).copied().unwrap_or(0.0);
        let value = series.values.get(index).copied().flatten().unwrap_or(0.0);
        if total > 0.0 {
            value.abs() / total
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(low: f64, high: f64) -> (f64, f64, f64) {
        let scale = Scale::fit(None, low, high, false, 10.0);
        (scale.min, scale.max, scale.step)
    }

    #[test]
    fn automatic_scales() {
        // The three the corpus shows, and what PowerPoint makes of them.
        assert_eq!(fit(4.1, 8.3), (0.0, 9.0, 1.0));
        assert_eq!(fit(2.8, 4.2), (0.0, 4.5, 0.5));
        assert_eq!(fit(-3.0, 7.0), (-4.0, 8.0, 2.0));
        // Close together: not from zero.
        let (min, max, _) = fit(95.0, 100.0);
        assert!(min > 80.0 && max >= 100.0);
        assert_eq!(fit(f64::MAX, f64::MIN).0, 0.0);
        let percent = Scale::fit(None, 0.2, 1.0, true, 10.0);
        assert_eq!((percent.min, percent.max), (0.0, 1.0));
        assert_eq!(percent.ticks().len(), 11);
    }

    #[test]
    fn steps() {
        for (step, want) in [
            (0.83, 1.0),
            (1.2, 2.0),
            (23.0, 50.0),
            (0.051, 0.1),
            (5.0, 5.0),
        ] {
            assert!((nice(step) - want).abs() < 1e-9, "{step}");
        }
    }
}
