//! The pictures of one slide, decoded at the same time before it is painted.
//!
//! Two photos take three quarters of the time that their slide needs, and each is a matter for one processor. So they
//! are found first, and a few threads take one after the other while the painter lays out the text. Whatever is not
//! done here is done when the painter gets to it, as ever: this may leave out anything, but it never changes a pixel.

use std::{
    num::NonZero,
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst},
    },
    thread,
    time::Duration,
};

use super::{
    geometry::{Matrix, Point, Rect, Shade},
    package::Package,
    scene::{Fill, Fit, Item, Picture, Scene, Shadow, Shape},
    shelf::{Look, Pixels, Shelf, Size, Wanted},
};
use crate::api::{Cancel, Fail};

/// Pictures are not decoded larger than this on either side.
pub const MAX_SIDE: f32 = 8192.0;
/// Pixels of shadow blurred per slide. A full page of soft shadows costs a few of these; a file made to cost time
/// runs out and gets none.
pub const SHADOW_BUDGET: u32 = 16 << 20;

/// Pictures found ahead for one slide. A file made to cost time can name any number.
const MOST: usize = 64;
/// What they may take in memory together until the slide is painted, whether they are kept after that or not.
const MOST_BYTES: u64 = 64 << 20;
/// Larger parts are only unpacked when their turn comes, one at a time.
const LARGEST_PART: u64 = 32 << 20;
/// Smaller ones are done by the time a thread has started.
const SMALLEST_PART: u64 = 16 << 10;
/// Threads that draw slides at the same time, in all of Bex.
const THREADS: usize = 4;
/// Pixels of the files that helpers decode at the same time, in all of Bex, before scaling: some formats have to be
/// unpacked whole for that. A larger picture is the painter's, who does one at a time.
const HELPERS_PIXELS: u64 = 64 << 20;
/// A slide that is not drawn wider than this, in pixels, is one of many: those beside the large slide are, up to three
/// times the size of a plain screen. A few of them are drawn at once, and share the room for large pictures.
const SMALL_SLIDE: u32 = 360;
/// Pixels of a file that small slides decode without asking for room.
const LARGE_PICTURE: u64 = 16 << 20;
/// Pixels of larger ones that small slides decode at the same time, in all of Bex. One alone may have more.
const SMALL_SLIDES_PIXELS: u64 = 64 << 20;
/// How soon who waits for room notices that nobody wants the slide any more.
const LOOK: Duration = Duration::from_millis(5);

/// What a picture that is stretched over a shape needs, and where all of it would be. `None` if nothing of it shows.
pub fn stretched(
    picture: &Picture,
    inset: Rect,
    (w, h): (f32, f32),
    scale: f32,
) -> Option<(Wanted, Rect)> {
    let pixels = |points: f32| (points * scale).ceil().clamp(1.0, MAX_SIDE) as u32;
    let crop = picture.crop;
    let shown = (1.0 - crop.l - crop.r, 1.0 - crop.t - crop.b);
    let (dw, dh) = (w * (1.0 - inset.l - inset.r), h * (1.0 - inset.t - inset.b));
    if shown.0 < 1e-3 || shown.1 < 1e-3 || dw <= 0.0 || dh <= 0.0 {
        return None;
    }
    // Where the whole picture would be, cropped parts included.
    let (fw, fh) = (dw / shown.0, dh / shown.1);
    let mut whole = Rect::sized(w * inset.l - crop.l * fw, h * inset.t - crop.t * fh, fw, fh);
    // Decoding what is cropped away is only worth avoiding when it is most of the picture.
    let [l, t] = [crop.l, crop.t].map(|side| side.clamp(0.0, 1.0));
    let [r, b] = [1.0 - crop.r, 1.0 - crop.b].map(|side| side.clamp(0.0, 1.0));
    let mut region = None;
    if (r - l) * (b - t) < 0.5 {
        region = Some([l, t, r, b]);
        whole = Rect::new(
            whole.l + fw * l,
            whole.t + fh * t,
            whole.l + fw * r,
            whole.t + fh * b,
        );
    }
    let wanted = Wanted {
        part: picture.part.clone(),
        region,
        size: Size::Pixels(pixels(whole.width()), pixels(whole.height())),
        recolor: picture.recolor.clone(),
        // Something shows beside the picture: the shape's box is larger than it.
        framed: whole.l > 0.01 || whole.t > 0.01 || whole.r < w - 0.01 || whole.b < h - 0.01,
    };
    Some((wanted, whole))
}

