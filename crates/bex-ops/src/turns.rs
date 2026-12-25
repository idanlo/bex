//! Which small file is next, and from which folder.
//!
//! On a disk of this PC they go in the order they were found. On a network drive that is the slowest order there is:
//! Windows makes, moves and deletes about one file at a time in one folder of a server, however many threads ask, and
//! files that were found one after the other are in one folder. So there each folder has a queue of its own, and a
//! thread gets a file from the folder in which the fewest others work.
//!
//! Only the oldest folders take turns, not all of them: a folder that is begun is also finished soon. A cancel leaves
//! fewer of them half done, and what is known about a folder ([`there`](crate::there)) can be forgotten.

use std::collections::{HashMap, VecDeque};

/// So many folders for each thread take turns. With one for each, the last files of a job would all be in few folders.
const FOLDERS_PER_THREAD: usize = 4;

/// Names a folder. What isn't in a folder of the job goes together under 0: these are the chosen items, and they all go
/// into one folder.
pub(crate) type FolderId = usize;

/// Work in the order it is to be done.
pub(crate) struct Turns<T> {
    /// How many folders take turns. 0: everything goes in the order it came.
    folders: usize,
    in_order: VecDeque<T>,
    by_folder: HashMap<FolderId, VecDeque<T>>,
    /// The folders that have something in `by_folder`. The first ones take turns, and of these whoever had its turn is
    /// the last.
    turns: VecDeque<FolderId>,
    /// The folders that threads are busy in, once for each thread.
    busy: Vec<FolderId>,
    len: usize,
}

impl<T> Turns<T> {
    /// In the order it comes.
    pub fn new() -> Self {
        Self {
            folders: 0,
            in_order: VecDeque::new(),
            by_folder: HashMap::new(),
            turns: VecDeque::new(),
            busy: Vec::new(),
            len: 0,
        }
    }

