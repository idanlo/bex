//! Outlines: the 187 preset shapes, custom shapes, and arrowheads.
//!
//! DrawingML describes both kinds in the same small language: guides that are formulas over the shape's size, and
//! paths whose points are guides. `presets.txt` holds the standard's own definitions, so a chevron has PowerPoint's
//! proportions and follows the yellow handles that somebody dragged. `presets.py` makes that file, and says where the
//! definitions come from (ECMA-376, by way of Apache POI, Apache Licence 2.0).

use std::{collections::HashMap, f64::consts::PI};

use super::xml::El;

/// A 2 by 3 matrix: `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn translate(x: f32, y: f32) -> Matrix {
        Matrix {
            e: x,
            f: y,
            ..Self::IDENTITY
        }
    }

    pub fn scale(x: f32, y: f32) -> Matrix {
        Matrix {
            a: x,
            d: y,
            ..Self::IDENTITY
        }
    }

    /// Clockwise, in degrees. Quarter turns are exact, so upright edges stay on whole pixels.
    pub fn rotate(degrees: f32) -> Matrix {
        let turn = degrees.rem_euclid(360.0);
        let (sin, cos) = match turn {
            0.0 => (0.0, 1.0),
            90.0 => (1.0, 0.0),
            180.0 => (0.0, -1.0),
            270.0 => (-1.0, 0.0),
            _ => turn.to_radians().sin_cos(),
        };
        Matrix {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            e: 0.0,
            f: 0.0,
        }
    }

    /// First this, then `next`.
    pub fn then(self, next: Matrix) -> Matrix {
        Matrix {
            a: self.a * next.a + self.b * next.c,
            b: self.a * next.b + self.b * next.d,
            c: self.c * next.a + self.d * next.c,
            d: self.c * next.b + self.d * next.d,
            e: self.e * next.a + self.f * next.c + next.e,
            f: self.e * next.b + self.f * next.d + next.f,
        }
    }

    /// The way back. `None` if this squeezes everything into a line.
    pub fn inverse(self) -> Option<Matrix> {
        let area = self.a * self.d - self.b * self.c;
        if !area.is_normal() {
            return None;
        }
        let turned = Matrix {
            a: self.d / area,
            b: -self.b / area,
            c: -self.c / area,
            d: self.a / area,
            e: 0.0,
            f: 0.0,
        };
        Some(Matrix::translate(-self.e, -self.f).then(turned))
    }

    pub fn apply(self, (x, y): Point) -> Point {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
}

pub type Point = (f32, f32);

/// Left, top, right, bottom.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl Rect {
    pub fn new(l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect { l, t, r, b }
    }
    pub fn sized(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y, x + w, y + h)
    }
    pub fn width(self) -> f32 {
        self.r - self.l
    }
    pub fn height(self) -> f32 {
        self.b - self.t
    }
    pub fn center(self) -> Point {
        ((self.l + self.r) / 2.0, (self.t + self.b) / 2.0)
    }
}

/// One step of a path. Arcs and quadratic curves are turned into cubics on the way in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Close,
}

/// An outline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path(pub Vec<Step>);

impl Path {
    pub fn rect(r: Rect) -> Path {
        Path::polygon(&[(r.l, r.t), (r.r, r.t), (r.r, r.b), (r.l, r.b)])
    }

    pub fn polygon(points: &[Point]) -> Path {
        let mut path = Path::polyline(points);
        path.0.push(Step::Close);
        path
    }

    pub fn polyline(points: &[Point]) -> Path {
        let mut steps: Vec<_> = points.iter().map(|p| Step::Line(*p)).collect();
        if let Some(first) = points.first() {
            steps[0] = Step::Move(*first);
        }
        Path(steps)
    }

    pub fn ellipse(center: Point, rx: f32, ry: f32) -> Path {
        let mut path = Path(vec![Step::Move((center.0 + rx, center.1))]);
        path.arc(center, rx, ry, 0.0, 360.0);
        path.0.push(Step::Close);
        path
    }

