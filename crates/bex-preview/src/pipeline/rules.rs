//! When things happen, and how much is kept. Numbers to tune, all in one place.

use std::time::Duration;

use crate::api::{FileKind, Reach};

/// The timing and the limits of a [`Session`](super::Session). [`Rules::default`] is what Bex uses.
///
/// Windows repeats a held key every 33 ms at most.
#[derive(Clone, Debug)]
pub struct Rules {
    /// A selection this long after the one before is loaded in full at once: a single key press gets its preview
    /// without waiting.
    pub at_once_after: Duration,
    /// Otherwise what takes longer than a held key waits until the selection has rested for this long. What is as
    /// quick as that is loaded for every item that a worker gets to, also while the key repeats.
    pub rest: Duration,
    /// The same for loads that cost [`Heavy`](crate::Cost::Heavy).
    pub heavy_rest: Duration,
    /// Rest before neighbours are loaded ahead. While the selection moves on, the one after the next is loaded without:
    /// it is there by the time it is selected, which the next one would not be.
    pub prefetch_rest: Duration,
    /// Rest after the last change of the preview's size, before pictures are decoded again for it.
    pub resize_rest: Duration,
    /// A neighbour that is still loading when it is selected gets this long. Then a worker of the foreground begins too,
    /// and the first one to finish wins: the other works behind everything else on the machine, or its decoder hangs.
    pub ahead_patience: Duration,
    /// Quiet after the last change of the shown file, before it is loaded again.
    pub reload_rest: Duration,
    /// A file that never comes to rest, such as a log that is being written, is loaded again this often. Less often if
    /// loading takes long: never more than a fifth of the time is spent on it.
    pub reload_most: Duration,
    /// A load that has not ended after this long is given up for a newer version of the file.
    pub reload_patience: Duration,
    /// How long a preview stays after its item is no longer selected, if nothing else can be shown. Counted from then
    /// and not from the newest selection: with a held key it would otherwise stand under the name of every file that
    /// goes by.
    ///
    /// A photo that comes late, of a file that was passed, stays no longer either, and goes when the selection has rested
    /// for this long.
    pub hold_previous: Duration,
    /// A photo that is being decoded when the selection moves on is given up this long after that. Until then it may
    /// finish, so that something goes by while a key is held; once the selection rests it is given up at once.
    pub finish_passed: Duration,
    /// When a preview that is still loading may say so, counted from when it may begin.
    pub spinner: Duration,
    /// How long a decoder may take to react to being cancelled before its thread is given up.
    pub stuck: Duration,
    /// How many given-up threads there may be at once for one drive or share. When there are more, its files are reported
    /// as taking too long.
    pub most_stuck: usize,
    /// Threads end, and the cache shrinks, this long after the last selection.
    pub idle: Duration,
    /// What colouring code needs is given back after this long without any: up to 100 MB, for TypeScript.
    pub idle_grammars: Duration,
    /// Bytes of finished previews that are kept for coming back to.
    pub cache: usize,
    /// The same after `idle`.
    pub idle_cache: usize,
    /// How many finished previews are kept, however small they are.
    pub kept: usize,
    /// Bytes of small pictures that are kept, besides.
    pub thumbnails: usize,
    /// Documents open at the same time, the one on screen included: PDFs, slides, spreadsheets.
    pub documents: usize,
    /// Bytes of drawn pages of one document.
    pub pages: usize,
    /// The largest file that is read whole without asking, on a disk of this PC and on a network share alike. A setting:
    /// "Largest file to preview". What it is about is in [`largest`](Self::largest).
    pub largest_local: u64,
    /// The same on S3 and other servers, and for what is only in the cloud. Never more than `largest_local`.
    pub largest_remote: u64,
    /// The same for a PowerPoint deck on S3 and other servers.
    pub largest_remote_deck: u64,
    /// Whether neighbours are loaded ahead at all. Off while Windows saves energy.
    pub prefetch: bool,
    /// Whether the UI's browser control is running. Then a web page is shown as fast as anything else, and its source
    /// isn't needed to pass the time.
    pub warm_browser: bool,
}

impl Default for Rules {
    fn default() -> Self {
        let ms = Duration::from_millis;
        Self {
            at_once_after: ms(200),
            rest: ms(80),
            heavy_rest: ms(250),
            prefetch_rest: ms(120),
            resize_rest: ms(120),
            ahead_patience: ms(150),
            reload_rest: ms(200),
            reload_most: ms(1000),
            reload_patience: ms(10_000),
            hold_previous: ms(100),
            finish_passed: ms(500),
            spinner: ms(400),
            stuck: ms(2000),
            most_stuck: 2,
            idle: ms(30_000),
            idle_grammars: ms(10_000),
            cache: 96 << 20,
            idle_cache: 24 << 20,
            kept: 500,
            thumbnails: 16 << 20,
            documents: 2,
            pages: 48 << 20,
            largest_local: 128 << 20,
            largest_remote: 8 << 20,
            largest_remote_deck: 64 << 20,
            prefetch: true,
            warm_browser: false,
        }
    }
}

