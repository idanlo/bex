//! What each column of a table needs, so that the table can share out the width there is without breaking a number apart.
//!
//! Only whoever draws the table knows its letters. Measuring all words of a long table is too much for that thread, so
//! here the few that can be the widest are found, by about how wide letters are.

use std::{ops::Range, sync::Arc};

use crate::model::{Rich, RunStyle};

/// How many words of a column are kept to be measured. The guess is not exact, and words are often about as wide.
const WORDS: usize = 4;
/// Longer words may be broken. Nobody takes half of one for another word.
const LONG_WORD: usize = 20;
/// What is kept together of a word that may be broken.
const SOME_OF_A_WORD: usize = 10;
/// Something with a digit in it stays whole up to this length, and up to the second one if it is mostly digits.
const LONG_CODE: usize = 24;
const LONG_NUMBER: usize = 40;

/// One column of a table: see [`columns`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Column {
    /// Which part of the width it gets where there is enough: by how much is in it, so that a column of numbers does not
    /// get as much as one of sentences.
    pub weight: f32,
    /// The widest of what must not be broken: numbers, dates, invoice numbers and short words. The column has to be at
    /// least as wide as each of these.
    pub words: Vec<Word>,
}

/// Something that has to stay in one line.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Word {
    /// The word as it is formatted.
    pub text: Rich,
    /// It is in a header row.
    pub header: bool,
    /// About how wide it is, in hundredths of the size of the letters.
    guess: u32,
}

impl Column {
    /// What this holds in memory besides itself.
    pub(crate) fn byte_len(&self) -> usize {
        let word =
            |word: &Word| size_of::<Word>() + word.text.text.len() + size_of_val(&*word.text.runs);
        self.words.iter().map(word).sum()
    }
}

/// What the columns of a table need. The first `header_rows` rows are headers.
pub fn columns(rows: &[Vec<Rich>], header_rows: u8) -> Arc<[Column]> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let column = |column: usize| {
        let cells = || rows.iter().filter_map(move |row| row.get(column));
        let longest = cells()
            .take(60)
            .map(|cell| cell.text.chars().take(40).count());
        let mut words = Vec::new();
        for (row, cells) in rows.iter().enumerate() {
            if let Some(cell) = cells.get(column) {
                let header = row < usize::from(header_rows);
                unbroken(&cell.text, |part| keep(&mut words, cell, part, header));
            }
        }
        Column {
            weight: (longest.max().unwrap_or(1) as f32).max(4.),
            words,
        }
    };
    (0..count).map(column).collect()
}

/// Whether a text is one number, date or the like, of which a part could be taken for the whole.
pub fn is_number(text: &str) -> bool {
    let count = |is: fn(char) -> bool| text.chars().filter(|letter| is(*letter)).count();
    let digits = count(char::is_numeric);
    digits > 0 && text.chars().count() <= LONG_NUMBER && digits >= count(char::is_alphabetic)
}

/// Keeps a part of a cell if it is among the widest.
fn keep(words: &mut Vec<Word>, cell: &Rich, part: Range<usize>, header: bool) {
    let text = &cell.text[part.clone()];
    let guess = text.chars().map(width).sum::<u32>();
    // The widest are first. Bold letters and those of code are wider: up to a fifth.
    let last = words.get(WORDS - 1).map_or(0, |last| last.guess);
    if guess + guess / 5 <= last {
        return;
    }
    let from = cell
        .runs
        .partition_point(|(run, _)| run.end as usize <= part.start);
    let inside = |at: u32| (at as usize).clamp(part.start, part.end) - part.start;
    let runs: Vec<(Range<u32>, RunStyle)> = cell.runs[from..]
        .iter()
        .take_while(|(run, _)| (run.start as usize) < part.end)
        .map(|(run, style)| {
            let run = inside(run.start) as u32..inside(run.end) as u32;
            (run, style.clone())
        })
        .collect();
    let wide = header || runs.iter().any(|(_, style)| style.bold || style.code);
    let guess = if wide { guess + guess / 10 } else { guess };
    if guess <= last
        || words
            .iter()
            .any(|word| word.guess == guess && word.text.text == text)
    {
        return;
    }
    let at = words.partition_point(|word| word.guess >= guess);
    let text = Rich {
        text: text.to_owned(),
        runs,
        ..Rich::default()
    };
    let word = Word {
        text,
        header,
        guess,
    };
    words.insert(at, word);
    words.truncate(WORDS);
}

/// Finds the parts of a text that must not be broken.
fn unbroken(text: &str, mut found: impl FnMut(Range<usize>)) {
    let mut words = words(text).peekable();
    while let Some(mut word) = words.next() {
        // "1 234 567,89" is one number.
        while text[word.clone()].ends_with(|sign: char| sign.is_ascii_digit())
            && let Some(more) = words
                .next_if(|next| next.start == word.end + 1 && has_three_digits(&text[next.clone()]))
        {
            word.end = more.end;
        }
        let token = &text[word.clone()];
        let digits = token.chars().filter(|sign| sign.is_numeric()).count();
        let letters = token.chars().count();
        if digits > 0 && (letters <= LONG_CODE || letters <= LONG_NUMBER && digits * 2 >= letters) {
            found(word);
            continue;
        }
        // Lines may end inside of what is left, after these signs and between the letters of East Asia.
        let mut start = word.start;
        let mut part = |start: usize, end: usize| {
            let text = &text[start..end];
            let end = match text.char_indices().nth(LONG_WORD) {
                Some(_) => text
                    .char_indices()
                    .nth(SOME_OF_A_WORD)
                    .map_or(end, |(at, _)| start + at),
                None => end,
            };
            if start < end {
                found(start..end);
            }
        };
        for (at, sign) in token.char_indices() {
            let (at, after) = (word.start + at, word.start + at + sign.len_utf8());
            if sign >= '\u{2E80}' {
                part(start, at);
                part(at, after);
                start = after;
            } else if matches!(sign, '-' | '/' | '\u{2010}' | '\u{2013}' | '\u{2014}') {
                part(start, after);
                start = after;
            }
        }
        part(start, word.end);
    }
}