/// The sheet that a shadow is drawn on before it is blurred.
pub struct ShadowSheet {
    /// The part of the page that it covers, in pixels, before the shadow is moved to its place.
    pub area: Rect,
    /// Page pixels to a pixel of the sheet: a wide blur hides detail, so it is worked out on a smaller one.
    pub coarse: f32,
    /// In its own pixels.
    pub size: (u32, u32),
    /// How far the shadow is moved, in pixels.
    pub offset: (f32, f32),
    /// How far it is blurred, in pixels of the page.
    pub blur: f32,
}

/// `None` if nothing of the shadow lands on the page. `base` leads from the slide to pixels.
pub fn shadow_sheet(
    shape: &Shape,
    shadow: &Shadow,
    page: Rect,
    base: Matrix,
    scale: f32,
) -> Option<ShadowSheet> {
    let blur = shadow.blur * scale;
    let line = shape.stroke.as_ref().map_or(0.0, |stroke| stroke.width);
    // The shape's box and the shadow's, in pixels.
    let map = shape.matrix.then(base);
    let (w, h) = shape.size;
    let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|p| map.apply(p));
    let edge = blur + line * scale + 1.0;
    let offset = (shadow.offset.0 * scale, shadow.offset.1 * scale);
    let side = |pick: fn(f32, f32) -> f32, axis: fn(&Point) -> f32, start| {
        corners.iter().map(axis).fold(start, pick)
    };
    let page = Rect::new(0.0, 0.0, page.r * scale, page.b * scale);
    // Only what lands on the page.
    let area = Rect::new(
        (side(f32::min, |p| p.0, f32::MAX) - edge).max(page.l - offset.0 - blur),
        (side(f32::min, |p| p.1, f32::MAX) - edge).max(page.t - offset.1 - blur),
        (side(f32::max, |p| p.0, f32::MIN) + edge).min(page.r - offset.0 + blur),
        (side(f32::max, |p| p.1, f32::MIN) + edge).min(page.b - offset.1 + blur),
    );
    if area.width() < 1.0 || area.height() < 1.0 {
        return None;
    }
    let coarse = match blur {
        b if b > 32.0 => 8.0,
        b if b > 16.0 => 4.0,
        b if b > 6.0 => 2.0,
        _ => 1.0,
    };
    let size = (
        (area.width() / coarse).ceil() as u32,
        (area.height() / coarse).ceil() as u32,
    );
    Some(ShadowSheet {
        area,
        coarse,
        size,
        offset,
        blur,
    })
}

/// The pictures of a slide that are worth decoding ahead, in the order in which they are painted.
pub fn pictures(scene: &Scene, package: &Package, base: Matrix, scale: f32) -> Vec<Wanted> {
    let mut found = Found {
        package,
        wanted: Vec::new(),
        bytes: 0,
    };
    let page = Rect::new(0.0, 0.0, scene.size.0, scene.size.1);
    let mut shadows = SHADOW_BUDGET;
    found.fill(&scene.background, scene.size, scale);
    for item in &scene.items {
        match item {
            Item::Shape(shape) => {
                if let Some(shadow) = &shape.shadow
                    && let Some(sheet) = shadow_sheet(shape, shadow, page, base, scale)
                    && let Some(left) =
                        shadows.checked_sub(sheet.size.0.saturating_mul(sheet.size.1))
                {
                    shadows = left;
                    found.shape(shape, scale / sheet.coarse);
                }
                found.shape(shape, scale);
            }
            Item::Cell(rect, fill) => found.fill(fill, (rect.width(), rect.height()), scale),
            Item::Text(_) | Item::Clip(_) => {}
        }
        if found.wanted.len() >= MOST {
            break;
        }
    }
    found.wanted
}