    /// Continues along an ellipse from one angle by another, in degrees, clockwise from three o'clock.
    pub fn arc(&mut self, center: Point, rx: f32, ry: f32, start: f32, sweep: f32) {
        let center = (f64::from(center.0), f64::from(center.1));
        let radii = (f64::from(rx), f64::from(ry));
        arc_steps(
            center,
            radii,
            f64::from(start).to_radians(),
            f64::from(sweep).to_radians(),
            |a, b, c| self.0.push(Step::Cubic(a, b, c)),
        );
    }

    /// The same outline, transformed.
    pub fn mapped(&self, matrix: Matrix) -> Path {
        let map = |p| matrix.apply(p);
        Path(
            self.0
                .iter()
                .map(|step| match *step {
                    Step::Move(p) => Step::Move(map(p)),
                    Step::Line(p) => Step::Line(map(p)),
                    Step::Cubic(a, b, c) => Step::Cubic(map(a), map(b), map(c)),
                    Step::Close => Step::Close,
                })
                .collect(),
        )
    }

    fn is_closed(&self) -> bool {
        self.0.contains(&Step::Close)
    }

    /// The smallest box around all points and handles.
    pub fn bounds(&self) -> Option<Rect> {
        let mut bounds: Option<Rect> = None;
        let mut add = |p: Point| {
            let b = bounds.get_or_insert(Rect::new(p.0, p.1, p.0, p.1));
            *b = Rect::new(b.l.min(p.0), b.t.min(p.1), b.r.max(p.0), b.b.max(p.1));
        };
        for step in &self.0 {
            match *step {
                Step::Move(p) | Step::Line(p) => add(p),
                Step::Cubic(a, b, c) => [a, b, c].into_iter().for_each(&mut add),
                Step::Close => {}
            }
        }
        bounds
    }
}

/// Splits an arc, given in the ellipse's own parameter, into cubics of at most a quarter turn.
fn arc_steps(
    center: (f64, f64),
    (rx, ry): (f64, f64),
    start: f64,
    sweep: f64,
    mut cubic: impl FnMut(Point, Point, Point),
) {
    let parts = (sweep.abs() / (PI / 2.0) - 1e-6).ceil().clamp(0.0, 64.0);
    if parts < 1.0 {
        return;
    }
    let step = sweep / parts;
    let handle = 4.0 / 3.0 * (step / 4.0).tan();
    let at = |t: f64| {
        let (sin, cos) = t.sin_cos();
        (
            center.0 + rx * cos,
            center.1 + ry * sin,
            -rx * sin,
            ry * cos,
        )
    };
    let mut from = at(start);
    for i in 1..=parts as u32 {
        let to = at(start + step * f64::from(i));
        cubic(
            (
                (from.0 + handle * from.2) as f32,
                (from.1 + handle * from.3) as f32,
            ),
            ((to.0 - handle * to.2) as f32, (to.1 - handle * to.3) as f32),
            (to.0 as f32, to.1 as f32),
        );
        from = to;
    }
}

/// How one outline of a shape takes the shape's fill. The bevel and the can have lighter and darker faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shade {
    None,
    Normal,
    Lighten,
    LightenLess,
    Darken,
    DarkenLess,
}

/// One outline of a shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub path: Path,
    pub shade: Shade,
    pub stroked: bool,
}

impl Outline {
    pub fn plain(path: Path) -> Outline {
        Outline {
            path,
            shade: Shade::Normal,
            stroked: true,
        }
    }
}

/// A shape at its size, with its top left corner at 0, 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    pub outlines: Vec<Outline>,
    /// Where text goes.
    pub text: Rect,
}

impl Geometry {
    pub fn rect(w: f32, h: f32) -> Geometry {
        let all = Rect::new(0.0, 0.0, w, h);
        Geometry {
            outlines: vec![Outline::plain(Path::rect(all))],
            text: all,
        }
    }

