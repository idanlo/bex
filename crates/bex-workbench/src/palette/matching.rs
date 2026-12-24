//! Finding a name by some of its letters, in order: "nwt" finds "New tab".

use std::ops::Range;

/// How well some letters fit a name, and where they are in it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Match {
    /// Higher fits better.
    pub(super) score: f32,
    /// The matched letters, as byte ranges of the name that do not touch each other.
    pub(super) ranges: Vec<Range<usize>>,
}

/// A letter at the start of a word: people type initials.
const WORD_START: f32 = 6.;
/// A letter right after the one before it: people type parts of words.
const TOGETHER: f32 = 5.;
/// The very first letter of the name.
const NAME_START: f32 = 3.;
/// For each letter that is jumped over, up to a limit.
const GAP: f32 = 0.3;
const MAX_GAP: usize = 10;
/// Of two names that fit equally, the shorter one is meant.
const LENGTH: f32 = 0.05;
/// Nobody types more to find something, and the work grows with it.
const MAX_LETTERS: usize = 64;

/// Finds the letters of `typed` in `name`, in order. Case and spaces do not count. `None` when one is missing.
pub(super) fn find(typed: &str, name: &str) -> Option<Match> {
    let lower = |letter: char| letter.to_lowercase().next().unwrap_or(letter);
    let wanted: Vec<char> = typed
        .chars()
        .filter(|letter| !letter.is_whitespace())
        .map(lower)
        .take(MAX_LETTERS)
        .collect();
    if wanted.is_empty() {
        return Some(Match {
            score: 0.,
            ranges: Vec::new(),
        });
    }
    let letters: Vec<(usize, char)> = name.char_indices().collect();
    let starts_word = |at: usize| {
        let (_, letter) = letters[at];
        let Some((_, before)) = at.checked_sub(1).map(|before| letters[before]) else {
            return true;
        };
        letter.is_alphanumeric()
            && (!before.is_alphanumeric() || (letter.is_uppercase() && before.is_lowercase()))
    };

    // best[at]: the best score with the current wanted letter exactly at `at`. from[row][at]: where the one before is.
    let mut best: Vec<Option<f32>> = vec![None; letters.len()];
    let mut from: Vec<Vec<usize>> = Vec::with_capacity(wanted.len());
    for (row, want) in wanted.iter().enumerate() {
        let mut next = vec![None; letters.len()];
        let mut came = vec![0; letters.len()];
        for at in 0..letters.len() {
            if lower(letters[at].1) != *want {
                continue;
            }
            let own = if starts_word(at) { WORD_START } else { 0. }
                + if at == 0 { NAME_START } else { 0. };
            if row == 0 {
                next[at] = Some(own - at.min(MAX_GAP) as f32 * GAP);
                continue;
            }
            for (before, score) in best[..at].iter().enumerate() {
                let Some(score) = score else { continue };
                // Letters on both sides of a space count as together: "newtab".
                let between = &letters[before + 1..at];
                let gap = (between.iter())
                    .filter(|(_, letter)| !letter.is_whitespace())
                    .count();
                let step = if gap == 0 {
                    TOGETHER
                } else {
                    -(gap.min(MAX_GAP) as f32) * GAP
                };
                let score = score + own + step;
                if next[at].is_none_or(|other| score > other) {
                    next[at] = Some(score);
                    came[at] = before;
                }
            }
        }
        best = next;
        from.push(came);
    }

    let (mut at, score) = best
        .iter()
        .enumerate()
        .filter_map(|(at, score)| Some((at, (*score)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))?;
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for came in from.iter().rev() {
        let (start, letter) = letters[at];
        let end = start + letter.len_utf8();
        match ranges.last_mut() {
            Some(after) if after.start == end => after.start = start,
            _ => ranges.push(start..end),
        }
        at = came[at];
    }
    ranges.reverse();
    Some(Match {
        score: score - letters.len() as f32 * LENGTH,
        ranges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(typed: &str, name: &str) -> Option<String> {
        let ranges = find(typed, name)?.ranges;
        let parts: Vec<_> = ranges.into_iter().map(|range| &name[range]).collect();
        Some(parts.join("|"))
    }

    #[test]
    fn letters_are_found_in_order() {
        assert_eq!(found("term", "Open terminal here").as_deref(), Some("term"));
        assert_eq!(found("nt", "New tab").as_deref(), Some("N|t"));
        assert_eq!(found("newtab", "New tab").as_deref(), Some("New|tab"));
        assert_eq!(found("new tab", "New tab").as_deref(), Some("New|tab"));
        assert_eq!(found("tn", "New tab"), None);
        assert_eq!(found("", "New tab").as_deref(), Some(""));
        assert_eq!(found("x", ""), None);
    }

    #[test]
    fn the_likely_letters_are_marked() {
        // Not the "o" of "Show", which comes first.
        assert_eq!(found("opt", "Show options").as_deref(), Some("opt"));
        assert_eq!(
            found("\u{5D1}", "\u{5D0}\u{5D1}").as_deref(),
            Some("\u{5D1}")
        );
    }

    #[test]
    fn better_names_come_first() {
        let score = |typed, name| find(typed, name).expect("a match").score;
        assert!(score("ref", "Refresh") > score("ref", "Prefer nothing"));
        assert!(score("nt", "New tab") > score("nt", "Paint"));
        assert!(score("tab", "New tab") > score("tab", "Put tabs on the side"));
        assert!(score("cl", "Close tab") > score("cl", "Cut everything else"));
    }
}
