//! What a watcher reported and nobody has looked up yet.
//!
//! A watcher says names, not what is there now, and by the time anyone looks, more has happened. So notices are not
//! replayed. They are collected by name, each name is looked up once, and the changes follow from what is there.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use super::{Change, Notice};
use crate::{entry::Entry, name::Name, wtf8};

/// More names than this, and reading the whole folder again is cheaper than asking about each.
pub(super) const TOO_MANY: usize = 500;

/// How long an item that is gone may take to come back. Most programs save by deleting or renaming the old file and
/// giving its name to a new one, and a watcher can report the two halves apart. Without the wait, the file being
/// edited would lose its selection with every save.
pub(super) const GRACE: Duration = Duration::from_millis(250);

/// The names to look up, collected while the thread that does it is busy.
#[derive(Default)]
pub(super) struct Notices {
    /// Every name that was mentioned, once, in the order of the last mention.
    names: Vec<Option<Name>>,
    at: HashMap<Name, usize>,
    /// For items that were renamed: the name now, and the one they had when this began.
    renamed: HashMap<Name, Name>,
}

/// What looking up a name gave.
pub(super) enum Found {
    /// The item, as it is now.
    There(Box<Entry>),
    /// Nothing has that name.
    Gone,
    /// It can't be asked about at the moment. What is shown stays.
    Unknown,
}

impl Notices {
    /// Takes in what a watcher said. `false`: it is too much, read the folder again.
    #[must_use]
    pub fn add(&mut self, notices: Vec<Notice>) -> bool {
        for notice in notices {
            match notice {
                Notice::Added(name) | Notice::Modified(name) | Notice::Removed(name) => {
                    self.mention(name);
                }
                Notice::Renamed { from, to } => {
                    let first = self.renamed.remove(&from).unwrap_or_else(|| from.clone());
                    self.mention(from);
                    self.mention(to.clone());
                    if first != to {
                        self.renamed.insert(to, first);
                    }
                }
                Notice::Rescan => return false,
            }
            if self.at.len() > TOO_MANY {
                return false;
            }
        }
        true
    }

