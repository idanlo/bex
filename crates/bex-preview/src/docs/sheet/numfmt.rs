//! Excel's number formats: `#,##0.00`, `d-mmm-yy`, `[h]:mm`, `_($* #,##0_);_($* (#,##0)`.
//!
//! Numbers are written with the separators of this computer's region, as Excel does. Names of months and days are
//! English. Fractions (`# ?/?`) are written as decimals.

use std::fmt::Write;

use bex_core::entry::{Time, civil_from_days};
use bex_platform::Format as RegionFormat;

/// How numbers and dates are written here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    decimal: String,
    group: String,
    /// The short date, as a format.
    date: String,
}

impl Region {
    /// Learns it from how the system writes a few examples.
    pub fn new(format: &dyn RegionFormat) -> Self {
        let between = |text: String| -> String {
            let digits = text.trim_start_matches(|c: char| !c.is_ascii_digit());
            let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
            rest.chars().take_while(|c| !c.is_ascii_digit()).collect()
        };
        let decimal = between(format.size(1_230_000));
        let mark = decimal
            .chars()
            .next()
            .filter(|c| matches!(c, '.' | ',' | '\u{66B}'));
        Self {
            decimal: mark.unwrap_or('.').into(),
            group: between(format.number(1_234_567)),
            // 5 February 2003, but some regions are already or still a day away.
            date: date_format(&format.date(Time::from_unix(1_044_439_200, 0))),
        }
    }
}

/// `5.2.2003` tells the order, the separators and whether there are zeros in front.
fn date_format(example: &str) -> String {
    let mut code = String::new();
    let mut rest = example;
    while let Some(first) = rest.chars().next() {
        let same = |c: char| {
            c.is_ascii_digit() == first.is_ascii_digit()
                && c.is_alphabetic() == first.is_alphabetic()
        };
        let end = rest.find(|c| !same(c)).unwrap_or(rest.len());
        let part = &rest[..end];
        match part.parse::<u32>() {
            Ok(2003) => code.push_str("yyyy"),
            Ok(3) => code.push_str("yy"),
            Ok(2) => code.push_str(&"m".repeat(part.len())),
            Ok(_) => code.push_str(&"d".repeat(part.len())),
            Err(_) if first.is_alphabetic() => code.push_str("mmm"),
            Err(_) => code.push_str(part),
        }
        rest = &rest[end..];
    }
    let complete = code.contains('d') && code.contains('m') && code.contains('y');
    if complete { code } else { "yyyy-mm-dd".into() }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Text(String),
    /// `0`, `#` or `?`: the place of a digit.
    Digit(char),
    Point,
    /// `E+` or `E-`: whether a plus is written.
    Exponent(bool),
    Year(usize),
    Month(usize),
    Day(usize),
    Hour(usize),
    Minute(usize),
    Second(usize),
    /// `.00` after seconds.
    Fraction(usize),
    HalfDay(bool),
    /// `[h]`, `[m]`, `[s]`: all of them, not only up to the next larger unit.
    Elapsed(char, usize),
    /// The cell's text.
    Content,
}

#[derive(Clone, Debug, Default)]
struct Section {
    tokens: Vec<Token>,
    general: bool,
    date: bool,
    grouped: bool,
    /// Powers of ten to multiply by: percent signs count 2, commas behind the number -3.
    scale: i32,
    condition: Option<(String, f64)>,
}

/// A parsed format.
#[derive(Clone, Debug)]
pub struct NumberFormat {
    sections: Vec<Section>,
}

impl NumberFormat {
    pub fn new(code: &str, region: &Region) -> Self {
        // The short date in a file means the reader's short date.
        let code = match code {
            "mm-dd-yy" | "m/d/yyyy" | "[$-F800]dddd, mmmm dd, yyyy" => &region.date,
            code => code,
        };
        let mut sections: Vec<Section> = Vec::new();
        for part in split(code).into_iter().take(4) {
            sections.push(section(part));
        }
        Self { sections }
    }

    /// Without a format: as many digits as it has, up to ten.
    pub fn general() -> Self {
        let general = Section {
            general: true,
            ..Default::default()
        };
        Self {
            sections: vec![general],
        }
    }

    /// A date and time that has no format of its own.
    pub fn date_time(region: &Region, time: bool) -> Self {
        let code = if time {
            format!("{} h:mm", region.date)
        } else {
            region.date.clone()
        };
        Self {
            sections: vec![section(&code)],
        }
    }

