//! Numbers as text: list numbering, and the number formats of chart labels.

/// What a numbered list shows for its `n`-th item in one of PowerPoint's schemes.
pub fn auto(scheme: &str, n: u32) -> String {
    let (style, around) = ["Period", "ParenBoth", "ParenR", "Plain", "Minus"]
        .into_iter()
        .find_map(|end| Some((scheme.strip_suffix(end)?, end)))
        .unwrap_or((scheme, "Plain"));
    let number = match style {
        "alphaLc" => letters(n, 'a'),
        "alphaUc" => letters(n, 'A'),
        "romanLc" => roman(n).to_lowercase(),
        "romanUc" => roman(n),
        "hebrew2" => hebrew(n),
        "circleNum" | "circleNumDb" | "circleNumWdWhite" if (1..=20).contains(&n) => {
            char::from_u32(0x2460 + n - 1).map_or_else(|| n.to_string(), String::from)
        }
        "circleNumWdBlack" if (1..=10).contains(&n) => {
            char::from_u32(0x2776 + n - 1).map_or_else(|| n.to_string(), String::from)
        }
        _ => n.to_string(),
    };
    match around {
        "Period" => format!("{number}."),
        "ParenR" => format!("{number})"),
        "ParenBoth" => format!("({number})"),
        "Minus" => format!("{number}-"),
        _ => number,
    }
}

/// a to z, then aa, bb and so on, as PowerPoint counts.
fn letters(n: u32, first: char) -> String {
    let index = n.max(1) - 1;
    let letter = char::from_u32(first as u32 + index % 26).unwrap_or(first);
    letter.to_string().repeat((index / 26 + 1).min(20) as usize)
}

fn roman(n: u32) -> String {
    let mut left = n.min(3999);
    let mut out = String::new();
    for (value, digits) in [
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
    ] {
        while left >= value {
            out.push_str(digits);
            left -= value;
        }
    }
    out
}

/// Hebrew letters as numbers. 15 and 16 avoid spelling the divine name.
fn hebrew(n: u32) -> String {
    let mut left = n.clamp(1, 499);
    let mut out = String::new();
    for (value, letter) in [
        (400, '\u{5EA}'),
        (300, '\u{5E9}'),
        (200, '\u{5E8}'),
        (100, '\u{5E7}'),
    ] {
        if left >= value {
            out.push(letter);
            left -= value;
        }
    }
    match left {
        15 => out.push_str("\u{5D8}\u{5D5}"),
        16 => out.push_str("\u{5D8}\u{5D6}"),
        _ => {
            const TENS: [&str; 10] = [
                "", "\u{5D9}", "\u{5DB}", "\u{5DC}", "\u{5DE}", "\u{5E0}", "\u{5E1}", "\u{5E2}",
                "\u{5E4}", "\u{5E6}",
            ];
            out.push_str(TENS[(left / 10) as usize % 10]);
            if !left.is_multiple_of(10) {
                out.extend(char::from_u32(0x5D0 + left % 10 - 1));
            }
        }
    }
    out
}

/// Longer formats than this do not come from Excel, which allows no more.
const LONGEST_CODE: usize = 255;
/// More places than this in front of a number are not filled with zeros.
const MOST_ZEROS: usize = 30;

/// One piece of a number format.
#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// Shown as it is: quoted, escaped, or a currency from `[$₪-40D]`.
    Text(String),
    /// Any other `[...]`: a colour, a condition, or `[h]` for hours that go on past midnight.
    Bracket(String),
    General,
    /// `AM/PM`, or `A/P` if false.
    HalfDay(bool),
    /// A character that means something, or stands for itself.
    Code(char),
}

/// A chart value in one of Excel's number formats. Covers what charts use: decimals, thousands, percent, scaling by
/// a trailing comma, powers of ten, dates, times, text around the number, and separate forms for negative numbers,
/// for zero and under conditions.
pub fn format(value: f64, code: &str) -> String {
    let sections = sections(code);
    let (section, minus) = choose(&sections, value);
    let value = value.abs();
    let (text, is_zero) = if is_date(section) {
        (date(value, section), false)
    } else {
        number(value, section)
    };
    // -0.01 without decimals is 0, not -0.
    let sign = if minus && !is_zero { "-" } else { "" };
    format!("{sign}{text}")
}

