//! File names from before zip knew Unicode (docs/research/engines.md, "Names").

/// The upper half of code page 437, which IBM's first PC had and zip falls back to.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{A0}";

/// How the names of one archive that are not UTF-8 were written.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Legacy {
    /// Hebrew DOS, code page 862: Alef to Tav at 0x80 to 0x9A.
    HebrewDos,
    /// Hebrew Windows, 1255: Alef to Tav at 0xE0 to 0xFA.
    HebrewWindows,
    /// Code page 437.
    Western,
}

impl Legacy {
    /// Guesses from all such names together. General detectors take Hebrew DOS names for Russian.
    pub fn guess<'a>(names: impl Iterator<Item = &'a [u8]>) -> Self {
        let (mut dos, mut windows, mut other) = (0, 0, 0);
        for name in names {
            for run in name.split(u8::is_ascii).filter(|run| run.len() > 1) {
                let all = |from: u8, to: u8| run.iter().all(|b| (from..=to).contains(b));
                if all(0x80, 0x9A) {
                    dos += run.len();
                } else if all(0xE0, 0xFA) {
                    windows += run.len();
                } else {
                    other += run.len();
                }
            }
        }
        if dos > windows + other {
            Self::HebrewDos
        } else if windows > dos + other {
            Self::HebrewWindows
        } else {
            Self::Western
        }
    }

    pub fn decode(self, name: &[u8]) -> String {
        let hebrew = |b: u8| char::from_u32(0x5D0 + u32::from(b));
        let one = |&b: &u8| match (self, b) {
            (_, 0..0x80) => b as char,
            (Self::HebrewDos, 0x80..=0x9A) => hebrew(b - 0x80).unwrap_or('?'),
            (Self::HebrewWindows, 0xE0..=0xFA) => hebrew(b - 0xE0).unwrap_or('?'),
            _ => CP437.chars().nth(usize::from(b) - 0x80).unwrap_or('?'),
        };
        name.iter().map(one).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(text: &str, alef: u8) -> Vec<u8> {
        let one = |c: char| match c {
            'א'..='ת' => (c as u32 - 0x5D0) as u8 + alef,
            _ => c as u8,
        };
        text.chars().map(one).collect()
    }

    #[test]
    fn hebrew_and_western() {
        assert_eq!(CP437.chars().count(), 128);
        let name = "חשבונית מס 2019.pdf";
        for (alef, kind) in [(0x80, Legacy::HebrewDos), (0xE0, Legacy::HebrewWindows)] {
            let bytes = encode(name, alef);
            let guess = Legacy::guess([bytes.as_slice()].into_iter());
            assert_eq!(guess, kind);
            assert_eq!(guess.decode(&bytes), name);
        }
        let western = b"\x9Abersicht.pdf";
        let guess = Legacy::guess([western.as_slice()].into_iter());
        assert_eq!(guess.decode(western), "Übersicht.pdf");
    }
}
