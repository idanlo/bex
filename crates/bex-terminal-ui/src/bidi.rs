//! Hebrew and Arabic in a row of cells.
//!
//! A console keeps text in the order it is read, one character after the other from left to right, and a program counts on
//! that. Drawn like this, a Hebrew file name would read backwards. So stretches of right-to-left text are drawn in their
//! own order, and everything else stays in its column: only the cells of the stretch change places among themselves.
//!
//! This is the part of the Unicode algorithm that a line of a terminal needs. A stretch ends at two spaces, at the lines
//! of a table and at Latin text, so columns never change places, which the full algorithm would do.

use bex_term::Cell;

/// Where each cell of a row is drawn, or `None` when all stay where they are.
pub fn places(cells: &[Cell]) -> Option<Box<[u16]>> {
    if !cells.iter().any(|cell| is_rtl(cell.char)) {
        return None;
    }
    let mut places: Vec<u16> = (0..cells.len() as u16).collect();
    let mut at = 0;
    while at < cells.len() {
        if !is_rtl(cells[at].char) {
            at += 1;
            continue;
        }
        let end = end_of_stretch(cells, at);
        for (index, place) in places[at..end].iter_mut().enumerate() {
            *place = (end - 1 - index) as u16;
        }
        // Numbers are read from left to right in Hebrew too.
        let mut number = at;
        while number < end {
            if !cells[number].char.is_ascii_digit() {
                number += 1;
                continue;
            }
            let mut after = number + 1;
            for (next, cell) in cells.iter().enumerate().take(end).skip(number + 1) {
                match cell.char {
                    char if char.is_ascii_digit() => after = next + 1,
                    '.' | ',' | ':' | '/' | '-' => {}
                    _ => break,
                }
            }
            places[number..after].reverse();
            number = after;
        }
        at = end;
    }
    Some(places.into())
}

/// The cell that is drawn at a place.
pub fn cell_at(places: &[u16], place: usize) -> usize {
    // Rows are short, and this is asked about once for a movement of the mouse.
    places
        .iter()
        .position(|at| *at as usize == place)
        .unwrap_or(place)
}

/// Brackets change sides where the text runs the other way.
pub fn mirrored(char: char) -> char {
    match char {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        char => char,
    }
}

/// The end of a stretch that starts at `start`: behind the last right-to-left letter that belongs to it.
fn end_of_stretch(cells: &[Cell], start: usize) -> usize {
    let mut end = start + 1;
    let mut spaces = 0;
    for (index, cell) in cells.iter().enumerate().skip(start + 1) {
        let char = cell.char;
        if is_rtl(char) {
            end = index + 1;
            spaces = 0;
        } else if char == ' ' {
            spaces += 1;
            if spaces > 1 {
                break;
            }
        } else if !(char.is_ascii_digit() || char.is_ascii_punctuation())
            // Between the parts of a path, and between the columns of a table.
            || matches!(char, '|' | '\\' | '/')
                && !cells.get(index + 1).is_some_and(|next| next.char.is_ascii_digit())
        {
            break;
        } else {
            spaces = 0;
        }
    }
    let count = |char| {
        let stretch = &cells[start..end];
        stretch.iter().filter(|cell| cell.char == char).count()
    };
    let closes = |open, close| {
        cells.get(end).is_some_and(|cell| cell.char == close) && count(open) > count(close)
    };
    if closes('(', ')') || closes('[', ']') {
        end += 1;
    }
    end
}

/// Letters that are written from right to left.
fn is_rtl(char: char) -> bool {
    matches!(char, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
}

#[cfg(test)]
mod tests {
    use bex_term::{Rgb, Style};

    use super::*;

    fn row(text: &str) -> Vec<Cell> {
        text.chars()
            .map(|char| Cell {
                char,
                text: Rgb::default(),
                background: Rgb::default(),
                style: Style::empty(),
            })
            .collect()
    }

    fn drawn(text: &str) -> String {
        let cells = row(text);
        let mut out = vec![' '; cells.len()];
        match places(&cells) {
            None => return text.into(),
            Some(places) => {
                for (cell, place) in cells.iter().zip(places) {
                    out[place as usize] = cell.char;
                }
            }
        }
        out.into_iter().collect()
    }

    #[test]
    fn only_right_to_left_text_moves() {
        for (written, shown) in [
            ("dir C:\\Users", "dir C:\\Users"),
            ("שלום", "םולש"),
            ("abc שלום עולם.txt", "abc םלוע םולש.txt"),
            ("קובץ 123 חדש", "שדח 123 ץבוק"),
            ("גרסה 1.25 סופית", "תיפוס 1.25 הסרג"),
            // Columns stay where they are.
            ("שם  גודל", "םש  לדוג"),
            ("│שם│גודל│", "│םש│לדוג│"),
            ("שלום abc עולם", "םולש abc םלוע"),
            // A bracket belongs to what it encloses. It is drawn mirrored, which is not done here.
            ("דוח (סופי) x", ")יפוס( חוד x"),
            ("C:\\תיקייה\\קובץ", "C:\\הייקית\\ץבוק"),
        ] {
            assert_eq!(drawn(written), shown, "{written}");
        }
    }

    #[test]
    fn a_place_leads_back_to_its_cell() {
        let cells = row("ab שלום 12 רב");
        let places = places(&cells).unwrap();
        for cell in 0..cells.len() {
            assert_eq!(cell_at(&places, places[cell] as usize), cell);
        }
        let mut sorted: Vec<_> = places.to_vec();
        sorted.sort_unstable();
        assert!(
            sorted
                .iter()
                .enumerate()
                .all(|(at, place)| at == *place as usize)
        );
    }
}