/// Splits a format into the sections between its semicolons.
fn sections(code: &str) -> Vec<Vec<Token>> {
    let code: String = code.chars().take(LONGEST_CODE).collect();
    if code.is_empty() {
        return vec![vec![Token::General]];
    }
    let mut sections = vec![Vec::new()];
    let mut rest = code.as_str();
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        let starts = |word: &str| {
            let start = rest.get(..word.len());
            start.is_some_and(|start| start.eq_ignore_ascii_case(word))
        };
        let until = |end: char| after.split_once(end).unwrap_or((after, ""));
        let (token, next) = match c {
            ';' => {
                sections.push(Vec::new());
                rest = after;
                continue;
            }
            '"' => {
                let (text, next) = until('"');
                (Some(Token::Text(text.into())), next)
            }
            '\\' | '_' | '*' => {
                let mut chars = after.chars();
                // Behind `_` and `*` is a character to leave room for or to fill with, which charts do not do.
                let text = chars.next().filter(|_| c == '\\');
                (text.map(|text| Token::Text(text.into())), chars.as_str())
            }
            '[' => {
                let (inside, next) = until(']');
                let token = match inside.strip_prefix('$') {
                    Some(currency) => Token::Text(currency.split('-').next().unwrap_or("").into()),
                    None => Token::Bracket(inside.to_ascii_lowercase()),
                };
                (Some(token), next)
            }
            '@' => (Some(Token::General), after),
            _ if starts("general") => (Some(Token::General), &rest["general".len()..]),
            _ if starts("am/pm") => (Some(Token::HalfDay(true)), &rest["am/pm".len()..]),
            _ if starts("a/p") => (Some(Token::HalfDay(false)), &rest["a/p".len()..]),
            c => (Some(Token::Code(c)), after),
        };
        rest = next;
        if let Some(section) = sections.last_mut() {
            section.extend(token);
        }
    }
    sections
}

/// The section that applies to a value, and whether the value still needs its minus sign.
fn choose(sections: &[Vec<Token>], value: f64) -> (&[Token], bool) {
    let minus = value < 0.0;
    let limits: Vec<_> = sections.iter().map(|section| condition(section)).collect();
    if limits.iter().any(Option::is_some) {
        for (section, limit) in sections.iter().zip(limits) {
            let Some((comparison, limit)) = limit else {
                return (section, minus);
            };
            let applies = match comparison {
                "<" => value < limit,
                "<=" => value <= limit,
                ">" => value > limit,
                ">=" => value >= limit,
                "=" => value == limit,
                "<>" => value != limit,
                _ => false,
            };
            if applies {
                // A section for negative numbers writes the sign itself, if it wants one.
                let only_negative = matches!(comparison, "<" | "<=") && limit <= 0.0;
                return (section, minus && !only_negative);
            }
        }
        return (&[Token::General], minus);
    }
    match sections {
        [_, negative, ..] if minus => (negative, false),
        [_, _, zero, ..] if value == 0.0 => (zero, false),
        [first, ..] => (first, minus),
        [] => (&[Token::General], minus),
    }
}

/// `[>=1000]` as `>=` and 1000.
fn condition(section: &[Token]) -> Option<(&str, f64)> {
    section.iter().find_map(|token| {
        let Token::Bracket(text) = token else {
            return None;
        };
        let limit = text.trim_start_matches(['<', '>', '=']);
        let comparison = &text[..text.len() - limit.len()];
        if comparison.is_empty() {
            return None;
        }
        Some((comparison, limit.trim().parse().ok()?))
    })
}

/// Rounds the way people do and Excel does: halves up, also those that binary numbers only come close to, like 1.005.
fn rounded(value: f64, places: usize) -> String {
    // Beyond this size the nudge would reach the digits before the point.
    let nudge = if value < 1e12 {
        value * 4.0 * f64::EPSILON
    } else {
        0.0
    };
    format!("{:.places$}", value + nudge)
}

fn is_place(token: Option<&Token>) -> bool {
    matches!(token, Some(Token::Code('0' | '#' | '?')))
}

