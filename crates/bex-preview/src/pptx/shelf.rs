//! The decoded pictures of a deck: kept while it is open, and never decoded twice at the same time.
//!
//! Two threads often draw the first slide at once, one because everybody wants to see it and one because the window
//! asked. What one of them has begun to decode, the other leaves to it.

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use super::scene::Recolor;
use crate::api::{Cancel, Fail};

/// How much a deck's pictures may take in memory.
const MAX_KEPT: usize = 32 << 20;
/// How long to wait for a picture that another thread is decoding. That one may work behind everything else on the
/// machine, or hang; after this it is decoded once more.
const PATIENCE: Duration = Duration::from_millis(40);
/// How soon who waits notices that nobody wants the slide any more.
const LOOK: Duration = Duration::from_millis(5);

/// A decoded picture, premultiplied.
pub struct Pixels {
    pub size: (u32, u32),
    pub bytes: Vec<u8>,
    /// How large the file says the picture is, in points.
    pub natural: (f32, f32),
}

impl Pixels {
    /// Puts one empty pixel around the picture.
    pub fn frame(&mut self) {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let mut bytes = vec![0; (w + 2) * (h + 2) * 4];
        for (from, to) in self
            .bytes
            .chunks_exact(w * 4)
            .zip(bytes.chunks_exact_mut((w + 2) * 4).skip(1))
        {
            to[4..4 + w * 4].copy_from_slice(from);
        }
        self.bytes = bytes;
        self.size = (self.size.0 + 2, self.size.1 + 2);
    }
}

/// What was asked of a picture. The same question gets the same pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub part: Arc<str>,
    /// The part of the picture that is needed, as fractions.
    pub region: Option<[f32; 4]>,
    /// Pixels to make of it, or a scale from its own size in points for a picture that is repeated.
    pub size: Size,
    pub recolor: Vec<Recolor>,
    /// With an empty pixel all around, so that nothing is smeared beyond the picture's edges.
    pub framed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Pixels(u32, u32),
    Scale(f32, f32),
}

/// The pictures drawn last.
#[derive(Default)]
pub struct Shelf {
    state: Mutex<State>,
    /// Somebody has finished one, or given it up.
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// Oldest first.
    kept: Vec<(Wanted, Arc<Pixels>)>,
    /// What is being decoded.
    begun: Vec<Wanted>,
}

/// What there is of a picture.
pub enum Look<'a> {
    Kept(Arc<Pixels>),
    /// Nobody is at it. Whoever holds this is.
    Free(Claim<'a>),
    /// Another thread is decoding it.
    Begun,
}

/// The promise to decode a picture. Dropping it lets others try.
pub struct Claim<'a> {
    shelf: &'a Shelf,
    wanted: Wanted,
}

impl Claim<'_> {
    pub fn fill(self, pixels: Pixels) -> Arc<Pixels> {
        let pixels = Arc::new(pixels);
        self.shelf.state().keep(&self.wanted, &pixels);
        pixels
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut state = self.shelf.state();
        if let Some(at) = state.begun.iter().position(|begun| *begun == self.wanted) {
            state.begun.swap_remove(at);
        }
        drop(state);
        self.shelf.changed.notify_all();
    }
}

impl Shelf {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Says what there is, and does not wait.
    pub fn look(&self, wanted: &Wanted) -> Look<'_> {
        let mut state = self.state();
        if let Some(found) = state.get(wanted) {
            return Look::Kept(found);
        }
        if state.begun.contains(wanted) {
            return Look::Begun;
        }
        state.begun.push(wanted.clone());
        Look::Free(Claim {
            shelf: self,
            wanted: wanted.clone(),
        })
    }

    /// The picture, kept from last time, taken over from the thread that is decoding it, or made now.
    pub fn get(
        &self,
        wanted: &Wanted,
        cancel: &Cancel,
        make: impl FnOnce() -> Result<Pixels, Fail>,
    ) -> Result<Arc<Pixels>, Fail> {
        let since = Instant::now();
        loop {
            match self.look(wanted) {
                Look::Kept(found) => return Ok(found),
                Look::Free(claim) => return Ok(claim.fill(make()?)),
                Look::Begun if since.elapsed() >= PATIENCE => {
                    let pixels = Arc::new(make()?);
                    self.state().keep(wanted, &pixels);
                    return Ok(pixels);
                }
                Look::Begun if cancel.is_cancelled() => return Err(Fail::Cancelled),
                Look::Begun => {
                    let state = self.state();
                    // It may have been finished since.
                    if state.begun.contains(wanted) {
                        drop(self.changed.wait_timeout(state, LOOK));
                    }
                }
            }
        }
    }

    pub fn byte_len(&self) -> usize {
        self.state().byte_len()
    }
}

