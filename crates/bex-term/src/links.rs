//! Addresses and paths in the text, for Ctrl+click.

use std::ops::Range;

use alacritty_terminal::{
    Term,
    index::{Column, Line, Point},
};

use crate::{
    osc::path_of_file_url,
    text::{Lines, Text, by_row, start_of},
};
use alacritty_terminal::grid::Dimensions;

/// Something under the pointer that can be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// What it leads to.
    pub target: LinkTarget,
    /// Its cells, to underline: rows of the view and columns.
    pub cells: Vec<(usize, Range<usize>)>,
}

/// Where a link leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web address, `http` or `https`. Others are not offered: a program could print an address that does something.
    Web(String),
    /// Text that looks like a path. It may be relative to the shell's folder, and may not exist.
    ///
    /// Paths can have spaces, and nothing says where one ends. So these are guesses, the longest first: take the
    /// first that exists. Look only when the person clicks, never on hover: asking whether `\\server\share` exists
    /// sends their name and a proof of their password to that server.
    Path(Vec<PathGuess>),
}

/// What a path in the text could be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathGuess {
    /// The path as written.
    pub path: String,
    /// A line number after it, as compilers write them.
    pub line: Option<u32>,
}

/// More rows of one line than this aren't searched for the start of a link.
const REACH: usize = 20;
/// A path with more spaces than this isn't one.
const MAX_WORDS: usize = 8;

pub(crate) fn at<T>(term: &Term<T>, lines: Lines, row: usize, column: Column) -> Option<Link> {
    let top = Line(-(term.grid().display_offset() as i32));
    let point = Point::new(top + row, column);
    let view = |start: Point, end: Point| {
        by_row(start, end, term.columns())
            .filter(|(line, _)| (top.0..top.0 + term.screen_lines() as i32).contains(line))
            .map(|(line, range)| ((line - top.0) as usize, range))
            .collect()
    };
    if let Some(link) = term.grid()[point].hyperlink() {
        let same = |point: Point| term.grid()[point].hyperlink().as_ref() == Some(&link);
        let (mut start, mut end) = (point, point);
        while start.column > 0 && same(Point::new(start.line, start.column - 1)) {
            start.column -= 1;
        }
        while end.column < term.last_column() && same(Point::new(end.line, end.column + 1)) {
            end.column += 1;
        }
        return Some(Link {
            target: declared(link.uri())?,
            cells: view(start, end),
        });
    }
    let mut text = Text::default();
    let last = (point.line + REACH).min(term.bottommost_line());
    let first = start_of(term, lines, point.line, REACH);
    text.read(term, lines, first, last, |char| char);
    let (range, target) = detect(&text.chars, text.index(point)?)?;
    let cells = view(text.point(range.start), text.point(range.end - 1));
    Some(Link { target, cells })
}

/// The target of a link that the program marked as one.
fn declared(address: &str) -> Option<LinkTarget> {
    if is_web(address) {
        return Some(LinkTarget::Web(address.to_owned()));
    }
    let path = path_of_file_url(address)?;
    Some(LinkTarget::Path(vec![PathGuess { path, line: None }]))
}

