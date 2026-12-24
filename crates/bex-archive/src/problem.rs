//! What could not be done with single files of an archive while the rest went well.

use bex_core::error::Error;

use crate::error::damaged;

/// Why a file is missing from the result.
#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    /// Its path leads out of the archive. Honest programs don't write such paths.
    Outside,
    /// It is a symbolic link or a device. Bex doesn't create these.
    Link,
    /// Reading it from the archive or writing it to the disk failed.
    Failed(Error),
}

/// A file that was left out.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// Its path inside the archive with `/` between the names. If it went wrong on the disk, the path there: of a file
    /// to be packed, or of a place that a file could not be moved to.
    pub path: String,
    /// What was wrong with it.
    pub why: Why,
}

/// A list that a hostile archive can't fill the memory with.
#[derive(Clone, Debug, Default)]
pub(crate) struct Problems {
    pub list: Vec<Problem>,
    /// Problems that are not in the list any more.
    pub more: u64,
}

const LISTED: usize = 10_000;

impl Problems {
    pub fn add(&mut self, path: impl Into<String>, why: Why) {
        if self.list.len() < LISTED {
            self.list.push(Problem {
                path: path.into(),
                why,
            });
        } else {
            self.more += 1;
        }
    }

    pub fn damaged(&mut self, path: impl Into<String>, why: &str) {
        self.add(path, Why::Failed(damaged(why)));
    }

    pub fn extend(&mut self, other: Self) {
        let room = LISTED - self.list.len();
        self.more += other.more + other.list.len().saturating_sub(room) as u64;
        self.list.extend(other.list.into_iter().take(room));
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_bounded() {
        let mut problems = Problems::default();
        for i in 0..LISTED + 3 {
            problems.add(i.to_string(), Why::Link);
        }
        let mut other = Problems::default();
        other.damaged("x", "y");
        problems.extend(other);
        assert_eq!((problems.list.len(), problems.more), (LISTED, 4));
    }
}