/// Writes a positive number, and says whether all of its digits came out as 0.
fn number(value: f64, section: &[Token]) -> (String, bool) {
    // Split into what stands before the digits, the digits, and what stands after.
    let (mut before, mut digits, mut after) = (String::new(), String::new(), String::new());
    let mut percent = false;
    // Whether a positive power shows its sign, and how many digits a power has at least.
    let mut power: Option<(bool, usize)> = None;
    let mut at = 0;
    while let Some(token) = section.get(at) {
        at += 1;
        let next = section.get(at);
        let in_digits = !digits.is_empty() && after.is_empty() && power.is_none();
        let text = if digits.is_empty() {
            &mut before
        } else {
            &mut after
        };
        match token {
            Token::Text(words) => text.push_str(words),
            Token::Bracket(_) | Token::HalfDay(_) => {}
            Token::General => text.push_str(&general(value)),
            Token::Code(c @ ('0' | '#' | '?')) => digits.push(*c),
            Token::Code('.') if in_digits || (digits.is_empty() && is_place(next)) => {
                digits.push('.');
            }
            Token::Code(',') if in_digits => digits.push(','),
            // Halves and quarters are written as decimals.
            Token::Code('/') if digits.contains('?') => return (general(value), false),
            Token::Code('E' | 'e')
                if in_digits
                    && matches!(next, Some(Token::Code('+' | '-')))
                    && is_place(section.get(at + 1)) =>
            {
                let places = section[at + 1..]
                    .iter()
                    .take_while(|token| is_place(Some(token)))
                    .count();
                power = Some((next == Some(&Token::Code('+')), places));
                at += 1 + places;
            }
            Token::Code('%') => {
                percent = true;
                text.push('%');
            }
            Token::Code(c) => text.push(*c),
        }
    }
    if digits.is_empty() {
        return (before, false);
    }
    let mut value = if percent { value * 100.0 } else { value };
    while let Some(shorter) = digits.strip_suffix(',') {
        digits = shorter.to_owned();
        value /= 1000.0;
    }
    let (whole, decimals) = digits.split_once('.').unwrap_or((&digits, ""));
    let places = decimals.len().min(15);
    let mut raised = String::new();
    if let Some((plus, least)) = power {
        // With several places before the point, powers go up in steps of as many.
        let step = whole.chars().filter(|c| *c != ',').count().clamp(1, 9) as i32;
        let mut exponent = if value > 0.0 {
            (value.log10().floor() as i32).div_euclid(step) * step
        } else {
            0
        };
        let part = |exponent: i32| value / 10f64.powi(exponent);
        // 9.996 with two decimals is 10.00, which is written as 1.00 of the next power.
        let shown = rounded(part(exponent), places).parse::<f64>();
        if shown.is_ok_and(|shown| shown >= 10f64.powi(step)) {
            exponent += step;
        }
        value = part(exponent);
        let sign = match exponent < 0 {
            true => "-",
            false if plus => "+",
            false => "",
        };
        let least = least.min(MOST_ZEROS);
        raised = format!("E{sign}{:0>least$}", exponent.abs());
    }
    let mut text = rounded(value, places);
    // Digits written as # disappear when they are 0.
    let optional = decimals.len() - decimals.trim_end_matches('#').len();
    for _ in 0..optional {
        if text.ends_with('0') {
            text.pop();
        }
    }
    let text = text.trim_end_matches('.');
    let (int, fraction) = text.split_once('.').unwrap_or((text, ""));
    let least = whole.chars().filter(|c| *c == '0').count().min(MOST_ZEROS);
    let int = if int == "0" && least == 0 { "" } else { int };
    let mut int = format!("{int:0>least$}");
    if whole.contains(',') {
        int = grouped(&int);
    }
    let point = if fraction.is_empty() { "" } else { "." };
    let is_zero = int
        .chars()
        .chain(fraction.chars())
        .all(|c| !matches!(c, '1'..='9'));
    let text = format!("{before}{int}{point}{fraction}{raised}{after}");
    (text, is_zero)
}

