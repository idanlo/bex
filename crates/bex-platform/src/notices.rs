//! What `ReadDirectoryChangesW` reports, summed up for the directory model.
//!
//! Programs do in many steps what a person sees as one. Word saves by renaming the old file away, renaming a new one
//! into its place and deleting the old one. Passed on as they are, these steps would remove the row and make another,
//! and selection and scroll position would be gone. [`Collector`] keeps only the difference between before and after.

use std::collections::{HashMap, HashSet};

use bex_core::{dir::Notice, name::Name};

/// What happened to a name. The numbers are Windows' own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Added = 1,
    Removed = 2,
    Modified = 3,
    RenamedFrom = 4,
    RenamedTo = 5,
}

/// Reads a buffer of `FILE_NOTIFY_INFORMATION`. `None` if it is damaged, which means that everything has to be read
/// again.
pub fn parse(mut buffer: &[u8], mut each: impl FnMut(Action, &[u16])) -> Option<()> {
    let number = |bytes: &[u8], at: usize| {
        let four = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
    };
    let mut units = Vec::new();
    loop {
        let (next, action) = (number(buffer, 0)?, number(buffer, 4)?);
        let name = buffer.get(12..)?.get(..number(buffer, 8)? as usize)?;
        units.clear();
        units.extend(
            name.as_chunks()
                .0
                .iter()
                .map(|&unit| u16::from_le_bytes(unit)),
        );
        let action = match action {
            1 => Some(Action::Added),
            2 => Some(Action::Removed),
            3 => Some(Action::Modified),
            4 => Some(Action::RenamedFrom),
            5 => Some(Action::RenamedTo),
            _ => None, // alternate streams and object ids, which nobody asked for
        };
        if let Some(action) = action {
            each(action, &units);
        }
        if next == 0 {
            return Some(());
        }
        buffer = buffer.get(next as usize..)?;
    }
}

/// Whether a name may be the short form of a longer one, such as `PROGRA~1`. Windows reports either of the two.
pub fn looks_short(name: &[u16]) -> bool {
    let dot = name.iter().rposition(|&unit| unit == b'.' as u16);
    let (base, extension) = name.split_at(dot.unwrap_or(name.len()));
    let digit = |unit: &u16| (b'0' as u16..=b'9' as u16).contains(unit);
    let tilde = base.iter().rposition(|&unit| unit == b'~' as u16);
    base.len() <= 8
        && extension.len() <= 4
        && tilde.is_some_and(|at| at > 0 && at + 1 < base.len() && base[at + 1..].iter().all(digit))
}

/// One item since the last [`Collector::take`].
struct Track {
    /// Its name before. `None` if it wasn't there.
    before: Option<Name>,
    /// Its name now. `None` if it is gone.
    now: Option<Name>,
    modified: bool,
}

/// Collects what happens in a folder and tells the difference.
#[derive(Default)]
pub struct Collector {
    tracks: Vec<Track>,
    /// Where the item is that has a name now.
    by_name: HashMap<Name, usize>,
    /// The old name of a rename whose new name hasn't come yet. The two can be in different buffers.
    renamed_from: Option<Name>,
    rescan: bool,
}

impl Collector {
    /// The next thing that happened.
    pub fn add(&mut self, action: Action, name: Name) {
        match action {
            Action::Added => self.appear(name),
            Action::Removed => self.disappear(name),
            Action::Modified => {
                let at = self.track(name);
                self.tracks[at].modified = true;
            }
            Action::RenamedFrom => {
                if let Some(lost) = self.renamed_from.replace(name) {
                    self.disappear(lost);
                }
            }
            Action::RenamedTo => match self.renamed_from.take() {
                Some(from) => {
                    let at = self.track(from.clone());
                    self.by_name.remove(&from);
                    self.take_over(name, at);
                }
                None => self.appear(name),
            },
        }
    }

    /// Events were lost. What was collected is worth nothing then.
    pub fn lost(&mut self) {
        *self = Self {
            rescan: true,
            ..Self::default()
        };
    }

    /// The difference to the last time. Each name is in it at most once, so the order doesn't matter.
    pub fn take(&mut self) -> Vec<Notice> {
        let mut all = std::mem::take(self);
        self.renamed_from = all.renamed_from.take(); // the other half is on its way
        if all.rescan {
            return vec![Notice::Rescan];
        }
        // Names that were there before and are again, but may be another item now: its row stays, with new details.
        let stays = |name: &Name| all.by_name.contains_key(name);
        let was_there: HashSet<&Name> = all
            .tracks
            .iter()
            .filter_map(|t| t.before.as_ref())
            .collect();
        let mut notices = Vec::with_capacity(all.tracks.len());
        for track in &all.tracks {
            match (&track.before, &track.now) {
                (None, None) => {}
                (Some(before), Some(now)) if before == now => {
                    if track.modified {
                        notices.push(Notice::Modified(now.clone()));
                    }
                }
                (Some(from), Some(to)) if !stays(from) && !was_there.contains(to) => {
                    notices.push(Notice::Renamed {
                        from: from.clone(),
                        to: to.clone(),
                    });
                }
                (before, now) => {
                    if let Some(now) = now {
                        notices.push(if was_there.contains(now) {
                            Notice::Modified(now.clone())
                        } else {
                            Notice::Added(now.clone())
                        });
                    }
                    if let Some(before) = before.as_ref().filter(|name| !stays(name)) {
                        notices.push(Notice::Removed(before.clone()));
                    }
                }
            }
        }
        notices
    }