    /// A shape from `prstGeom`: its name and the handles that were moved. An unknown name is a rectangle.
    pub fn preset(name: &str, moved: Option<El<'_>>, w: f32, h: f32) -> Geometry {
        const PRESETS: &str = include_str!("presets.txt");
        let Some(line) = PRESETS
            .lines()
            .find(|line| line.split('|').next() == Some(name))
        else {
            return Geometry::rect(w, h);
        };
        let mut fields = line.split('|').skip(1);
        let mut field = || fields.next().unwrap_or("");
        let mut guides = Guides::new(w, h);
        for adjust in field().split(';').filter(|text| !text.is_empty()) {
            if let Some((name, value)) = adjust.split_once(' ') {
                guides.define(name, &format!("val {value}"));
            }
        }
        if let Some(moved) = moved {
            guides.define_all(moved);
        }
        for guide in field().split(';').filter(|text| !text.is_empty()) {
            if let Some((name, formula)) = guide.split_once(' ') {
                guides.define(name, formula);
            }
        }
        let text = guides.rect(field().split(' '));
        let outlines = fields
            .map(|path| {
                let mut words = path.split(' ');
                let mut next = || words.next().unwrap_or("");
                let size = (next(), next());
                let shade = match next() {
                    "0" => Shade::None,
                    "l" => Shade::Lighten,
                    "L" => Shade::LightenLess,
                    "d" => Shade::Darken,
                    "D" => Shade::DarkenLess,
                    _ => Shade::Normal,
                };
                let stroked = next() != "0";
                let mut pen = Pen::new(&guides, size);
                while let Some(command) = words.next() {
                    let mut args = [""; 6];
                    let count = match command {
                        "M" | "L" => 2,
                        "A" | "Q" => 4,
                        "C" => 6,
                        _ => 0,
                    };
                    for arg in &mut args[..count] {
                        *arg = words.next().unwrap_or("0");
                    }
                    pen.step(command, &args);
                }
                Outline {
                    path: pen.path,
                    shade,
                    stroked,
                }
            })
            .collect();
        Geometry { outlines, text }
    }

    /// A shape from `custGeom`.
    pub fn custom(el: El<'_>, w: f32, h: f32) -> Geometry {
        let mut guides = Guides::new(w, h);
        for list in ["avLst", "gdLst"] {
            if let Some(list) = el.child(list) {
                guides.define_all(list);
            }
        }
        let text = match el.child("rect") {
            Some(rect) => guides.rect(["l", "t", "r", "b"].iter().map(|side| {
                // A side that is missing is the shape's own.
                rect.attr(side).unwrap_or(side)
            })),
            None => Rect::new(0.0, 0.0, w, h),
        };
        let paths = el.child("pathLst");
        let outlines = paths
            .iter()
            .flat_map(|list| list.all("path"))
            .map(|path| {
                let size = (path.attr("w").unwrap_or("0"), path.attr("h").unwrap_or("0"));
                let mut pen = Pen::new(&guides, size);
                for command in path.children() {
                    let mut args = ["0"; 6];
                    let name = match command.name() {
                        "moveTo" => "M",
                        "lnTo" => "L",
                        "quadBezTo" => "Q",
                        "cubicBezTo" => "C",
                        "arcTo" => {
                            for (arg, name) in args.iter_mut().zip(["wR", "hR", "stAng", "swAng"]) {
                                *arg = command.attr(name).unwrap_or("0");
                            }
                            "A"
                        }
                        "close" => "Z",
                        _ => continue,
                    };
                    for (pair, point) in args
                        .as_chunks_mut::<2>()
                        .0
                        .iter_mut()
                        .zip(command.all("pt"))
                    {
                        *pair = [
                            point.attr("x").unwrap_or("0"),
                            point.attr("y").unwrap_or("0"),
                        ];
                    }
                    pen.step(name, &args);
                }
                Outline {
                    path: pen.path,
                    shade: match path.attr("fill") {
                        Some("none") => Shade::None,
                        Some("lighten") => Shade::Lighten,
                        Some("lightenLess") => Shade::LightenLess,
                        Some("darken") => Shade::Darken,
                        Some("darkenLess") => Shade::DarkenLess,
                        _ => Shade::Normal,
                    },
                    stroked: path.flag("stroke").unwrap_or(true),
                }
            })
            .collect();
        Geometry { outlines, text }
    }
}

