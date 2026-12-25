//! Files that Bex only looks at, and that it closes when it wants to change them itself.
//!
//! A preview keeps its file open while more of it may be needed: the next page, the next rows. It shares everything, so
//! the file can be renamed and deleted meanwhile. Windows still refuses to put another file in its place, and to rename
//! the folder around it, for as long as there is any handle. A server may know no way around that, and only marks a file
//! as deleted until the last handle is closed: it stays in the list. So whoever keeps such
//! a file open [`register`]s it, and an operation that was refused runs once more inside [`give_way`].
//!
//! Nothing of this costs an operation anything that isn't refused.

use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use parking_lot::{Mutex, RwLock, RwLockReadGuard};

/// Keeps a file open to read more of it later, and can do without.
pub trait GivesWay: Send + Sync {
    /// Closes the file. The next read opens it again, and has to notice if it is another one by then. Returns whether
    /// anything was open. Gives up at `until`: a read from a server that is gone can take a minute.
    fn give_way(&self, until: Instant) -> bool;
}

/// How long an operation waits for reads that are going on, and a read for an operation.
const PATIENCE: Duration = Duration::from_secs(2);

static OPEN: Mutex<Vec<Weak<dyn GivesWay>>> = Mutex::new(Vec::new());

/// Held for reading while a file is opened and registered, and for writing by the operation. Otherwise a decoder in the
/// middle of its work would have the file open again before the operation gets to it.
static TURN: RwLock<()> = RwLock::new(());

/// Take this before opening or reopening a file that gives way, and before any lock that
/// [`give_way`](GivesWay::give_way) needs. Keep it until the file is registered and in its place.
///
/// Blocks for as long as an operation takes, and not for ever: `None` after two seconds, and then go on all the same.
pub fn may_open() -> Option<RwLockReadGuard<'static, ()>> {
    TURN.try_read_for(PATIENCE)
}

/// From now on this is asked to close its file when Bex needs it. For as long as it lives.
pub fn register(open: &Arc<impl GivesWay + 'static>) {
    let weak = Arc::downgrade(open);
    let mut all = OPEN.lock();
    all.retain(|open| open.strong_count() > 0);
    all.push(weak);
}

/// Closes all files that are only looked at, and does something before any of them is opened again. `act` is told
/// whether one was open. Blocks.
///
/// All of them, and not only the one in question: the same file has many paths, through a mapped drive, the share
/// behind it, a link or a short name. Opening the others again costs next to nothing.
pub fn give_way<R>(act: impl FnOnce(bool) -> R) -> R {
    let until = Instant::now() + PATIENCE;
    let turn = TURN.try_write_until(until);
    if turn.is_none() {
        log::debug!("a file is being opened for a preview, and that takes long");
    }
    let open: Vec<_> = OPEN.lock().iter().filter_map(Weak::upgrade).collect();
    let mut any = false;
    for open in open {
        any |= open.give_way(until);
    }
    act(any)
}

/// For tests that look whether something is open: any other may close it.
#[cfg(test)]
pub(crate) static ALONE: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicBool, Ordering::SeqCst},
        thread,
    };

    use super::*;

    struct Looker(AtomicBool);

    impl GivesWay for Looker {
        fn give_way(&self, _: Instant) -> bool {
            self.0.swap(false, SeqCst)
        }
    }

    #[test]
    fn everything_is_closed_until_it_is_done() {
        let _alone = ALONE.lock();
        let looker = Arc::new(Looker(AtomicBool::new(true)));
        register(&looker);
        let again = give_way(|any| {
            assert!(any);
            assert!(!looker.0.load(SeqCst));
            // Somebody who reads on meanwhile waits for the end.
            let other = looker.clone();
            let again = thread::spawn(move || {
                let turn = may_open();
                other.0.store(true, SeqCst);
                turn.is_some()
            });
            thread::sleep(Duration::from_millis(50));
            assert!(!looker.0.load(SeqCst));
            again
        });
        assert!(again.join().unwrap());
        assert!(looker.0.load(SeqCst));
    }

    #[test]
    fn who_has_gone_is_forgotten() {
        let _alone = ALONE.lock();
        let looker = Arc::new(Looker(AtomicBool::new(true)));
        register(&looker);
        let gone = Arc::downgrade(&looker);
        drop(looker);
        assert_eq!(give_way(|_| 7), 7);
        assert!(gone.upgrade().is_none());
    }
}
