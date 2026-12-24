//! Fills, lines and shadows as shapes write them, with what a theme's styles add.

use std::sync::Arc;

use super::{
    color::{Color, Palette},
    deck::Part,
    geometry::{Arrow, Rect},
    scene::{Cap, Fill, Fit, Gradient, GradientKind, Join, Picture, Recolor, Shadow, Stroke},
    xml::El,
};

/// EMU, the unit of nearly every length in the file, to points.
pub const EMU: f32 = 1.0 / 12_700.0;

/// What a colour or a picture in some element is resolved against.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub palette: &'a Palette,
    /// The part the element is in: relationship ids are its own.
    pub part: &'a Part,
    /// What `phClr` stands for.
    pub placeholder: Option<Color>,
}

impl<'a> Scope<'a> {
    pub fn color(self, parent: El<'_>) -> Option<Color> {
        self.palette.color(parent, self.placeholder)
    }
}

/// Whether an element is one of the fills.
pub fn is_fill(el: El<'_>) -> bool {
    matches!(
        el.name(),
        "noFill" | "solidFill" | "gradFill" | "blipFill" | "pattFill" | "grpFill"
    )
}

/// The fill among an element's children. `None` if there is none, which means inherit; `group` is what `grpFill`
/// stands for.
pub fn fill_in(parent: El<'_>, scope: Scope<'_>, group: &Fill) -> Option<Fill> {
    parent
        .children()
        .find(|el| is_fill(*el))
        .map(|el| fill(el, scope, group))
}

/// A fill element. A fill that makes no sense draws nothing.
pub fn fill(el: El<'_>, scope: Scope<'_>, group: &Fill) -> Fill {
    match el.name() {
        "solidFill" => scope.color(el).map_or(Fill::None, Fill::Solid),
        "gradFill" => gradient(el, scope).unwrap_or_default(),
        "blipFill" => picture(el, scope).map_or(Fill::None, Fill::Picture),
        "pattFill" => {
            let color = |name| el.child(name).and_then(|el| scope.color(el));
            Fill::Pattern {
                front: color("fgClr").unwrap_or(Color::BLACK),
                back: color("bgClr").unwrap_or(Color::WHITE),
                name: el.attr("prst").unwrap_or("pct50").into(),
            }
        }
        "grpFill" => group.clone(),
        _ => Fill::None,
    }
}

/// `l`, `t`, `r`, `b` in thousandths of a percent, as fractions.
fn fractions(el: Option<El<'_>>) -> Rect {
    let side = |name| el.and_then(|el| el.num(name)).unwrap_or(0.0) / 100_000.0;
    Rect::new(side("l"), side("t"), side("r"), side("b"))
}

fn gradient(el: El<'_>, scope: Scope<'_>) -> Option<Fill> {
    let mut stops: Vec<(f32, Color)> = el
        .child("gsLst")?
        .all("gs")
        .filter_map(|stop| {
            let at = (stop.num("pos").unwrap_or(0.0) / 100_000.0).clamp(0.0, 1.0);
            Some((at, scope.color(stop)?))
        })
        .collect();
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    match stops[..] {
        [] => return None,
        [(_, only)] => return Some(Fill::Solid(only)),
        _ => {}
    }
    let kind = if let Some(path) = el.child("path") {
        let from = fractions(path.child("fillToRect"));
        GradientKind::Path { from }
    } else {
        let lin = el.child("lin");
        GradientKind::Linear {
            angle: lin.and_then(|el| el.num("ang")).unwrap_or(0.0) / 60_000.0,
            scaled: lin.and_then(|el| el.flag("scaled")).unwrap_or(false),
        }
    };
    Some(Fill::Gradient(Gradient {
        stops,
        kind,
        level: el.flag("rotWithShape") == Some(false),
    }))
}

/// A picture from `blipFill`. `None` if it has no stored picture, or only a link to one: links are not followed.
pub fn picture(el: El<'_>, scope: Scope<'_>) -> Option<Picture> {
    let blip = el.child("blip")?;
    let part = image_part(blip, scope.part)?;
    let fit = match el.child("tile") {
        Some(tile) => {
            let scale = |name| tile.num(name).map_or(1.0, |v| v / 100_000.0);
            let offset = |name| tile.num(name).unwrap_or(0.0) * EMU;
            let align = tile.attr("algn").unwrap_or("tl");
            let flip = tile.attr("flip").unwrap_or("none");
            Fit::Tile {
                offset: (offset("tx"), offset("ty")),
                scale: (scale("sx"), scale("sy")),
                align: (
                    if align.ends_with('r') {
                        1.0
                    } else if align.ends_with('l') {
                        0.0
                    } else {
                        0.5
                    },
                    if align.starts_with('t') {
                        0.0
                    } else if align.starts_with('b') {
                        1.0
                    } else {
                        0.5
                    },
                ),
                flip: (flip.contains('x'), flip.contains('y')),
            }
        }
        None => Fit::Stretch(fractions(el.path(&["stretch", "fillRect"]))),
    };
    Some(Picture {
        part,
        crop: fractions(el.child("srcRect")),
        fit,
        opacity: blip
            .child("alphaModFix")
            .and_then(|el| el.num("amt"))
            .map_or(1.0, |amount| (amount / 100_000.0).clamp(0.0, 1.0)),
        recolor: blip
            .children()
            .filter_map(|el| recolor(el, scope))
            .collect(),
    })
}