/// Points to EMU: formulas work in the file's own unit, and some constants in them count on that.
const EMU: f64 = 12_700.0;

/// The named values of a shape, all in EMU or 60,000ths of a degree.
struct Guides<'a> {
    w: f64,
    h: f64,
    named: HashMap<&'a str, f64>,
}

impl<'a> Guides<'a> {
    fn new(w: f32, h: f32) -> Self {
        Guides {
            w: f64::from(w.max(0.0)) * EMU,
            h: f64::from(h.max(0.0)) * EMU,
            named: HashMap::with_capacity(32),
        }
    }

    fn define_all(&mut self, list: El<'a>) {
        for guide in list.all("gd") {
            if let (Some(name), Some(formula)) = (guide.attr("name"), guide.attr("fmla")) {
                self.define(name, formula);
            }
        }
    }

    fn define(&mut self, name: &'a str, formula: &str) {
        let mut words = formula.split_ascii_whitespace();
        let op = words.next().unwrap_or("");
        let mut arg = || self.value(words.next().unwrap_or("0"));
        let (x, y, z) = (arg(), arg(), arg());
        let radians = |angle: f64| (angle / 60_000.0).to_radians();
        let angle = |radians: f64| radians.to_degrees() * 60_000.0;
        let value = match op {
            "val" => x,
            "*/" => x * y / z,
            "+-" => x + y - z,
            "+/" => (x + y) / z,
            "?:" => {
                if x > 0.0 {
                    y
                } else {
                    z
                }
            }
            "abs" => x.abs(),
            "at2" => angle(y.atan2(x)),
            "cos" => x * radians(y).cos(),
            "sin" => x * radians(y).sin(),
            "tan" => x * radians(y).tan(),
            "cat2" => x * z.atan2(y).cos(),
            "sat2" => x * z.atan2(y).sin(),
            "max" => x.max(y),
            "min" => x.min(y),
            "mod" => (x * x + y * y + z * z).sqrt(),
            "pin" => y.max(x).min(z),
            "sqrt" => x.max(0.0).sqrt(),
            _ => 0.0,
        };
        self.named
            .insert(name, if value.is_finite() { value } else { 0.0 });
    }

    /// A number, one of the shape's own measures, or a guide defined before.
    fn value(&self, word: &str) -> f64 {
        if let Some(value) = self.named.get(word) {
            return *value;
        }
        if word.starts_with(|c: char| c.is_ascii_digit() || c == '-')
            && let Ok(number) = word.parse()
        {
            return number;
        }
        let (w, h) = (self.w, self.h);
        let part = |prefix: &str, whole: f64| {
            let divisor: f64 = word.strip_prefix(prefix)?.parse().ok()?;
            Some(whole / divisor)
        };
        const TURN: f64 = 21_600_000.0;
        match word {
            "w" | "r" => w,
            "h" | "b" => h,
            "hc" => w / 2.0,
            "vc" => h / 2.0,
            "ss" => w.min(h),
            "ls" => w.max(h),
            "cd2" => TURN / 2.0,
            "cd4" => TURN / 4.0,
            "cd8" => TURN / 8.0,
            "3cd4" => TURN * 0.75,
            "3cd8" => TURN * 0.375,
            "5cd8" => TURN * 0.625,
            "7cd8" => TURN * 0.875,
            _ => part("wd", w)
                .or_else(|| part("hd", h))
                .or_else(|| part("ssd", w.min(h)))
                .unwrap_or(0.0), // "l", "t" and anything unknown
        }
    }

    fn rect<'b>(&self, mut sides: impl Iterator<Item = &'b str>) -> Rect {
        let mut side = || (self.value(sides.next().unwrap_or("0")) / EMU) as f32;
        let rect = Rect::new(side(), side(), side(), side());
        // Extreme handles can turn a text box inside out.
        Rect {
            r: rect.r.max(rect.l),
            b: rect.b.max(rect.t),
            ..rect
        }
    }
}

