//! Colours. Everything a program can ask for ends up as red, green and blue here, so that drawing has no colour rules.

use alacritty_terminal::{
    term::{
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::{self, Color, NamedColor},
};

/// Red, green, blue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// From `0xRRGGBB`.
    pub const fn hex(value: u32) -> Self {
        Self((value >> 16) as u8, (value >> 8) as u8, value as u8)
    }

    /// `part` of 256 of this colour, the rest of the other.
    fn over(self, other: Rgb, part: u32) -> Rgb {
        let mix = |a: u8, b: u8| ((a as u32 * part + b as u32 * (256 - part)) / 256) as u8;
        Rgb(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
        )
    }
}

/// The colours of a terminal until a program changes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Text without a colour of its own.
    pub foreground: Rgb,
    /// The background of the whole terminal.
    pub background: Rgb,
    /// The cursor.
    pub cursor: Rgb,
    /// Selected text gets this behind it, half transparent.
    pub selection: Rgb,
    /// The 16 basic colours: black, red, green, yellow, blue, purple, cyan, white, then the bright ones.
    pub basic: [Rgb; 16],
}

const fn basic(colors: [u32; 16]) -> [Rgb; 16] {
    let (mut out, mut at) = ([Rgb(0, 0, 0); 16], 0);
    while at < 16 {
        out[at] = Rgb::hex(colors[at]);
        at += 1;
    }
    out
}

impl Palette {
    /// "Campbell", Windows Terminal's dark scheme. For Bex's dark theme.
    pub const DARK: Palette = Palette {
        foreground: Rgb::hex(0xCCCCCC),
        background: Rgb::hex(0x0C0C0C),
        cursor: Rgb::hex(0xFFFFFF),
        selection: Rgb::hex(0xFFFFFF),
        basic: basic([
            0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC,
            0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF, 0xB4009E, 0x61D6D6, 0xF2F2F2,
        ]),
    };

    /// "One Half Light" of Windows Terminal. For Bex's light theme.
    pub const LIGHT: Palette = Palette {
        foreground: Rgb::hex(0x383A42),
        background: Rgb::hex(0xFAFAFA),
        cursor: Rgb::hex(0x4F525D),
        selection: Rgb::hex(0x383A42),
        basic: basic([
            0x383A42, 0xE45649, 0x50A14F, 0xC18301, 0x0184BC, 0xA626A4, 0x0997B3, 0xFAFAFA,
            0x4F525D, 0xDF6C75, 0x98C379, 0xE4C07A, 0x61AFEF, 0xC577DD, 0x56B5C1, 0xFFFFFF,
        ]),
    };

    /// The colour with an index as `alacritty_terminal` numbers them, unless a program changed it.
    pub(crate) fn indexed(&self, changed: &Colors, index: usize) -> Rgb {
        if let Some(ansi::Rgb { r, g, b }) = changed_color(changed, index) {
            return Rgb(r, g, b);
        }
        const FOREGROUND: usize = NamedColor::Foreground as usize;
        const BACKGROUND: usize = NamedColor::Background as usize;
        const CURSOR: usize = NamedColor::Cursor as usize;
        const DIM: usize = NamedColor::DimBlack as usize;
        match index {
            0..16 => self.basic[index],
            16..232 => {
                let level = |step: usize| if step == 0 { 0 } else { 55 + 40 * step as u8 };
                let at = index - 16;
                Rgb(level(at / 36), level(at / 6 % 6), level(at % 6))
            }
            232..256 => {
                let grey = 8 + 10 * (index as u8 - 232);
                Rgb(grey, grey, grey)
            }
            BACKGROUND => self.background,
            CURSOR => self.cursor,
            DIM..267 => dimmed(
                self.indexed(changed, index - DIM),
                self.indexed(changed, BACKGROUND),
            ),
            FOREGROUND | 256.. => self.foreground,
        }
    }

    fn color(&self, changed: &Colors, color: Color) -> Rgb {
        match color {
            Color::Spec(ansi::Rgb { r, g, b }) => Rgb(r, g, b),
            Color::Indexed(index) => self.indexed(changed, index as usize),
            Color::Named(name) => self.indexed(changed, name as usize),
        }
    }

    /// Text and background of a cell, with bold, dim and reversed text already worked in.
    pub(crate) fn of_cell(&self, changed: &Colors, cell: &Cell) -> (Rgb, Rgb) {
        let flags = cell.flags;
        let text = match cell.fg {
            // Bold makes the eight basic colours bright, as in every Windows console.
            Color::Named(name) if flags.contains(Flags::BOLD) && (name as usize) < 8 => {
                self.indexed(changed, name as usize + 8)
            }
            Color::Indexed(index @ 0..8) if flags.contains(Flags::BOLD) => {
                self.indexed(changed, index as usize + 8)
            }
            color => self.color(changed, color),
        };
        let behind = self.color(changed, cell.bg);
        let text = if flags.contains(Flags::DIM) {
            dimmed(text, behind)
        } else {
            text
        };
        if flags.contains(Flags::INVERSE) {
            (behind, text)
        } else {
            (text, behind)
        }
    }

    pub(crate) fn of_underline(&self, changed: &Colors, cell: &Cell) -> Option<Rgb> {
        Some(self.color(changed, cell.underline_color()?))
    }
}

fn changed_color(changed: &Colors, index: usize) -> Option<ansi::Rgb> {
    (index < alacritty_terminal::term::color::COUNT)
        .then(|| changed[index])
        .flatten()
}

fn dimmed(text: Rgb, behind: Rgb) -> Rgb {
    text.over(behind, 154)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_colors() {
        let (palette, mut changed) = (Palette::DARK, Colors::default());
        let color = |index| palette.indexed(&Colors::default(), index);
        assert_eq!(color(1), Rgb(0xC5, 0x0F, 0x1F));
        assert_eq!(color(16), Rgb(0, 0, 0));
        assert_eq!(color(208), Rgb(255, 135, 0));
        assert_eq!(color(231), Rgb(255, 255, 255));
        assert_eq!(color(232), Rgb(8, 8, 8));
        assert_eq!(color(255), Rgb(238, 238, 238));
        assert_eq!(color(NamedColor::Foreground as usize), palette.foreground);
        assert_eq!(color(NamedColor::Background as usize), palette.background);
        assert_eq!(color(5000), palette.foreground);
        changed[1] = Some(ansi::Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(palette.indexed(&changed, 1), Rgb(1, 2, 3));
    }

    #[test]
    fn cells() {
        let palette = Palette::DARK;
        let colors = |cell: Cell| palette.of_cell(&Colors::default(), &cell);
        let red = Color::Named(NamedColor::Red);
        let cell = |fg, flags| Cell {
            fg,
            flags,
            ..Cell::default()
        };
        assert_eq!(
            colors(Cell::default()),
            (palette.foreground, palette.background)
        );
        assert_eq!(colors(cell(red, Flags::empty())).0, palette.basic[1]);
        assert_eq!(colors(cell(red, Flags::BOLD)).0, palette.basic[9]);
        assert_eq!(
            colors(cell(Color::Indexed(1), Flags::BOLD)).0,
            palette.basic[9]
        );
        assert_eq!(
            colors(cell(red, Flags::INVERSE)),
            (palette.background, palette.basic[1])
        );
        let Rgb(r, ..) = colors(cell(red, Flags::DIM)).0;
        assert!(r < palette.basic[1].0 && r > palette.background.0);
    }
}
