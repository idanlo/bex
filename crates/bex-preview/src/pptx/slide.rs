//! From a slide's XML to a [`Scene`]: walks the shapes of master, layout and slide, finds what each inherits, and
//! places it.

use std::sync::Arc;

use super::{
    chart,
    color::Color,
    deck::{Deck, Part, Sheets},
    geometry::{Geometry, Matrix, Outline, Path, Rect},
    paint::{self, EMU, Scope},
    scene::{Align, Fill, Item, Measure, Scene, Shape, Stroke, TextBody, TextBox},
    table,
    text::{self, Fixed, Inherited, Layer},
    theme::Which,
    xml::El,
};
use crate::api::{Cancel, Fail};

/// More shapes than this on one slide is an attack or a mistake (docs/research/preview.md, 7.5).
const MAX_SHAPES: usize = 100_000;
/// Deeper groups are not followed.
const MAX_GROUPS: usize = 64;

/// Reads a slide and decides everything about how it looks.
pub fn scene(
    deck: &Deck,
    index: usize,
    measure: &dyn Measure,
    cancel: &Cancel,
) -> Result<Scene, Fail> {
    let sheets = deck.sheets(index, cancel)?;
    let mut builder = Builder {
        deck,
        sheets: &sheets,
        measure,
        cancel,
        number: deck.first_number + index as i64,
        scene: Scene {
            size: deck.size,
            ..Scene::default()
        },
        shapes: 0,
        collect: false,
    };
    builder.scene.background = builder.background();

    // Behind the slide's own shapes: the master's, then the layout's. Each can be switched off from in front.
    let shows = |part: &Part| part.doc.root().flag("showMasterSp") != Some(false);
    if shows(&sheets.slide) {
        if let Some(master) = &sheets.master
            && sheets.layout.as_ref().is_none_or(|layout| shows(layout))
        {
            builder.sheet(master, true)?;
        }
        if let Some(layout) = &sheets.layout {
            builder.sheet(layout, true)?;
        }
    }
    builder.collect = true;
    builder.sheet(&sheets.slide, false)?;
    Ok(builder.scene)
}

/// Where a group puts its children.
#[derive(Clone)]
struct Group {
    /// From the children's coordinates to the slide.
    map: Matrix,
    scale: (f32, f32),
    rotation: f32,
    flip: (bool, bool),
    /// What `grpFill` means inside.
    fill: Fill,
    depth: usize,
}

impl Group {
    fn top() -> Group {
        Group {
            map: Matrix::IDENTITY,
            scale: (1.0, 1.0),
            rotation: 0.0,
            flip: (false, false),
            fill: Fill::None,
            depth: 0,
        }
    }
}

/// A shape's place on the slide: a box around a centre, flipped, then turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub center: (f32, f32),
    pub size: (f32, f32),
    pub rotation: f32,
    pub flip: (bool, bool),
}

impl Place {
    /// An upright box.
    pub fn at(rect: Rect) -> Place {
        Place {
            center: rect.center(),
            size: (rect.width(), rect.height()),
            rotation: 0.0,
            flip: (false, false),
        }
    }

    /// Reads an `xfrm`.
    fn read(xfrm: El<'_>, group: &Group) -> Option<Place> {
        let (off, ext) = (xfrm.child("off")?, xfrm.child("ext")?);
        let (x, y) = (off.num("x")? * EMU, off.num("y")? * EMU);
        let (w, h) = (ext.num("cx")?.max(0.0) * EMU, ext.num("cy")?.max(0.0) * EMU);
        let rotation = xfrm.num("rot").unwrap_or(0.0) / 60_000.0;
        let flip = (
            xfrm.flag("flipH").unwrap_or(false),
            xfrm.flag("flipV").unwrap_or(false),
        );
        let (mut sx, mut sy) = group.scale;
        // A shape lying on its side in a stretched group is stretched along its own other axis.
        if (45.0..135.0).contains(&rotation.rem_euclid(180.0)) {
            (sx, sy) = (sy, sx);
        }
        // Seen in a mirror, a clockwise turn goes the other way.
        let mirrored = group.flip.0 ^ group.flip.1;
        Some(Place {
            center: group.map.apply((x + w / 2.0, y + h / 2.0)),
            size: (w * sx, h * sy),
            rotation: group.rotation + if mirrored { -rotation } else { rotation },
            flip: (flip.0 ^ group.flip.0, flip.1 ^ group.flip.1),
        })
    }

