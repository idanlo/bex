//! Lists: what stands before each item.

use std::{
    collections::{HashMap, HashSet},
    io::BufRead,
};

use super::styles::Styles;
use crate::{
    api::Fail,
    docs::xml::{Node, Xml},
    model::Marker,
};

const LEVELS: usize = 9;

#[derive(Clone, Debug)]
struct Level {
    start: u32,
    format: String,
    /// `%1.%2.` with the number of a level in the place of each.
    text: String,
    /// It counts on after an item of an outer level.
    counts_on: bool,
    /// The paragraph style that this level belongs to.
    style: Option<String>,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            start: 1,
            format: "decimal".into(),
            text: String::new(),
            counts_on: false,
            style: None,
        }
    }
}

#[derive(Default)]
struct Scheme {
    levels: [Level; LEVELS],
    /// The list is defined by a style, which leads to another scheme.
    style: Option<String>,
}

#[derive(Default)]
struct List {
    scheme: u32,
    starts: [Option<u32>; LEVELS],
    levels: HashMap<usize, Level>,
}

/// The document's lists and how far each has counted.
#[derive(Default)]
pub struct Numbering {
    schemes: HashMap<u32, Scheme>,
    lists: HashMap<u32, List>,
    /// By scheme: lists of the same one count together.
    counts: HashMap<u32, [Option<u32>; LEVELS]>,
    begun: HashSet<u32>,
}

impl Numbering {
    pub fn read(xml: &mut Xml<impl BufRead>) -> Result<Self, Fail> {
        let mut all = Self::default();
        loop {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "numbering" => {}
                    "abstractNum" => {
                        let id = xml.number("abstractNumId").unwrap_or(0);
                        let scheme = scheme(xml)?;
                        all.schemes.insert(id, scheme);
                    }
                    "num" => {
                        let id = xml.number("numId").unwrap_or(0);
                        let list = list(xml)?;
                        all.lists.insert(id, list);
                    }
                    _ => xml.skip()?,
                },
                Node::Eof => return Ok(all),
                _ => {}
            }
        }
    }

    /// Counts one more item of a list and says what stands before it, and how deep it is. `None` if there is nothing.
    ///
    /// `style` is the paragraph's, which decides the level if the paragraph doesn't.
    pub fn next(
        &mut self,
        id: u32,
        level: Option<u8>,
        style: Option<&str>,
        styles: &Styles,
    ) -> Option<(u8, Marker)> {
        let list = self.lists.get(&id)?;
        let mut key = list.scheme;
        let mut scheme = self.schemes.get(&key)?;
        if let Some(style) = &scheme.style {
            let list = styles.paragraph(Some(style)).para.list?;
            key = self.lists.get(&list)?.scheme;
            scheme = self.schemes.get(&key)?;
        }
        let of_style = |level: &Level| style.is_some() && level.style.as_deref() == style;
        let level = match level {
            Some(level) => usize::from(level).min(LEVELS - 1),
            None => scheme.levels.iter().position(of_style).unwrap_or(0),
        };
        let get = |level: usize| list.levels.get(&level).unwrap_or(&scheme.levels[level]);
        let start = |level: usize| list.starts[level].unwrap_or(get(level).start);

        let counts = self.counts.entry(key).or_default();
        if self.begun.insert(id) {
            for (count, start) in counts.iter_mut().zip(&list.starts) {
                if start.is_some() {
                    *count = None;
                }
            }
        }
        counts[level] = Some(counts[level].map_or(start(level), |count| count.saturating_add(1)));
        for (deeper, count) in counts.iter_mut().enumerate().skip(level + 1) {
            if !get(deeper).counts_on {
                *count = None;
            }
        }

        let own = get(level);
        if own.format == "bullet" {
            return Some((level as u8, Marker::Bullet));
        }
        let mut text = String::new();
        let mut parts = own.text.split('%');
        text.push_str(parts.next().unwrap_or_default());
        for part in parts {
            let digit = part
                .chars()
                .next()
                .and_then(|c| c.to_digit(10))
                .unwrap_or(0) as usize;
            if (1..=LEVELS).contains(&digit) {
                let count = counts[digit - 1].unwrap_or_else(|| start(digit - 1));
                text.push_str(&number(count, &get(digit - 1).format));
                text.push_str(&part[1..]);
            } else {
                text.push('%');
                text.push_str(part);
            }
        }
        let text = text.trim();
        (!text.is_empty()).then(|| (level as u8, Marker::Number(text.into())))
    }
}