fn is_web(address: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        address
            .get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// The link that the character at `at` is part of.
fn detect(text: &[char], at: usize) -> Option<(Range<usize>, LinkTarget)> {
    if text.get(at)?.is_whitespace() && !in_quotes(text, at) {
        return None;
    }
    web(text, at).or_else(|| path(text, at))
}

fn web(text: &[char], at: usize) -> Option<(Range<usize>, LinkTarget)> {
    let ends = |char: &char| {
        char.is_whitespace()
            || char.is_control()
            || matches!(char, '"' | '<' | '>' | '`' | '│' | '\\')
    };
    let first = text[..at].iter().rposition(ends).map_or(0, |end| end + 1);
    let last = text[at..]
        .iter()
        .position(ends)
        .map_or(text.len(), |end| at + end);
    // The address can start in the middle of a word: `(https://…)`, `url=https://…`.
    let mut starts = (first..last).filter(|start| {
        let head: String = text[*start..last].iter().take(8).collect();
        is_web(&head)
    });
    let start = starts.rfind(|start| *start <= at)?;
    let mut end = last;
    loop {
        let address = &text[start..end];
        let count = |wanted: char| address.iter().filter(|char| **char == wanted).count();
        let extra = match address.last()? {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            '}' => count('}') > count('{'),
            _ => false,
        };
        if !extra {
            break;
        }
        end -= 1;
    }
    let address: String = text[start..end].iter().collect();
    let has_host = address
        .split_once("://")
        .is_some_and(|(_, rest)| !rest.is_empty());
    (at < end && has_host).then_some((start..end, LinkTarget::Web(address)))
}

fn path(text: &[char], at: usize) -> Option<(Range<usize>, LinkTarget)> {
    // In quotes: exactly what is between them.
    if let Some(range) = quoted(text, at) {
        let guess = guess(&text[range.clone()])?;
        return Some((range, LinkTarget::Path(vec![guess])));
    }
    let forbidden =
        |char: &char| char.is_control() || matches!(char, '"' | '<' | '>' | '|' | '*' | '?' | '│');
    let left = text[..at]
        .iter()
        .rposition(forbidden)
        .map_or(0, |end| end + 1);
    let right = text[at..]
        .iter()
        .position(forbidden)
        .map_or(text.len(), |end| at + end);
    if left >= right {
        return None;
    }

    // An absolute path tells where it starts, so it can have spaces.
    let absolute = (left..=at).rev().find(|start| {
        let before = start.checked_sub(1).map(|before| text[before]);
        !before.is_some_and(|char| char.is_alphanumeric() || matches!(char, '\\' | '/' | '.' | ':'))
            && starts_absolute(&text[*start..right])
    });
    if let Some(start) = absolute {
        let mut ends: Vec<usize> = (at + 1..right)
            .filter(|end| text[*end].is_whitespace() && !text[*end - 1].is_whitespace())
            .take(MAX_WORDS)
            .collect();
        if ends.len() < MAX_WORDS {
            ends.push(right);
        }
        let shortest = trimmed(text, start..*ends.first()?);
        let guesses: Vec<PathGuess> = ends
            .iter()
            .rev()
            .filter_map(|end| guess(&text[trimmed(text, start..*end)]))
            .collect();
        if at < shortest.end && !guesses.is_empty() {
            let mut unique = guesses;
            unique.dedup();
            return Some((shortest, LinkTarget::Path(unique)));
        }
    }

    // A relative one is a single word that looks like a file.
    let edge = |at: &usize| match text[*at] {
        // Between line and column: `main.cs(12,5)`.
        ',' => !text.get(at + 1).is_some_and(char::is_ascii_digit),
        char => char.is_whitespace() || matches!(char, '\'' | '`' | ';' | '='),
    };
    let start = (left..at).rev().find(edge).map_or(left, |edge| edge + 1);
    let end = (at..right).find(edge).unwrap_or(right);
    let range = trimmed(text, start..end);
    if !range.contains(&at) {
        return None;
    }
    let guess = guess(&text[range.clone()])?;
    looks_like_a_file(&guess.path).then_some((range, LinkTarget::Path(vec![guess])))
}

fn in_quotes(text: &[char], at: usize) -> bool {
    quoted(text, at).is_some()
}

/// The path between the double quotes around a character.
fn quoted(text: &[char], at: usize) -> Option<Range<usize>> {
    let before = text[..at].iter().filter(|char| **char == '"').count();
    if before % 2 == 0 {
        return None;
    }
    let start = text[..at].iter().rposition(|char| *char == '"')? + 1;
    let end = at + text[at..].iter().position(|char| *char == '"')?;
    let inside: String = text[start..end].iter().collect();
    looks_like_a_file(&inside).then_some(start..end)
}

fn starts_absolute(text: &[char]) -> bool {
    match text {
        [drive, ':', '\\' | '/', ..] => drive.is_ascii_alphabetic(),
        ['\\', '\\', server, ..] => server.is_alphanumeric(),
        // In WSL.
        ['/', first, ..] => first.is_alphanumeric() || *first == '.' || *first == '_',
        ['~', '/' | '\\', ..] => true,
        _ => false,
    }
}

/// Without the punctuation of the sentence around it.
fn trimmed(text: &[char], mut range: Range<usize>) -> Range<usize> {
    while range.start < range.end && matches!(text[range.start], '(' | '[' | '{' | '\'' | '`') {
        range.start += 1;
    }
    while range.start < range.end {
        let path = &text[range.clone()];
        let count = |wanted: char| path.iter().filter(|char| **char == wanted).count();
        let extra = match text[range.end - 1] {
            '.' | ',' | ';' | ':' | '\'' | '`' | '!' => true,
            char if char.is_whitespace() => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            '}' => count('}') > count('{'),
            _ => false,
        };
        if !extra {
            break;
        }
        range.end -= 1;
    }
    range
}

/// Takes the line number off: `main.rs:12`, `main.rs:12:5`, `main.cs(12,5)`.
fn guess(text: &[char]) -> Option<PathGuess> {
    let path: String = text.iter().collect();
    let number = |text: &str| -> Option<u32> { text.parse().ok() };
    if let Some((before, after)) = path
        .strip_suffix(')')
        .and_then(|path| path.rsplit_once('('))
        && let Some(line) = number(after.split(',').next()?)
    {
        let path = before.to_owned();
        return (!path.is_empty()).then_some(PathGuess {
            path,
            line: Some(line),
        });
    }
    let mut rest = path.as_str();
    let mut line = None;
    for _ in 0..2 {
        let Some((before, after)) = rest.rsplit_once(':') else {
            break;
        };
        let Some(found) = number(after).filter(|_| before.len() > 1) else {
            break;
        };
        (rest, line) = (before, Some(found));
    }
    (!rest.is_empty()).then(|| PathGuess {
        path: rest.to_owned(),
        line,
    })
}

/// Tells `src\main.rs` and `notes.txt` from ordinary words and numbers.
fn looks_like_a_file(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    if path.contains("://") {
        return false;
    }
    let has_folder = path.contains(['\\', '/']) && path.chars().any(char::is_alphabetic);
    let has_extension = name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && (1..=8).contains(&extension.len())
            && extension.chars().all(char::is_alphanumeric)
            && extension.chars().any(char::is_alphabetic)
    });
    has_folder || has_extension
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is found under the `^` of the second line.
    fn under(text: &str, marker: &str) -> Option<(String, LinkTarget)> {
        let at = marker.chars().position(|char| char == '^').unwrap();
        let chars: Vec<char> = text.chars().collect();
        detect(&chars, at).map(|(range, target)| (chars[range].iter().collect(), target))
    }

    fn web_at(text: &str, marker: &str) -> String {
        match under(text, marker) {
            Some((shown, LinkTarget::Web(address))) if shown == address => address,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn paths_at(text: &str, marker: &str) -> (String, Vec<(String, Option<u32>)>) {
        match under(text, marker) {
            Some((shown, LinkTarget::Path(guesses))) => (
                shown,
                guesses.into_iter().map(|g| (g.path, g.line)).collect(),
            ),
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn web_addresses() {
        assert_eq!(
            web_at("see https://example.com/a_(b)?x=1.", "         ^"),
            "https://example.com/a_(b)?x=1"
        );
        assert_eq!(
            web_at("(http://127.0.0.1:8080/), then", "  ^"),
            "http://127.0.0.1:8080/"
        );
        assert_eq!(web_at("url=HTTPS://x.y", "       ^"), "HTTPS://x.y");
        assert_eq!(
            under("see https://example.com now", "                        ^"),
            None
        );
        assert_eq!(
            under("ftp://example.com/x y", "                    ^"),
            None
        );
        assert_eq!(under("a https:// b", "    ^"), None);
    }

    #[test]
    fn absolute_paths() {
        let one = |path: &str| vec![(path.to_owned(), None)];
        assert_eq!(
            paths_at(r"PS C:\Users\me> dir", "     ^"),
            (r"C:\Users\me".into(), one(r"C:\Users\me"))
        );
        assert_eq!(
            paths_at(r#"in "C:\Program Files\x.txt" there"#, "            ^").0,
            r"C:\Program Files\x.txt"
        );
        let (shown, guesses) = paths_at(r"Opened C:\Program Files\App\a.exe today", "         ^");
        assert_eq!(shown, r"C:\Program");
        assert_eq!(
            guesses[..2],
            [
                (r"C:\Program Files\App\a.exe today".into(), None),
                (r"C:\Program Files\App\a.exe".into(), None)
            ]
        );
        assert_eq!(
            paths_at(r"to \\srv\share\x, ok", "      ^")
                .1
                .last()
                .unwrap()
                .0,
            r"\\srv\share\x"
        );
        assert_eq!(
            paths_at("/mnt/c/a.txt:3:9: error", "   ^")
                .1
                .last()
                .unwrap(),
            &("/mnt/c/a.txt".to_owned(), Some(3))
        );
    }

    #[test]
    fn relative_paths() {
        let found = |text, marker| {
            let (shown, mut guesses) = paths_at(text, marker);
            (shown, guesses.remove(0))
        };
        assert_eq!(
            found(r" --> src\main.rs:12:5", "         ^"),
            (
                r"src\main.rs:12:5".into(),
                (r"src\main.rs".into(), Some(12))
            )
        );
        assert_eq!(
            found("Program.cs(7,13): error CS1002", "  ^").1,
            ("Program.cs".into(), Some(7))
        );
        assert_eq!(
            found("12/24/2026  9:00  notes.txt", "                     ^")
                .1
                .0,
            "notes.txt"
        );
        assert_eq!(under("just some words", "      ^"), None);
        assert_eq!(under("version 5.1.26100", "         ^"), None);
        assert_eq!(under("on 12/24/2026", "     ^"), None);
        assert_eq!(under("  x", "^"), None);
    }

    #[test]
    fn declared_links() {
        assert_eq!(
            declared("https://x"),
            Some(LinkTarget::Web("https://x".into()))
        );
        assert_eq!(declared("ms-settings:display"), None);
        assert!(
            matches!(declared("file:///C:/a%20b"), Some(LinkTarget::Path(p)) if p[0].path == "C:/a b")
        );
    }
}