    pub fn number(&self, value: f64, since_1904: bool, region: &Region) -> String {
        let count = self.sections.len();
        let conditional = self
            .sections
            .iter()
            .any(|section| section.condition.is_some());
        let at = if conditional {
            let holds = |section: &Section| match &section.condition {
                Some((sign, than)) => match sign.as_str() {
                    "<" => value < *than,
                    "<=" => value <= *than,
                    ">" => value > *than,
                    ">=" => value >= *than,
                    "=" => value == *than,
                    _ => value != *than,
                },
                None => true,
            };
            self.sections.iter().position(holds).unwrap_or(0)
        } else {
            match () {
                () if value < 0.0 && count > 1 => 1,
                () if value == 0.0 && count > 2 => 2,
                () => 0,
            }
        };
        let Some(section) = self.sections.get(at) else {
            return String::new();
        };
        if section.date {
            return date(section, value, since_1904, region);
        }
        // The section for negative numbers says itself how they are marked.
        let sign = value < 0.0 && (at == 0 || conditional && at != 1);
        let text = if section.general {
            let mut text = general(value.abs(), region);
            for token in &section.tokens {
                if let Token::Text(more) = token {
                    text.push_str(more);
                }
            }
            text
        } else {
            digits(section, value.abs(), region)
        };
        let text = text.trim();
        // -0.001 written with two digits is 0.00.
        let visible = text.contains(|c: char| ('1'..='9').contains(&c));
        if sign && visible {
            format!("-{text}")
        } else {
            text.into()
        }
    }

    /// Text goes through the fourth section, if there is one.
    pub fn text<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        let Some(section) = self.sections.get(3) else {
            return text.into();
        };
        let mut out = String::new();
        for token in &section.tokens {
            match token {
                Token::Text(more) => out.push_str(more),
                Token::Content => out.push_str(text),
                _ => {}
            }
        }
        out.trim().to_string().into()
    }
}

