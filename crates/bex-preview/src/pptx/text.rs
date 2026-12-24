//! Text bodies: from paragraphs that say almost nothing to paragraphs where everything is decided.
//!
//! What a run looks like comes from up to eight places: the run, its paragraph, the shape's list style, the matching
//! placeholders of layout and master, the master's text styles, the shape's style and the presentation's defaults.
//! They are kept as a list, strongest first, and each setting is looked up along it.

use std::sync::Arc;

use super::{
    color::Color,
    numbers,
    paint::{self, EMU, Scope},
    scene::{
        Align, Anchor, Bullet, CharStyle, Fill, Gradient, Mark, Paragraph, Run, Shrink, Spacing,
        TabKind, TextBody,
    },
    theme::{Script, Theme, Which},
    xml::El,
};

/// No more letters of one text body than this are drawn, with a paragraph counting as a few. It is many times what fits
/// on a slide, and keeps a file that is all text from taking seconds.
const MOST_LETTERS: usize = 50_000;

/// Settings that do not come from a list style: a shape style's font, or a table style's text.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fixed {
    pub color: Option<Color>,
    pub font: Option<Which>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    /// Points.
    pub size: Option<f32>,
}

/// One place that text settings come from.
#[derive(Clone, Copy)]
pub enum Layer<'a> {
    /// An element with `lvl1pPr` to `lvl9pPr` in it.
    Levels(El<'a>),
    Fixed(Fixed),
}

/// Everything a text body inherits.
#[derive(Clone)]
pub struct Inherited<'a> {
    /// Strongest first.
    pub layers: Vec<Layer<'a>>,
    /// `bodyPr` elements: the shape's own, its layout's, its master's.
    pub bodies: Vec<El<'a>>,
    pub scope: Scope<'a>,
    pub theme: &'a Theme,
    /// What a slide number field shows.
    pub number: i64,
}

/// Settings of the frame rather than of the text in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Distances from the sides, in points.
    pub insets: (f32, f32, f32, f32),
    /// Quarter turns clockwise.
    pub turns: u8,
    /// Extra rotation in degrees.
    pub rotation: f32,
    /// Text stays level when the shape is rotated.
    pub upright: bool,
}

/// A paragraph's sources, strongest first: `pPr`, then the list styles' level.
struct Sources<'a> {
    paragraphs: Vec<El<'a>>,
    /// Where runs of this paragraph look after their own `rPr`.
    runs: Vec<RunSource<'a>>,
}

#[derive(Clone, Copy)]
enum RunSource<'a> {
    El(El<'a>),
    Fixed(Fixed),
}