/// One of the changes that a `blip` lists for its picture's colours.
fn recolor(el: El<'_>, scope: Scope<'_>) -> Option<Recolor> {
    let share = |name| el.num(name).unwrap_or(0.0) / 100_000.0;
    Some(match el.name() {
        "grayscl" => Recolor::Grey,
        "lum" => Recolor::Light {
            bright: share("bright").clamp(-1.0, 1.0),
            contrast: share("contrast").clamp(-1.0, 1.0),
        },
        "duotone" => {
            let [dark, light] = scope.palette.colors(el, scope.placeholder)[..] else {
                return None;
            };
            Recolor::Duotone(dark, light)
        }
        "biLevel" => Recolor::TwoLevels(share("thresh")),
        "clrChange" => {
            let color = |name| scope.color(el.child(name)?);
            Recolor::Swap(color("clrFrom")?, color("clrTo")?)
        }
        _ => return None,
    })
}

/// The part a `blip` shows. An SVG picture also stores a PNG, which is what `r:embed` names.
pub fn image_part(blip: El<'_>, part: &Part) -> Option<Arc<str>> {
    let rel = part.rel(blip.attr("r:embed")?)?;
    (!rel.external).then(|| rel.target.clone())
}

/// A line: what a style gives, changed by what `ln` itself says. `None` draws no line.
pub fn stroke(
    own: Option<El<'_>>,
    style: Option<(El<'_>, Scope<'_>)>,
    scope: Scope<'_>,
) -> Option<Stroke> {
    let layers: Vec<_> = own.map(|el| (el, scope)).into_iter().chain(style).collect();
    stroke_in(&layers)
}

/// A line put together from several `ln`, strongest first: each setting comes from the first that has it.
pub fn stroke_in(layers: &[(El<'_>, Scope<'_>)]) -> Option<Stroke> {
    let fill = layers
        .iter()
        .find_map(|(el, scope)| fill_in(*el, *scope, &Fill::None))?;
    if fill == Fill::None {
        return None;
    }
    let width = layers
        .iter()
        .find_map(|(el, _)| el.num("w"))
        .unwrap_or(9525.0)
        * EMU;
    let find = |names: &[&str]| {
        layers
            .iter()
            .find_map(|(el, _)| el.children().find(|el| names.contains(&el.name())))
    };
    let dash = match find(&["prstDash", "custDash"]) {
        Some(dash) if dash.name() == "custDash" => dash
            .all("ds")
            .flat_map(|ds| ["d", "sp"].map(|name| ds.num(name).unwrap_or(0.0) / 100_000.0))
            .collect(),
        Some(dash) => preset_dash(dash.attr("val").unwrap_or("solid")).to_vec(),
        None => Vec::new(),
    };
    let arrow = |name: &str| find(&[name]).map(Arrow::read).unwrap_or_default();
    Some(Stroke {
        fill,
        width: width.clamp(0.0, 1584.0),
        dash,
        cap: match layers.iter().find_map(|(el, _)| el.attr("cap")) {
            Some("rnd") => Cap::Round,
            Some("sq") => Cap::Square,
            _ => Cap::Flat,
        },
        join: match find(&["round", "bevel", "miter"]).map(El::name) {
            Some("bevel") => Join::Bevel,
            Some("miter") => Join::Miter,
            _ => Join::Round,
        },
        head: arrow("headEnd"),
        tail: arrow("tailEnd"),
        double: matches!(
            layers.iter().find_map(|(el, _)| el.attr("cmpd")),
            Some("dbl" | "thickThin" | "thinThick" | "tri")
        ),
    })
}

fn preset_dash(name: &str) -> &'static [f32] {
    match name {
        "dot" => &[1.0, 3.0],
        "sysDot" => &[1.0, 1.0],
        "dash" => &[4.0, 3.0],
        "sysDash" => &[3.0, 1.0],
        "lgDash" => &[8.0, 3.0],
        "dashDot" => &[4.0, 3.0, 1.0, 3.0],
        "sysDashDot" => &[3.0, 1.0, 1.0, 1.0],
        "lgDashDot" => &[8.0, 3.0, 1.0, 3.0],
        "sysDashDotDot" => &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        "lgDashDotDot" => &[8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
        _ => &[],
    }
}

/// The outer shadow in an `effectLst`.
pub fn shadow(effects: El<'_>, scope: Scope<'_>) -> Option<Shadow> {
    let el = effects.child("outerShdw")?;
    let distance = el.num("dist").unwrap_or(0.0) * EMU;
    let (sin, cos) = (el.num("dir").unwrap_or(0.0) / 60_000.0)
        .to_radians()
        .sin_cos();
    Some(Shadow {
        color: scope.color(el).unwrap_or(Color::BLACK.alpha(0.4)),
        blur: (el.num("blurRad").unwrap_or(0.0) * EMU).clamp(0.0, 100.0),
        offset: (distance * cos, distance * sin),
    })
}