fn scheme(xml: &mut Xml<impl BufRead>) -> Result<Scheme, Fail> {
    let mut scheme = Scheme::default();
    loop {
        match xml.next()? {
            Node::Start if xml.name() == "lvl" => {
                let level = xml.number("ilvl").unwrap_or(0usize);
                let read = read_level(xml)?;
                if let Some(level) = scheme.levels.get_mut(level) {
                    *level = read;
                }
            }
            Node::Start => {
                if xml.name() == "numStyleLink" {
                    scheme.style = xml.attr("val").map(Into::into);
                }
                xml.skip()?;
            }
            Node::End => return Ok(scheme),
            Node::Text => {}
            Node::Eof => return Err(Fail::Damaged),
        }
    }
}

fn list(xml: &mut Xml<impl BufRead>) -> Result<List, Fail> {
    let mut list = List::default();
    let (mut open, mut level) = (1, 0usize);
    while open > 0 {
        match xml.next()? {
            Node::Start => match xml.name() {
                "lvlOverride" => {
                    level = xml.number("ilvl").unwrap_or(0);
                    open += 1;
                }
                "lvl" => {
                    let read = read_level(xml)?;
                    list.levels.insert(level, read);
                }
                name => {
                    match name {
                        "abstractNumId" => list.scheme = xml.number("val").unwrap_or(0),
                        "startOverride" if level < LEVELS => {
                            list.starts[level] = xml.number("val");
                        }
                        _ => {}
                    }
                    xml.skip()?;
                }
            },
            Node::End => open -= 1,
            Node::Text => {}
            Node::Eof => return Err(Fail::Damaged),
        }
    }
    Ok(list)
}

fn read_level(xml: &mut Xml<impl BufRead>) -> Result<Level, Fail> {
    let mut level = Level::default();
    let mut open = 1;
    while open > 0 {
        match xml.next()? {
            Node::Start => {}
            Node::End => {
                open -= 1;
                continue;
            }
            Node::Text => continue,
            Node::Eof => return Err(Fail::Damaged),
        }
        let value = xml.attr("val").unwrap_or_default();
        match xml.name() {
            "start" => level.start = value.parse().unwrap_or(1),
            "numFmt" => level.format = value.into(),
            "lvlText" => level.text = value.into(),
            "lvlRestart" => level.counts_on = value == "0",
            "pStyle" => level.style = Some(value.into()),
            // Newer formats stand in a choice with an older one behind it.
            "AlternateContent" | "Fallback" => {
                open += 1;
                continue;
            }
            _ => {}
        }
        xml.skip()?;
    }
    Ok(level)
}

fn number(n: u32, format: &str) -> String {
    match format {
        "none" => String::new(),
        "decimalZero" => format!("{n:02}"),
        "upperLetter" => letters(n, 'A'),
        "lowerLetter" => letters(n, 'a'),
        "upperRoman" => roman(n),
        "lowerRoman" => roman(n).to_lowercase(),
        "hebrew1" => hebrew(n),
        "ordinal" => {
            let ending = match (n % 100, n % 10) {
                (11..=13, _) => "th",
                (_, 1) => "st",
                (_, 2) => "nd",
                (_, 3) => "rd",
                _ => "th",
            };
            format!("{n}{ending}")
        }
        _ => n.to_string(),
    }
}