impl State {
    fn get(&mut self, wanted: &Wanted) -> Option<Arc<Pixels>> {
        let at = self.kept.iter().position(|(key, _)| key == wanted)?;
        let found = self.kept.remove(at);
        let pixels = found.1.clone();
        self.kept.push(found);
        Some(pixels)
    }

    fn keep(&mut self, wanted: &Wanted, pixels: &Arc<Pixels>) {
        if pixels.bytes.len() > MAX_KEPT / 2 || self.kept.iter().any(|(key, _)| key == wanted) {
            return;
        }
        self.kept.push((wanted.clone(), pixels.clone()));
        while self.byte_len() > MAX_KEPT {
            self.kept.remove(0);
        }
    }

    fn byte_len(&self) -> usize {
        self.kept.iter().map(|(_, pixels)| pixels.bytes.len()).sum()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use super::*;

    pub fn wanted(part: &str) -> Wanted {
        Wanted {
            part: part.into(),
            region: None,
            size: Size::Pixels(2, 2),
            recolor: Vec::new(),
            framed: false,
        }
    }

    pub fn pixels(bytes: usize) -> Pixels {
        Pixels {
            size: (2, 2),
            bytes: vec![7; bytes],
            natural: (2.0, 2.0),
        }
    }

    #[test]
    fn a_picture_is_decoded_once_for_two_threads() {
        let (shelf, made) = (Shelf::default(), AtomicUsize::new(0));
        let get = || {
            let make = || {
                made.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_millis(8));
                Ok(pixels(16))
            };
            shelf.get(&wanted("a"), &Cancel::new(), make).unwrap()
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(get);
            }
        });
        assert_eq!(made.load(SeqCst), 1);
        assert_eq!(shelf.byte_len(), 16);
        assert!(shelf.state().begun.is_empty());
    }

    #[test]
    fn nobody_waits_long_for_another() {
        let shelf = Shelf::default();
        let Look::Free(claim) = shelf.look(&wanted("a")) else {
            panic!()
        };
        // The other one hangs: it is decoded here in the end.
        let since = Instant::now();
        let made = shelf.get(&wanted("a"), &Cancel::new(), || Ok(pixels(16)));
        assert!(made.is_ok() && since.elapsed() >= PATIENCE);
        // It ends after all, and there is still only one.
        claim.fill(pixels(16));
        assert_eq!(shelf.byte_len(), 16);

        // Who is cancelled doesn't wait that long, and decodes nothing.
        let Look::Free(_claim) = shelf.look(&wanted("b")) else {
            panic!()
        };
        let cancel = Cancel::new();
        cancel.cancel();
        let made = shelf.get(&wanted("b"), &cancel, || panic!("nobody wants it"));
        assert!(matches!(made, Err(Fail::Cancelled)));
    }

    #[test]
    fn what_one_gives_up_another_takes() {
        let shelf = Shelf::default();
        let failed = shelf.get(&wanted("a"), &Cancel::new(), || Err(Fail::Cancelled));
        assert!(matches!(failed, Err(Fail::Cancelled)));
        assert!(matches!(shelf.look(&wanted("a")), Look::Free(_)));
    }

    #[test]
    fn little_is_kept() {
        let shelf = Shelf::default();
        let get = |part: &str, bytes| {
            let made = shelf.get(&wanted(part), &Cancel::new(), || Ok(pixels(bytes)));
            assert!(made.is_ok());
        };
        get("too large", MAX_KEPT / 2 + 1);
        assert_eq!(shelf.byte_len(), 0);
        for part in ["a", "b", "c", "d", "e"] {
            get(part, MAX_KEPT / 4);
        }
        assert_eq!(shelf.byte_len(), MAX_KEPT);
        assert!(matches!(shelf.look(&wanted("a")), Look::Free(_)));
        assert!(matches!(shelf.look(&wanted("e")), Look::Kept(_)));
    }
}
