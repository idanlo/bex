//! The first slide, drawn before anybody asks for it.
//!
//! A deck is open long before a slide with photos is drawn. If it were shown at once, a white sheet would stand there and
//! turn into the slide a moment later, and the window would ask for the slide that is being drawn already, so that two
//! threads would share the processors for the same pixels. So such a deck is held back until its first slide is there,
//! but not for long. Whoever asks for the slide meanwhile waits for it. A deck whose first slide has no pictures to
//! decode is not held back: that slide is there with the next frame, and waiting would only make all others later.
//!
//! In Quick Look the window asks for a smaller slide than the request says, because the small slides stand beside it, and
//! that is known only once the deck is open. So what it asked for is remembered, and the first slide of the next deck is
//! drawn for that. As long as it isn't known a deck is not held back there, and the drawing is given up as soon as the
//! window asks for another size: the processors are for the one that stays.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use super::{SlideDeck, fit, painter};
use crate::api::{Bitmap, Cancel, Fail};

/// How long a deck is held back at most. After that the number of its slides is better than nothing: the file before it
/// is still shown for this long, and a little later an icon would take its place.
const HELD: Duration = Duration::from_millis(80);
/// How soon who waits notices that nobody wants the slide any more.
const LOOK: Duration = Duration::from_millis(5);
/// What is asked for this long after a deck was opened may be for a window that has changed its size since.
const SOON: Duration = Duration::from_millis(400);
/// As for the other threads that read files.
const STACK: usize = 8 << 20;

type Px = (u16, u16);

/// What a window asks for once a deck is open, by what the request for the deck said.
#[derive(Default)]
struct Asked(Vec<(Shape, Px)>);

/// All that decides about it. Two decks alike in this are shown in the same place.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    request: Px,
    /// It has several slides that are wider than high: Quick Look shows small ones beside the large one.
    strip: bool,
}

/// What windows have asked for, in all of Bex.
static ASKED: Mutex<Asked> = Mutex::new(Asked(Vec::new()));

impl Asked {
    /// The pane, Quick Look and its full screen, on two screens, and some to spare.
    const MOST: usize = 8;

    fn get(&self, shape: Shape) -> Option<Px> {
        let found = self.0.iter().find(|(known, _)| *known == shape)?;
        Some(found.1)
    }

    fn learn(&mut self, shape: Shape, px: Px) {
        self.0.retain(|(known, _)| *known != shape);
        // Only as the strip takes it away: as high, and less wide. Anything else is a zoom, or another window.
        let request = shape.request;
        let beside = shape.strip && is_wide(request) && px.1 == request.1 && px.0 < request.0;
        if px == request || beside {
            if self.0.len() >= Self::MOST {
                self.0.remove(0);
            }
            self.0.push((shape, px));
        }
    }
}

/// The box for a preview in the pane is higher than wide, unless somebody makes the pane very wide.
fn is_wide(px: Px) -> bool {
    px.0 > px.1
}

/// The first slide while it is drawn ahead, and until it has been handed over.
#[derive(Default)]
pub struct First {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    request: Px,
    /// What it is drawn as, in pixels.
    size: (u32, u32),
    /// Until the window has asked: since when, and what is to be learned from it.
    ask: Option<(Instant, Shape)>,
    /// Whoever loaded the deck has not asked yet. It does so once, and always for what the request said.
    owed: bool,
    /// The window will ask, too, for a size of its own.
    stays: bool,
    /// The window has a slide in that size, and one for the request would only take its place.
    has_own: bool,
    /// Threads that wait for it.
    waiting: usize,
    /// It is drawn behind everything else on the machine, because it is loaded ahead.
    low: bool,
    /// It has no pictures to decode.
    quick: bool,
    /// Ends the drawing.
    stop: Cancel,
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

impl State {
    /// This is the small one beside the large slide: it says nothing about that one, and doesn't stand for it.
    fn is_beside(&self, size: (u32, u32)) -> bool {
        is_wide(self.request) && size.0 * 2 < self.size.0
    }