    /// From the box's own space, origin at its top left corner, to the slide.
    pub fn matrix(&self) -> Matrix {
        let flip = |on| if on { -1.0 } else { 1.0 };
        Matrix::translate(-self.size.0 / 2.0, -self.size.1 / 2.0)
            .then(Matrix::scale(flip(self.flip.0), flip(self.flip.1)))
            .then(Matrix::rotate(self.rotation))
            .then(Matrix::translate(self.center.0, self.center.1))
    }
}

/// A shape and the placeholders it takes from, nearest first, each with the part it is in.
type Chain<'a> = Vec<(El<'a>, &'a Part)>;

/// Which of the theme's styles a shape uses for its fill, line or effects, and in what colour. `None` if it names
/// none, or number 0, which stands for none.
fn style(el: El<'_>, name: &str, scope: Scope<'_>) -> Option<(usize, Option<Color>)> {
    let reference = el.child("style")?.child(name)?;
    let index = reference
        .attr("idx")?
        .parse()
        .ok()
        .filter(|index| *index > 0)?;
    Some((index, scope.color(reference)))
}

/// Collects a slide's items.
pub struct Builder<'a> {
    pub deck: &'a Deck,
    pub sheets: &'a Sheets,
    pub measure: &'a dyn Measure,
    pub cancel: &'a Cancel,
    /// This slide's number.
    pub number: i64,
    pub scene: Scene,
    shapes: usize,
    /// Whether text is worth reading out. Not for what the master repeats on every slide.
    collect: bool,
}

