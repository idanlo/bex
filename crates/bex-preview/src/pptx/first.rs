//! The first slide, drawn before anybody hears of the deck.
//!
//! A deck is open long before a slide with photos is drawn. If it were shown at once, a white sheet would stand there and
//! turn into the slide a moment later, and the window would ask for the slide that is being drawn already, so that two
//! threads would share the processors for the same pixels. So the deck is held back until its first slide is there, but
//! not for long. Whoever asks for the slide meanwhile waits for it.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use super::{SlideDeck, painter};
use crate::api::{Bitmap, Cancel, Fail};

/// How long a deck is held back at most. After that the number of its slides is better than nothing: the file before it
/// is still shown for this long, and a little later an icon would take its place.
const HELD: Duration = Duration::from_millis(80);
/// How soon who waits notices that nobody wants the slide any more.
const LOOK: Duration = Duration::from_millis(5);
/// As for the other threads that read files.
const STACK: usize = 8 << 20;

/// The first slide while it is drawn ahead, and until it has been handed over.
#[derive(Default)]
pub struct First {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    px: (u16, u16),
    /// Threads that wait for it.
    waiting: usize,
    /// It is drawn behind everything else on the machine, because it is loaded ahead.
    low: bool,
    slide: Slide,
}

#[derive(Default)]
enum Slide {
    /// It is drawn when somebody asks for it, as any other.
    #[default]
    No,
    Begun,
    Drawn(Bitmap),
}

/// The promise to draw it. Dropping it lets others try, also when a decoder panics.
struct Promise<'a>(&'a First);

impl Drop for Promise<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if matches!(state.slide, Slide::Begun) {
            state.slide = Slide::No;
        }
        drop(state);
        self.0.changed.notify_all();
    }
}

impl First {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until it is no longer being drawn. `false` if that takes too long.
    fn wait(&self, cancel: &Cancel, most: Duration) -> bool {
        let since = Instant::now();
        let mut state = self.state();
        while matches!(state.slide, Slide::Begun) {
            if cancel.is_cancelled() || since.elapsed() >= most {
                return false;
            }
            let waited = self.changed.wait_timeout(state, LOOK);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }

    /// The slide if it was drawn ahead for this size; one that is being drawn is waited for. The last who waited takes it
    /// away: nothing of it stays here.
    pub fn take(&self, px: (u16, u16), cancel: &Cancel) -> Result<Option<Bitmap>, Fail> {
        let mut state = self.state();
        // Somebody looks at it now: that is not to wait for a thread that everything else goes before.
        let is_late = matches!(state.slide, Slide::Begun) && state.low && !painter::is_low();
        if state.px != px || is_late {
            return Ok(None);
        }
        state.waiting += 1;
        drop(state);
        self.wait(cancel, Duration::MAX);
        let mut state = self.state();
        state.waiting -= 1;
        let last = state.waiting == 0;
        match &state.slide {
            Slide::No => Ok(None),
            Slide::Begun => Err(Fail::Cancelled),
            Slide::Drawn(slide) if !last => Ok(Some(slide.clone())),
            Slide::Drawn(_) => match std::mem::take(&mut state.slide) {
                Slide::Drawn(slide) => Ok(Some(slide)),
                _ => Ok(None),
            },
        }
    }
}

/// Begins to draw the first slide on a thread of its own, which ends with it, and waits for it a little.
pub fn draw(deck: &Arc<SlideDeck>, px: (u16, u16), cancel: &Cancel) {
    // A new thread does not stand behind the others by itself, as one does that loads ahead.
    let low = painter::is_low();
    *deck.first.state() = State {
        px,
        low,
        slide: Slide::Begun,
        waiting: 0,
    };
    let (its, stop) = (deck.clone(), cancel.clone());
    let started = thread::Builder::new()
        .name("bex first slide".into())
        .stack_size(STACK)
        .spawn(move || {
            #[cfg(windows)]
            {
                crate::win::no_boost();
                if low {
                    crate::win::lower_priority();
                }
            }
            let _promise = Promise(&its.first);
            let drawn = catch_unwind(AssertUnwindSafe(|| its.draw_or_stand_in(0, px, &stop)));
            // Whatever went wrong shows once more when the slide is asked for, and is dealt with there.
            if let Ok(Ok(slide)) = drawn {
                its.first.state().slide = Slide::Drawn(slide);
            }
        });
    if let Err(error) = started {
        log::debug!("pptx: no thread for the first slide: {error}");
        drop(Promise(&deck.first));
        return;
    }
    deck.first.wait(cancel, HELD);
}

#[cfg(test)]
mod tests {
    use super::*;

    const PX: (u16, u16) = (40, 30);

    fn begun() -> First {
        let first = First::default();
        *first.state() = State {
            px: PX,
            slide: Slide::Begun,
            ..State::default()
        };
        first
    }

    fn picture() -> Bitmap {
        Bitmap::from_bgra(1, 1, vec![9; 4]).unwrap()
    }

    #[test]
    fn all_who_wait_get_it_and_nothing_stays() {
        let (first, cancel) = (begun(), Cancel::new());
        let got = thread::scope(|scope| {
            let takers: Vec<_> = (0..3)
                .map(|_| scope.spawn(|| first.take(PX, &cancel).unwrap()))
                .collect();
            while first.state().waiting < 3 {
                thread::yield_now();
            }
            // Another size is another drawing, and not worth waiting for.
            assert!(first.take((80, 60), &cancel).unwrap().is_none());
            first.state().slide = Slide::Drawn(picture());
            drop(Promise(&first));
            let got = takers.into_iter().map(|taker| taker.join().unwrap());
            got.collect::<Vec<_>>()
        });
        assert!(got.iter().all(|slide| slide.as_ref() == Some(&picture())));
        assert!(first.take(PX, &cancel).unwrap().is_none());
    }

    #[test]
    fn one_that_fails_is_left_to_who_asks() {
        let (first, cancel) = (begun(), Cancel::new());
        thread::scope(|scope| {
            let taker = scope.spawn(|| first.take(PX, &cancel).unwrap());
            _ = thread::Builder::new().spawn_scoped(scope, || {
                let _promise = Promise(&first);
            });
            assert!(taker.join().unwrap().is_none());
        });
    }

    #[test]
    fn a_slow_one_holds_nobody_for_long() {
        let (first, cancel) = (begun(), Cancel::new());
        let since = Instant::now();
        assert!(!first.wait(&cancel, Duration::from_millis(20)));
        assert!(since.elapsed() >= Duration::from_millis(20));
        // What is loaded ahead is overtaken by who looks at it.
        first.state().low = true;
        assert!(first.take(PX, &cancel).unwrap().is_none());
        first.state().low = false;
        cancel.cancel();
        assert!(!first.wait(&cancel, Duration::MAX));
        assert!(matches!(first.take(PX, &cancel), Err(Fail::Cancelled)));
        assert_eq!(first.state().waiting, 0);
    }
}