/// Whether a slide has pictures that take longer than everything else on it.
pub fn takes_long(scene: &Scene, package: &Package, size: (u32, u32)) -> bool {
    let scale = (size.0 as f32 / scene.size.0, size.1 as f32 / scene.size.1);
    let base = Matrix::scale(scale.0, scale.1);
    !pictures(scene, package, base, scale.0.max(scale.1)).is_empty()
}

/// Whether a slide of this width in pixels takes turns with others where a picture is large. The slide that somebody reads
/// never does.
pub fn takes_turns(width: u32) -> bool {
    width <= SMALL_SLIDE
}

struct Found<'a> {
    package: &'a Package,
    wanted: Vec<Wanted>,
    /// What they take when they are decoded.
    bytes: u64,
}

impl Found<'_> {
    fn shape(&mut self, shape: &Shape, scale: f32) {
        let mut outlines = shape.outlines.iter();
        if outlines.any(|outline| outline.shade != Shade::None) {
            self.fill(&shape.fill, shape.size, scale);
        }
        if let Some(stroke) = &shape.stroke
            && shape.outlines.iter().any(|outline| outline.stroked)
        {
            self.fill(&stroke.fill, shape.size, scale);
        }
    }

    fn fill(&mut self, fill: &Fill, size: (f32, f32), scale: f32) {
        // How large a repeated picture comes out is only known once its file is open. They are small, mostly.
        let Fill::Picture(picture) = fill else { return };
        let Fit::Stretch(inset) = picture.fit else {
            return;
        };
        let part = self.package.size(&picture.part);
        if part.is_none_or(|size| !(SMALLEST_PART..=LARGEST_PART).contains(&size)) {
            return;
        }
        let Some((wanted, _)) = stretched(picture, inset, size, scale) else {
            return;
        };
        let Size::Pixels(w, h) = wanted.size else {
            return;
        };
        let bytes = self.bytes + u64::from(w) * u64::from(h) * 4;
        if bytes > MOST_BYTES || self.wanted.len() >= MOST || self.wanted.contains(&wanted) {
            return;
        }
        self.bytes = bytes;
        self.wanted.push(wanted);
    }
}

/// The threads that draw slides, painters and their helpers, counted.
pub struct Team {
    most: usize,
    at_work: AtomicUsize,
    /// What helpers are decoding.
    pixels: AtomicU64,
    /// The large pictures that small slides are decoding.
    large: Mutex<u64>,
    /// One of them is done.
    done: Condvar,
}

/// The place of one thread in the team.
pub struct Seat<'a>(&'a Team);

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        self.0.at_work.fetch_sub(1, SeqCst);
    }
}

/// The room that a helper has for one picture.
pub struct Room<'a>(&'a Team, u64);

impl Drop for Room<'_> {
    fn drop(&mut self) {
        self.0.pixels.fetch_sub(self.1, SeqCst);
    }
}

/// The room that a small slide has for a large picture.
pub struct Turn<'a>(&'a Team, u64);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.0.large.lock().unwrap_or_else(PoisonError::into_inner) -= self.1;
        self.0.done.notify_all();
    }
}