    /// Nobody needs it any more.
    fn let_go(&mut self) {
        if self.waiting == 0 && matches!(self.slide, Slide::Drawn(_)) {
            self.slide = Slide::No;
        }
    }
}

impl First {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits as long as `goes_on` says so. `false` if that takes too long.
    fn wait(&self, cancel: &Cancel, most: Duration, goes_on: impl Fn(&State) -> bool) -> bool {
        let since = Instant::now();
        let mut state = self.state();
        while goes_on(&state) {
            if cancel.is_cancelled() || since.elapsed() >= most {
                return false;
            }
            let waited = self.changed.wait_timeout(state, LOOK);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }

    /// The deck can be shown: the slide is there, or will be with the next frame. `cancel` is that of the deck.
    fn hold(&self, cancel: &Cancel, most: Duration) -> bool {
        let is_slow = |state: &State| matches!(state.slide, Slide::Begun) && !state.quick;
        let held = self.wait(cancel, most, is_slow);
        self.stop_with(cancel);
        held
    }

    /// Nobody wants the deck any more, and so nobody wants its first slide.
    fn stop_with(&self, cancel: &Cancel) {
        if cancel.is_cancelled() {
            self.state().stop.cancel();
        }
    }

    /// Its drawing has begun, and it has no pictures to decode.
    pub fn is_quick(&self) {
        self.state().quick = true;
        self.changed.notify_all();
    }

    /// The slide if it was drawn ahead and comes out `size` pixels large in `px`; one that is being drawn is waited for.
    /// Nothing of it stays here once all who will ask have it.
    pub fn take(&self, px: Px, size: (u32, u32), cancel: &Cancel) -> Result<Option<Bitmap>, Fail> {
        let mut state = self.state();
        if state.is_beside(size) {
            return Ok(None);
        }
        let owed = state.owed && px == state.request;
        if owed {
            state.owed = false;
        } else if let Some((since, shape)) = state.ask.take()
            && since.elapsed() < SOON
        {
            let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
            asked.learn(shape, px);
        }
        if !owed && size != state.size {
            if matches!(state.slide, Slide::Begun) {
                state.has_own = true;
                state.stop.cancel();
            } else if !state.owed {
                state.let_go();
            }
            return Ok(None);
        }
        // Somebody looks at it now: that is not to wait for a thread that everything else goes before.
        if matches!(state.slide, Slide::Begun) && state.low && !painter::is_low() {
            return Ok(None);
        }
        state.waiting += 1;
        drop(state);
        let is_drawn = |state: &State| !matches!(state.slide, Slide::Begun);
        self.wait(cancel, Duration::MAX, |state| !is_drawn(state));
        if owed {
            self.stop_with(cancel);
        }
        let mut state = self.state();
        state.waiting -= 1;
        if owed && state.has_own {
            state.let_go();
            return Err(Fail::Cancelled);
        }
        state.has_own |= px != state.request;
        let last = state.waiting == 0 && !(owed && state.stays);
        match &state.slide {
            Slide::No => Ok(None),
            Slide::Begun => Err(Fail::Cancelled),
            // Whoever loaded the deck gets the one for the window, too. It is shown until the window has asked, which is
            // no later than the next frame.
            Slide::Drawn(slide) if !last => Ok(Some(slide.clone())),
            Slide::Drawn(_) => match std::mem::take(&mut state.slide) {
                Slide::Drawn(slide) => Ok(Some(slide)),
                _ => Ok(None),
            },
        }
    }

    /// The first slide has been drawn like any other, because it was not here in this size.
    pub fn drawn_for(&self, px: Px, size: (u32, u32)) {
        let mut state = self.state();
        if px != state.request && !state.is_beside(size) {
            state.has_own = true;
            state.let_go();
        }
    }

    /// Bytes this holds.
    pub fn byte_len(&self) -> usize {
        match &self.state().slide {
            Slide::Drawn(slide) => slide.bytes().len(),
            _ => 0,
        }
    }
}

/// Begins to draw the first slide on a thread of its own, which ends with it, and waits for it a little if that is of use.
pub fn draw(deck: &Arc<SlideDeck>, request: Px, cancel: &Cancel) {
    let (w, h) = deck.deck.size;
    let shape = Shape {
        request,
        strip: deck.deck.slide_count() > 1 && w > h,
    };
    let known = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    let known = known.get(shape);
    // The pane shows a slide as large as it says. In Quick Look only a deck of one slide has all of the width.
    let is_sure = known.is_some() || !is_wide(request) || deck.deck.slide_count() == 1;
    let px = known.unwrap_or(request);
    let stop = Cancel::new();
    // A new thread does not stand behind the others by itself, as one does that loads ahead.
    let low = painter::is_low();
    *deck.first.state() = State {
        request,
        size: fit(deck.deck.size, px),
        ask: Some((Instant::now(), shape)),
        owed: true,
        stays: px != request || !is_sure,
        low,
        stop: stop.clone(),
        slide: Slide::Begun,
        ..State::default()
    };
    let its = deck.clone();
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
    if is_sure {
        deck.first.hold(cancel, HELD);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PX: Px = (40, 30);
    const SIZE: (u32, u32) = (40, 30);
    /// What the window asks for in Quick Look.
    const BESIDE: Px = (25, 30);

    fn begun() -> First {
        let first = First::default();
        *first.state() = State {
            request: PX,
            size: SIZE,
            slide: Slide::Begun,
            ..State::default()
        };
        first
    }

    /// Drawn for the window, while the request said something else.
    fn drawn_for_quick_look() -> First {
        let first = begun();
        *first.state() = State {
            request: PX,
            size: (25, 20),
            owed: true,
            stays: true,
            slide: Slide::Drawn(picture()),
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
                .map(|_| scope.spawn(|| first.take(PX, SIZE, &cancel).unwrap()))
                .collect();
            while first.state().waiting < 3 {
                thread::yield_now();
            }
            // Another size is another drawing, and not worth waiting for.
            let other = first.take((80, 60), (80, 60), &cancel);
            assert!(other.unwrap().is_none());
            first.state().slide = Slide::Drawn(picture());
            drop(Promise(&first));
            let got = takers.into_iter().map(|taker| taker.join().unwrap());
            got.collect::<Vec<_>>()
        });
        assert!(got.iter().all(|slide| slide.as_ref() == Some(&picture())));
        assert!(first.take(PX, SIZE, &cancel).unwrap().is_none());
    }

    #[test]
    fn one_that_fails_is_left_to_who_asks() {
        let (first, cancel) = (begun(), Cancel::new());
        thread::scope(|scope| {
            let taker = scope.spawn(|| first.take(PX, SIZE, &cancel).unwrap());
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
        assert!(!first.hold(&cancel, Duration::from_millis(20)));
        assert!(since.elapsed() >= Duration::from_millis(20));
        // What is loaded ahead is overtaken by who looks at it.
        first.state().low = true;
        assert!(first.take(PX, SIZE, &cancel).unwrap().is_none());
        first.state().low = false;
        cancel.cancel();
        assert!(!first.hold(&cancel, Duration::MAX));
        let taken = first.take(PX, SIZE, &cancel);
        assert!(matches!(taken, Err(Fail::Cancelled)));
        assert_eq!(first.state().waiting, 0);
    }

    #[test]
    fn one_without_pictures_holds_nobody() {
        let first = begun();
        first.is_quick();
        assert!(first.hold(&Cancel::new(), Duration::ZERO));
    }

    #[test]
    fn quick_look_gets_the_slide_in_its_own_size() {
        let cancel = Cancel::new();
        // Whoever loaded the deck asks first, and the window after that.
        let first = drawn_for_quick_look();
        assert!(first.take(PX, SIZE, &cancel).unwrap().is_some());
        assert_eq!(first.byte_len(), 4, "it waits for the window, and counts");
        assert!(first.take(BESIDE, (25, 20), &cancel).unwrap().is_some());
        assert_eq!(first.byte_len(), 0);
        // Asked for again, for another window, it is drawn like any other.
        assert!(first.take(PX, SIZE, &cancel).unwrap().is_none());

        // The other way round: the window has the right one, and nothing takes its place.
        let first = drawn_for_quick_look();
        assert!(first.take(BESIDE, (25, 20), &cancel).unwrap().is_some());
        let late = first.take(PX, SIZE, &cancel);
        assert!(matches!(late, Err(Fail::Cancelled)));

        // The size of the window was not known, so that it had to draw its own.
        let first = drawn_for_quick_look();
        assert!(first.take((20, 30), (20, 15), &cancel).unwrap().is_none());
        first.drawn_for((20, 30), (20, 15));
        assert_eq!(first.byte_len(), 0, "nobody asks for the other one now");
        let late = first.take(PX, SIZE, &cancel);
        assert!(matches!(late, Err(Fail::Cancelled)));
    }

    #[test]
    fn a_size_that_nobody_wants_is_given_up() {
        let cancel = Cancel::new();
        let first = drawn_for_quick_look();
        first.state().slide = Slide::Begun;
        // The small one beside it changes nothing.
        assert!(first.take((12, 10), (12, 8), &cancel).unwrap().is_none());
        first.drawn_for((12, 10), (12, 8));
        assert!(!first.state().stop.is_cancelled() && !first.state().has_own);
        // The window draws its own, and whoever loaded the deck draws none.
        assert!(first.take((20, 30), (20, 15), &cancel).unwrap().is_none());
        assert!(first.state().stop.is_cancelled());
        drop(Promise(&first));
        let late = first.take(PX, SIZE, &cancel);
        assert!(matches!(late, Err(Fail::Cancelled)));

        // The deck itself is not wanted any more.
        let first = begun();
        cancel.cancel();
        assert!(!first.hold(&cancel, Duration::MAX));
        assert!(first.state().stop.is_cancelled());
    }

    #[test]
    fn what_the_window_asks_for_is_remembered() {
        let mut asked = Asked::default();
        let shape = |request, strip| Shape { request, strip };
        let quick_look = shape((974, 560), true);
        assert_eq!(asked.get(quick_look), None);
        asked.learn(quick_look, (810, 560));
        assert_eq!(asked.get(quick_look), Some((810, 560)));
        // A deck of one slide has no small ones beside it.
        assert_eq!(asked.get(shape((974, 560), false)), None);
        // Zoomed in: nothing to go by for the next one, and nothing is left of what was known.
        asked.learn(quick_look, (1620, 1120));
        assert_eq!(asked.get(quick_look), None);
        // The edge of the pane was dragged.
        asked.learn(shape((290, 500), true), (250, 500));
        assert_eq!(asked.get(shape((290, 500), true)), None);
        for wide in 0..50 {
            asked.learn(shape((wide, 9), true), (wide, 9));
        }
        assert_eq!(asked.0.len(), Asked::MOST);
        assert_eq!(asked.get(shape((49, 9), true)), Some((49, 9)));
    }
}
