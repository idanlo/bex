//! Colours for PowerShell. The grammar that others use needs a regex engine written in C, so this is a small scanner
//! of our own: comments, strings, variables, keywords and commands.

use std::ops::Range;

use super::colour::Spans;
use crate::model::Tone;

/// What the start of a line is still inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Inside {
    #[default]
    Nothing,
    Comment,
    /// `@' ... '@` or `@" ... "@`, by its quote.
    HereString(u8),
}

const KEYWORDS: &[&str] = &[
    "begin",
    "break",
    "catch",
    "class",
    "continue",
    "data",
    "do",
    "dynamicparam",
    "else",
    "elseif",
    "end",
    "enum",
    "exit",
    "filter",
    "finally",
    "for",
    "foreach",
    "function",
    "if",
    "in",
    "param",
    "process",
    "return",
    "switch",
    "throw",
    "trap",
    "try",
    "until",
    "using",
    "while",
];

/// Colours one line, and returns what the next one starts in.
pub fn line(text: &str, mut inside: Inside) -> (Spans, Inside) {
    let mut spans = Spans::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    let mut add = |range: Range<usize>, tone| {
        if !range.is_empty() {
            spans.push((range.start as u32..range.end as u32, tone));
        }
    };
    let find = |from: usize, what: &str| {
        text.get(from..)
            .and_then(|t| t.find(what))
            .map(|i| from + i)
    };
    while at < bytes.len() {
        let start = at;
        match inside {
            Inside::Comment => {
                at = find(at, "#>").map_or(bytes.len(), |end| {
                    inside = Inside::Nothing;
                    end + 2
                });
                add(start..at, Tone::Comment);
                continue;
            }
            Inside::HereString(quote) => {
                // It ends only at the start of a line.
                let ends = at == 0 && bytes.starts_with(&[quote, b'@']);
                at = if ends { 2 } else { bytes.len() };
                if ends {
                    inside = Inside::Nothing;
                }
                add(start..at, Tone::String);
                continue;
            }
            Inside::Nothing => {}
        }
        let next = bytes.get(at + 1).copied().unwrap_or(0);
        let word = |from: usize, also: &[u8]| {
            let more =
                |b: &u8| b.is_ascii_alphanumeric() || *b >= 0x80 || *b == b'_' || also.contains(b);
            from + bytes[from..].iter().take_while(|b| more(b)).count()
        };
        match bytes[at] {
            b'<' if next == b'#' => inside = Inside::Comment,
            b'#' => {
                add(at..bytes.len(), Tone::Comment);
                return (spans, inside);
            }
            b'@' if matches!(next, b'\'' | b'"') && text[at + 2..].trim().is_empty() => {
                add(at..bytes.len(), Tone::String);
                return (spans, Inside::HereString(next));
            }
            quote @ (b'\'' | b'"') => {
                at += 1;
                while at < bytes.len() && bytes[at] != quote {
                    // A backtick quotes the next letter, but only in double quotes.
                    at += if quote == b'"' && bytes[at] == b'`' {
                        2
                    } else {
                        1
                    };
                }
                at = (at + 1).min(bytes.len());
                while !text.is_char_boundary(at) {
                    at += 1;
                }
                add(start..at, Tone::String);
            }
            b'$' => {
                at = if next == b'{' {
                    find(at, "}").map_or(bytes.len(), |end| end + 1)
                } else {
                    word(at + 1, b":?")
                };
                let name = text.get(start + 1..at).unwrap_or("");
                let fixed = ["true", "false", "null"];
                let fixed = fixed.iter().any(|f| f.eq_ignore_ascii_case(name));
                add(
                    start..at,
                    if fixed {
                        Tone::Constant
                    } else {
                        Tone::Attribute
                    },
                );
                at = at.max(start + 1);
            }
            b'[' if next.is_ascii_alphabetic() => {
                at = word(at + 1, b".,[]");
                add(start..at, Tone::Type);
            }
            b'-' if next.is_ascii_alphabetic() => {
                at = word(at + 1, b"");
                add(start..at, Tone::Attribute);
            }
            b'0'..=b'9' => {
                at = word(at, b".");
                add(start..at, Tone::Number);
            }
            b if b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 => {
                at = word(at, b"-");
                let name = &text[start..at];
                let member = start > 0 && matches!(bytes[start - 1], b'.' | b':');
                if !member && KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(name)) {
                    add(start..at, Tone::Keyword);
                } else if name.trim_matches('-').contains('-') || bytes.get(at) == Some(&b'(') {
                    add(start..at, Tone::Function);
                }
            }
            b if b.is_ascii_punctuation() => {
                at += 1;
                add(start..at, Tone::Punctuation);
            }
            _ => at += 1,
        }
    }
    (spans, inside)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str, inside: Inside) -> (Vec<(&str, Tone)>, Inside) {
        let (spans, inside) = line(text, inside);
        let part = |(r, t): (Range<u32>, Tone)| (&text[r.start as usize..r.end as usize], t);
        let spans = spans.into_iter().map(part);
        (spans.filter(|s| s.1 != Tone::Punctuation).collect(), inside)
    }

    #[test]
    fn a_script() {
        use Tone::*;
        let text = "if ($a -eq 'x') { Get-ChildItem \"$b `\" c\" -Path C:\\ } # done";
        assert_eq!(
            show(text, Inside::Nothing).0,
            [
                ("if", Keyword),
                ("$a", Attribute),
                ("-eq", Attribute),
                ("'x'", String),
                ("Get-ChildItem", Function),
                ("\"$b `\" c\"", String),
                ("-Path", Attribute),
                ("# done", Comment),
            ]
        );
        let (_, inside) = show("$text = @\"", Inside::Nothing);
        assert_eq!(inside, Inside::HereString(b'"'));
        assert_eq!(
            show("if (1) \"@", inside),
            (vec![("if (1) \"@", String)], inside)
        );
        assert_eq!(
            show("\"@", inside),
            (vec![("\"@", String)], Inside::Nothing)
        );
        let (_, inside) = show("[int]$n = 5 <# one", Inside::Nothing);
        assert_eq!(inside, Inside::Comment);
        assert_eq!(
            show("two #> return $true", inside).0,
            [
                ("two #>", Comment),
                ("return", Keyword),
                ("$true", Constant)
            ]
        );
    }

    #[test]
    fn odd_ends() {
        for text in ["\"`", "$", "${a", "[", "@'", "\"`א", "-", "'א", "א-ב", "$א"] {
            for inside in [Inside::Nothing, Inside::Comment, Inside::HereString(b'\'')] {
                for (range, _) in line(text, inside).0 {
                    assert!(
                        text.get(range.start as usize..range.end as usize).is_some(),
                        "{text}"
                    );
                }
            }
        }
    }
}