/// Splits a format at its semicolons, but not at those in quotes.
fn split(code: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (at, c) in code.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '"' => quoted = !quoted,
            '\\' if !quoted => escaped = true,
            ';' if !quoted => {
                parts.push(&code[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&code[start..]);
    parts
}

fn section(code: &str) -> Section {
    let mut section = Section::default();
    let mut tokens: Vec<Token> = Vec::new();
    let mut rest = code;
    let mut commas = 0;
    let run = |rest: &str, c: char| {
        rest.chars()
            .take_while(|x| x.eq_ignore_ascii_case(&c))
            .count()
    };
    while let Some(c) = rest.chars().next() {
        let mut step = c.len_utf8();
        match c {
            '"' => {
                let text = rest[1..].split('"').next().unwrap_or_default();
                tokens.push(Token::Text(text.into()));
                step = (text.len() + 2).min(rest.len());
            }
            '\\' => {
                let next = rest[1..].chars().next();
                tokens.extend(next.map(|c| Token::Text(c.into())));
                step += next.map_or(0, char::len_utf8);
            }
            // As wide as the next character, or filled up with it.
            '_' | '*' => {
                step += rest[1..].chars().next().map_or(0, char::len_utf8);
                if c == '_' {
                    tokens.push(Token::Text(" ".into()));
                }
            }
            '[' => {
                let inner = rest[1..].split(']').next().unwrap_or_default();
                step = (inner.len() + 2).min(rest.len());
                let first = inner.chars().next().map_or(' ', |c| c.to_ascii_lowercase());
                if let Some(currency) = inner.strip_prefix('$') {
                    let symbol = currency.split('-').next().unwrap_or_default();
                    tokens.push(Token::Text(symbol.into()));
                } else if matches!(first, 'h' | 'm' | 's') && run(inner, first) == inner.len() {
                    tokens.push(Token::Elapsed(first, inner.len()));
                } else if matches!(first, '<' | '>' | '=') {
                    let sign = inner.trim_end_matches(|c: char| !matches!(c, '<' | '>' | '='));
                    if let Ok(than) = inner[sign.len()..].trim().parse() {
                        section.condition = Some((sign.into(), than));
                    }
                }
            }
            '0' | '#' | '?' => {
                section.grouped |=
                    commas > 0 && tokens.iter().any(|t| matches!(t, Token::Digit(_)));
                commas = 0;
                tokens.push(Token::Digit(c));
            }
            ',' if tokens.iter().any(|t| matches!(t, Token::Digit(_))) => commas += 1,
            '.' => {
                let zeros = run(&rest[1..], '0');
                let last = tokens.iter().rev().find(|t| !matches!(t, Token::Text(_)));
                if zeros > 0 && matches!(last, Some(Token::Second(_) | Token::Elapsed('s', _))) {
                    tokens.push(Token::Fraction(zeros));
                    step += zeros;
                } else {
                    // Commas before the point also divide.
                    section.scale -= 3 * std::mem::take(&mut commas);
                    tokens.push(Token::Point);
                }
            }
            '%' => {
                section.scale += 2;
                tokens.push(Token::Text("%".into()));
            }
            'E' | 'e' if rest[1..].starts_with(['+', '-']) => {
                tokens.push(Token::Exponent(rest[1..].starts_with('+')));
                step = 2;
            }
            'G' | 'g'
                if rest
                    .get(..7)
                    .is_some_and(|w| w.eq_ignore_ascii_case("general")) =>
            {
                section.general = true;
                step = 7;
            }
            'A' | 'a'
                if rest
                    .get(..5)
                    .is_some_and(|w| w.eq_ignore_ascii_case("am/pm")) =>
            {
                tokens.push(Token::HalfDay(true));
                step = 5;
            }
            'A' | 'a' if rest.get(..3).is_some_and(|w| w.eq_ignore_ascii_case("a/p")) => {
                tokens.push(Token::HalfDay(false));
                step = 3;
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                step = run(rest, c);
                tokens.push(match c.to_ascii_lowercase() {
                    'y' => Token::Year(step),
                    'm' => Token::Month(step),
                    'd' => Token::Day(step),
                    'h' => Token::Hour(step),
                    _ => Token::Second(step),
                });
            }
            '@' => tokens.push(Token::Content),
            c => tokens.push(Token::Text(c.into())),
        }
        rest = &rest[step..];
    }
    section.scale -= 3 * commas;

    // An m beside hours or seconds means minutes.
    let units: Vec<usize> = (0..tokens.len())
        .filter(|i| {
            !matches!(
                tokens[*i],
                Token::Text(_) | Token::HalfDay(_) | Token::Fraction(_)
            )
        })
        .collect();
    for (at, &i) in units.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| &tokens[units[at]]);
        let after = units.get(at + 1).map(|i| &tokens[*i]);
        if let Token::Month(len @ 1..=2) = tokens[i]
            && (matches!(before, Some(Token::Hour(_) | Token::Elapsed('h', _)))
                || matches!(after, Some(Token::Second(_) | Token::Elapsed('s', _))))
        {
            tokens[i] = Token::Minute(len);
        }
    }
    section.date = tokens.iter().any(|token| {
        matches!(
            token,
            Token::Year(_)
                | Token::Month(_)
                | Token::Day(_)
                | Token::Hour(_)
                | Token::Minute(_)
                | Token::Second(_)
                | Token::Elapsed(..)
        )
    });
    section.tokens = tokens;
    section
}

fn general(value: f64, region: &Region) -> String {
    if !value.is_finite() {
        return "#NUM!".into();
    }
    if value.fract() == 0.0 && value < 1e15 {
        return format!("{value:.0}");
    }
    let power = value.log10().floor() as i32;
    let text = if (-5..15).contains(&power) {
        let text = format!("{value:.*}", (9 - power).clamp(0, 14) as usize);
        let short = text.trim_end_matches('0').trim_end_matches('.');
        if text.contains('.') {
            short.into()
        } else {
            text
        }
    } else {
        let text = format!("{value:.5e}");
        let (number, power) = text.split_once('e').unwrap_or((&text, "0"));
        let number = number.trim_end_matches('0').trim_end_matches('.');
        let (sign, power) = match power.strip_prefix('-') {
            Some(power) => ('-', power),
            None => ('+', power),
        };
        format!("{number}E{sign}{power:0>2}")
    };
    text.replace('.', &region.decimal)
}