impl<'a> Inherited<'a> {
    fn body_attr(&self, name: &str) -> Option<&'a str> {
        self.bodies.iter().find_map(|body| body.attr(name))
    }

    /// The frame's settings.
    pub fn frame(&self) -> Frame {
        let inset = |name, default: f32| {
            let given = self.body_attr(name).and_then(super::xml::number);
            given.unwrap_or(default) * EMU
        };
        Frame {
            insets: (
                inset("lIns", 91_440.0),
                inset("tIns", 45_720.0),
                inset("rIns", 91_440.0),
                inset("bIns", 45_720.0),
            ),
            turns: match self.body_attr("vert") {
                // Upright East Asian columns are drawn turned as well: readable, though the letters lie on their side.
                Some("vert" | "eaVert" | "wordArtVert" | "wordArtVertRtl" | "mongolianVert") => 1,
                Some("vert270") => 3,
                _ => 0,
            },
            rotation: self
                .body_attr("rot")
                .and_then(super::xml::number)
                .unwrap_or(0.0)
                / 60_000.0,
            upright: matches!(self.body_attr("upright"), Some("1" | "true")),
        }
    }

    /// Reads a `txBody`. `None` if there is nothing to see in it.
    pub fn read(&self, body: El<'a>) -> Option<TextBody> {
        let autofit = self.bodies.iter().find_map(|body| {
            body.children()
                .find(|el| matches!(el.name(), "noAutofit" | "normAutofit" | "spAutoFit"))
        });
        // PowerPoint stores by how much it shrank the text to make it fit.
        let shrunk = autofit.filter(|el| el.name() == "normAutofit");
        // By how much a layout's sample text was shrunk says nothing about the text of a slide.
        let own = self.bodies.first().and_then(|el| el.child("normAutofit"));
        let stored = own.is_some_and(|el| {
            ["fontScale", "lnSpcReduction"]
                .iter()
                .any(|name| el.num(name).is_some())
        });
        let share = |name, default: f32| {
            let stored = own.and_then(|el| el.num(name));
            stored.unwrap_or(default * 100_000.0) / 100_000.0
        };
        let scale = share("fontScale", 1.0).clamp(0.05, 2.0);
        let tighter = share("lnSpcReduction", 0.0).clamp(0.0, 0.9);

        let mut numbering = Numbering::default();
        let mut left = MOST_LETTERS;
        let mut paragraphs = Vec::new();
        for p in body.all("p") {
            if left == 0 {
                break;
            }
            paragraphs.push(self.paragraph(p, scale, tighter, &mut numbering, &mut left));
            left = left.saturating_sub(20);
        }
        if !paragraphs
            .iter()
            .any(|p| p.runs.iter().any(|run| !run.text.trim().is_empty()))
        {
            return None;
        }
        let columns = self.body_attr("numCol").and_then(|n| n.parse().ok());
        Some(TextBody {
            paragraphs,
            anchor: match self.body_attr("anchor") {
                Some("ctr") => Anchor::Middle,
                Some("b") => Anchor::Bottom,
                _ => Anchor::Top,
            },
            center_block: matches!(self.body_attr("anchorCtr"), Some("1" | "true")),
            wrap: self.body_attr("wrap") != Some("none"),
            columns: (
                columns.unwrap_or(1).clamp(1, 16),
                self.body_attr("spcCol")
                    .and_then(super::xml::number)
                    .unwrap_or(0.0)
                    * EMU,
            ),
            shrink: match shrunk {
                None => Shrink::No,
                Some(_) if stored => Shrink::Stored,
                Some(_) => Shrink::Wanted,
            },
        })
    }

    /// How text without runs of its own would look: what a chart's `txPr` says about its labels.
    pub fn plain_style(&self, body: Option<El<'a>>) -> CharStyle {
        match body.and_then(|body| body.child("p")) {
            Some(p) => self.style(None, &self.sources(p).0, 1.0),
            None => {
                let runs = self.layers.iter().filter_map(|layer| match layer {
                    Layer::Fixed(fixed) => Some(RunSource::Fixed(*fixed)),
                    Layer::Levels(_) => None,
                });
                let sources = Sources {
                    paragraphs: Vec::new(),
                    runs: runs.collect(),
                };
                self.style(None, &sources, 1.0)
            }
        }
    }

    fn sources(&self, p: El<'a>) -> (Sources<'a>, usize) {
        const LEVELS: [&str; 9] = [
            "lvl1pPr", "lvl2pPr", "lvl3pPr", "lvl4pPr", "lvl5pPr", "lvl6pPr", "lvl7pPr", "lvl8pPr",
            "lvl9pPr",
        ];
        let own = p.child("pPr");
        let level = own
            .and_then(|el| el.attr("lvl"))
            .and_then(|text| text.parse::<usize>().ok())
            .unwrap_or(0)
            .min(8);
        let mut sources = Sources {
            paragraphs: own.into_iter().collect(),
            runs: own
                .and_then(|el| el.child("defRPr"))
                .map(RunSource::El)
                .into_iter()
                .collect(),
        };
        for layer in &self.layers {
            match layer {
                Layer::Fixed(fixed) => sources.runs.push(RunSource::Fixed(*fixed)),
                Layer::Levels(list) => {
                    if let Some(el) = list.child(LEVELS[level]) {
                        sources.paragraphs.push(el);
                        sources.runs.extend(el.child("defRPr").map(RunSource::El));
                    }
                }
            }
        }
        (sources, level)
    }

    fn paragraph(
        &self,
        p: El<'a>,
        scale: f32,
        tighter: f32,
        numbering: &mut Numbering,
        left: &mut usize,
    ) -> Paragraph {
        let (sources, level) = self.sources(p);
        let mut runs: Vec<Run> = Vec::new();
        for el in p.children() {
            let text = match el.name() {
                "r" => el.child("t").map_or("", El::text).to_owned(),
                "br" => "\u{2028}".to_owned(),
                "fld" if el.attr("type") == Some("slidenum") => self.number.to_string(),
                "fld" => el.child("t").map_or("", El::text).to_owned(),
                _ => continue,
            };
            if text.is_empty() {
                continue;
            }
            // A vertical tab is how some programs write a line break inside a run.
            let text = text.replace(['\u{B}', '\n'], "\u{2028}").replace('\r', "");
            let text: String = text.chars().take(*left).collect();
            *left -= text.chars().count();
            let own = el.child("rPr");
            let style = self.style(own, &sources, scale);
            let caps = sources.run(own, |el| el.attr("cap"));
            match caps {
                Some("all") => runs.push(Run {
                    text: text.to_uppercase(),
                    style,
                }),
                Some("small") => small_caps(&text, &style, &mut runs),
                _ => runs.push(Run { text, style }),
            }
        }
        let end = self.style(p.child("endParaRPr"), &sources, scale);

        let attr = |name: &str| sources.paragraphs.iter().find_map(|el| el.attr(name));
        let length = |name: &str| attr(name).and_then(super::xml::number).unwrap_or(0.0) * EMU;
        let spacing = |name: &str, default| {
            let found = sources.paragraphs.iter().find_map(|el| el.child(name));
            found.and_then(spacing).unwrap_or(default)
        };
        let line = match spacing("lnSpc", Spacing::Lines(1.0)) {
            Spacing::Lines(lines) => Spacing::Lines((lines - tighter).max(0.1)),
            points => points,
        };
        let has_text = runs.iter().any(|run| !run.text.is_empty());
        // An empty line has no bullet and does not count, but it does not end a list either.
        let bullet = runs.first().filter(|_| has_text).and_then(|first| {
            // A link's colour is for the link's text only.
            let own = p
                .children()
                .find(|el| matches!(el.name(), "r" | "fld" | "br"))
                .and_then(|el| el.child("rPr"));
            let (color, _) = self.text_fill(own, &sources);
            self.bullet(&sources, level, &first.style, color, scale, numbering)
        });
        let tabs = sources
            .paragraphs
            .iter()
            .find_map(|el| el.child("tabLst"))
            .into_iter()
            .flat_map(|list| list.all("tab"))
            .map(|tab| {
                let kind = match tab.attr("algn") {
                    Some("ctr") => TabKind::Center,
                    Some("r" | "dec") => TabKind::End,
                    _ => TabKind::Start,
                };
                (tab.num("pos").unwrap_or(0.0) * EMU, kind)
            })
            .collect();
        Paragraph {
            runs,
            end,
            align: match attr("algn") {
                Some("ctr") => Align::Center,
                Some("r") => Align::Right,
                Some("just" | "justLow" | "dist" | "thaiDist") => Align::Justify,
                _ => Align::Left,
            },
            rtl: matches!(attr("rtl"), Some("1" | "true")),
            margin: length("marL").max(0.0),
            indent: length("indent"),
            margin_end: length("marR").max(0.0),
            before: spacing("spcBef", Spacing::Points(0.0)),
            after: spacing("spcAft", Spacing::Points(0.0)),
            line,
            bullet,
            tab: attr("defTabSz")
                .and_then(super::xml::number)
                .filter(|size| *size > 0.0)
                .unwrap_or(914_400.0)
                * EMU,
            tabs,
        }
    }

    /// Decides how a run looks. `own` is its `rPr`.
    fn style(&self, own: Option<El<'a>>, sources: &Sources<'a>, scale: f32) -> CharStyle {
        let num = |name| sources.run(own, |el| el.num(name));
        let flag = |name: &str, fixed: fn(&Fixed) -> Option<bool>| {
            sources
                .run_or(own, |el| el.flag(name), fixed)
                .unwrap_or(false)
        };
        let font = |name: &str, script: Script| {
            let named = |el: El<'_>| {
                let face = el.child(name)?.attr("typeface")?;
                Some(self.theme.font(face))
            };
            sources
                .run_or(own, named, |fixed| {
                    Some(self.theme.theme_font(fixed.font?, script))
                })
                .unwrap_or_else(|| self.theme.theme_font(Which::Minor, script))
        };
        let link = own.is_some_and(|el| {
            el.child("hlinkClick")
                .is_some_and(|link| link.attr("r:id").is_some_and(|id| !id.is_empty()))
        });
        let (color, gradient) = if link {
            (Some(self.scope.palette.named("hlink")), None)
        } else {
            self.text_fill(own, sources)
        };
        let set = |name: &str, off: &str| {
            sources
                .run(own, |el| el.attr(name))
                .is_some_and(|value| value != off)
        };
        CharStyle {
            latin: font("latin", Script::Latin),
            east_asian: font("ea", Script::EastAsian),
            complex: font("cs", Script::Complex),
            symbol: sources.run(own, |el| {
                let face = el.child("sym")?.attr("typeface")?;
                Some(self.theme.font(face))
            }),
            size: (sources
                .run_or(own, |el| el.num("sz"), |fixed| Some(fixed.size? * 100.0))
                .unwrap_or(1800.0)
                / 100.0
                * scale)
                .clamp(0.5, 4000.0),
            bold: flag("b", |fixed| fixed.bold),
            italic: flag("i", |fixed| fixed.italic),
            underline: link || set("u", "none"),
            strike: set("strike", "noStrike"),
            raise: num("baseline").unwrap_or(0.0) / 100_000.0,
            spacing: num("spc").unwrap_or(0.0) / 100.0 * scale,
            color,
            gradient,
            highlight: own
                .and_then(|el| el.child("highlight"))
                .and_then(|el| self.scope.color(el)),
        }
    }

    /// The colour of text that is not a link, `None` for invisible text, and the gradient that takes its place.
    fn text_fill(
        &self,
        own: Option<El<'a>>,
        sources: &Sources<'a>,
    ) -> (Option<Color>, Option<Arc<Gradient>>) {
        let color = |el: El<'_>| {
            let el_fill = el.children().find(|el| paint::is_fill(*el))?;
            Some(match paint::fill(el_fill, self.scope, &Fill::None) {
                Fill::Solid(color) => (Some(color), None),
                Fill::Gradient(gradient) => {
                    // For what is drawn in one colour next to the text: its bullet.
                    let first = gradient.stops.first().map(|stop| stop.1);
                    (first, Some(Arc::new(gradient)))
                }
                Fill::Pattern { front, .. } => (Some(front), None),
                Fill::Picture(_) => (Some(Color::BLACK), None),
                // A colour that makes no sense is not a wish for invisible text.
                Fill::None if el_fill.name() != "noFill" => return None,
                // Outlined text without a fill: the outline's colour is what there is to see.
                Fill::None => {
                    let outline = el
                        .child("ln")
                        .and_then(|ln| paint::fill_in(ln, self.scope, &Fill::None));
                    match outline {
                        Some(Fill::Solid(color)) => (Some(color), None),
                        _ => (None, None),
                    }
                }
            })
        };
        sources
            .run_or(own, color, |fixed| fixed.color.map(|c| (Some(c), None)))
            .unwrap_or((Some(self.scope.palette.named("tx1")), None))
    }

    /// A paragraph's bullet. `first` and `color` are how its first letters look.
    fn bullet(
        &self,
        sources: &Sources<'a>,
        level: usize,
        first: &CharStyle,
        color: Option<Color>,
        scale: f32,
        numbering: &mut Numbering,
    ) -> Option<Bullet> {
        let find = |names: &[&str]| {
            sources
                .paragraphs
                .iter()
                .find_map(|el| el.children().find(|el| names.contains(&el.name())))
        };
        let kind = find(&["buNone", "buChar", "buAutoNum", "buBlip"]);
        let number = kind.filter(|el| el.name() == "buAutoNum").map(|el| {
            let scheme = el.attr("type").unwrap_or("arabicPeriod");
            let start = el
                .attr("startAt")
                .and_then(|text| text.parse().ok())
                .unwrap_or(1);
            (scheme, numbering.next(level, scheme, start))
        });
        if number.is_none() {
            numbering.stop(level);
        }
        let font = match find(&["buFontTx", "buFont"]) {
            Some(el) if el.name() == "buFont" => el
                .attr("typeface")
                .map(|face| self.theme.font(face))
                .filter(|face| !face.is_empty()),
            _ => None,
        };
        let font = font.unwrap_or_else(|| first.latin.clone());
        let mark = match kind?.name() {
            "buChar" => {
                // One character. SmartArt drawings store two of them, of which PowerPoint shows one.
                let mark = kind?.attr("char")?.chars().next()?;
                Mark::Text(mark.to_string(), font)
            }
            "buAutoNum" => {
                let (scheme, number) = number?;
                Mark::Text(numbers::auto(scheme, number), font)
            }
            "buBlip" => Mark::Picture(paint::image_part(kind?.child("blip")?, self.scope.part)?),
            _ => return None,
        };
        let size = match find(&["buSzTx", "buSzPct", "buSzPts"]) {
            Some(el) if el.name() == "buSzPct" => {
                first.size * (el.num("val").unwrap_or(100_000.0) / 100_000.0).clamp(0.25, 4.0)
            }
            Some(el) if el.name() == "buSzPts" => {
                el.num("val").map_or(first.size, |v| v / 100.0 * scale)
            }
            _ => first.size,
        };
        let own_color = match find(&["buClrTx", "buClr"]) {
            Some(el) if el.name() == "buClr" => self.scope.color(el),
            _ => None,
        };
        Some(Bullet {
            mark,
            color: own_color.or(color),
            size,
        })
    }
}

