//! Whether somebody said no when Windows asked for an administrator.
//!
//! `IFileOperation` doesn't tell. It goes through all tasks once and says of each that it needs an administrator. Then it
//! goes through them again, says so once more of the first one and asks. After a yes it does that one and the others.
//! After a no, or when nobody answers for two minutes, it goes to the next one and asks again, so somebody who wants none
//! of it would have to say so once for each file. What was seen on 24 Dec 2026, on Windows 11:
//!
//! ```text
//!     38 ms  begins with 1, 1 needs one, begins with 2, 2 needs one
//!     40 ms  begins with 1, 1 needs one         the prompt is on the screen
//!  13905 ms  begins with 2, 2 needs one         that was a no, and here is the next prompt
//!  16936 ms  begins with 2, 2 is done           that was a yes
//! ```

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

/// Less than Windows needs to show its prompt, and much more than it takes from one item to the next.
const PROMPT: Duration = Duration::from_millis(200);

/// Follows what Windows says about the items of one operation. They have the paths that it calls them by.
#[derive(Default)]
pub(crate) struct Refusal {
    /// Need an administrator, as Windows has said before.
    locked: HashSet<String>,
    /// What the prompt is about, and since when, if there is one.
    asked: Option<(String, Instant)>,
    said_no: bool,
}

impl Refusal {
    /// Windows says that it can't do this without an administrator.
    pub fn is_locked(&mut self, item: &str, now: Instant) {
        self.asked = None;
        if !self.locked.insert(item.to_owned()) {
            self.asked = Some((item.to_owned(), now));
        }
    }

    /// Windows says something else about an item.
    pub fn is_over(&mut self) {
        self.asked = None;
    }

    /// Windows begins with an item. True if somebody has said no by now, about this one or one before.
    pub fn begins(&mut self, item: &str, now: Instant) -> bool {
        if let Some((asked, since)) = self.asked.take() {
            // A yes to a folder can go on with something in it.
            let goes_on = is_in(item, &asked) || is_in(&asked, item);
            self.said_no |= !goes_on && now.saturating_duration_since(since) >= PROMPT;
        }
        self.said_no
    }
}

/// Whether `item` is `folder` or something in it.
fn is_in(item: &str, folder: &str) -> bool {
    let rest = item.strip_prefix(folder);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows says, each with the milliseconds since the last. `+1` begins with item 1, `!1` says that it needs an
    /// administrator, `=1` that it is done. Returns after how many of them the rest is called off.
    fn called_off(said: &[(&str, u64)]) -> Option<usize> {
        let mut refusal = Refusal::default();
        let mut now = Instant::now();
        for (index, (word, after)) in said.iter().enumerate() {
            now += Duration::from_millis(*after);
            let item = &word[1..];
            match &word[..1] {
                "+" if refusal.begins(item, now) => return Some(index),
                "!" => refusal.is_locked(item, now),
                "=" => refusal.is_over(),
                _ => {}
            }
        }
        None
    }

    const FIRST_ROUND: [(&str, u64); 6] = [
        ("+1", 0),
        ("!1", 3),
        ("+2", 1),
        ("!2", 0),
        ("+3", 0),
        ("!3", 0),
    ];

    fn after_the_first_round(more: &[(&'static str, u64)]) -> Option<usize> {
        let said = [&FIRST_ROUND, more].concat();
        called_off(&said).map(|index| index - FIRST_ROUND.len())
    }

    #[test]
    fn one_no_is_for_all() {
        assert_eq!(
            after_the_first_round(&[("+1", 1), ("!1", 0), ("+2", 13_000)]),
            Some(2)
        );
    }

    #[test]
    fn after_a_yes_everything_is_done() {
        let said = [
            ("+1", 1),
            ("!1", 0),
            ("+1", 4_000),
            ("=1", 15),
            // No prompt for these, and a slow disk.
            ("+2", 900),
            ("!2", 1),
            ("+2", 3),
            ("=2", 900),
            ("+3", 8),
            ("!3", 0),
            ("+3", 5),
            ("=3", 2),
        ];
        assert_eq!(after_the_first_round(&said), None);
    }

    #[test]
    fn a_folder_is_one_item() {
        let folder = [
            (r"+d", 0),
            (r"!d", 1),
            (r"+e", 0),
            (r"!e", 1),
            (r"+d", 0),
            (r"!d", 1),
            // Yes, and then what is in it.
            (r"+d\a", 3_000),
            (r"=d\a", 5),
            (r"+d\b", 700),
            (r"=d\b", 5),
        ];
        assert_eq!(called_off(&folder), None);
        // Locked files in a folder that isn't: they are told of twice without a prompt.
        let files = [
            (r"!d\a", 0),
            (r"+d\b", 1),
            (r"!d\b", 0),
            (r"!d\a", 1),
            (r"+d\b", 1),
        ];
        assert_eq!(called_off(&files), None);
        // The name of a folder is no part of another one.
        assert_eq!(called_off(&[("!d", 0), ("!d", 1), ("+dd", 3_000)]), Some(2));
    }
}