fn digits(section: &Section, value: f64, region: &Region) -> String {
    let tokens = &section.tokens;
    let point = tokens.iter().position(|token| *token == Token::Point);
    let exponent = tokens
        .iter()
        .position(|token| matches!(token, Token::Exponent(_)));
    let end = exponent.unwrap_or(tokens.len());
    let whole = 0..point.unwrap_or(end).min(end);
    let places = |range: std::ops::Range<usize>| {
        tokens[range]
            .iter()
            .filter(|token| matches!(token, Token::Digit(_)))
            .count()
    };
    let decimals = point
        .filter(|point| *point < end)
        .map_or(0, |point| places(point + 1..end))
        .min(20);

    let mut value = value * 10f64.powi(section.scale);
    let mut power = 0;
    if exponent.is_some() && value > 0.0 {
        let step = places(whole.clone()).max(1) as i32;
        power = value.log10().floor() as i32;
        // With several places in front the power goes in steps of as many.
        power = if step > 1 {
            power.div_euclid(step) * step
        } else {
            power
        };
        value /= 10f64.powi(power);
    }
    // Half rounds up, as people count, also where binary fractions are a hair below it.
    let text = format!("{:.decimals$}", value * (1.0 + 1e-15));
    let (number, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let number = if number == "0" { "" } else { number };

    let mut out = String::new();
    // From the right: each place takes a digit, and the first one all that are left.
    let mut left: Vec<char> = number.chars().collect();
    let first = whole
        .clone()
        .find(|i| matches!(tokens[*i], Token::Digit(_)));
    let mut reversed: Vec<String> = Vec::new();
    let mut written = 0;
    let mut group = |digit: char, reversed: &mut Vec<String>| {
        if section.grouped && written > 0 && written % 3 == 0 {
            reversed.push(region.group.clone());
        }
        written += 1;
        reversed.push(digit.into());
    };
    for i in whole.rev() {
        match &tokens[i] {
            Token::Digit(place) => {
                match (left.pop(), place) {
                    (Some(digit), _) => group(digit, &mut reversed),
                    (None, '0') => group('0', &mut reversed),
                    (None, '?') => reversed.push(" ".into()),
                    (None, _) => {}
                }
                while Some(i) == first
                    && let Some(digit) = left.pop()
                {
                    group(digit, &mut reversed);
                }
            }
            Token::Text(text) => reversed.push(text.clone()),
            _ => {}
        }
    }
    out.extend(reversed.into_iter().rev());

    if let Some(point) = point.filter(|point| *point < end) {
        let mut shown = String::new();
        let mut fraction = fraction.chars();
        // Where the digits end that have to be written.
        let mut needed = 0;
        for token in &tokens[point + 1..end] {
            match token {
                Token::Digit(place) => {
                    let digit = fraction.next().unwrap_or('0');
                    shown.push(digit);
                    if digit != '0' || *place == '0' {
                        needed = shown.len();
                    }
                }
                Token::Text(text) => {
                    shown.truncate(needed);
                    shown.push_str(text);
                    needed = shown.len();
                }
                _ => {}
            }
        }
        shown.truncate(needed);
        out.push_str(&region.decimal);
        out.push_str(&shown);
    }
    if let Some(at) = exponent {
        let sign = match tokens[at] {
            _ if power < 0 => "-",
            Token::Exponent(true) => "+",
            _ => "",
        };
        let width = places(at..tokens.len());
        _ = write!(out, "E{sign}{:0>width$}", power.abs());
        for token in &tokens[at..] {
            if let Token::Text(text) = token {
                out.push_str(text);
            }
        }
    }
    out
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn date(section: &Section, value: f64, since_1904: bool, region: &Region) -> String {
    let elapsed = section
        .tokens
        .iter()
        .any(|token| matches!(token, Token::Elapsed(..)));
    // Excel has no dates before its first and after the year 9999.
    if !elapsed && !(0.0..2_958_466.0).contains(&value) || value.abs() > 1e9 {
        return "#######".into();
    }
    let fraction = section.tokens.iter().find_map(|token| match token {
        Token::Fraction(digits) => Some(*digits as i32),
        _ => None,
    });
    // Rounded to what is written, so that 12:00 isn't 11:59.
    let unit = 10f64.powi(fraction.unwrap_or(0).min(3));
    let ticks = (value.abs() * 86_400.0 * unit).round();
    let seconds = (ticks / unit).floor() as i64;
    let rest = (ticks - seconds as f64 * unit) as i64;
    let (days, second) = (seconds / 86_400, seconds % 86_400);
    // 1900 had no 29 February, but Excel's calendar has it, as day 60.
    let since_1970 = match days {
        days if since_1904 => days - 24_107,
        days if days < 60 => days - 25_568,
        days => days - 25_569,
    };
    let (year, month, day) = match days {
        60 if !since_1904 => (1900, 2, 29),
        0 if !since_1904 => (1900, 1, 0),
        _ => civil_from_days(since_1970),
    };
    let weekday = (since_1970 + 4).rem_euclid(7) as usize;
    let (hour, minute) = (second / 3600, second / 60 % 60);
    let half = section
        .tokens
        .iter()
        .any(|token| matches!(token, Token::HalfDay(_)));

    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let two = |out: &mut String, number: i64, len: usize| {
        _ = write!(out, "{number:0>width$}", width = len.min(2));
    };
    for token in &section.tokens {
        match token {
            Token::Text(text) => out.push_str(text),
            Token::Year(1..=2) => two(&mut out, year % 100, 2),
            Token::Year(_) => _ = write!(out, "{year:04}"),
            Token::Month(len @ 1..=2) => two(&mut out, month.into(), *len),
            Token::Month(len) => {
                let name = MONTHS[month.saturating_sub(1) as usize % 12];
                out.push_str(match len {
                    3 => &name[..3],
                    5 => &name[..1],
                    _ => name,
                });
            }
            Token::Day(len @ 1..=2) => two(&mut out, day.into(), *len),
            Token::Day(len) => out.push_str(if *len == 3 {
                &DAYS[weekday][..3]
            } else {
                DAYS[weekday]
            }),
            Token::Hour(len) => {
                let shown = if half { (hour + 11) % 12 + 1 } else { hour };
                two(&mut out, shown, *len);
            }
            Token::Minute(len) => two(&mut out, minute, *len),
            Token::Second(len) => two(&mut out, second % 60, *len),
            Token::Fraction(digits) => {
                let digits = *digits;
                let shown = format!("{rest:0>width$}", width = digits.min(3));
                _ = write!(out, "{}{shown:0<digits$}", region.decimal);
            }
            Token::HalfDay(long) => out.push_str(match (hour < 12, long) {
                (true, true) => "AM",
                (false, true) => "PM",
                (true, false) => "A",
                (false, false) => "P",
            }),
            Token::Elapsed(unit, len) => {
                let count = match unit {
                    'h' => seconds / 3600,
                    'm' => seconds / 60,
                    _ => seconds,
                };
                _ = write!(out, "{count:0>width$}", width = *len);
            }
            Token::Point => out.push('.'),
            Token::Digit(_) | Token::Exponent(_) | Token::Content => {}
        }
    }
    out.trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region() -> Region {
        Region {
            decimal: ".".into(),
            group: ",".into(),
            date: "m/d/yyyy".into(),
        }
    }

    #[test]
    fn numbers() {
        for (code, value, text) in [
            ("General", 1292265.36, "1292265.36"),
            ("General", 0.1 + 0.2, "0.3"),
            ("General", -5.0, "-5"),
            ("General", 1.0 / 3.0, "0.3333333333"),
            ("General", 123456789012.0, "123456789012"),
            ("General", 1.5e20, "1.5E+20"),
            ("General", 0.00000123, "1.23E-06"),
            ("0", 2.5, "3"),
            ("0.00", 1.005, "1.01"),
            ("0.00", -0.001, "0.00"),
            ("#,##0", 1234567.0, "1,234,567"),
            ("#,##0.00", 1292265.36, "1,292,265.36"),
            ("#,##0.00", -12.0, "-12.00"),
            ("#,##0", 0.0, "0"),
            ("#.##", 0.5, ".5"),
            ("0.0#", 1.5, "1.5"),
            ("0.0#", 1.256, "1.26"),
            ("0%", 0.256, "26%"),
            ("0.0%", -0.5, "-50.0%"),
            ("#,##0,", 1234567.0, "1,235"),
            ("0.0,,\"M\"", 1234567.0, "1.2M"),
            ("00000", 42.0, "00042"),
            ("000-00-0000", 123456789.0, "123-45-6789"),
            ("(000) 000-0000", 5551234567.0, "(555) 123-4567"),
            ("0.00E+00", 12345.0, "1.23E+04"),
            ("0.00E+00", 0.00012, "1.20E-04"),
            ("##0.0E+0", 12345.0, "12.3E+3"),
            ("[$€-407] #,##0.00", 5.0, "€ 5.00"),
            ("#,##0.00 [$₪-40D]", -5.5, "-5.50 ₪"),
            ("\"$\"#,##0_);[Red](\"$\"#,##0)", -1234.0, "($1,234)"),
            ("\"$\"#,##0_);[Red](\"$\"#,##0)", 1234.0, "$1,234"),
            (
                "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
                0.0,
                "-",
            ),
            (
                "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
                -7.5,
                "(7.50)",
            ),
            ("0;-0;;@", 0.0, ""),
            ("[>=1000]#,##0,\"K\";0", 25000.0, "25K"),
            ("[>=1000]#,##0,\"K\";0", 25.0, "25"),
            ("0\\;0", 12.0, "1;2"),
            ("General\" pcs\"", 3.0, "3 pcs"),
            ("", 3.0, ""),
        ] {
            let format = NumberFormat::new(code, &region());
            assert_eq!(
                format.number(value, false, &region()),
                text,
                "{code} of {value}"
            );
        }
        let format = NumberFormat::new("0;0;0;\"<\"@\">\"", &region());
        assert_eq!(format.text("a"), "<a>");
        assert_eq!(NumberFormat::new("@", &region()).text("a"), "a");
    }

    #[test]
    fn dates() {
        for (code, value, text) in [
            ("mm-dd-yy", 45943.0, "10/13/2025"),
            ("yyyy-mm-dd", 45943.541, "2025-10-13"),
            ("d-mmm-yy", 45943.0, "13-Oct-25"),
            ("dddd, mmmm d, yyyy", 45943.0, "Monday, October 13, 2025"),
            ("h:mm AM/PM", 45943.541, "12:59 PM"),
            ("h:mm AM/PM", 0.0, "12:00 AM"),
            ("hh:mm:ss", 45943.541, "12:59:02"),
            ("mm:ss.00", 45943.541, "59:02.40"),
            ("m/d/yy h:mm", 45943.541, "10/13/25 12:59"),
            ("[h]:mm:ss", 1.5, "36:00:00"),
            ("[mm]:ss", 0.05, "72:00"),
            ("[h]:mm", -0.25, "-6:00"),
            ("h:mm", 0.999999, "0:00"),
            ("dd/mm/yyyy", 60.0, "29/02/1900"),
            ("dd/mm/yyyy", 59.0, "28/02/1900"),
            ("dd/mm/yyyy", 61.0, "01/03/1900"),
            ("dd.mm.yyyy", -1.0, "#######"),
            ("[$-409]d\\ mmm\\ yyyy;@", 45943.0, "13 Oct 2025"),
        ] {
            let format = NumberFormat::new(code, &region());
            assert_eq!(
                format.number(value, false, &region()),
                text,
                "{code} of {value}"
            );
        }
        let format = NumberFormat::new("yyyy-mm-dd", &region());
        assert_eq!(format.number(44481.0, true, &region()), "2025-10-13");
    }

    #[test]
    fn regions() {
        for (example, code) in [
            ("2/5/2003", "m/d/yyyy"),
            ("05.02.2003", "dd.mm.yyyy"),
            ("2003-02-06", "yyyy-mm-dd"),
            ("05/02/03", "dd/mm/yy"),
            ("5-Feb-2003", "d-mmm-yyyy"),
            ("", "yyyy-mm-dd"),
        ] {
            assert_eq!(date_format(example), code);
        }
        let region = Region::new(&*bex_platform::Services::new().format);
        assert_eq!((&*region.decimal, &*region.group), (".", ","));
        let german = Region {
            decimal: ",".into(),
            group: ".".into(),
            date: "dd.mm.yyyy".into(),
        };
        let format = NumberFormat::new("#,##0.00", &german);
        assert_eq!(format.number(1234.5, false, &german), "1.234,50");
        let format = NumberFormat::new("mm-dd-yy", &german);
        assert_eq!(format.number(45943.0, false, &german), "13.10.2025");
    }

    #[test]
    fn nonsense_does_no_harm() {
        for code in [
            "[", "\"", "\\", "_", "*", "[h", "E+", "0E+", ";;;;;", "@@", "é0é", "[$", "0.0.0",
            "gene", "a/", "%%%%0", "s.000000",
        ] {
            let format = NumberFormat::new(code, &region());
            for value in [0.0, -1.5, 1e300, f64::NAN, f64::INFINITY, 45943.5] {
                format.number(value, false, &region());
            }
        }
    }
}