impl Team {
    /// The one of the process.
    pub fn get() -> &'static Team {
        static TEAM: OnceLock<Team> = OnceLock::new();
        TEAM.get_or_init(|| {
            let processors = thread::available_parallelism().map_or(1, NonZero::get);
            Team::new(processors.min(THREADS))
        })
    }

    pub fn new(most: usize) -> Team {
        Team {
            most,
            at_work: AtomicUsize::new(0),
            pixels: AtomicU64::new(0),
            large: Mutex::new(0),
            done: Condvar::new(),
        }
    }

    /// Counts a thread that paints. It does so however many there are.
    pub fn paints(&self) -> Seat<'_> {
        self.at_work.fetch_add(1, SeqCst);
        Seat(self)
    }

    /// A place for a helper, if there is one left.
    fn hire(&self) -> Option<Seat<'_>> {
        let one_more = |at_work| (at_work < self.most).then_some(at_work + 1);
        let hired = self.at_work.try_update(SeqCst, SeqCst, one_more);
        hired.is_ok().then(|| Seat(self))
    }

    /// Room for a helper to decode a picture of this many pixels.
    pub fn room(&self, (w, h): (u32, u32)) -> Option<Room<'_>> {
        let more = u64::from(w) * u64::from(h);
        let fits = |pixels: u64| Some(pixels + more).filter(|sum| *sum <= HELPERS_PIXELS);
        let taken = self.pixels.try_update(SeqCst, SeqCst, fits);
        taken.is_ok().then(|| Room(self, more))
    }

    /// Waits until a small slide has room for a picture of this many pixels. `None` if it needs none.
    pub fn turn(&self, (w, h): (u32, u32), cancel: &Cancel) -> Result<Option<Turn<'_>>, Fail> {
        match u64::from(w) * u64::from(h) {
            ..=LARGE_PICTURE => Ok(None),
            pixels => self.wait_for(pixels.min(SMALL_SLIDES_PIXELS), cancel),
        }
    }

    /// The same before a part is unpacked, by its size in bytes: what is in it is not known yet, so a large one is
    /// unpacked and decoded alone.
    pub fn turn_to_unpack(&self, size: u64, cancel: &Cancel) -> Result<Option<Turn<'_>>, Fail> {
        match size {
            ..=LARGEST_PART => Ok(None),
            _ => self.wait_for(SMALL_SLIDES_PIXELS, cancel),
        }
    }

    fn wait_for(&self, more: u64, cancel: &Cancel) -> Result<Option<Turn<'_>>, Fail> {
        let mut large = self.large.lock().unwrap_or_else(PoisonError::into_inner);
        while *large + more > SMALL_SLIDES_PIXELS {
            cancel.check()?;
            let waited = self.done.wait_timeout(large, LOOK);
            large = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        *large += more;
        Ok(Some(Turn(self, more)))
    }
}

/// Who decodes a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum By {
    /// The thread that paints the slide.
    Painter,
    /// One that came to help. It leaves what there is no [`Room`] for.
    Helper,
}

/// Decodes a picture. `None` leaves it to the painter.
pub type Make<'a> = dyn Fn(&Wanted, By) -> Result<Option<Pixels>, Fail> + Sync + 'a;

/// The pictures of a slide that are there before it is painted.
#[derive(Default)]
pub struct Ready(Vec<(Wanted, Option<Arc<Pixels>>)>);

impl Ready {
    /// `None` if it isn't here, and `Some(None)` if it is known that it can't be read.
    pub fn get(&self, wanted: &Wanted) -> Option<Option<&Arc<Pixels>>> {
        let found = self.0.iter().find(|(key, _)| key == wanted)?;
        Some(found.1.as_ref())
    }
}