/// Follows a path's commands.
struct Pen<'a> {
    guides: &'a Guides<'a>,
    scale: (f64, f64),
    at: (f64, f64),
    start: (f64, f64),
    path: Path,
}

impl<'a> Pen<'a> {
    /// `size` is the path's own coordinate space, `"0"` where it uses the shape's.
    fn new(guides: &'a Guides<'a>, size: (&str, &str)) -> Self {
        let scale = |own: f64, whole: f64| if own > 0.0 { whole / own } else { 1.0 };
        Pen {
            guides,
            scale: (
                scale(guides.value(size.0), guides.w),
                scale(guides.value(size.1), guides.h),
            ),
            at: (0.0, 0.0),
            start: (0.0, 0.0),
            path: Path::default(),
        }
    }

    fn out(&self, (x, y): (f64, f64)) -> Point {
        (
            (x * self.scale.0 / EMU) as f32,
            (y * self.scale.1 / EMU) as f32,
        )
    }

    fn step(&mut self, command: &str, args: &[&str; 6]) {
        let v = args.map(|word| {
            if word.is_empty() {
                0.0
            } else {
                self.guides.value(word)
            }
        });
        // A path may begin without a move, though none should.
        if self.path.0.is_empty() && command != "M" {
            self.path.0.push(Step::Move(self.out(self.at)));
        }
        match command {
            "M" => {
                self.at = (v[0], v[1]);
                self.start = self.at;
                self.path.0.push(Step::Move(self.out(self.at)));
            }
            "L" => {
                self.at = (v[0], v[1]);
                self.path.0.push(Step::Line(self.out(self.at)));
            }
            "Q" => {
                let (from, c, to) = (self.at, (v[0], v[1]), (v[2], v[3]));
                let third = |a: f64, b: f64| a + (b - a) * 2.0 / 3.0;
                let c1 = (third(from.0, c.0), third(from.1, c.1));
                let c2 = (third(to.0, c.0), third(to.1, c.1));
                self.at = to;
                self.path
                    .0
                    .push(Step::Cubic(self.out(c1), self.out(c2), self.out(to)));
            }
            "C" => {
                self.at = (v[4], v[5]);
                self.path.0.push(Step::Cubic(
                    self.out((v[0], v[1])),
                    self.out((v[2], v[3])),
                    self.out(self.at),
                ));
            }
            "A" => {
                let (rx, ry) = (v[0], v[1]);
                // The angles are where a ray from the centre points, not the ellipse's parameter.
                let parameter = |angle: f64| {
                    let angle = (angle / 60_000.0).to_radians();
                    let t = (rx * angle.sin()).atan2(ry * angle.cos());
                    t + 2.0 * PI * ((angle - t) / (2.0 * PI)).round()
                };
                let start = parameter(v[2]);
                let sweep = parameter(v[2] + v[3]) - start;
                let center = (self.at.0 - rx * start.cos(), self.at.1 - ry * start.sin());
                let end = start + sweep;
                self.at = (center.0 + rx * end.cos(), center.1 + ry * end.sin());
                let scale = |x: f64, y: f64| (x * self.scale.0 / EMU, y * self.scale.1 / EMU);
                let steps = &mut self.path.0;
                arc_steps(
                    scale(center.0, center.1),
                    scale(rx, ry),
                    start,
                    sweep,
                    |a, b, c| steps.push(Step::Cubic(a, b, c)),
                );
            }
            "Z" => {
                self.at = self.start;
                self.path.0.push(Step::Close);
            }
            _ => {}
        }
    }
}

/// The end of a line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Head {
    #[default]
    None,
    Triangle,
    Stealth,
    Diamond,
    Oval,
    /// Two open strokes.
    Arrow,
}

/// An arrowhead: what it looks like, and its width and length as multiples of the line's width.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Arrow {
    pub head: Head,
    pub width: f32,
    pub length: f32,
}

