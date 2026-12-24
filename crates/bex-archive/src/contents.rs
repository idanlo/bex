//! What reading an archive's list of files gives, in every format.

use crate::{
    names::Encoding,
    problem::{Problems, Why},
    tree::{Added, Item, Refused, Tree},
};

pub(crate) struct Contents {
    pub tree: Tree,
    /// How the names were read that don't say how they are written. `None` if there are none, and choosing another
    /// encoding would change nothing.
    pub encoding: Option<Encoding>,
    /// Some files need a password.
    pub encrypted: bool,
    /// The list of files itself is damaged, so there may have been more.
    pub incomplete: bool,
    /// Entries that are not in the tree, and what else was wrong with the list.
    pub problems: Problems,
}

impl Contents {
    pub fn new(tree: Tree) -> Self {
        Self {
            tree,
            encoding: None,
            encrypted: false,
            incomplete: false,
            problems: Problems::default(),
        }
    }

    pub fn add(&mut self, path: &str, folder: bool, item: Item) -> Option<Added> {
        match self.tree.add(path, folder, item) {
            Ok(added) => return Some(added),
            Err(Refused::Outside) => self.problems.add(path, Why::Outside),
            // `./` at the start of a tar is the folder everything is in.
            Err(Refused::Nameless) if folder => {}
            Err(Refused::Nameless) => self.problems.damaged(path, "it has no name"),
            Err(Refused::TooMany) => {
                self.incomplete = true;
                self.problems.damaged(path, "there are too many files");
            }
        }
        None
    }
}