/// A to Z, then AA to ZZ, as Word counts.
fn letters(n: u32, first: char) -> String {
    let (n, times) = (n.saturating_sub(1) % 26, n.saturating_sub(1) / 26 + 1);
    let letter = char::from_u32(first as u32 + n).unwrap_or(first);
    std::iter::repeat_n(letter, times.min(30) as usize).collect()
}

fn roman(n: u32) -> String {
    const SIGNS: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut rest = n;
    if n == 0 || n > 10_000 {
        return n.to_string();
    }
    let mut out = String::new();
    for (value, sign) in SIGNS {
        while rest >= value {
            out.push_str(sign);
            rest -= value;
        }
    }
    out
}

/// Letters that add up to the number. 15 and 16 are written as 9 + 6 and 9 + 7.
fn hebrew(n: u32) -> String {
    if n == 0 || n > 999 {
        return n.to_string();
    }
    let (mut hundreds, rest) = (n / 100, n % 100);
    let mut out = String::new();
    while hundreds > 0 {
        let step = hundreds.min(4);
        out.extend("קרשת".chars().nth(step as usize - 1));
        hundreds -= step;
    }
    let (tens, ones) = match rest {
        15 | 16 => (0, 0),
        rest => (rest / 10, rest % 10),
    };
    match rest {
        15 => out.push_str("טו"),
        16 => out.push_str("טז"),
        _ => {}
    }
    if tens > 0 {
        out.extend("יכלמנסעפצ".chars().nth(tens as usize - 1));
    }
    if ones > 0 {
        out.extend("אבגדהוזחט".chars().nth(ones as usize - 1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Cancel;

    #[test]
    fn number_formats() {
        for (n, format, text) in [
            (3, "decimal", "3"),
            (3, "decimalZero", "03"),
            (28, "lowerLetter", "bb"),
            (26, "upperLetter", "Z"),
            (1994, "upperRoman", "MCMXCIV"),
            (4, "lowerRoman", "iv"),
            (15, "hebrew1", "טו"),
            (121, "hebrew1", "קכא"),
            (22, "ordinal", "22nd"),
            (112, "ordinal", "112th"),
            (0, "upperRoman", "0"),
        ] {
            assert_eq!(number(n, format), text, "{n} as {format}");
        }
    }

    #[test]
    fn counting() {
        let source = r#"<numbering>
            <abstractNum abstractNumId="1">
              <lvl ilvl="0"><start val="1"/><numFmt val="decimal"/><lvlText val="%1."/></lvl>
              <lvl ilvl="1"><start val="1"/><numFmt val="lowerLetter"/><lvlText val="%1.%2)"/><pStyle val="Sub"/></lvl>
              <lvl ilvl="2"><numFmt val="bullet"/><lvlText val="*"/></lvl>
            </abstractNum>
            <num numId="5"><abstractNumId val="1"/></num>
            <num numId="6"><abstractNumId val="1"/><lvlOverride ilvl="0"><startOverride val="1"/></lvlOverride></num>
        </numbering>"#;
        let mut xml = Xml::new(source.as_bytes(), &Cancel::new());
        let mut all = Numbering::read(&mut xml).unwrap();
        let styles = Styles::default();
        let mut next = |id, level: Option<u8>, style| match all.next(id, level, style, &styles) {
            Some((depth, Marker::Number(text))) => format!("{depth} {text}"),
            Some((depth, _)) => format!("{depth} *"),
            None => "-".into(),
        };
        assert_eq!(next(5, Some(0), None), "0 1.");
        assert_eq!(next(5, Some(1), None), "1 1.a)");
        assert_eq!(next(5, None, Some("Sub")), "1 1.b)");
        assert_eq!(next(5, Some(2), None), "2 *");
        assert_eq!(next(5, Some(0), None), "0 2.");
        assert_eq!(next(5, Some(1), None), "1 2.a)");
        // Another list of the same kind starts again only because it says so, and only once.
        assert_eq!(next(6, Some(0), None), "0 1.");
        assert_eq!(next(6, Some(0), None), "0 2.");
        assert_eq!(next(9, Some(0), None), "-");
    }
}