impl Arrow {
    /// Reads `headEnd` or `tailEnd`.
    pub fn read(el: El<'_>) -> Arrow {
        let size = |name| match el.attr(name) {
            Some("sm") => 2.0,
            Some("lg") => 5.0,
            _ => 3.0,
        };
        Arrow {
            head: match el.attr("type") {
                Some("triangle") => Head::Triangle,
                Some("stealth") => Head::Stealth,
                Some("diamond") => Head::Diamond,
                Some("oval") => Head::Oval,
                Some("arrow") => Head::Arrow,
                _ => Head::None,
            },
            width: size("w"),
            length: size("len"),
        }
    }
}

/// An arrowhead ready to draw. Open ones are stroked with the line's pen, the others filled.
pub struct DrawnHead {
    pub path: Path,
    pub open: bool,
}

/// Puts arrowheads on the ends of an open path and shortens the path so that the line does not show through the tip.
pub fn arrows(path: &mut Path, first: Arrow, last: Arrow, line_width: f32) -> Vec<DrawnHead> {
    if path.is_closed() || path.0.len() < 2 {
        return Vec::new();
    }
    // Thin lines keep heads that can be seen.
    let unit = line_width.max(2.0);
    let mut heads = Vec::new();
    let count = path.0.len();
    if last.head != Head::None
        && let Some(from) = before(path, count - 1)
        && let Some(end) = end_of(path.0[count - 1])
        && let Some((head, base)) = drawn(last, from, end, unit)
    {
        heads.push(head);
        match &mut path.0[count - 1] {
            Step::Line(p) | Step::Cubic(_, _, p) => *p = base,
            _ => {}
        }
    }
    if first.head != Head::None
        && let Step::Move(start) = path.0[0]
        && let Some(toward) = match path.0[1] {
            Step::Line(p) => Some(p),
            // The handle can sit on the point itself; then the far one gives the direction.
            Step::Cubic(a, b, _) => Some(if a == start { b } else { a }),
            _ => None,
        }
        && let Some((head, base)) = drawn(first, toward, start, unit)
    {
        heads.push(head);
        path.0[0] = Step::Move(base);
    }
    heads
}

fn end_of(step: Step) -> Option<Point> {
    match step {
        Step::Move(p) | Step::Line(p) | Step::Cubic(_, _, p) => Some(p),
        Step::Close => None,
    }
}

/// The point the last step comes from, which gives its direction at the end.
fn before(path: &Path, index: usize) -> Option<Point> {
    match path.0[index] {
        Step::Cubic(a, b, c) => Some(if b == c { a } else { b }),
        Step::Line(_) => end_of(path.0[index - 1]),
        _ => None,
    }
}