    /// From now on, that many threads are to work in different folders. Before anything is queued.
    pub fn spread(&mut self, threads: usize) {
        debug_assert!(self.is_empty());
        self.folders = threads * FOLDERS_PER_THREAD;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn push_back(&mut self, folder: FolderId, work: T) {
        self.queue(folder).push_back(work);
    }

    /// Before everything else in its folder.
    pub fn push_front(&mut self, folder: FolderId, work: T) {
        self.queue(folder).push_front(work);
    }

    /// Where the work of a folder waits, for one that is about to be put in.
    fn queue(&mut self, folder: FolderId) -> &mut VecDeque<T> {
        self.len += 1;
        if self.folders == 0 {
            return &mut self.in_order;
        }
        let queue = self.by_folder.entry(folder).or_default();
        if queue.is_empty() {
            self.turns.push_back(folder);
        }
        queue
    }

    /// The next one. Looks at no more than the folders that take turns, whatever is queued.
    pub fn take(&mut self) -> Option<T> {
        if self.folders == 0 {
            let work = self.in_order.pop_front()?;
            self.len -= 1;
            return Some(work);
        }
        let in_turn = self.turns.iter().take(self.folders).enumerate();
        // The first of several that are equal: the one whose turn is the longest ago.
        let (at, _) = in_turn.min_by_key(|(_, folder)| self.threads_in(**folder))?;
        let folder = self.turns.remove(at)?;
        let queue = self.by_folder.get_mut(&folder)?;
        let work = queue.pop_front()?;
        self.len -= 1;
        if queue.is_empty() {
            self.by_folder.remove(&folder);
        } else {
            self.turns
                .insert(self.turns.len().min(self.folders - 1), folder);
        }
        Some(work)
    }

    fn threads_in(&self, folder: FolderId) -> usize {
        self.busy.iter().filter(|busy| **busy == folder).count()
    }

    /// A thread begins something in a folder, wherever it had it from.
    pub fn begin(&mut self, folder: FolderId) {
        if self.folders > 0 {
            self.busy.push(folder);
        }
    }

    /// It has ended it.
    pub fn end(&mut self, folder: FolderId) {
        if let Some(at) = self.busy.iter().position(|busy| *busy == folder) {
            self.busy.swap_remove(at);
        }
    }

    /// Everything that is left, folder by folder.
    pub fn take_all(&mut self) -> Vec<T> {
        let mut all: Vec<T> = self.in_order.drain(..).collect();
        for folder in self.turns.drain(..) {
            all.extend(self.by_folder.remove(&folder).into_iter().flatten());
        }
        self.len = 0;
        all
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Folder 1 with its files, then folder 2 with its files, as a listing finds them.
    fn turns(threads: usize, folders: usize, files: usize) -> Turns<(usize, usize)> {
        let mut turns = Turns::new();
        turns.spread(threads);
        for folder in 1..=folders {
            (0..files).for_each(|file| turns.push_back(folder, (folder, file)));
        }
        turns
    }

    /// What `threads` threads do that all take equally long. Each row is what they have at the same time.
    fn rounds(turns: &mut Turns<(usize, usize)>, threads: usize) -> Vec<Vec<(usize, usize)>> {
        let mut rounds = Vec::new();
        while !turns.is_empty() {
            let mut now = Vec::new();
            for _ in 0..threads {
                if let Some(work) = turns.take() {
                    turns.begin(work.0);
                    now.push(work);
                }
            }
            now.iter().for_each(|work| turns.end(work.0));
            rounds.push(now);
        }
        assert!(turns.take().is_none());
        assert!(turns.by_folder.is_empty() && turns.turns.is_empty() && turns.busy.is_empty());
        rounds
    }

    fn folders_in(round: &[(usize, usize)]) -> usize {
        let mut folders: Vec<_> = round.iter().map(|(folder, _)| *folder).collect();
        folders.sort_unstable();
        folders.dedup();
        folders.len()
    }

    fn is_everything_once(rounds: &[Vec<(usize, usize)>], folders: usize, files: usize) {
        let mut all: Vec<_> = rounds.iter().flatten().copied().collect();
        all.sort_unstable();
        let wanted = (1..=folders).flat_map(|folder| (0..files).map(move |file| (folder, file)));
        assert!(all.into_iter().eq(wanted));
    }

    #[test]
    fn a_disk_of_this_pc_keeps_the_order() {
        let mut turns = Turns::new();
        for (folder, work) in [(1, 'a'), (1, 'b'), (2, 'c'), (1, 'd')] {
            turns.push_back(folder, work);
        }
        turns.push_front(3, 'z');
        turns.begin(1);
        assert_eq!(turns.len(), 5);
        let order: String = std::iter::from_fn(|| turns.take()).collect();
        assert_eq!(order, "zabcd");
        turns.end(1);
        assert!(turns.is_empty() && turns.busy.is_empty());
    }

    #[test]
    fn no_two_threads_in_one_folder_while_there_are_others() {
        let mut turns = turns(16, 25, 20);
        let rounds = rounds(&mut turns, 16);
        is_everything_once(&rounds, 25, 20);
        assert_eq!(rounds.len(), 500usize.div_ceil(16), "nobody ever waits");
        // Only at the very end can there be too few folders left.
        let shared = rounds.iter().filter(|now| folders_in(now) < now.len());
        assert!(shared.count() <= 1);
    }

    #[test]
    fn a_folder_keeps_its_order_and_all_get_their_turn() {
        let mut turns = turns(2, 3, 4);
        let all: Vec<_> = rounds(&mut turns, 1).concat();
        let wanted: Vec<_> = (0..4)
            .flat_map(|file| (1..=3).map(move |f| (f, file)))
            .collect();
        assert_eq!(all, wanted);
    }

    #[test]
    fn one_folder_is_shared_by_all() {
        let mut turns = turns(16, 1, 100);
        let rounds = rounds(&mut turns, 16);
        assert_eq!(rounds.len(), 100usize.div_ceil(16));
        let files: Vec<_> = rounds.concat().iter().map(|(_, file)| *file).collect();
        assert!(files.is_sorted(), "in the order they were found");
    }

    #[test]
    fn few_folders_are_shared_evenly() {
        let mut turns = turns(16, 3, 100);
        for now in rounds(&mut turns, 16).iter().take(15) {
            for folder in 1..=3 {
                let threads = now.iter().filter(|work| work.0 == folder).count();
                assert!((5..=6).contains(&threads), "{now:?}");
            }
        }
    }

    #[test]
    fn a_thread_that_takes_long_keeps_others_out_of_its_folder() {
        let mut turns = turns(4, 3, 5);
        let slow = turns.take().unwrap();
        turns.begin(slow.0);
        // One other thread: it does everything else before it joins the slow one.
        for _ in 0..10 {
            let work = turns.take().unwrap();
            turns.begin(work.0);
            assert_ne!(work.0, slow.0);
            turns.end(work.0);
        }
        assert_eq!(turns.take(), Some((slow.0, 1)));
    }

    #[test]
    fn ten_thousand_folders() {
        const FOLDERS: usize = 10_000;
        let mut turns = turns(16, FOLDERS, 5);
        assert_eq!(turns.len(), FOLDERS * 5);
        let start = Instant::now();
        let rounds = rounds(&mut turns, 16);
        let took = start.elapsed();
        is_everything_once(&rounds, FOLDERS, 5);
        let shared = rounds.iter().filter(|now| folders_in(now) < now.len());
        assert!(shared.count() <= 2);
        // The first folders come first: never more than those that take turns are begun and not finished.
        let mut left = HashMap::new();
        for (folder, _) in rounds.concat() {
            *left.entry(folder).or_insert(5) -= 1;
            left.retain(|_, left| *left > 0);
            assert!(left.len() <= 16 * FOLDERS_PER_THREAD);
        }
        // Without optimization, on a busy computer. It is the thousandth part of what the server takes for them.
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn what_comes_later_takes_its_turn_too() {
        let mut turns = turns(1, 6, 2);
        assert_eq!(turns.take(), Some((1, 0)));
        turns.push_back(7, (7, 0));
        turns.push_front(2, (2, 9));
        let rest: Vec<_> = rounds(&mut turns, 1).concat();
        assert_eq!(rest.len(), 13);
        assert_eq!(rest[0], (2, 9));
        assert_eq!(rest.iter().filter(|work| work.0 == 7).count(), 1);
    }

    #[test]
    fn what_is_left_comes_folder_by_folder() {
        let mut turns = turns(16, 3, 2);
        turns.take();
        let left = turns.take_all();
        assert_eq!(left.len(), 5);
        assert!(turns.is_empty() && turns.take().is_none());
        let folders: Vec<_> = left.iter().map(|(folder, _)| *folder).collect();
        assert_eq!(folders, [2, 2, 3, 3, 1]);
    }
}