/// The parts of a text between spaces at which a line can end.
fn words(text: &str) -> impl Iterator<Item = Range<usize>> {
    let is_space =
        |sign: char| sign.is_whitespace() && !matches!(sign, '\u{A0}' | '\u{202F}' | '\u{2007}');
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + text[at..].find(|sign| !is_space(sign))?;
        at = text[start..]
            .find(is_space)
            .map_or(text.len(), |end| start + end);
        Some(start..at)
    })
}

/// Whether a word begins like the next three digits of a number: "567" or "567,89".
fn has_three_digits(word: &str) -> bool {
    let digits = word.bytes().take_while(u8::is_ascii_digit).count();
    digits == 3 && !word[3..].starts_with(char::is_alphabetic)
}

/// About how wide a letter is, in hundredths of the size of the letters.
fn width(letter: char) -> u32 {
    match letter {
        '0'..='9' => 54,
        ' ' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | 'i' | 'j' | 'l' | 'I' => 25,
        '-' | '(' | ')' | '/' | '\\' | 'f' | 'r' | 't' => 37,
        'M' | 'W' | 'm' | 'w' | '%' | '@' => 88,
        'A'..='Z' => 64,
        'a'..='z' => 53,
        // The points of Hebrew stand in its letters, and marks of direction are not seen.
        '\u{591}'..='\u{5BD}' | '\u{5BF}' | '\u{5C1}' | '\u{5C2}' | '\u{200B}'..='\u{200F}' => 0,
        '\u{2E80}'.. => 100,
        _ => 58,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<&str> {
        let mut all = Vec::new();
        unbroken(text, |part| all.push(&text[part]));
        all
    }

    fn rich(text: &str) -> Rich {
        Rich {
            text: text.to_owned(),
            ..Rich::default()
        }
    }

    #[test]
    fn numbers_dates_and_short_words_are_kept_whole() {
        for whole in [
            "98,765.43",
            "-75",
            "24/12/2026",
            "INV-2026-00417",
            "03-5551234",
            "\u{20AA}1,234.50",
            "1\u{A0}234\u{202F}567,89",
            "1 234 567,89",
            "IL620108000000099999999",
            "\u{5DC}\u{5EA}\u{5E9}\u{5DC}\u{5D5}\u{5DD}",
        ] {
            assert_eq!(found(whole), [whole]);
        }
        assert_eq!(
            found("paid\t12.5 on\n1 May 20"),
            ["paid", "12.5", "on", "1", "May", "20"]
        );
        assert_eq!(found("forty-five and/or"), ["forty-", "five", "and/", "or"]);
        assert_eq!(found("12 1234 5"), ["12", "1234", "5"]);
        assert_eq!(found("\u{65E5}\u{672C}"), ["\u{65E5}", "\u{672C}"]);
        assert_eq!(found("  "), [""; 0]);
    }

    #[test]
    fn what_is_too_long_may_be_broken() {
        assert_eq!(found(&"a".repeat(30)), ["a".repeat(10)]);
        let parts = found("https://example.com/docs/page?id=42&lang=he&more=yes");
        assert!(
            parts.iter().all(|part| part.len() <= LONG_WORD),
            "{parts:?}"
        );
    }

    #[test]
    fn the_widest_words_of_all_rows_are_found() {
        let mut rows = vec![vec![rich("Total"), rich("a long text of many words")]];
        rows.extend((0..3000).map(|at| vec![rich(&format!("{at}.50")), rich("b")]));
        rows[2000][0] = rich("sum 98,765.43");
        let all = columns(&rows, 1);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].words[0].text.text, "98,765.43");
        assert_eq!(all[0].words.len(), WORDS);
        assert!(all[1].weight > all[0].weight);
        assert!(all[1].words.iter().all(|word| word.header));
    }

    #[test]
    fn a_word_keeps_its_look() {
        let mut cell = rich("a 1,250 b");
        let bold = RunStyle {
            bold: true,
            ..RunStyle::default()
        };
        cell.runs = vec![(0..4, bold.clone()), (5..9, bold.clone())];
        let all = columns(&[vec![cell]], 0);
        let word = &all[0].words[0].text;
        assert_eq!(word.text, "1,250");
        assert_eq!(word.runs, [(0..2, bold.clone()), (3..5, bold)]);
    }

    #[test]
    fn a_cell_is_a_number_or_has_one() {
        for number in [
            "98,765.43",
            "INV-2026-00417",
            "1,250 \u{20AA}",
            "24/12/2026",
        ] {
            assert!(is_number(number), "{number}");
        }
        for text in ["", "floor 3", "Total", "\u{5E7}\u{5D5}\u{5DE}\u{5D4} 3"] {
            assert!(!is_number(text), "{text}");
        }
    }
}
