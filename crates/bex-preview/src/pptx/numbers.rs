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

/// A chart value in one of Excel's number formats. Covers what charts use: decimals, thousands, percent, scaling by
/// a trailing comma, text around the number, and separate forms for negative numbers and zero. Dates are the
/// caller's business.
pub fn format(value: f64, code: &str) -> String {
    let mut sections = code.split(';');
    let first = sections.next().unwrap_or("");
    let (code, value, minus) = match (sections.next(), sections.next()) {
        (Some(negative), _) if value < 0.0 => (negative, -value, false),
        (_, Some(zero)) if value == 0.0 => (zero, value, false),
        _ => (first, value.abs(), value < 0.0),
    };
    let sign = if minus { "-" } else { "" };
    if code.is_empty() || code.eq_ignore_ascii_case("General") {
        return format!("{sign}{}", general(value));
    }

    // Split into what stands before the digits, the digits, and what stands after.
    let (mut before, mut digits, mut after) = (String::new(), String::new(), String::new());
    let mut percent = false;
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        let in_digits = !digits.is_empty() && after.is_empty();
        let text = if digits.is_empty() {
            &mut before
        } else {
            &mut after
        };
        match c {
            '0' | '#' | '?' => digits.push(c),
            '.' | ',' if in_digits => digits.push(c),
            '"' => text.extend(chars.by_ref().take_while(|c| *c != '"')),
            '\\' => text.extend(chars.next()),
            // Room for a character as wide as the next one.
            '_' => _ = chars.next(),
            '*' => _ = chars.next(),
            '[' => {
                // A colour or condition, or a currency as [$€-407].
                let inside: String = chars.by_ref().take_while(|c| *c != ']').collect();
                if let Some(currency) = inside.strip_prefix('$') {
                    text.push_str(currency.split('-').next().unwrap_or(""));
                }
            }
            '%' => {
                percent = true;
                text.push('%');
            }
            c => text.push(c),
        }
    }
    if digits.is_empty() {
        return format!("{sign}{before}");
    }
    let mut value = if percent { value * 100.0 } else { value };
    while let Some(shorter) = digits.strip_suffix(',') {
        digits = shorter.to_owned();
        value /= 1000.0;
    }
    let (whole, decimals) = digits.split_once('.').unwrap_or((&digits, ""));
    let mut text = format!("{value:.*}", decimals.len().min(15));
    // Digits written as # disappear when they are 0.
    let optional = decimals.len() - decimals.trim_end_matches('#').len();
    for _ in 0..optional {
        if text.ends_with('0') {
            text.pop();
        }
    }
    let text = text.trim_end_matches('.');
    let (int, fraction) = text.split_once('.').unwrap_or((text, ""));
    let least = whole.chars().filter(|c| *c == '0').count();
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
    let sign = if is_zero { "" } else { sign };
    format!("{sign}{before}{int}{point}{fraction}{after}")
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

/// A date serial as Excel counts them, days since 1899-12-30, in the few shapes chart axes use.
pub fn date(serial: f64, code: &str) -> String {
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
    // Days to a civil date, after Howard Hinnant's algorithm.
    let days = serial.floor() as i64 - 25_569 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);

    let mut out = String::new();
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        let mut run = 1;
        while matches!(c.to_ascii_lowercase(), 'y' | 'm' | 'd') && chars.peek() == Some(&c) {
            chars.next();
            run += 1;
        }
        let name = MONTHS[(month - 1).clamp(0, 11) as usize];
        match (c.to_ascii_lowercase(), run) {
            ('y', 1..=2) => out.push_str(&format!("{:02}", year.rem_euclid(100))),
            ('y', _) => out.push_str(&year.to_string()),
            ('m', 1) => out.push_str(&month.to_string()),
            ('m', 2) => out.push_str(&format!("{month:02}")),
            ('m', 3) => out.push_str(&name[..3]),
            ('m', _) => out.push_str(name),
            ('d', 1) => out.push_str(&day.to_string()),
            ('d', 2) => out.push_str(&format!("{day:02}")),
            ('[', _) => _ = chars.by_ref().find(|c| *c == ']'),
            (';', _) => break,
            ('\\' | '"' | '@', _) => {}
            _ => out.push(c),
        }
    }
    out
}

/// Whether a number format shows dates.
pub fn is_date(code: &str) -> bool {
    let mut quoted = false;
    code.chars().any(|c| {
        quoted ^= c == '"';
        !quoted && matches!(c.to_ascii_lowercase(), 'y' | 'd')
    }) || matches!(code, "mmm" | "mmmm" | "MMM" | "MMMM")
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
    fn dates() {
        assert_eq!(date(45_658.0, "yyyy-mm-dd"), "2025-01-01");
        assert_eq!(date(46_022.0, "mmm-yy"), "Dec-25");
        assert_eq!(date(45_351.0, "d mmmm"), "29 February");
        assert!(is_date("m/d/yyyy") && !is_date("0.0") && !is_date("0\"d\""));
    }
}
