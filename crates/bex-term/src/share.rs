//! Command Prompt on a share. It can't be in a folder without a drive letter, so `pushd` lends the share one, takes it
//! back when the prompt ends with `exit`, and leaves it behind when its window is closed.

use bex_core::path::LocalPath;

/// The drive letter that a share has as long as a terminal is open.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LentDrive {
    letter: char,
    share: LocalPath,
}

impl LentDrive {
    /// Finds the letter in the first folder a shell reports after it was sent to `folder`. `None` if it isn't there, so
    /// that a drive of the person is never taken for a lent one.
    pub fn find(folder: &LocalPath, first: &LocalPath) -> Option<Self> {
        let drive = Self {
            letter: first.drive_letter()?,
            share: folder.root(),
        };
        drive.on_share(first)?.is_same(folder).then_some(drive)
    }

    /// The same folder without the letter, which nobody knows outside of this terminal. `None` for one elsewhere.
    pub fn on_share(&self, folder: &LocalPath) -> Option<LocalPath> {
        if folder.drive_letter()? != self.letter {
            return None;
        }
        let folder = folder.display();
        let inside = folder.get(2..)?.trim_start_matches('\\');
        let share = self.share.display();
        LocalPath::parse(&format!("{}\\{inside}", share.trim_end_matches('\\')))
    }

    /// Takes the letter back, once the shell has ended. Asks the network: can take long.
    pub fn take_back(&self) {
        #[cfg(windows)]
        crate::win::drives::take_back(self.letter, &self.share);
    }
}

/// The drive letters in use, one bit for each.
pub(crate) fn drive_letters() -> u32 {
    #[cfg(windows)]
    return crate::win::drives::letters();
    #[cfg(not(windows))]
    0
}

/// Takes back every letter that the share of `folder` has got since `before`. What somebody uses stays.
pub(crate) fn take_back_new(folder: &LocalPath, before: u32) {
    let new = drive_letters() & !before;
    let letters = ('A'..='Z').enumerate();
    for (_, letter) in letters.filter(|(at, _)| new & (1 << at) != 0) {
        let share = folder.root();
        LentDrive { letter, share }.take_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(text: &str) -> LocalPath {
        LocalPath::parse(text).unwrap()
    }

    #[test]
    fn finds_the_letter() {
        let find = |folder, first| LentDrive::find(&local(folder), &local(first));
        let drive = find(r"\\srv\share\a b\שלום", r"Y:\a b\שלום").unwrap();
        assert_eq!((drive.letter, &drive.share), ('Y', &local(r"\\srv\share")));
        for (folder, there) in [
            (r"Y:\", Some(r"\\srv\share")),
            (r"Y:\x\y", Some(r"\\srv\share\x\y")),
            (r"C:\x", None),
            (r"\\srv\other", None),
        ] {
            assert_eq!(drive.on_share(&local(folder)), there.map(local), "{folder}");
        }
        assert!(find(r"\\srv\share", r"Z:\").is_some());
        // The profile of cmd went elsewhere, or the share wasn't there.
        assert_eq!(find(r"\\srv\share\a", r"C:\Users\x"), None);
        assert_eq!(find(r"\\srv\share\a", r"\\srv\share\a"), None);
    }
}