fn grouped(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() * 4 / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Up to ten significant digits, without trailing zeros.
fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let magnitude = value.abs().log10().floor() as i32;
    if !(-5..11).contains(&magnitude) {
        return format!("{value:.2E}")
            .replace('E', "E+")
            .replace("E+-", "E-");
    }
    let text = format!("{value:.*}", (9 - magnitude).clamp(0, 12) as usize);
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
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
/// The first day of 1970 was a Thursday.
const WEEKDAYS: [&str; 7] = [
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
];

/// Whether `[...]` counts hours, minutes or seconds past the point where a clock starts over.
fn is_elapsed(inside: &str) -> bool {
    ['h', 'm', 's']
        .iter()
        .any(|unit| !inside.is_empty() && inside.chars().all(|c| c == *unit))
}

/// Whether a section shows a date or a time: whether one of their letters comes before any digit.
fn is_date(section: &[Token]) -> bool {
    let found = section.iter().find_map(|token| match token {
        Token::Code('0' | '#' | '?') | Token::General => Some(false),
        Token::Code(c) if "ymdhsYMDHS".contains(*c) => Some(true),
        Token::Bracket(inside) if is_elapsed(inside) => Some(true),
        _ => None,
    });
    found.unwrap_or(false)
}

/// Writes a serial as Excel counts them: days since 1899-12-30, and the time as a part of a day.
fn date(serial: f64, section: &[Token]) -> String {
    const DAY: i64 = 86_400;
    let with_parts = section
        .windows(2)
        .any(|pair| pair == [Token::Code('.'), Token::Code('0')]);
    // The last day Excel knows is in the year 9999. Rounded, because ten o'clock is not exact as a part of a day.
    let parts = (serial.clamp(0.0, 2_958_465.999) * DAY as f64 * 1000.0).round() as i64;
    let parts = if with_parts {
        parts
    } else {
        (parts + 500) / 1000 * 1000
    };
    let seconds = parts / 1000;
    // Excel believes in a 29 February 1900. Days before it are one off.
    let days = seconds / DAY + i64::from(seconds / DAY < 60);

    // Days to a civil date, after Howard Hinnant's algorithm.
    let epoch = days - 25_569;
    let shifted = epoch + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let month_name = MONTHS[(month - 1).clamp(0, 11) as usize];
    let weekday = WEEKDAYS[epoch.rem_euclid(7) as usize];

    let hour = seconds / 3600 % 24;
    let half_days = section
        .iter()
        .any(|token| matches!(token, Token::HalfDay(_)));
    let shown_hour = match hour % 12 {
        _ if !half_days => hour,
        0 => 12,
        hour => hour,
    };

    // A run of one letter is one field. `unit` is the letter of the field at a place, if there is one.
    let unit = |at: usize| match section.get(at)? {
        Token::Code(c) if "ymdhsYMDHS".contains(*c) => Some(c.to_ascii_lowercase()),
        Token::Bracket(inside) if is_elapsed(inside) => inside.chars().next(),
        _ => None,
    };
    let mut before = None;
    let mut out = String::new();
    let mut at = 0;
    while let Some(token) = section.get(at) {
        let Some(field) = unit(at) else {
            match token {
                Token::Text(words) => out.push_str(words),
                Token::HalfDay(long) => {
                    out.push(if hour < 12 { 'A' } else { 'P' });
                    out.push_str(if *long { "M" } else { "" });
                }
                // Parts of a second.
                Token::Code('.')
                    if before == Some('s') && section.get(at + 1) == Some(&Token::Code('0')) =>
                {
                    let places = section[at + 1..]
                        .iter()
                        .take_while(|token| **token == Token::Code('0'))
                        .count();
                    let digits = format!("{:03}", parts % 1000);
                    out.push('.');
                    out.push_str(&digits[..places.min(3)]);
                    at += places;
                }
                Token::Code(c) => out.push(*c),
                Token::Bracket(_) | Token::General => {}
            }
            at += 1;
            continue;
        };
        if let Token::Bracket(inside) = token {
            let count = match field {
                'h' => seconds / 3600,
                'm' => seconds / 60,
                _ => seconds,
            };
            let least = inside.len().min(MOST_ZEROS);
            out.push_str(&format!("{count:0least$}"));
            before = Some(field);
            at += 1;
            continue;
        }
        let run = (at..)
            .take_while(|at| {
                matches!(section.get(*at), Some(Token::Code(_))) && unit(*at) == Some(field)
            })
            .count();
        at += run;
        // `m` is minutes after hours and before seconds, else months.
        let minutes = field == 'm'
            && run <= 2
            && (before == Some('h') || (at..section.len()).find_map(unit) == Some('s'));
        let value = match field {
            'y' if run <= 2 => format!("{:02}", year.rem_euclid(100)),
            'y' => year.to_string(),
            'm' if minutes && run == 1 => (seconds / 60 % 60).to_string(),
            'm' if minutes => format!("{:02}", seconds / 60 % 60),
            'm' if run == 1 => month.to_string(),
            'm' if run == 2 => format!("{month:02}"),
            'm' if run == 3 => month_name[..3].to_owned(),
            'm' if run == 5 => month_name[..1].to_owned(),
            'm' => month_name.to_owned(),
            'd' if run == 1 => day.to_string(),
            'd' if run == 2 => format!("{day:02}"),
            'd' if run == 3 => weekday[..3].to_owned(),
            'd' => weekday.to_owned(),
            'h' if run == 1 => shown_hour.to_string(),
            'h' => format!("{shown_hour:02}"),
            _ if run == 1 => (seconds % 60).to_string(),
            _ => format!("{:02}", seconds % 60),
        };
        out.push_str(&value);
        before = Some(field);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_numbers() {
        assert_eq!(auto("arabicPeriod", 3), "3.");
        assert_eq!(auto("alphaLcParenR", 28), "bb)");
        assert_eq!(auto("alphaUcParenBoth", 2), "(B)");
        assert_eq!(auto("romanUcPeriod", 1994), "MCMXCIV.");
        assert_eq!(auto("romanLcParenR", 4), "iv)");
        assert_eq!(auto("hebrew2Minus", 15), "\u{5D8}\u{5D5}-");
        assert_eq!(auto("hebrew2Minus", 23), "\u{5DB}\u{5D2}-");
        assert_eq!(auto("circleNumDbPlain", 2), "\u{2461}");
        assert_eq!(auto("somethingNew", 7), "7");
    }

    #[test]
    fn values() {
        assert_eq!(format(8.3, "General"), "8.3");
        assert_eq!(format(0.1 + 0.2, "General"), "0.3");
        assert_eq!(format(-1_234_567.0, "General"), "-1234567");
        assert_eq!(format(1.5e14, "General"), "1.50E+14");
        assert_eq!(format(0.41, "0%"), "41%");
        assert_eq!(format(0.4149, "0.0%"), "41.5%");
        assert_eq!(format(1_234_567.891, "#,##0"), "1,234,568");
        assert_eq!(format(1_234.5, "#,##0.00"), "1,234.50");
        assert_eq!(format(2.5, "0.##"), "2.5");
        assert_eq!(format(2.0, "0.##"), "2");
        assert_eq!(format(1200.0, "\"$\"#,##0"), "$1,200");
        assert_eq!(format(1200.0, "[$€-407] #,##0"), "€ 1,200");
        assert_eq!(format(2_500_000.0, "0.0,,\"M\""), "2.5M");
        assert_eq!(format(-5.0, "#,##0_);(#,##0)"), "(5)");
        assert_eq!(format(0.0, "0;-0;\"none\""), "none");
        assert_eq!(format(-0.01, "0"), "0");
        assert_eq!(format(0.2, "#"), "");
    }

    #[test]
    fn signs_and_sections() {
        assert_eq!(format(-1200.0, "[$₪-40D] #,##0"), "-₪ 1,200");
        assert_eq!(format(2021.0, "#,##0;[Red]-#,##0"), "2,021");
        assert_eq!(format(2021.0, "0;[Red]-0"), "2021");
        assert_eq!(format(-7.0, "0;[Red]-0"), "-7");
        // Nothing between the semicolons hides the number.
        assert_eq!(format(0.0, "0;-0;;@"), "");
        assert_eq!(format(5.0, ";;;"), "");
        assert_eq!(format(3.0, "General\" kg\""), "3 kg");
        assert_eq!(format(3.0, "@"), "3");
        let short = "[>=1000000]0.0,,\"M\";[>=1000]0,\"K\";0";
        assert_eq!(format(2_500_000.0, short), "2.5M");
        assert_eq!(format(2_500.0, short), "3K");
        assert_eq!(format(25.0, short), "25");
        assert_eq!(format(-25.0, short), "-25");
        assert_eq!(format(-25.0, "[<0](0);0"), "(25)");
        assert_eq!(format(3.0, "[>5]0"), "3");
        assert_eq!(format(0.5, ".00"), ".50");
        assert_eq!(format(2.5, "# ?/?"), "2.5");
        assert_eq!(format(0.5, "0"), "1");
        assert_eq!(format(1.005, "0.00"), "1.01");
        assert_eq!(format(0.1, "0.000000000000000"), "0.100000000000000");
        assert_eq!(format(7.0, "0.0 \\d"), "7.0 d");
    }

    #[test]
    fn powers_of_ten() {
        assert_eq!(format(1_200_000.0, "0.00E+00"), "1.20E+06");
        assert_eq!(format(-0.000_34, "0.0E+00"), "-3.4E-04");
        assert_eq!(format(0.0, "0.00E+00"), "0.00E+00");
        assert_eq!(format(999.6, "0.00E+00"), "1.00E+03");
        assert_eq!(format(1500.0, "0E-0\" W\""), "2E3 W");
        assert_eq!(format(12_345.0, "##0.0E+0"), "12.3E+3");
        assert_eq!(format(999_960.0, "##0.0E+0"), "1.0E+6");
    }

    #[test]
    fn dates_and_times() {
        assert_eq!(format(45_658.0, "yyyy-mm-dd"), "2025-01-01");
        assert_eq!(format(46_022.0, "mmm-yy"), "Dec-25");
        assert_eq!(format(45_351.0, "d mmmm"), "29 February");
        assert_eq!(format(45_351.0, "ddd d.m.yyyy"), "Thu 29.2.2024");
        assert_eq!(format(1.0, "d/m/yyyy"), "1/1/1900");
        assert_eq!(
            format(46_023.0, "[$-409]mmmm\\ d\\,\\ yyyy;@"),
            "January 1, 2026"
        );
        assert_eq!(format(10.0 / 24.0, "h:mm"), "10:00");
        assert_eq!(format(46_023.0 + 0.75, "d/m/yy h:mm"), "1/1/26 18:00");
        assert_eq!(format(0.0, "h:mm AM/PM"), "12:00 AM");
        assert_eq!(format(0.5625, "hh:mm a/p"), "01:30 P");
        assert_eq!(format(1.5, "[h]:mm"), "36:00");
        assert_eq!(format(-0.0625, "[h]:mm"), "-1:30");
        assert_eq!(format(65.25 / 86_400.0, "mm:ss.00"), "01:05.25");
        assert_eq!(format(65.9 / 86_400.0, "[s]"), "66");
        let is_date = |code: &str| is_date(&sections(code)[0]);
        assert!(is_date("m/d/yyyy") && is_date("mmm") && is_date("[$-F400]h:mm:ss"));
        for code in [
            "0.0",
            "0\"d\"",
            "0;[Red]-0",
            "[$₪-40D] #,##0",
            "[$USD] 0",
            "General",
            "",
        ] {
            assert!(!is_date(code), "{code}");
        }
    }

    #[test]
    fn nothing_in_a_format_makes_it_crash() {
        let zeros = "0".repeat(70_000);
        let numbers = [0.0, -0.4, 1.0, 1e300, -1e300, 1e-310, f64::MAX, f64::NAN];
        for value in numbers {
            for code in [
                zeros.as_str(),
                "yyyy-mm-dd hh:mm:ss.000",
                "[h]:mm;[s]",
                "0.00E+00",
                "0E+0000000000000000000000000000000000000000",
                "#########################E+0",
                "0,,,,,,,,,,,,,,,%",
                "[",
                "[$",
                "[>",
                "\"",
                "\\",
                "0.0.0.0E+",
                "0000000000.0000000000000000000000000000",
                "שלום 0",
                "ש;;;;;;;",
            ] {
                assert!(format(value, code).len() < 2_000, "{code} {value}");
            }
        }
        assert_eq!(format(7.0, &zeros).len(), MOST_ZEROS);
    }
}