impl Rules {
    /// The largest file of this kind that is loaded without asking. Of a Word file on this PC it is the text that is
    /// compared with it, not the file.
    pub fn largest(&self, kind: FileKind, reach: Reach) -> u64 {
        use FileKind::*;
        match kind {
            // Of these only parts are read, however large they are.
            Text | Code | Json | Xml | Log | Csv | Tsv | Unknown | AsText | AsHex | Zip
            | SevenZ | Tar | CompressedTar | Rar | Iso | Cabinet | Folder | Program | Shortcut
            | InternetShortcut | Video | Audio | LegacyOffice | Metafile => u64::MAX,
            // So it is with slides: the list of the parts, and then those of each slide that is on the screen. From a
            // server that asks for each request, though, a slide with photos is as much as many a file is, so there it
            // has a limit, only a higher one. Of a file that is only in the cloud reading a part fetches all of it, so
            // there a deck is like any other file.
            Pptx if matches!(reach, Reach::Local | Reach::Share) => u64::MAX,
            Pptx if reach == Reach::Remote => self.largest_remote_deck.min(self.largest_local),
            _ => match reach {
                // One limit for both: a network drive never previews by itself what this PC would ask about.
                Reach::Local | Reach::Share => self.largest_local,
                Reach::Remote | Reach::CloudPlaceholder => {
                    self.largest_remote.min(self.largest_local)
                }
            },
        }
    }
}

/// The items to load ahead when the selection is at `at` of `count`: the next two in the direction it came from, then
/// one behind. Pass them to [`Session::show`](super::Session::show) in this order.
pub fn nearby(at: usize, came_from: Option<usize>, count: usize) -> impl Iterator<Item = usize> {
    let back = came_from.is_some_and(|from| from > at);
    let step = move |n: isize| at.checked_add_signed(if back { -n } else { n });
    [step(1), step(2), step(-1)]
        .into_iter()
        .flatten()
        .filter(move |i| *i < count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ahead_and_behind() {
        let list = |at, from, count| nearby(at, from, count).collect::<Vec<_>>();
        assert_eq!(list(5, Some(4), 10), [6, 7, 4]);
        assert_eq!(list(5, Some(6), 10), [4, 3, 6]);
        assert_eq!(list(5, None, 10), [6, 7, 4]);
        assert_eq!(list(0, Some(1), 10), [1]);
        assert_eq!(list(9, Some(8), 10), [8]);
        assert_eq!(list(0, None, 1), [0usize; 0]);
    }

    #[test]
    fn limits() {
        use FileKind::*;
        use Reach::*;
        const MB: u64 = 1 << 20;
        let rules = Rules::default();
        let of = |kind| [Local, Share, Remote, CloudPlaceholder].map(|at| rules.largest(kind, at));
        for kind in [
            Jpeg, Heif, Svg, Pdf, Docx, Rtf, Xlsx, OtherSheet, Markdown, Html, Font,
        ] {
            assert_eq!(of(kind), [128 * MB, 128 * MB, 8 * MB, 8 * MB], "{kind:?}");
        }
        assert_eq!(of(Pptx), [u64::MAX, u64::MAX, 64 * MB, 8 * MB]);
        for kind in [Log, Csv, Zip, CompressedTar, Video] {
            assert_eq!(of(kind), [u64::MAX; 4], "{kind:?}");
        }
    }

    /// Nowhere is a file loaded that this PC would ask about, and what is set for this PC doesn't raise the limits of S3.
    #[test]
    fn the_setting_is_a_limit_everywhere() {
        use Reach::*;
        let largest = |largest_local, kind| {
            let rules = Rules {
                largest_local,
                ..Rules::default()
            };
            [Local, Share, Remote, CloudPlaceholder].map(|at| rules.largest(kind, at))
        };
        const MB: u64 = 1 << 20;
        let (most, gb) = (u64::MAX, 1 << 30);
        for (set, pdf, deck) in [
            (3 * MB, [3 * MB; 4], [most, most, 3 * MB, 3 * MB]),
            (
                20 * MB,
                [20 * MB, 20 * MB, 8 * MB, 8 * MB],
                [most, most, 20 * MB, 8 * MB],
            ),
            (gb, [gb, gb, 8 * MB, 8 * MB], [most, most, 64 * MB, 8 * MB]),
            (
                most,
                [most, most, 8 * MB, 8 * MB],
                [most, most, 64 * MB, 8 * MB],
            ),
        ] {
            assert_eq!(largest(set, FileKind::Pdf), pdf);
            assert_eq!(largest(set, FileKind::Pptx), deck);
        }
    }
}
