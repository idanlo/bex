//! Says how far a transfer really is.
//!
//! Whoever copies a file counts what it reads and writes. But parts arrive side by side long before they are read, and
//! written bytes wait here until the server has them. Without a word about that, 40 MB of an upload would be done at once
//! and nothing for the next ten seconds.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering::Relaxed},
};

use bex_core::job::Transit;

/// Bytes at the start of a request that aren't content yet. A server that hangs up after them has taken nothing.
const HEAD: i64 = 4096;

/// What one reader or writer has on its way. Nothing of it is left when this is dropped.
#[derive(Debug, Default)]
pub(crate) struct OnWay {
    transit: Option<Transit>,
    mine: AtomicI64,
}

impl OnWay {
    /// For whoever is watching on this thread: see [`Transit::watch`].
    pub fn here() -> Arc<Self> {
        Arc::new(Self {
            transit: Transit::current(),
            mine: AtomicI64::new(0),
        })
    }

    /// More bytes that arrived and weren't read yet, or fewer that were written and aren't sent yet.
    pub fn add(&self, bytes: usize) {
        self.change(bytes as i64);
    }

    /// The other way round.
    pub fn take(&self, bytes: usize) {
        self.change(-(bytes as i64));
    }

    fn change(&self, bytes: i64) {
        if let Some(transit) = &self.transit {
            self.mine.fetch_add(bytes, Relaxed);
            transit.add(bytes);
        }
    }
}

impl Drop for OnWay {
    fn drop(&mut self) {
        self.change(-self.mine.load(Relaxed));
    }
}

/// The content of one request on its way to the server.
#[derive(Debug)]
pub(crate) struct Sending {
    way: Arc<OnWay>,
    /// What this try has sent, with its head.
    sent: AtomicI64,
}

impl Sending {
    pub fn new(way: &Arc<OnWay>) -> Arc<Self> {
        Arc::new(Self {
            way: way.clone(),
            sent: AtomicI64::new(0),
        })
    }

    /// The system has taken so many bytes.
    pub fn sent(&self, bytes: usize) {
        let before = self.sent.fetch_add(bytes as i64, Relaxed);
        self.way
            .change(content(before + bytes as i64) - content(before));
    }

    /// It has to be sent again.
    pub fn failed(&self) {
        self.way.change(-content(self.sent.swap(0, Relaxed)));
    }

    /// The server has all of it.
    pub fn arrived(&self, bytes: usize) {
        self.failed();
        self.way.add(bytes);
    }
}

fn content(sent: i64) -> i64 {
    (sent - HEAD).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_left_on_the_way() {
        let transit = Transit::default();
        transit.watch(|| {
            let way = OnWay::here();
            way.take(100_000);
            let part = Sending::new(&way);
            part.sent(3000);
            assert_eq!(transit.get(), -100_000, "that was the head");
            part.sent(11_096);
            assert_eq!(transit.get(), -90_000);
            part.failed();
            assert_eq!(transit.get(), -100_000);
            part.sent(50_000);
            part.arrived(40_000);
            assert_eq!(transit.get(), -60_000);
            drop(way);
            assert_eq!(transit.get(), -60_000, "the part still has it");
            drop(part);
            assert_eq!(transit.get(), 0);
        });
        assert!(OnWay::here().transit.is_none(), "nobody watches any more");
    }
}