/// Decodes `jobs` with up to `helpers` more threads, which are gone when this returns. This thread does `meanwhile`
/// first and then takes part.
pub fn decode<T>(
    jobs: Vec<Wanted>,
    helpers: usize,
    team: &Team,
    shelf: &Shelf,
    cancel: &Cancel,
    make: &Make<'_>,
    meanwhile: impl FnOnce() -> T,
) -> Result<(T, Ready), Fail> {
    let slots: Vec<OnceLock<Option<Arc<Pixels>>>> = jobs.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    // Takes one after the other. What another painter has begun is left for the end.
    let work = |by| {
        loop {
            let at = next.fetch_add(1, Relaxed);
            let (Some(wanted), Some(slot)) = (jobs.get(at), slots.get(at)) else {
                return;
            };
            if cancel.is_cancelled() {
                return;
            }
            let found = match shelf.look(wanted) {
                Look::Kept(pixels) => Some(pixels),
                Look::Begun => continue,
                Look::Free(claim) => match make(wanted, by) {
                    Ok(Some(pixels)) => Some(claim.fill(pixels)),
                    Ok(None) => continue,
                    Err(Fail::Cancelled) => return,
                    Err(error) => {
                        log::debug!("pptx: {}: {error}", wanted.part);
                        None
                    }
                },
            };
            _ = slot.set(found);
        }
    };
    let done = thread::scope(|scope| {
        for _ in 0..helpers.min(jobs.len()) {
            let Some(seat) = team.hire() else { break };
            let help = || {
                let _seat = seat;
                work(By::Helper);
            };
            // The system is out of threads. It goes slower, then.
            if let Err(error) = thread::Builder::new()
                .name("bex slide picture".into())
                .spawn_scoped(scope, help)
            {
                log::debug!("pptx: no helper: {error}");
                break;
            }
        }
        let done = meanwhile();
        work(By::Painter);
        done
    });
    let mut ready = Vec::with_capacity(jobs.len());
    for (wanted, slot) in jobs.into_iter().zip(slots) {
        cancel.check()?;
        let found = match slot.into_inner() {
            Some(found) => found,
            None => {
                let make = || make(&wanted, By::Painter)?.ok_or(Fail::Unsupported);
                match shelf.get(&wanted, cancel, make) {
                    Ok(pixels) => Some(pixels),
                    Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                    Err(error) => {
                        log::debug!("pptx: {}: {error}", wanted.part);
                        None
                    }
                }
            }
        };
        ready.push((wanted, found));
    }
    Ok((done, Ready(ready)))
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicBool, time::Instant};

    use super::{
        super::{
            geometry::{Outline, Path},
            package::tests::zip,
            shelf::tests::{pixels, wanted},
        },
        *,
    };
    use crate::source::MemSource;

    fn jobs(parts: &[&str]) -> Vec<Wanted> {
        parts.iter().map(|part| wanted(part)).collect()
    }

    /// Runs `jobs` with a made-up decoder.
    fn run(
        parts: &[&str],
        helpers: usize,
        shelf: &Shelf,
        cancel: &Cancel,
        make: &Make<'_>,
    ) -> Result<Ready, Fail> {
        let team = Team::new(4);
        let _seat = team.paints();
        let done = decode(jobs(parts), helpers, &team, shelf, cancel, make, || 5);
        assert_eq!(team.at_work.load(SeqCst), 1, "the helpers are gone");
        done.map(|(done, ready)| {
            assert_eq!(done, 5);
            ready
        })
    }

    #[test]
    fn several_at_the_same_time_and_a_broken_one() {
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let make = |wanted: &Wanted, _| {
            most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
            // Until all four are at it, or it would depend on the machine.
            let since = Instant::now();
            while most.load(SeqCst) < 4 && since.elapsed() < Duration::from_secs(5) {
                thread::yield_now();
            }
            now.fetch_sub(1, SeqCst);
            match &*wanted.part {
                "broken" => Err(Fail::Damaged),
                _ => Ok(Some(pixels(16))),
            }
        };
        let parts = ["a", "broken", "c", "d", "e", "f"];
        let shelf = Shelf::default();
        let ready = run(&parts, 9, &shelf, &Cancel::new(), &make).unwrap();
        assert_eq!(most.load(SeqCst), 4, "as many as the team has, and no more");
        for part in parts {
            let found = ready.get(&wanted(part)).unwrap();
            assert_eq!(found.is_none(), part == "broken", "{part}");
        }
        assert!(ready.get(&wanted("another")).is_none());
        // They stay for the next slide that has them.
        assert_eq!(shelf.byte_len(), 5 * 16);
    }

    #[test]
    fn what_helpers_leave_the_painter_does() {
        let painters = Mutex::new(Vec::new());
        let make = |wanted: &Wanted, by| match by {
            By::Helper => Ok(None),
            By::Painter => {
                painters.lock().unwrap().push(thread::current().id());
                Ok(Some(pixels(wanted.part.len())))
            }
        };
        let parts = ["huge", "larger", "x"];
        let ready = run(&parts, 3, &Shelf::default(), &Cancel::new(), &make).unwrap();
        for part in parts {
            let found = ready.get(&wanted(part)).unwrap().unwrap();
            assert_eq!(found.bytes.len(), part.len());
        }
        assert_eq!(*painters.lock().unwrap(), [thread::current().id(); 3]);
    }

    #[test]
    fn a_cancelled_slide_ends_at_once() {
        let cancel = Cancel::new();
        let begun = AtomicUsize::new(0);
        // As the decoder does: it looks up now and then.
        let make = |_: &Wanted, _| {
            if begun.fetch_add(1, SeqCst) == 2 {
                cancel.cancel();
            }
            while !cancel.is_cancelled() {
                thread::yield_now();
            }
            Err(Fail::Cancelled)
        };
        let shelf = Shelf::default();
        let parts: Vec<String> = (0..50).map(|n| n.to_string()).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let ended = run(&parts, 3, &shelf, &cancel, &make);
        assert!(matches!(ended, Err(Fail::Cancelled)));
        assert!(begun.load(SeqCst) <= 4, "no other is begun after that");
        // Nobody is told that somebody is at it still.
        assert!(matches!(shelf.look(&wanted("0")), Look::Free(_)));
    }

    #[test]
    fn two_painters_share_the_work() {
        let made = Mutex::new(Vec::new());
        let make = |wanted: &Wanted, _| {
            made.lock().unwrap().push(wanted.part.clone());
            thread::sleep(Duration::from_millis(3));
            Ok(Some(pixels(16)))
        };
        let (shelf, cancel) = (Shelf::default(), Cancel::new());
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let ready = run(&["a", "b", "c", "d"], 0, &shelf, &cancel, &make).unwrap();
                    assert!(ready.get(&wanted("d")).unwrap().is_some());
                    done.store(true, SeqCst);
                });
            }
        });
        let mut made = made.into_inner().unwrap();
        made.sort();
        assert_eq!(made, ["a", "b", "c", "d"].map(Arc::from));
        assert!(done.load(SeqCst));
    }

    #[test]
    fn helpers_have_room_for_so_much() {
        let team = Team::new(2);
        let first = team.room((8_000, 6_000)).unwrap();
        assert!(team.room((8_000, 6_000)).is_none());
        assert!(team.room((u32::MAX, u32::MAX)).is_none());
        drop(first);
        assert!(team.room((8_000, 6_000)).is_some());
        // Painters come and go as they like, and leave places for helpers or not.
        let one = team.paints();
        let helper = team.hire();
        assert!(helper.is_some() && team.hire().is_none());
        let another = team.paints();
        drop(helper);
        assert!(team.hire().is_none());
        drop((one, another));
        assert!(team.hire().is_some());
    }

    #[test]
    fn small_slides_take_turns_with_large_pictures() {
        assert!(takes_turns(120) && takes_turns(240) && !takes_turns(974));
        let (team, cancel) = (Team::new(4), Cancel::new());
        // A photo from a phone needs no room, and two of 24 megapixels fit.
        assert!(team.turn((4_000, 3_000), &cancel).unwrap().is_none());
        let two = [(); 2].map(|()| team.turn((6_000, 4_000), &cancel).unwrap());
        assert!(two.iter().all(Option::is_some));
        drop(two);
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        thread::scope(|scope| {
            for n in 0..6 {
                let (team, cancel, now, most) = (&team, &cancel, &now, &most);
                scope.spawn(move || {
                    let turn = match n % 2 {
                        0 => team.turn((12_000, 12_000), cancel),
                        _ => team.turn_to_unpack(LARGEST_PART + 1, cancel),
                    };
                    assert!(turn.as_ref().is_ok_and(Option::is_some));
                    most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                    thread::sleep(Duration::from_millis(3));
                    now.fetch_sub(1, SeqCst);
                });
            }
        });
        assert_eq!(most.load(SeqCst), 1);
        // Who waits is told when nobody wants the slide any more.
        let _one = team.turn((12_000, 12_000), &cancel).unwrap();
        thread::scope(|scope| {
            let waits = scope.spawn(|| team.turn((12_000, 12_000), &cancel).is_err());
            thread::sleep(Duration::from_millis(10));
            cancel.cancel();
            assert!(waits.join().unwrap());
        });
    }

    fn photo(part: &str, inset: Rect) -> Fill {
        Fill::Picture(Picture {
            part: part.into(),
            crop: Rect::default(),
            fit: Fit::Stretch(inset),
            opacity: 1.0,
            recolor: Vec::new(),
        })
    }

    fn shape(fill: Fill, shadow: Option<Shadow>) -> Item {
        let outline = Outline {
            path: Path::rect(Rect::new(0.0, 0.0, 200.0, 100.0)),
            shade: Shade::Normal,
            stroked: false,
        };
        Item::Shape(Shape {
            matrix: Matrix::IDENTITY,
            size: (200.0, 100.0),
            outlines: vec![outline],
            fill,
            stroke: None,
            shadow,
        })
    }

    fn package(parts: &[(&str, usize)]) -> Package {
        let bytes = vec![1; parts.iter().map(|part| part.1).max().unwrap_or(0)];
        let parts: Vec<(&str, &[u8])> = parts
            .iter()
            .map(|(name, size)| (*name, &bytes[..*size]))
            .collect();
        let zip = MemSource::new(zip(&parts, false));
        Package::open(Arc::new(zip), &Cancel::new()).unwrap()
    }

    fn found(scene: &Scene, package: &Package, scale: f32) -> Vec<(String, Size, bool)> {
        pictures(scene, package, Matrix::scale(scale, scale), scale)
            .into_iter()
            .map(|wanted| (wanted.part.to_string(), wanted.size, wanted.framed))
            .collect()
    }

    #[test]
    fn a_slides_pictures_are_found() {
        let package = package(&[
            ("back", 20_000),
            ("a", 20_000),
            ("b", 20_000),
            ("icon", 900),
        ]);
        let none = Rect::default();
        let shadow = Shadow {
            color: super::super::color::Color::BLACK,
            blur: 5.0,
            offset: (1.0, 1.0),
        };
        let scene = Scene {
            size: (400.0, 300.0),
            background: photo("back", none),
            items: vec![
                shape(photo("a", none), None),
                shape(photo("a", none), None),
                shape(photo("icon", none), None),
                shape(photo("not there", none), None),
                shape(photo("b", Rect::new(0.25, 0.0, 0.25, 0.0)), Some(shadow)),
            ],
            ..Scene::default()
        };
        let pixels = |w, h| Size::Pixels(w, h);
        assert_eq!(
            found(&scene, &package, 2.0),
            [
                ("back".into(), pixels(800, 600), false),
                // Once, however often it is there.
                ("a".into(), pixels(400, 200), false),
                // For its shadow, whose sheet is half as fine, and for itself.
                ("b".into(), pixels(100, 100), true),
                ("b".into(), pixels(200, 200), true),
            ]
        );
        assert!(found(&Scene::default(), &package, 2.0).is_empty());
    }

    #[test]
    fn a_slide_can_ask_for_only_so_much_ahead() {
        let names: Vec<String> = (0..MOST + 40).map(|n| format!("p{n}")).collect();
        let mut parts: Vec<(&str, usize)> = names.iter().map(|n| (n.as_str(), 20_000)).collect();
        parts.push(("huge", LARGEST_PART as usize + 1));
        let package = package(&parts);
        let items = |names: &[String]| {
            let item = |name: &String| shape(photo(name, Rect::default()), None);
            names.iter().map(item).collect()
        };
        let mut scene = Scene {
            size: (400.0, 300.0),
            background: photo("huge", Rect::default()),
            items: items(&names),
            ..Scene::default()
        };
        let many = found(&scene, &package, 1.0);
        assert_eq!(many.len(), MOST);
        assert!(many.iter().all(|(part, ..)| part != "huge"));
        // Drawn large, fewer of them fit into the memory there is.
        scene.items = items(&names[..20]);
        let large = found(&scene, &package, 16.0);
        assert_eq!(large.len() as u64, MOST_BYTES / (3200 * 1600 * 4));
    }
}
