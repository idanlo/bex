//! Colours: how DrawingML names them, and the arithmetic it does on them.

use super::xml::{El, number};

/// Red, green, blue and alpha from 0 to 1, in sRGB, alpha not multiplied in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0x000000);
    pub const WHITE: Color = Color::rgb(0xFFFFFF);

    pub const fn rgb(hex: u32) -> Color {
        Color {
            r: ((hex >> 16) & 0xFF) as f32 / 255.0,
            g: ((hex >> 8) & 0xFF) as f32 / 255.0,
            b: (hex & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub fn alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }

    /// Somewhere between two colours: `self` at 0, `other` at 1.
    pub fn mix(self, other: Color, at: f32) -> Color {
        let mix = |x: f32, y: f32| x + (y - x) * at;
        Color {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }

    fn channels(self, f: impl Fn(f32) -> f32) -> Color {
        let f = |x| f(x).clamp(0.0, 1.0);
        Color {
            r: f(self.r),
            g: f(self.g),
            b: f(self.b),
            a: self.a,
        }
    }

    /// The same change made in linear light, where shade and tint are defined.
    fn linear(self, f: impl Fn(f32) -> f32) -> Color {
        self.channels(|x| encode(f(decode(x))))
    }

    fn hsl(self, f: impl Fn(&mut f32, &mut f32, &mut f32)) -> Color {
        let (mut h, mut s, mut l) = to_hsl(self);
        f(&mut h, &mut s, &mut l);
        from_hsl(
            h.rem_euclid(360.0),
            s.clamp(0.0, 1.0),
            l.clamp(0.0, 1.0),
            self.a,
        )
    }

    /// Red, green, blue as bytes.
    #[cfg(any(test, not(windows)))]
    pub fn bytes(self) -> [u8; 3] {
        [self.r, self.g, self.b].map(|x| (x * 255.0).round() as u8)
    }
}

fn decode(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(x: f32) -> f32 {
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// Hue in degrees, saturation and lightness from 0 to 1.
fn to_hsl(c: Color) -> (f32, f32, f32) {
    let (max, min) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b));
    let (l, d) = ((max + min) / 2.0, max - min);
    if d <= f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(f32::EPSILON);
    let h = if max == c.r {
        ((c.g - c.b) / d).rem_euclid(6.0)
    } else if max == c.g {
        (c.b - c.r) / d + 2.0
    } else {
        (c.r - c.g) / d + 4.0
    };
    (h * 60.0, s.min(1.0), l)
}

fn from_hsl(h: f32, s: f32, l: f32, a: f32) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Color {
        r: r + m,
        g: g + m,
        b: b + m,
        a,
    }
}

/// Where the names of a colour lead: the theme's twelve colours through the slide's colour map.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    /// In [`SLOTS`] order.
    pub theme: [Color; 12],
    /// What `bg1`, `tx1`, `bg2`, `tx2` stand for, as indexes into `theme`.
    map: [u8; 4],
    /// What the other six mapped names stand for. Always themselves in practice, but the format allows otherwise.
    accents: [u8; 8],
}