    /// Whether nothing has happened since the last [`take`](Self::take).
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && !self.rescan && self.renamed_from.is_none()
    }

    /// Whether half of a rename is still missing.
    pub fn is_waiting(&self) -> bool {
        self.renamed_from.is_some()
    }

    /// Gives up waiting for the other half of a rename.
    pub fn stop_waiting(&mut self) {
        if let Some(lost) = self.renamed_from.take() {
            self.disappear(lost);
        }
    }

    /// The item with this name. One that nothing was heard of was there all along.
    fn track(&mut self, name: Name) -> usize {
        *self.by_name.entry(name.clone()).or_insert_with(|| {
            self.tracks.push(Track {
                before: Some(name.clone()),
                now: Some(name),
                modified: false,
            });
            self.tracks.len() - 1
        })
    }

    fn appear(&mut self, name: Name) {
        self.tracks.push(Track {
            before: None,
            now: None,
            modified: false,
        });
        self.take_over(name, self.tracks.len() - 1);
    }

    fn disappear(&mut self, name: Name) {
        let at = self.track(name.clone());
        self.tracks[at].now = None;
        self.by_name.remove(&name);
    }

    /// Gives an item a name, also if another one has it. Windows reports that one as removed first, except when it
    /// was the same item in another spelling of upper and lower case.
    fn take_over(&mut self, name: Name, at: usize) {
        if let Some(replaced) = self.by_name.insert(name.clone(), at)
            && replaced != at
        {
            self.tracks[replaced].now = None;
        }
        self.tracks[at].now = Some(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    fn collect(events: &[(Action, &str)]) -> Vec<String> {
        let mut collector = Collector::default();
        for (action, name) in events {
            collector.add(*action, (*name).into());
        }
        show(collector.take())
    }

    fn show(notices: Vec<Notice>) -> Vec<String> {
        let mut out: Vec<_> = notices
            .iter()
            .map(|notice| match notice {
                Notice::Added(n) => format!("+{}", n.display()),
                Notice::Modified(n) => format!("~{}", n.display()),
                Notice::Removed(n) => format!("-{}", n.display()),
                Notice::Renamed { from, to } => format!("{}>{}", from.display(), to.display()),
                Notice::Rescan => "rescan".into(),
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn simple_things() {
        assert_eq!(collect(&[(Added, "a"), (Modified, "a")]), ["+a"]);
        assert_eq!(collect(&[(Modified, "a"), (Modified, "a")]), ["~a"]);
        assert_eq!(collect(&[(Modified, "a"), (Removed, "a")]), ["-a"]);
        assert_eq!(collect(&[(RenamedFrom, "a"), (RenamedTo, "b")]), ["a>b"]);
        // Only the spelling changes.
        assert_eq!(collect(&[(RenamedFrom, "a"), (RenamedTo, "A")]), ["a>A"]);
        assert!(collect(&[(Added, "a"), (Modified, "a"), (Removed, "a")]).is_empty());
    }

    #[test]
    fn renames_in_a_row() {
        let to_b = [(RenamedFrom, "a"), (RenamedTo, "b")];
        let to_c = [(RenamedFrom, "b"), (RenamedTo, "c")];
        let back = [(RenamedFrom, "b"), (RenamedTo, "a")];
        assert_eq!(collect(&[to_b, to_c].concat()), ["a>c"]);
        assert!(collect(&[to_b, back].concat()).is_empty());
        // "New folder", then its name.
        assert_eq!(collect(&[&[(Added, "a")][..], &to_b].concat()), ["+b"]);
        assert_eq!(collect(&[&to_b[..], &[(Removed, "b")]].concat()), ["-a"]);
        // b moves on and a takes its place: b keeps its row.
        assert_eq!(collect(&[to_c, to_b].concat()), ["+c", "-a", "~b"]);
        // Two items change places.
        let swap = [
            (RenamedFrom, "a"),
            (RenamedTo, "t"),
            (RenamedFrom, "b"),
            (RenamedTo, "a"),
            (RenamedFrom, "t"),
            (RenamedTo, "b"),
        ];
        assert_eq!(collect(&swap), ["~a", "~b"]);
    }

    #[test]
    fn saving_keeps_the_row() {
        // Word.
        let word = [
            (Added, "~WRD.tmp"),
            (Modified, "~WRD.tmp"),
            (RenamedFrom, "doc"),
            (RenamedTo, "~WRL.tmp"),
            (RenamedFrom, "~WRD.tmp"),
            (RenamedTo, "doc"),
            (Removed, "~WRL.tmp"),
        ];
        assert_eq!(collect(&word), ["~doc"]);
        // Editors that replace the file with one written earlier.
        let replace = [(Removed, "doc"), (RenamedFrom, "tmp"), (RenamedTo, "doc")];
        assert_eq!(collect(&replace), ["-tmp", "~doc"]);
        assert_eq!(collect(&[(Removed, "doc"), (Added, "doc")]), ["~doc"]);
    }

    #[test]
    fn halves_of_a_rename() {
        let mut collector = Collector::default();
        collector.add(RenamedFrom, "a".into());
        assert!(collector.is_waiting() && collector.take().is_empty() && collector.is_waiting());
        collector.add(RenamedTo, "b".into());
        assert_eq!(show(collector.take()), ["a>b"]);
        collector.add(RenamedFrom, "b".into());
        collector.stop_waiting();
        assert_eq!(show(collector.take()), ["-b"]);
        assert_eq!(collect(&[(RenamedTo, "new")]), ["+new"]);
    }

    #[test]
    fn lost_events() {
        let mut collector = Collector::default();
        collector.add(Added, "a".into());
        collector.lost();
        collector.add(Added, "b".into());
        assert!(!collector.is_empty());
        assert_eq!(collector.take(), [Notice::Rescan]);
        assert!(collector.is_empty() && collector.take().is_empty());
    }

    #[test]
    fn short_names() {
        let short = |name: &str| looks_short(&name.encode_utf16().collect::<Vec<_>>());
        assert!(short("PROGRA~1") && short("DOCUME~2.TXT") && short("A~12"));
        assert!(!short("~WRD0001.tmp") && !short("backup~") && !short("readme.txt"));
        assert!(!short("a longer name~1.txt") && !short("PROGRA~1.jpeg") && !short(""));
    }

    fn record(next: usize, action: u32, name: &str) -> Vec<u8> {
        let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut out = Vec::new();
        for number in [next as u32, action, units.len() as u32] {
            out.extend(number.to_le_bytes());
        }
        out.extend(units);
        out.resize(out.len().max(next), 0);
        out
    }

    #[test]
    fn buffers() {
        let mut buffer = record(20, 1, "abc");
        buffer.extend(record(16, 99, "?"));
        buffer.extend(record(0, 5, "é"));
        let mut seen = Vec::new();
        let ok = parse(&buffer, |action, name| {
            seen.push((action, String::from_utf16_lossy(name)))
        });
        assert_eq!(ok, Some(()));
        assert_eq!(seen, [(Added, "abc".into()), (RenamedTo, "é".into())]);
        assert_eq!(parse(&buffer[..30], |_, _| {}), None);
        assert_eq!(parse(&[], |_, _| {}), None);
    }

    /// What a directory model does with the notices.
    fn apply(names: &mut BTreeSet<Name>, notices: Vec<Notice>) {
        for notice in notices {
            match notice {
                Notice::Added(name) => assert!(names.insert(name), "was there already"),
                Notice::Modified(name) => assert!(names.contains(&name), "isn't there"),
                Notice::Removed(name) => assert!(names.remove(&name), "isn't there"),
                Notice::Renamed { from, to } => {
                    assert!(names.remove(&from) && names.insert(to), "can't be renamed")
                }
                Notice::Rescan => panic!("nothing was lost"),
            }
        }
    }

    proptest! {
        /// Whatever happens in a folder, someone who gets the notices ends up with the same names.
        #[test]
        fn ends_up_the_same(
            steps in prop::collection::vec((0..4u8, 0..6u8, 0..6u8, prop::bool::weighted(0.2)), 0..60),
        ) {
            let name = |i: u8| Name::from(["a", "b", "c", "d", "e", "f"][i as usize]);
            let mut folder: BTreeSet<Name> = (0..3).map(name).collect();
            let mut seen = folder.clone();
            let mut collector = Collector::default();
            for (what, one, other, pause) in steps {
                let (one, other) = (name(one), name(other));
                match what {
                    0 if !folder.contains(&one) => {
                        folder.insert(one.clone());
                        collector.add(Added, one);
                    }
                    1 if folder.contains(&one) => collector.add(Modified, one),
                    2 if folder.remove(&one) => collector.add(Removed, one),
                    3 if one != other && folder.remove(&one) => {
                        if !folder.insert(other.clone()) {
                            collector.add(Removed, other.clone());
                        }
                        collector.add(RenamedFrom, one);
                        collector.add(RenamedTo, other);
                    }
                    _ => {}
                }
                if pause {
                    apply(&mut seen, collector.take());
                }
            }
            apply(&mut seen, collector.take());
            prop_assert_eq!(seen, folder);
        }

        #[test]
        fn damaged_buffers(bytes in prop::collection::vec(any::<u8>(), 0..100)) {
            parse(&bytes, |_, _| {});
        }
    }
}