impl<'a> Sources<'a> {
    /// The strongest source that answers, starting with the run's own properties.
    fn run<T>(&self, own: Option<El<'a>>, get: impl Fn(El<'a>) -> Option<T>) -> Option<T> {
        self.run_or(own, get, |_| None)
    }

    fn run_or<T>(
        &self,
        own: Option<El<'a>>,
        get: impl Fn(El<'a>) -> Option<T>,
        fixed: impl Fn(&Fixed) -> Option<T>,
    ) -> Option<T> {
        own.and_then(&get).or_else(|| {
            self.runs.iter().find_map(|source| match source {
                RunSource::El(el) => get(*el),
                RunSource::Fixed(value) => fixed(value),
            })
        })
    }
}

fn spacing(el: El<'_>) -> Option<Spacing> {
    if let Some(percent) = el.child("spcPct") {
        return Some(Spacing::Lines(
            (percent.num("val")? / 100_000.0).clamp(0.0, 20.0),
        ));
    }
    let points = el.child("spcPts")?.num("val")? / 100.0;
    Some(Spacing::Points(points.clamp(0.0, 1584.0)))
}

/// Small capitals: capitals at four fifths of the size where the text has small letters.
fn small_caps(text: &str, style: &CharStyle, runs: &mut Vec<Run>) {
    let small = CharStyle {
        size: style.size * 0.8,
        ..style.clone()
    };
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let lower = first.is_lowercase();
        let end = rest
            .find(|c: char| c.is_lowercase() != lower)
            .unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        runs.push(Run {
            text: part.to_uppercase(),
            style: if lower { small.clone() } else { style.clone() },
        });
        rest = after;
    }
}