const SLOTS: [&str; 12] = [
    "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

impl Default for Palette {
    /// The Office theme from 2013 on, which is what a file without a readable theme gets.
    fn default() -> Self {
        Palette {
            theme: [
                0x000000, 0xFFFFFF, 0x44546A, 0xE7E6E6, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000,
                0x5B9BD5, 0x70AD47, 0x0563C1, 0x954F72,
            ]
            .map(Color::rgb),
            map: [1, 0, 3, 2],
            accents: [4, 5, 6, 7, 8, 9, 10, 11],
        }
    }
}

impl Palette {
    /// Takes the colours of a theme's `clrScheme`.
    pub fn read_scheme(&mut self, scheme: El<'_>) {
        for (slot, color) in SLOTS.iter().zip(&mut self.theme) {
            if let Some(found) = scheme.child(slot).and_then(|el| any(el, None, None)) {
                *color = found;
            }
        }
    }

    /// Takes a `clrMap` or `overrideClrMapping`.
    pub fn read_map(&mut self, map: El<'_>) {
        let slot = |name| {
            let target = map.attr(name)?;
            Some(SLOTS.iter().position(|slot| *slot == target)? as u8)
        };
        for (name, to) in ["bg1", "tx1", "bg2", "tx2"].iter().zip(&mut self.map) {
            *to = slot(name).unwrap_or(*to);
        }
        for (name, to) in SLOTS[4..].iter().zip(&mut self.accents) {
            *to = slot(name).unwrap_or(*to);
        }
    }

    fn scheme(&self, name: &str) -> Option<Color> {
        let index = match name {
            "bg1" => self.map[0],
            "tx1" => self.map[1],
            "bg2" => self.map[2],
            "tx2" => self.map[3],
            _ => {
                let slot = SLOTS.iter().position(|slot| *slot == name)?;
                if slot < 4 {
                    slot as u8
                } else {
                    self.accents[slot - 4]
                }
            }
        };
        self.theme.get(usize::from(index)).copied()
    }

    /// A theme colour by its name on the slide: `"accent1"`, `"tx1"`.
    pub fn named(&self, name: &str) -> Color {
        self.scheme(name).unwrap_or(Color::BLACK)
    }

    /// The colour written inside `parent`: a `solidFill`, a gradient stop, a style reference. `placeholder` is what
    /// `phClr` stands for, which is how theme styles take the colour of the shape that uses them.
    pub fn color(&self, parent: El<'_>, placeholder: Option<Color>) -> Option<Color> {
        any(parent, Some(self), placeholder)
    }

    /// Every colour written inside `parent`, where one element holds several.
    pub fn colors(&self, parent: El<'_>, placeholder: Option<Color>) -> Vec<Color> {
        parent
            .children()
            .filter_map(|el| one(el, Some(self), placeholder))
            .collect()
    }
}

fn any(parent: El<'_>, palette: Option<&Palette>, placeholder: Option<Color>) -> Option<Color> {
    parent
        .children()
        .find_map(|el| one(el, palette, placeholder))
}

fn one(el: El<'_>, palette: Option<&Palette>, placeholder: Option<Color>) -> Option<Color> {
    let base = match el.name() {
        "srgbClr" => Color::rgb(u32::from_str_radix(el.attr("val")?.get(..6)?, 16).ok()?),
        "schemeClr" => match el.attr("val")? {
            "phClr" => placeholder?,
            name => palette?.scheme(name)?,
        },
        "sysClr" => el
            .attr("lastClr")
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(Color::rgb)
            .or(match el.attr("val")? {
                "window" | "menu" | "btnHighlight" | "highlightText" => Some(Color::WHITE),
                _ => Some(Color::BLACK),
            })?,
        "prstClr" => Color::rgb(preset(el.attr("val")?)?),
        "scrgbClr" => {
            let channel = |name| Some(encode((el.num(name)? / 100_000.0).clamp(0.0, 1.0)));
            Color {
                r: channel("r")?,
                g: channel("g")?,
                b: channel("b")?,
                a: 1.0,
            }
        }
        "hslClr" => from_hsl(
            (el.num("hue")? / 60_000.0).rem_euclid(360.0),
            (el.num("sat")? / 100_000.0).clamp(0.0, 1.0),
            (el.num("lum")? / 100_000.0).clamp(0.0, 1.0),
            1.0,
        ),
        _ => return None,
    };
    Some(el.children().fold(base, adjust))
}

fn adjust(c: Color, op: El<'_>) -> Color {
    let v = op.attr("val").and_then(number).unwrap_or(0.0) / 100_000.0;
    let degrees = v * 100_000.0 / 60_000.0;
    let mut out = c;
    match op.name() {
        "alpha" => out.a = v.clamp(0.0, 1.0),
        "alphaMod" => out.a = (c.a * v).clamp(0.0, 1.0),
        "alphaOff" => out.a = (c.a + v).clamp(0.0, 1.0),
        "lumMod" => out = c.hsl(|_, _, l| *l *= v),
        "lumOff" => out = c.hsl(|_, _, l| *l += v),
        "lum" => out = c.hsl(|_, _, l| *l = v),
        "satMod" => out = c.hsl(|_, s, _| *s *= v),
        "satOff" => out = c.hsl(|_, s, _| *s += v),
        "sat" => out = c.hsl(|_, s, _| *s = v),
        "hueMod" => out = c.hsl(|h, _, _| *h *= v),
        "hueOff" => out = c.hsl(|h, _, _| *h += degrees),
        "hue" => out = c.hsl(|h, _, _| *h = degrees),
        "shade" => out = c.linear(|x| x * v),
        "tint" => out = c.linear(|x| 1.0 - (1.0 - x) * v),
        "comp" => out = c.hsl(|h, _, _| *h += 180.0),
        "inv" => out = c.linear(|x| 1.0 - x),
        "gray" => {
            let y = encode(0.2126 * decode(c.r) + 0.7152 * decode(c.g) + 0.0722 * decode(c.b));
            out = c.channels(|_| y);
        }
        "gamma" => out = c.channels(encode),
        "invGamma" => out = c.channels(decode),
        "red" => out.r = encode(v.clamp(0.0, 1.0)),
        "redMod" => out.r = encode((decode(c.r) * v).clamp(0.0, 1.0)),
        "redOff" => out.r = encode((decode(c.r) + v).clamp(0.0, 1.0)),
        "green" => out.g = encode(v.clamp(0.0, 1.0)),
        "greenMod" => out.g = encode((decode(c.g) * v).clamp(0.0, 1.0)),
        "greenOff" => out.g = encode((decode(c.g) + v).clamp(0.0, 1.0)),
        "blue" => out.b = encode(v.clamp(0.0, 1.0)),
        "blueMod" => out.b = encode((decode(c.b) * v).clamp(0.0, 1.0)),
        "blueOff" => out.b = encode((decode(c.b) + v).clamp(0.0, 1.0)),
        _ => {}
    }
    out
}

/// A `prstClr` name. These are the CSS names, with `dk`, `lt` and `med` for dark, light and medium.
fn preset(name: &str) -> Option<u32> {
    let long;
    let name = match name {
        _ if name.starts_with("dk") => {
            long = format!("dark{}", &name[2..]);
            &long
        }
        _ if name.starts_with("lt") => {
            long = format!("light{}", &name[2..]);
            &long
        }
        _ if name.starts_with("med") && !name.starts_with("medium") => {
            long = format!("medium{}", &name[3..]);
            &long
        }
        _ => name,
    };
    const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc \
        bisque ffe4c4 black 000000 blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 \
        cadetblue 5f9ea0 chartreuse 7fff00 chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc \
        crimson dc143c cyan 00ffff darkblue 00008b darkcyan 008b8b darkgoldenrod b8860b darkgray a9a9a9 darkgrey a9a9a9 \
        darkgreen 006400 darkkhaki bdb76b darkmagenta 8b008b darkolivegreen 556b2f darkorange ff8c00 darkorchid 9932cc \
        darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f \
        darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 deeppink ff1493 deepskyblue 00bfff dimgray 696969 \
        dimgrey 696969 dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 fuchsia ff00ff \
        gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 goldenrod daa520 gray 808080 grey 808080 green 008000 \
        greenyellow adff2f honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 ivory fffff0 khaki f0e68c \
        lavender e6e6fa lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 \
        lightcyan e0ffff lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgrey d3d3d3 lightgreen 90ee90 \
        lightpink ffb6c1 lightsalmon ffa07a lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 \
        lightslategrey 778899 lightsteelblue b0c4de lightyellow ffffe0 lime 00ff00 limegreen 32cd32 linen faf0e6 \
        magenta ff00ff maroon 800000 mediumaquamarine 66cdaa mediumblue 0000cd mediumorchid ba55d3 mediumpurple 9370db \
        mediumseagreen 3cb371 mediumslateblue 7b68ee mediumspringgreen 00fa9a mediumturquoise 48d1cc \
        mediumvioletred c71585 midnightblue 191970 mintcream f5fffa mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead \
        navy 000080 oldlace fdf5e6 olive 808000 olivedrab 6b8e23 orange ffa500 orangered ff4500 orchid da70d6 \
        palegoldenrod eee8aa palegreen 98fb98 paleturquoise afeeee palevioletred db7093 papayawhip ffefd5 \
        peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd powderblue b0e0e6 purple 800080 red ff0000 rosybrown bc8f8f \
        royalblue 4169e1 saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 seashell fff5ee \
        sienna a0522d silver c0c0c0 skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa \
        springgreen 00ff7f steelblue 4682b4 tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 \
        violet ee82ee wheat f5deb3 white ffffff whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";
    let mut words = NAMES.split_ascii_whitespace();
    while let (Some(known), Some(hex)) = (words.next(), words.next()) {
        if known.eq_ignore_ascii_case(name) {
            return u32::from_str_radix(hex, 16).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::Cancel, pptx::xml::Doc};

    fn color(xml: &str) -> [u8; 3] {
        let doc = Doc::parse(format!("<f>{xml}</f>").as_bytes(), &Cancel::new()).unwrap();
        let red = Some(Color::rgb(0xFF0000));
        Palette::default().color(doc.root(), red).unwrap().bytes()
    }

    #[test]
    fn names() {
        assert_eq!(color("<srgbClr val='1F5FBF'/>"), [0x1F, 0x5F, 0xBF]);
        assert_eq!(color("<schemeClr val='accent2'/>"), [0xED, 0x7D, 0x31]);
        assert_eq!(color("<schemeClr val='tx1'/>"), [0, 0, 0]);
        assert_eq!(color("<schemeClr val='bg2'/>"), [0xE7, 0xE6, 0xE6]);
        assert_eq!(color("<schemeClr val='phClr'/>"), [255, 0, 0]);
        assert_eq!(color("<sysClr val='window' lastClr='FEFEFE'/>"), [254; 3]);
        assert_eq!(color("<prstClr val='dkGreen'/>"), [0, 100, 0]);
        assert_eq!(color("<prstClr val='medOrchid'/>"), [0xBA, 0x55, 0xD3]);
        assert_eq!(
            color("<hslClr hue='7200000' sat='100000' lum='50000'/>"),
            [0, 255, 0]
        );
    }

    #[test]
    fn arithmetic_matches_powerpoint() {
        // "Accent 1, Darker 25%" and "Lighter 60%" of the Office theme, as PowerPoint's colour picker shows them.
        let darker = color("<schemeClr val='accent1'><lumMod val='75000'/></schemeClr>");
        assert_eq!(darker, [0x2F, 0x55, 0x97]);
        let lighter = color(
            "<schemeClr val='accent1'><lumMod val='40000'/><lumOff val='60000'/></schemeClr>",
        );
        for (got, want) in lighter.iter().zip([0xB4, 0xC7, 0xE7]) {
            assert!(got.abs_diff(want) <= 1, "{lighter:?}");
        }
        assert_eq!(
            color("<srgbClr val='808080'><shade val='0'/></srgbClr>"),
            [0; 3]
        );
        assert_eq!(
            color("<srgbClr val='808080'><tint val='0'/></srgbClr>"),
            [255; 3]
        );
    }

    #[test]
    fn a_map_swaps_dark_and_light() {
        let doc = Doc::parse(
            b"<clrMap bg1='dk1' tx1='lt1' bg2='dk2' tx2='lt2' accent1='accent6'/>",
            &Cancel::new(),
        )
        .unwrap();
        let mut palette = Palette::default();
        palette.read_map(doc.root());
        assert_eq!(palette.named("bg1").bytes(), [0; 3]);
        assert_eq!(palette.named("tx1").bytes(), [255; 3]);
        assert_eq!(palette.named("accent1"), palette.named("accent6"));
        assert_eq!(palette.named("dk1").bytes(), [0; 3]);
    }
}