    fn mention(&mut self, name: Name) {
        let last = self.names.len();
        if let Some(before) = self.at.insert(name.clone(), last) {
            self.names[before] = None;
        }
        self.names.push(Some(name));
        // A file that is written to for minutes on end is one name with thousands of mentions.
        if self.names.len() > 2 * self.at.len() + 16 {
            self.names.retain(Option::is_some);
            let names = self.names.iter().flatten().cloned();
            self.at = names.zip(0..).collect();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    /// Looks up every name with `ask`, which returns `None` to give up. Returns the changes, and apart from them the
    /// names of items that are gone, to be told after [`GRACE`].
    ///
    /// `ignore_case`: names that differ only in case are one name, and the last mention is how it is spelled now.
    pub fn look_up(
        mut self,
        ignore_case: bool,
        mut ask: impl FnMut(&Name) -> Option<Found>,
    ) -> Option<(Vec<Change>, Vec<Name>)> {
        let mut names: Vec<Name> = self.names.into_iter().flatten().collect();
        if ignore_case {
            // `a` renamed to `A`: asking for `a` would find `A`, and there would be two of them.
            let mut spelled: HashMap<Vec<u8>, Name> = HashMap::new();
            for name in &names {
                let key = wtf8::upcased(name.as_bytes());
                if let Some(old) = spelled.insert(key, name.clone()) {
                    self.renamed.entry(name.clone()).or_insert(old);
                }
            }
            names.retain(|name| spelled.get(&wtf8::upcased(name.as_bytes())) == Some(name));
        }
        let (mut there, mut gone, mut unknown) = (Vec::new(), HashSet::new(), HashSet::new());
        for name in &names {
            match ask(name)? {
                Found::There(entry) => there.push(*entry),
                Found::Gone => _ = gone.insert(name.clone()),
                Found::Unknown => _ = unknown.insert(name.clone()),
            }
        }
        let is_there: HashSet<&Name> = there.iter().map(|entry| &entry.name).collect();
        let mut changes = Vec::with_capacity(there.len());
        for entry in &there {
            // A rename moves the item only if nothing has its old name now. If something does, a program has kept the
            // old content under another name and written a new file: to a person, that is the same file.
            let from = self.renamed.get(&entry.name);
            let from = from.filter(|from| !is_there.contains(from) && !unknown.contains(from));
            changes.push(match from {
                Some(from) => {
                    gone.remove(from);
                    Change::Renamed {
                        from: from.clone(),
                        to: entry.clone(),
                    }
                }
                None => Change::Modified(entry.clone()),
            });
        }
        // Renames first: an item has to have its new name before anything is said about that name.
        changes.sort_by_key(|change| !matches!(change, Change::Renamed { .. }));
        let gone = names.into_iter().filter(|name| gone.contains(name));
        Some((changes, gone.collect()))
    }
}

/// Items that are gone, and may come back in a moment.
#[derive(Default)]
pub(super) struct Leaving(Vec<(Name, Instant)>);

impl Leaving {
    pub fn add(&mut self, names: Vec<Name>, now: Instant) {
        for name in names {
            if !self.0.iter().any(|(leaving, _)| *leaving == name) {
                self.0.push((name, now + GRACE));
            }
        }
    }

    /// Forgets the ones that are back.
    pub fn keep(&mut self, changes: &[Change]) {
        if self.0.is_empty() {
            return;
        }
        for change in changes {
            if let Change::Added(entry)
            | Change::Modified(entry)
            | Change::Renamed { to: entry, .. } = change
            {
                self.0.retain(|(name, _)| *name != entry.name);
            }
        }
    }

    /// The ones whose time is up.
    pub fn take_due(&mut self, now: Instant) -> Vec<Change> {
        let due = self.0.extract_if(.., |(_, due)| *due <= now);
        due.map(|(name, _)| Change::Removed(name, None)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renamed(from: &str, to: &str) -> Notice {
        Notice::Renamed {
            from: from.into(),
            to: to.into(),
        }
    }

    /// The changes as text, when `there` is what the folder holds now, on a file system that ignores case.
    fn changes(notices: Vec<Notice>, there: &[&str]) -> String {
        let mut all = Notices::default();
        assert!(all.add(notices));
        let mut asked = HashSet::new();
        let (changes, gone) = all
            .look_up(true, |name| {
                assert!(asked.insert(name.clone()), "asked twice about {name:?}");
                let found = there
                    .iter()
                    .any(|t| name.as_ref().eq_ignore_case((*t).into()));
                Some(if found {
                    Found::There(Box::new(Entry::file(name.clone(), 1)))
                } else {
                    Found::Gone
                })
            })
            .unwrap();
        let mut text: Vec<String> = changes
            .iter()
            .map(|change| match change {
                Change::Renamed { from, to } => format!("{}>{}", from.display(), to.name.display()),
                Change::Modified(entry) => format!("={}", entry.name.display()),
                other => panic!("{other:?}"),
            })
            .collect();
        text.extend(gone.iter().map(|name| format!("-{}", name.display())));
        text.join(" ")
    }

    #[test]
    fn the_result_counts_and_not_the_way() {
        let (added, modified, removed) = (
            |n: &str| Notice::Added(n.into()),
            |n: &str| Notice::Modified(n.into()),
            |n: &str| Notice::Removed(n.into()),
        );
        assert_eq!(
            changes(vec![added("a"), modified("a"), modified("a")], &["a"]),
            "=a"
        );
        assert_eq!(changes(vec![added("a"), removed("a")], &[]), "-a");
        assert_eq!(changes(vec![removed("a"), added("a")], &["a"]), "=a");
        assert_eq!(changes(vec![renamed("a", "b")], &["b"]), "a>b");
        assert_eq!(
            changes(vec![renamed("a", "b"), modified("b")], &["b"]),
            "a>b"
        );
        assert_eq!(
            changes(vec![renamed("a", "b"), renamed("b", "c")], &["c"]),
            "a>c -b"
        );
        assert_eq!(changes(vec![renamed("a", "b"), removed("b")], &[]), "-a -b");
        assert_eq!(
            changes(vec![renamed("a", "b"), renamed("b", "a")], &["a"]),
            "=a -b"
        );
        assert_eq!(changes(vec![added("t"), renamed("t", "b")], &["b"]), "t>b");
        assert_eq!(changes(vec![], &[]), "");
    }

    #[test]
    fn saving_keeps_the_file() {
        // Write a new file, delete the old one, give its name to the new one.
        let removed = |n: &str| Notice::Removed(n.into());
        let save = vec![
            Notice::Added("t".into()),
            removed("doc"),
            renamed("t", "doc"),
        ];
        assert_eq!(changes(save, &["doc"]), "t>doc"); // and the model updates `doc`, see `Message::Noticed`
        // Keep the old one as a backup, then delete that.
        let save = vec![renamed("doc", "bak"), renamed("t", "doc"), removed("bak")];
        assert_eq!(changes(save, &["doc"]), "t>doc -bak");
        // Keep the backup.
        let save = vec![renamed("doc", "bak"), renamed("t", "doc")];
        assert_eq!(changes(save, &["doc", "bak"]), "t>doc =bak");
        // Write the new content right to the old name.
        let save = vec![renamed("doc", "bak"), Notice::Added("doc".into())];
        assert_eq!(changes(save, &["doc", "bak"]), "=bak =doc");
    }

    #[test]
    fn another_spelling_is_the_same_item() {
        assert_eq!(changes(vec![renamed("a", "A")], &["A"]), "a>A");
        let save = vec![Notice::Removed("doc".into()), Notice::Added("Doc".into())];
        assert_eq!(changes(save, &["Doc"]), "doc>Doc");
    }

    #[test]
    fn many_mentions_and_many_names() {
        let mut all = Notices::default();
        for i in 0..100_000 {
            assert!(all.add(vec![Notice::Modified(format!("log{}", i % 3).into())]));
        }
        assert!(all.names.len() < 100);
        let names = all.look_up(true, |n| {
            Some(Found::There(Box::new(Entry::file(n.clone(), 1))))
        });
        assert_eq!(names.unwrap().0.len(), 3);

        let mut all = Notices::default();
        let many = |n: usize| {
            (0..n)
                .map(|i| Notice::Added(i.to_string().into()))
                .collect()
        };
        assert!(all.add(many(TOO_MANY)));
        assert!(!all.add(vec![Notice::Added("one more".into())]));
        assert!(!Notices::default().add(vec![Notice::Rescan]));
    }

    #[test]
    fn what_cannot_be_asked_about_stays() {
        let mut all = Notices::default();
        assert!(all.add(vec![Notice::Modified("a".into()), renamed("b", "c")]));
        let answer = |name: &Name| match name == "c" {
            true => Some(Found::There(Box::new(Entry::file("c", 1)))),
            false => Some(Found::Unknown),
        };
        let (changes, gone) = all.look_up(true, answer).unwrap();
        assert_eq!(
            (changes, gone),
            (vec![Change::Modified(Entry::file("c", 1))], vec![])
        );

        let mut all = Notices::default();
        assert!(all.add(vec![Notice::Modified("a".into())]));
        assert!(all.look_up(true, |_| None).is_none(), "gave up");
    }
}