/// Counts numbered paragraphs per level.
#[derive(Default)]
struct Numbering {
    levels: [Option<(Box<str>, u32, u32)>; 9],
}

impl Numbering {
    /// The number of the next item of a list.
    fn next(&mut self, level: usize, scheme: &str, start: u32) -> u32 {
        for deeper in &mut self.levels[level + 1..] {
            *deeper = None;
        }
        let slot = &mut self.levels[level];
        match slot {
            Some((known, from, count)) if **known == *scheme && *from == start => {
                *count = count.saturating_add(1);
                start.saturating_add(*count)
            }
            _ => {
                *slot = Some((scheme.into(), start, 0));
                start
            }
        }
    }

    /// A paragraph without a number ends the lists at its level and below.
    fn stop(&mut self, level: usize) {
        for slot in &mut self.levels[level..] {
            *slot = None;
        }
    }
}

/// The words of a `txBody`, a line per paragraph, for reading aloud and copying.
pub fn plain(body: El<'_>, number: i64) -> String {
    let mut out = String::new();
    for p in body.all("p") {
        let start = out.len();
        for el in p.children() {
            match el.name() {
                "fld" if el.attr("type") == Some("slidenum") => out.push_str(&number.to_string()),
                "r" | "fld" => out.push_str(el.child("t").map_or("", El::text)),
                "br" => out.push(' '),
                _ => {}
            }
        }
        let line = out[start..].trim().to_owned();
        out.truncate(start);
        if !line.is_empty() {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// A body of one paragraph in one style, for labels that Bex makes itself: a chart's, or a stand-in's.
pub fn label(text: &str, style: CharStyle, align: Align, wrap: bool) -> TextBody {
    TextBody {
        paragraphs: vec![Paragraph {
            runs: vec![Run {
                text: text.to_owned(),
                style: style.clone(),
            }],
            end: style,
            align,
            rtl: starts_rtl(text),
            margin: 0.0,
            indent: 0.0,
            margin_end: 0.0,
            before: Spacing::Points(0.0),
            after: Spacing::Points(0.0),
            line: Spacing::Lines(1.0),
            bullet: None,
            tab: 72.0,
            tabs: Vec::new(),
        }],
        anchor: Anchor::Middle,
        center_block: false,
        wrap,
        columns: (1, 0.0),
        shrink: Shrink::No,
    }
}

/// Whether the first letter that has a direction is Hebrew or Arabic.
fn starts_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(is_complex)
}

/// Letters that take the font for complex scripts: Hebrew, Arabic and their neighbours, and the Indic and
/// Southeast Asian scripts.
pub fn is_complex(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8FF}' | '\u{900}'..='\u{109F}' | '\u{1780}'..='\u{17FF}'
        | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}')
}

/// Letters that take the East Asian font.
pub fn is_east_asian(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{2E80}'..='\u{9FFF}' | '\u{A960}'..='\u{A97F}'
        | '\u{AC00}'..='\u{D7FF}' | '\u{F900}'..='\u{FAFF}' | '\u{FE30}'..='\u{FE4F}'
        | '\u{FF00}'..='\u{FFEF}' | '\u{20000}'..='\u{3FFFF}')
}

/// Text in the theme's body font.
pub fn plain_style(theme: &Theme, size: f32, color: Color) -> CharStyle {
    CharStyle {
        latin: theme.theme_font(Which::Minor, Script::Latin),
        east_asian: theme.theme_font(Which::Minor, Script::EastAsian),
        complex: theme.theme_font(Which::Minor, Script::Complex),
        symbol: None,
        size,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
        raise: 0.0,
        spacing: 0.0,
        color: Some(color),
        gradient: None,
        highlight: None,
    }
}