impl<'a> Builder<'a> {
    fn scope(&self, part: &'a Part) -> Scope<'a> {
        Scope {
            palette: &self.sheets.palette,
            part,
            placeholder: None,
        }
    }

    fn background(&self) -> Fill {
        let sheets = self.sheets;
        [
            Some(&sheets.slide),
            sheets.layout.as_ref(),
            sheets.master.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find_map(|part| {
            let bg = part.doc.root().path(&["cSld", "bg"])?;
            let scope = self.scope(part);
            if let Some(props) = bg.child("bgPr") {
                return paint::fill_in(props, scope, &Fill::None);
            }
            let reference = bg.child("bgRef")?;
            let index = reference.attr("idx")?.parse().ok()?;
            let color = scope.color(reference);
            Some(sheets.theme.fill(index, color, &sheets.palette))
        })
        .unwrap_or_default()
    }

    /// Adds the shapes of a master, layout or slide.
    fn sheet(&mut self, part: &'a Part, skip_placeholders: bool) -> Result<(), Fail> {
        let Some(tree) = part.doc.root().path(&["cSld", "spTree"]) else {
            return Ok(());
        };
        self.tree(tree, part, &Group::top(), skip_placeholders)
    }

    fn tree(
        &mut self,
        tree: El<'a>,
        part: &'a Part,
        group: &Group,
        skip_placeholders: bool,
    ) -> Result<(), Fail> {
        for el in tree.children() {
            if !matches!(el.name(), "sp" | "cxnSp" | "pic" | "graphicFrame" | "grpSp") {
                continue;
            }
            self.shapes += 1;
            if self.shapes > MAX_SHAPES {
                return Err(Fail::Blocked("limit"));
            }
            if self.shapes.is_multiple_of(64) && self.cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            let props = non_visual(el);
            if props.and_then(|el| el.flag("hidden")) == Some(true) {
                continue;
            }
            if skip_placeholders && placeholder(el).is_some() {
                continue;
            }
            match el.name() {
                "sp" | "cxnSp" => self.shape(el, part, group),
                "pic" => self.picture(el, part, group),
                "graphicFrame" => self.frame(el, part, group)?,
                "grpSp" => self.group(el, part, group, skip_placeholders)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn group(
        &mut self,
        el: El<'a>,
        part: &'a Part,
        parent: &Group,
        skip_placeholders: bool,
    ) -> Result<(), Fail> {
        if parent.depth >= MAX_GROUPS {
            self.scene.simplified = true;
            return Ok(());
        }
        let props = el.child("grpSpPr");
        let mut group = parent.clone();
        group.depth += 1;
        if let Some(xfrm) = props.and_then(|el| el.child("xfrm"))
            && let Some(own) = Place::read(xfrm, &Group::top())
        {
            let pair = |name: &str, x: &str, y: &str| {
                let el = xfrm.child(name)?;
                Some((el.num(x)? * EMU, el.num(y)? * EMU))
            };
            let from = pair("chOff", "x", "y").unwrap_or((0.0, 0.0));
            let extent = pair("chExt", "cx", "cy").unwrap_or(own.size);
            let ratio = |own: f32, child: f32| if child > 0.0 { own / child } else { 1.0 };
            let scale = (ratio(own.size.0, extent.0), ratio(own.size.1, extent.1));
            // Children first land in the group's box, which is then flipped, turned and put where its parent says.
            group.map = Matrix::translate(-from.0, -from.1)
                .then(Matrix::scale(scale.0, scale.1))
                .then(own.matrix())
                .then(parent.map);
            group.scale = (parent.scale.0 * scale.0, parent.scale.1 * scale.1);
            let mirrored = parent.flip.0 ^ parent.flip.1;
            group.rotation += if mirrored {
                -own.rotation
            } else {
                own.rotation
            };
            group.flip = (parent.flip.0 ^ own.flip.0, parent.flip.1 ^ own.flip.1);
        }
        if let Some(fill) = props.and_then(|el| paint::fill_in(el, self.scope(part), &parent.fill))
        {
            group.fill = fill;
        }
        self.tree(el, part, &group, skip_placeholders)
    }

    /// The shape itself, then the placeholders on layout and master that it stands for.
    fn chain(&self, el: El<'a>, part: &'a Part) -> Chain<'a> {
        let mut chain = vec![(el, part)];
        let Some(ph) = placeholder(el) else {
            return chain;
        };
        let mut kind = kind_of(ph);
        if let Some(layout) = self.sheets.layout.as_deref()
            && !std::ptr::eq(layout, part)
            && let Some(found) = find_placeholder(layout, |other| {
                other.attr("idx").unwrap_or("0") == ph.attr("idx").unwrap_or("0")
                    && (ph.attr("idx").is_some() || family(kind_of(other)) == family(kind))
            })
            .or_else(|| find_placeholder(layout, |other| family(kind_of(other)) == family(kind)))
        {
            chain.push((found, layout));
            kind = placeholder(found).map_or(kind, kind_of);
        }
        if let Some(master) = self.sheets.master.as_deref()
            && !std::ptr::eq(master, part)
            && let Some(found) =
                find_placeholder(master, |other| family(kind_of(other)) == family(kind))
        {
            chain.push((found, master));
        }
        chain
    }

    fn shape(&mut self, el: El<'a>, part: &'a Part, group: &Group) {
        let chain = self.chain(el, part);
        let body = el.child("txBody");
        self.collect_text(el, body);

        let ph = placeholder(el);
        let props = |name: &str| {
            chain.iter().find_map(|(el, part)| {
                let found = el.child("spPr")?.child(name)?;
                Some((found, *part))
            })
        };
        let place = props("xfrm").and_then(|(xfrm, _)| Place::read(xfrm, group));
        let place = match (place, ph) {
            (Some(place), _) => place,
            // Nowhere to be found, though the text is there: where such a placeholder usually is.
            (None, Some(ph)) if body.is_some() => {
                let (w, h) = self.scene.size;
                let (top, height) = match family(kind_of(ph)) {
                    "title" => (0.05, 0.17),
                    "body" => (0.25, 0.65),
                    _ => return,
                };
                Place::at(Rect::sized(w * 0.05, h * top, w * 0.9, h * height))
            }
            _ => return,
        };
        let geometry = geometry_in(&chain, place.size, el.name() == "cxnSp");
        let fill = if el.name() == "cxnSp" {
            Fill::None
        } else if el.flag("useBgFill") == Some(true) {
            self.scene.background.clone()
        } else {
            self.fill(&chain, &group.fill)
        };
        let stroke = self.stroke(&chain);
        let shadow = self.shadow(&chain);
        let text_rect = geometry.text;
        if fill != Fill::None || stroke.is_some() {
            self.scene.items.push(Item::Shape(Shape {
                matrix: place.matrix(),
                size: place.size,
                outlines: geometry.outlines,
                fill,
                stroke,
                shadow,
            }));
        }

        let Some(body) = body else {
            return;
        };
        let inherited = self.inherited(&chain, body);
        // SmartArt says where its text goes.
        let text_place = el
            .child("txXfrm")
            .and_then(|xfrm| Place::read(xfrm, group))
            .map(|own| (own, Rect::new(0.0, 0.0, own.size.0, own.size.1)));
        let (place, rect) = text_place.unwrap_or((place, text_rect));
        self.text(&inherited, body, place, rect);
    }

    fn collect_text(&mut self, el: El<'a>, body: Option<El<'a>>) {
        let Some(body) = body.filter(|_| self.collect) else {
            return;
        };
        let kind = placeholder(el).map_or("", kind_of);
        if kind == "sldNum" {
            return;
        }
        let words = text::plain(body, self.number);
        if words.is_empty() {
            return;
        }
        if family(kind) == "title" && self.scene.title.is_none() {
            self.scene.title = Some(words.trim_end().replace('\n', " ").into());
        }
        self.scene.text.push_str(&words);
    }

    /// Everything the text of a shape takes from elsewhere.
    fn inherited(&self, chain: &Chain<'a>, body: El<'a>) -> Inherited<'a> {
        let sheets = self.sheets;
        let (el, part) = chain[0];
        let bodies = || {
            let further = chain[1..].iter().filter_map(|(el, _)| el.child("txBody"));
            std::iter::once(body).chain(further)
        };
        let mut layers = Vec::new();
        for (index, (el, part)) in chain.iter().enumerate() {
            let body = if index == 0 {
                Some(body)
            } else {
                el.child("txBody")
            };
            layers.extend(
                body.and_then(|body| body.child("lstStyle"))
                    .map(Layer::Levels),
            );
            if let Some(font) = el.path(&["style", "fontRef"]) {
                layers.push(Layer::Fixed(Fixed {
                    color: self.scope(part).color(font),
                    font: match font.attr("idx") {
                        Some("major") => Some(Which::Major),
                        Some("minor") => Some(Which::Minor),
                        _ => None,
                    },
                    ..Fixed::default()
                }));
            }
        }
        let list = match placeholder(el).map(kind_of).map(family) {
            Some("title") => "titleStyle",
            Some("body") => "bodyStyle",
            _ => "otherStyle",
        };
        let master = sheets.master.as_ref();
        layers.extend(
            master
                .and_then(|part| part.doc.root().path(&["txStyles", list]))
                .map(Layer::Levels),
        );
        layers.extend(self.default_text());
        Inherited {
            layers,
            bodies: bodies().filter_map(|body| body.child("bodyPr")).collect(),
            scope: self.scope(part),
            theme: &sheets.theme,
            number: self.number,
        }
    }

    /// The presentation's defaults, which apply to everything.
    fn default_text(&self) -> Option<Layer<'a>> {
        let root = self.deck.presentation.doc.root();
        root.child("defaultTextStyle").map(Layer::Levels)
    }

    /// Adds a shape's text in its frame.
    fn text(&mut self, inherited: &Inherited<'a>, body: El<'a>, place: Place, rect: Rect) {
        let Some(content) = inherited.read(body) else {
            return;
        };
        let frame = inherited.frame();
        // Text is never mirrored. Flipping a shape over moves the text's box with it, and upside down turns the text.
        let w = place.size.0;
        let mut rect = rect;
        if place.flip.0 != place.flip.1 {
            // Mirrored once: after undoing the half turn below, only left and right are swapped.
            rect = Rect::new(w - rect.r, rect.t, w - rect.l, rect.b);
        }
        let turn = if place.flip.1 { 180.0 } else { 0.0 };
        let rotation = if frame.upright {
            0.0
        } else {
            place.rotation + turn + frame.rotation
        };
        let upright = Place {
            rotation,
            flip: (false, false),
            ..place
        };
        let (l, t, r, b) = frame.insets;
        let (matrix, frame) = if frame.turns == 0 {
            let inner = Rect::new(rect.l + l, rect.t + t, rect.r - r, rect.b - b);
            (upright.matrix(), inner)
        } else {
            // Lay the text out in a box with width and height swapped, then turn that box into place. Insets keep to
            // the sides of the shape.
            let inner = Rect::new(rect.l + l, rect.t + t, rect.r - r, rect.b - b);
            let (iw, ih) = (inner.width().max(0.0), inner.height().max(0.0));
            let matrix = Matrix::translate(-ih / 2.0, -iw / 2.0)
                .then(Matrix::rotate(90.0 * f32::from(frame.turns)))
                .then(Matrix::translate(inner.center().0, inner.center().1))
                .then(upright.matrix());
            (matrix, Rect::new(0.0, 0.0, ih, iw))
        };
        self.push_text(matrix, frame, content);
    }

    pub fn push_text(&mut self, matrix: Matrix, frame: Rect, body: TextBody) {
        // Insets can eat a small shape whole. PowerPoint then keeps the text on the middle line.
        let frame = Rect {
            r: frame.r.max(frame.l + 1.0),
            b: frame.b.max(frame.t),
            ..frame
        };
        self.scene.items.push(Item::Text(TextBox {
            matrix,
            frame,
            body,
        }));
    }

    // A shape's own style counts more than what its placeholder says outright: a blue style on a title stays blue
    // although the layout's title has no fill. So each of the next three goes through the chain shape by shape.

    fn fill(&self, chain: &Chain<'a>, group: &Fill) -> Fill {
        let found = chain.iter().find_map(|(el, part)| {
            let scope = self.scope(part);
            let own = el
                .child("spPr")
                .and_then(|props| paint::fill_in(props, scope, group));
            own.or_else(|| {
                let (index, color) = style(*el, "fillRef", scope)?;
                Some(self.sheets.theme.fill(index, color, &self.sheets.palette))
            })
        });
        found.unwrap_or_default()
    }

    fn stroke(&self, chain: &Chain<'a>) -> Option<Stroke> {
        let mut layers = Vec::new();
        for (el, part) in chain {
            let scope = self.scope(part);
            if let Some(line) = el.path(&["spPr", "ln"]) {
                layers.push((line, scope));
            }
            if let Some((index, color)) = style(*el, "lnRef", scope)
                && let Some((line, part)) = self.sheets.theme.line(index)
            {
                let scope = Scope {
                    palette: &self.sheets.palette,
                    part,
                    placeholder: color,
                };
                layers.push((line, scope));
            }
        }
        paint::stroke_in(&layers)
    }

    fn shadow(&self, chain: &Chain<'a>) -> Option<super::scene::Shadow> {
        chain
            .iter()
            .find_map(|(el, part)| {
                let scope = self.scope(part);
                if let Some(effects) = el.path(&["spPr", "effectLst"]) {
                    return Some(paint::shadow(effects, scope));
                }
                let (index, color) = style(*el, "effectRef", scope)?;
                Some(self.sheets.theme.shadow(index, color, &self.sheets.palette))
            })
            .flatten()
    }

    fn picture(&mut self, el: El<'a>, part: &'a Part, group: &Group) {
        let chain = self.chain(el, part);
        let place = chain
            .iter()
            .find_map(|(el, _)| Place::read(el.child("spPr")?.child("xfrm")?, group));
        let Some(place) = place else {
            return;
        };
        self.describe(el);
        let video = el
            .path(&["nvPicPr", "nvPr"])
            .is_some_and(|el| el.child("videoFile").is_some());
        let fill = el
            .child("blipFill")
            .and_then(|fill| paint::picture(fill, self.scope(part)));
        let Some(picture) = fill else {
            // Linked rather than stored, or the link is broken.
            self.stand_in(el, place);
            return;
        };
        let mut shadow = self.shadow(&chain);
        let outlines = geometry_in(&chain, place.size, false).outlines;
        // A picture's own fill shows through where the picture is transparent.
        let behind = self.fill(&chain, &group.fill);
        if behind != Fill::None {
            self.scene.items.push(Item::Shape(Shape {
                matrix: place.matrix(),
                size: place.size,
                outlines: outlines.clone(),
                fill: behind,
                stroke: None,
                shadow: shadow.take(),
            }));
        }
        self.scene.items.push(Item::Shape(Shape {
            matrix: place.matrix(),
            size: place.size,
            outlines,
            fill: Fill::Picture(picture),
            stroke: self.stroke(&chain),
            shadow,
        }));
        if video {
            self.play_mark(place);
        }
    }

    /// Adds a picture's description to the readable text, unless it is only a file name.
    fn describe(&mut self, el: El<'a>) {
        if !self.collect {
            return;
        }
        let words = non_visual(el).and_then(|el| el.attr("descr")).unwrap_or("");
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let is_name = !words.contains(' ') && words.contains('.');
        if !words.is_empty() && !is_name {
            self.scene.text.push_str(&words);
            self.scene.text.push('\n');
        }
    }

    /// A round button over a video's still picture.
    fn play_mark(&mut self, place: Place) {
        let radius = (place.size.0.min(place.size.1) * 0.15).clamp(4.0, 36.0);
        let (x, y) = place.center;
        let mut push = |path, color| {
            self.scene.items.push(Item::Shape(Shape {
                matrix: Matrix::IDENTITY,
                size: self.scene.size,
                outlines: vec![Outline::plain(path)],
                fill: Fill::Solid(color),
                stroke: None,
                shadow: None,
            }));
        };
        push(
            Path::ellipse((x, y), radius, radius),
            Color::BLACK.alpha(0.55),
        );
        let (l, r, h) = (x - radius * 0.3, x + radius * 0.5, radius * 0.45);
        push(
            Path::polygon(&[(l, y - h), (r, y), (l, y + h)]),
            Color::WHITE,
        );
    }

    /// A thin box with the object's name, for what Bex cannot draw.
    pub fn stand_in(&mut self, el: El<'a>, place: Place) {
        self.scene.simplified = true;
        let grey = self
            .sheets
            .palette
            .named("tx1")
            .mix(self.sheets.palette.named("bg1"), 0.55);
        self.scene.items.push(Item::Shape(Shape {
            matrix: place.matrix(),
            size: place.size,
            outlines: Geometry::rect(place.size.0, place.size.1).outlines,
            fill: Fill::Solid(grey.alpha(0.08)),
            stroke: Some(Stroke::solid(grey.alpha(0.6), 1.0)),
            shadow: None,
        }));
        let name = non_visual(el).and_then(|el| el.attr("name")).unwrap_or("");
        let size = (place.size.1 * 0.2).clamp(6.0, 14.0);
        if name.is_empty() || place.size.0 < 24.0 || place.size.1 < 10.0 {
            return;
        }
        let style = text::plain_style(&self.sheets.theme, size, grey);
        let label = text::label(name, style, Align::Center, true);
        let frame = Rect::new(4.0, 2.0, place.size.0 - 4.0, place.size.1 - 2.0);
        let level = Place {
            flip: (false, false),
            ..place
        };
        self.push_text(level.matrix(), frame, label);
    }

    /// Tables, charts, SmartArt and embedded objects.
    fn frame(&mut self, el: El<'a>, part: &'a Part, group: &Group) -> Result<(), Fail> {
        let chain = self.chain(el, part);
        let place = chain.iter().find_map(|(el, _)| {
            let xfrm = el
                .child("xfrm")
                .or_else(|| el.child("spPr")?.child("xfrm"))?;
            Place::read(xfrm, group)
        });
        let data = el.path(&["graphic", "graphicData"]);
        let (Some(place), Some(data)) = (place, data) else {
            return Ok(());
        };
        if let Some(tbl) = data.child("tbl") {
            let styles = self.deck.table_styles(self.cancel)?;
            return table::add(self, tbl, part, styles.as_deref(), place, self.collect);
        }
        self.describe(el);
        if let Some(rel) = data
            .child("chart")
            .and_then(|el| part.rel(el.attr("r:id")?))
            .filter(|rel| !rel.external && &*rel.kind == "chart")
            && let Some(chart) = self.deck.part(&rel.target, self.cancel)?
            && chart::add(self, &chart, place, self.collect)
        {
            // A chart stops halfway when nobody is waiting for it any more.
            return if self.cancel.is_cancelled() {
                Err(Fail::Cancelled)
            } else {
                Ok(())
            };
        }
        if data.child("relIds").is_some()
            && let Some(drawing) = self.smart_art(data, part)?
        {
            return self.drawing(&drawing, place);
        }
        // An embedded object keeps a picture of itself.
        if let Some(pic) = data.find("pic")
            && let Some(picture) = pic
                .child("blipFill")
                .and_then(|fill| paint::picture(fill, self.scope(part)))
        {
            let behind = pic
                .child("spPr")
                .and_then(|props| paint::fill_in(props, self.scope(part), &group.fill));
            for fill in behind.into_iter().chain([Fill::Picture(picture)]) {
                self.scene.items.push(Item::Shape(Shape {
                    matrix: place.matrix(),
                    size: place.size,
                    outlines: Geometry::rect(place.size.0, place.size.1).outlines,
                    fill,
                    stroke: None,
                    shadow: None,
                }));
            }
            return Ok(());
        }
        self.stand_in(el, place);
        Ok(())
    }

    /// The drawing PowerPoint stores beside a SmartArt graphic: plain shapes, already laid out.
    fn smart_art(&self, data: El<'a>, part: &'a Part) -> Result<Option<Arc<Part>>, Fail> {
        // The data part names the relationship. Without it, a slide with one graphic is still unambiguous.
        let model = data
            .child("relIds")
            .and_then(|el| part.rel(el.attr("r:dm")?))
            .map(|rel| rel.target.clone());
        let id = match model {
            Some(name) => self.deck.part(&name, self.cancel)?.and_then(|model| {
                let ext = model.doc.root().find("dataModelExt")?;
                ext.attr("relId").map(str::to_owned)
            }),
            None => None,
        };
        let rel = id
            .and_then(|id| part.rel(&id))
            .or_else(|| part.rel_of("diagramDrawing"))
            .filter(|rel| !rel.external);
        match rel {
            Some(rel) => self.deck.part(&rel.target, self.cancel),
            None => Ok(None),
        }
    }

    /// Adds a SmartArt drawing's shapes inside its frame.
    fn drawing(&mut self, drawing: &Arc<Part>, place: Place) -> Result<(), Fail> {
        let group = Group {
            map: Matrix::translate(
                place.center.0 - place.size.0 / 2.0,
                place.center.1 - place.size.1 / 2.0,
            ),
            ..Group::top()
        };
        // The drawing lives only as long as this call, so its shapes are built by a builder that does too.
        let mut inner = Builder {
            deck: self.deck,
            sheets: self.sheets,
            measure: self.measure,
            cancel: self.cancel,
            number: self.number,
            scene: std::mem::take(&mut self.scene),
            shapes: self.shapes,
            collect: self.collect,
        };
        let result = match drawing.doc.root().child("spTree") {
            Some(tree) => inner.tree(tree, drawing, &group, false),
            None => Ok(()),
        };
        self.shapes = inner.shapes;
        self.scene = inner.scene;
        result
    }
}

/// The `cNvPr` of any kind of shape: its name and description.
fn non_visual(el: El<'_>) -> Option<El<'_>> {
    el.children()
        .find(|child| child.name().starts_with("nv"))?
        .child("cNvPr")
}

/// The `ph` of a placeholder.
fn placeholder(el: El<'_>) -> Option<El<'_>> {
    el.children()
        .find(|child| child.name().starts_with("nv"))?
        .path(&["nvPr", "ph"])
}

fn kind_of(ph: El<'_>) -> &str {
    ph.attr("type").unwrap_or("obj")
}

/// Placeholder kinds that inherit from the same one on the master.
fn family(kind: &str) -> &str {
    match kind {
        "title" | "ctrTitle" => "title",
        "dt" | "ftr" | "sldNum" | "hdr" | "" => kind,
        _ => "body",
    }
}

fn find_placeholder<'a>(part: &'a Part, matches: impl Fn(El<'a>) -> bool) -> Option<El<'a>> {
    let tree = part.doc.root().path(&["cSld", "spTree"])?;
    tree.children()
        .find(|el| placeholder(*el).is_some_and(&matches))
}

/// The outline a shape or its placeholder names.
fn geometry_in(chain: &Chain<'_>, (w, h): (f32, f32), connector: bool) -> Geometry {
    chain
        .iter()
        .find_map(|(el, _)| {
            let props = el.child("spPr")?;
            if let Some(preset) = props.child("prstGeom") {
                let name = preset.attr("prst")?;
                return Some(Geometry::preset(name, preset.child("avLst"), w, h));
            }
            Some(Geometry::custom(props.child("custGeom")?, w, h))
        })
        .unwrap_or_else(|| {
            if connector {
                Geometry::preset("line", None, w, h)
            } else {
                Geometry::rect(w, h)
            }
        })
}