/// The head with its tip at `tip`, and where the line should end instead.
fn drawn(arrow: Arrow, from: Point, tip: Point, unit: f32) -> Option<(DrawnHead, Point)> {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let distance = dx.hypot(dy);
    if distance < 1e-3 {
        return None;
    }
    let (ux, uy) = (dx / distance, dy / distance);
    let (length, half) = (arrow.length * unit, arrow.width * unit / 2.0);
    // Along the line from the tip, then to its side.
    let at = |back: f32, side: f32| (tip.0 - ux * back - uy * side, tip.1 - uy * back + ux * side);
    let (path, open, back) = match arrow.head {
        Head::None => return None,
        Head::Triangle => (
            Path::polygon(&[at(0.0, 0.0), at(length, half), at(length, -half)]),
            false,
            length * 0.9,
        ),
        Head::Stealth => (
            Path::polygon(&[
                at(0.0, 0.0),
                at(length, half),
                at(length * 0.6, 0.0),
                at(length, -half),
            ]),
            false,
            length * 0.6,
        ),
        // These two are centred on the end of the line.
        Head::Diamond => (
            Path::polygon(&[
                at(-length / 2.0, 0.0),
                at(0.0, half),
                at(length / 2.0, 0.0),
                at(0.0, -half),
            ]),
            false,
            0.0,
        ),
        Head::Oval => {
            let turn =
                Matrix::rotate(uy.atan2(ux).to_degrees()).then(Matrix::translate(tip.0, tip.1));
            let path = Path::ellipse((0.0, 0.0), length / 2.0, half).mapped(turn);
            (path, false, 0.0)
        }
        Head::Arrow => (
            Path::polyline(&[at(length, half), at(0.0, 0.0), at(length, -half)]),
            true,
            0.0,
        ),
    };
    Some((DrawnHead { path, open }, at(back.min(distance), 0.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::Cancel, pptx::xml::Doc};

    /// The box around the outline itself: the handles of its curves are often far outside.
    fn bounds(geometry: &Geometry) -> Rect {
        let mut points = Vec::new();
        for step in geometry.outlines.iter().flat_map(|outline| &outline.path.0) {
            match *step {
                Step::Move(p) | Step::Line(p) => points.push(p),
                Step::Cubic(a, b, c) => {
                    let from = *points.last().unwrap();
                    for i in 1..=8 {
                        let t = i as f32 / 8.0;
                        let u = 1.0 - t;
                        let at = |from: f32, a: f32, b: f32, c: f32| {
                            u * u * u * from
                                + 3.0 * u * u * t * a
                                + 3.0 * u * t * t * b
                                + t * t * t * c
                        };
                        points.push((at(from.0, a.0, b.0, c.0), at(from.1, a.1, b.1, c.1)));
                    }
                }
                Step::Close => {}
            }
        }
        Path::polyline(&points).bounds().unwrap()
    }

    #[test]
    fn every_preset_draws_near_its_box() {
        let mut count = 0;
        for line in include_str!("presets.txt").lines() {
            let name = line.split('|').next().unwrap();
            for (w, h) in [(200.0, 100.0), (100.0, 200.0), (0.0, 50.0), (50.0, 0.0)] {
                let shape = Geometry::preset(name, None, w, h);
                assert!(!shape.outlines.is_empty(), "{name}");
                let b = bounds(&shape);
                assert!(b.l.is_finite() && b.b.is_finite(), "{name}");
                // Callouts point outside, everything else stays in or nearly so.
                if !name.contains("allout") && w > 0.0 && h > 0.0 {
                    let slack = 45.0;
                    assert!(
                        b.l >= -slack && b.t >= -slack && b.r <= w + slack && b.b <= h + slack,
                        "{name} {w}x{h}: {b:?}"
                    );
                    assert!(b.width() > 20.0 || b.height() > 20.0, "{name}: {b:?}");
                }
                assert!(shape.text.r >= shape.text.l && shape.text.b >= shape.text.t);
                if w > 0.0 && h > 0.0 {
                    let room = (shape.text.width(), shape.text.height());
                    assert!(
                        room.0 > 5.0 && room.1 > 5.0,
                        "{name}: no room for text: {room:?}"
                    );
                }
            }
            count += 1;
        }
        assert_eq!(count, 187);
    }

    #[test]
    fn handles_move_things() {
        let xml = b"<avLst><gd name='adj' fmla='val 0'/></avLst>";
        let doc = Doc::parse(xml, &Cancel::new()).unwrap();
        let square = Geometry::preset("roundRect", Some(doc.root()), 100.0, 50.0);
        // Without a radius the arcs vanish and the text box is the whole shape.
        assert_eq!(square.text, Rect::new(0.0, 0.0, 100.0, 50.0));
        let round = Geometry::preset("roundRect", None, 100.0, 50.0);
        assert!((round.text.l - 50.0 * 0.16667 * 0.29289).abs() < 0.01);
        assert_eq!(
            Geometry::preset("noSuchShape", None, 3.0, 4.0),
            Geometry::rect(3.0, 4.0)
        );
    }

    #[test]
    fn ellipse_arcs_end_where_they_should() {
        let ellipse = Geometry::preset("ellipse", None, 200.0, 100.0);
        let path = &ellipse.outlines[0].path.0;
        assert_eq!(path[0], Step::Move((0.0, 50.0)));
        let ends: Vec<_> = path.iter().filter_map(|step| end_of(*step)).collect();
        for (got, want) in ends[1..]
            .iter()
            .zip([(100.0, 0.0), (200.0, 50.0), (100.0, 100.0)])
        {
            assert!(
                (got.0 - want.0).abs() < 0.01 && (got.1 - want.1).abs() < 0.01,
                "{got:?}"
            );
        }
        // Three quarters of a wide pie: the ray at 270 degrees points straight up whatever the proportions.
        let pie = Geometry::preset("pie", None, 200.0, 100.0);
        let ends: Vec<_> = pie.outlines[0]
            .path
            .0
            .iter()
            .filter_map(|s| end_of(*s))
            .collect();
        let top = ends[ends.len() - 2];
        assert!(
            (top.0 - 100.0).abs() < 0.01 && top.1.abs() < 0.01,
            "{top:?}"
        );
    }

    #[test]
    fn custom_shapes_scale_to_their_box() {
        let doc = Doc::parse(
            b"<custGeom><gdLst><gd name='half' fmla='*/ 1 100 2'/></gdLst><rect l='0' t='0' r='r' b='vc'/>
              <pathLst><path w='100' h='100' stroke='0'><moveTo><pt x='0' y='0'/></moveTo>
              <lnTo><pt x='100' y='half'/></lnTo><quadBezTo><pt x='0' y='100'/><pt x='0' y='0'/></quadBezTo>
              <close/></path></pathLst></custGeom>",
            &Cancel::new(),
        )
        .unwrap();
        let shape = Geometry::custom(doc.root(), 40.0, 20.0);
        assert_eq!(shape.text, Rect::new(0.0, 0.0, 40.0, 10.0));
        let outline = &shape.outlines[0];
        assert!(!outline.stroked);
        assert_eq!(outline.path.0[1], Step::Line((40.0, 10.0)));
        assert_eq!(outline.path.0.len(), 4);
    }

    #[test]
    fn arrowheads() {
        let arrow = Arrow {
            head: Head::Triangle,
            width: 3.0,
            length: 3.0,
        };
        let mut path = Path::polyline(&[(0.0, 0.0), (100.0, 0.0)]);
        let heads = arrows(&mut path, Arrow::default(), arrow, 4.0);
        assert_eq!(heads.len(), 1);
        assert_eq!(
            heads[0].path.bounds(),
            Some(Rect::new(88.0, -6.0, 100.0, 6.0))
        );
        assert!(matches!(path.0[1], Step::Line((x, _)) if (88.0..95.0).contains(&x)));
        // Nothing to point along, or nowhere to put one.
        let mut dot = Path::polyline(&[(5.0, 5.0), (5.0, 5.0)]);
        assert!(arrows(&mut dot, arrow, arrow, 1.0).is_empty());
        assert!(
            arrows(
                &mut Path::rect(Rect::new(0.0, 0.0, 9.0, 9.0)),
                arrow,
                arrow,
                1.0
            )
            .is_empty()
        );
    }

    #[test]
    fn matrices() {
        let turned = Matrix::scale(2.0, -3.0)
            .then(Matrix::rotate(30.0))
            .then(Matrix::translate(5.0, 7.0));
        let back = turned.inverse().unwrap().apply(turned.apply((11.0, 13.0)));
        assert!((back.0 - 11.0).abs() < 1e-3 && (back.1 - 13.0).abs() < 1e-3);
        assert_eq!(Matrix::scale(0.0, 1.0).inverse(), None);
        let m = Matrix::translate(-5.0, -5.0)
            .then(Matrix::rotate(90.0))
            .then(Matrix::translate(5.0, 5.0));
        assert_eq!(m.apply((0.0, 0.0)), (10.0, 0.0));
        assert_eq!(Matrix::scale(2.0, 3.0).apply((1.0, 1.0)), (2.0, 3.0));
    }
}
