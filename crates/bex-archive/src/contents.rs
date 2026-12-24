//! What reading an archive's list of files gives, in every format.

use bex_core::error::{Error, ErrorKind};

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
    /// How many files are not in the tree.
    pub refused: u64,
}

impl Contents {
    pub fn new(tree: Tree) -> Self {
        Self {
            tree,
            encoding: None,
            encrypted: false,
            incomplete: false,
            problems: Problems::default(),
            refused: 0,
        }
    }

    pub fn add(&mut self, path: &str, folder: bool, item: Item) -> Option<Added> {
        let added = self.tree.add(path, folder, item);
        if added.is_err() && !folder {
            self.refused += 1;
        }
        match added {
            Ok(added) => return Some(added),
            Err(Refused::Outside) => self.problems.add(path, Why::Outside),
            Err(Refused::TooLong) => {
                let why = Error::from(ErrorKind::TooLong).with_text("too many folders or letters");
                self.problems.add(path, Why::Failed(why));
            }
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
