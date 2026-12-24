//! An open document, drawn by hayro on a thread of its own.
//!
//! hayro's cache of fonts and glyphs borrows the document and can't move between threads, so one thread owns both.
//! It ends a few seconds after its last page and takes everything with it but the file's bytes; the next page opens
//! the document again, which takes a millisecond for a small file and about ten for one of 700 pages.
//!
//! Between two things it draws, the thread looks whether anybody still wants the page and how much memory it holds. It
//! can't look while it unpacks one picture or makes the pixels at the end, so threads that are busy with a page nobody
//! wants are counted, and no page is started while there are [`MOST_LEFT`].

use std::{
    cell::RefCell,
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::worker::IDLE;
use hayro::{
    RenderCache, WatchFn,
    hayro_interpret::{InterpreterCache, InterpreterSettings, TransformExt},
    hayro_syntax::{
        LoadPdfError, Pdf,
        object::{
            Array, Dict, Name, Object,
            dict::keys::{ANNOTS, AP, CONTENTS, F, PARENT, SUBTYPE, V},
        },
        page::Page,
    },
    kurbo::Affine,
    vello_cpu::{self, color::palette::css::WHITE, peniko::ImageAlphaType},
};
use parking_lot::{Condvar, Mutex};

use super::{fonts, text};
use crate::api::{Bitmap, Cancel, Fail, Part};

/// Drawing recurses into forms inside forms. The address space is only reserved, not used.
const STACK: usize = 16 << 20;
/// Whoever waits gives up after this.
pub const PATIENCE: Duration = Duration::from_secs(30);
/// How long to wait for a thread that is busy with a page nobody wants any more.
const COURTESY: Duration = Duration::from_secs(2);
/// How many such threads there may be.
const MOST_LEFT: usize = 2;
/// hayro keeps the unpacked instructions of every page it has drawn, and the glyphs. Past this much we start afresh.
const KEPT: usize = 64 << 20;
/// The most that drawing one page may hold at a time, as hayro estimates it. Large pages are painted in between and
/// stay far below; this is for files made to use up memory, and for vast drawings inside one transparency group.
const MOST_HELD: usize = 1 << 30;

/// Threads that are busy with a page nobody wants, in all documents.
static LEFT: AtomicUsize = AtomicUsize::new(0);

pub struct Document(Arc<Shared>);

struct Shared {
    bytes: Arc<Vec<u8>>,
    password: Box<str>,
    state: Mutex<State>,
    wake: Condvar,
    /// For each page, whether drawing it left something out.
    left_out: Box<[AtomicBool]>,
    /// Bytes of unpacked page instructions and glyphs the thread holds, for the cache's accounting.
    kept: AtomicUsize,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    running: bool,
    closed: bool,
    /// The document as [`Document::open`] opened it, until the thread takes it.
    opened: Option<Pdf>,
    /// What the thread is doing.
    now: Option<Arc<Ticket>>,
}

struct Job {
    page: usize,
    ticket: Arc<Ticket>,
    what: What,
}

/// What the one who waits for a job and the thread know of each other.
struct Ticket {
    cancel: Cancel,
    /// Set by the one who waits when leaving, for whatever reason.
    left: AtomicBool,
    phase: Mutex<Phase>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Waiting,
    Running,
    /// Running, and counted in [`LEFT`].
    Left(Instant),
    Done,
}

impl Ticket {
    fn new(cancel: &Cancel) -> Arc<Self> {
        Arc::new(Self {
            cancel: cancel.clone(),
            left: AtomicBool::new(false),
            phase: Mutex::new(Phase::Waiting),
        })
    }

    /// Whether nobody waits for this any more.
    fn is_over(&self) -> bool {
        self.left.load(Relaxed) || self.cancel.is_cancelled()
    }

    fn start(&self) {
        *self.phase.lock() = Phase::Running;
    }

    fn done(&self) {
        let before = std::mem::replace(&mut *self.phase.lock(), Phase::Done);
        if let Phase::Left(_) = before {
            LEFT.fetch_sub(1, Relaxed);
        }
    }

    fn leave(&self) {
        self.left.store(true, Relaxed);
        let mut phase = self.phase.lock();
        if *phase == Phase::Running {
            *phase = Phase::Left(Instant::now());
            LEFT.fetch_add(1, Relaxed);
        }
    }

    /// Whether the thread has been at this for a while although nobody wants it.
    fn is_stuck(&self) -> bool {
        matches!(*self.phase.lock(), Phase::Left(since) if since.elapsed() > COURTESY)
    }
}

/// Why the thread stopped in the middle of a page. Thrown through hayro as a panic that isn't reported as one.
enum Stop {
    /// Nobody waits.
    Left,
    /// It would take too much memory.
    Memory,
}

enum What {
    Draw(Part, SyncSender<Result<Bitmap, Fail>>),
    Text(SyncSender<Result<String, Fail>>),
}

impl Document {
    pub fn open(bytes: Arc<Vec<u8>>, password: Option<&str>) -> Result<Self, LoadPdfError> {
        let password = password.unwrap_or_default();
        let pdf = open(&bytes, password)?;
        let pages = pdf.pages().len();
        if pages == 0 {
            return Err(LoadPdfError::Invalid);
        }
        Ok(Self(Arc::new(Shared {
            bytes,
            password: password.into(),
            state: Mutex::new(State {
                opened: Some(pdf),
                ..Default::default()
            }),
            wake: Condvar::new(),
            left_out: (0..pages).map(|_| AtomicBool::new(false)).collect(),
            kept: AtomicUsize::new(0),
        })))
    }

    /// The size of every page in points. Call it right after opening.
    pub fn sizes(&self) -> Box<[(f32, f32)]> {
        let state = self.0.state.lock();
        let pages = state.opened.as_ref().map(|pdf| pdf.pages());
        pages
            .into_iter()
            .flat_map(|pages| pages.iter())
            .map(Page::render_dimensions)
            .collect()
    }

    pub fn render(&self, page: usize, part: Part, cancel: &Cancel) -> Result<Bitmap, Fail> {
        self.ask(page, cancel, |reply| What::Draw(part, reply))
    }

    pub fn text(&self, page: usize, cancel: &Cancel) -> Result<String, Fail> {
        self.ask(page, cancel, What::Text)
    }

    pub fn left_out(&self, page: usize) -> bool {
        self.0.left_out.get(page).is_some_and(|it| it.load(Relaxed))
    }

    pub fn byte_len(&self) -> usize {
        self.0.kept.load(Relaxed)
    }

    fn ask<T>(
        &self,
        page: usize,
        cancel: &Cancel,
        what: impl FnOnce(SyncSender<Result<T, Fail>>) -> What,
    ) -> Result<T, Fail> {
        let since = Instant::now();
        while LEFT.load(Relaxed) >= MOST_LEFT {
            if cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            if since.elapsed() > COURTESY {
                return Err(Fail::Blocked("time"));
            }
            thread::sleep(Duration::from_millis(5));
        }
        // Room for the answer, so that the thread never waits for somebody who has left.
        let (reply, answer) = sync_channel(1);
        let ticket = Ticket::new(cancel);
        self.0.post(Job {
            page,
            ticket: ticket.clone(),
            what: what(reply),
        })?;
        let stuck = || {
            let now = self.0.state.lock().now.clone();
            now.is_some_and(|now| now.is_stuck())
        };
        wait_unless(&answer, cancel, stuck).inspect_err(|_| ticket.leave())
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.closed = true;
        state.jobs.clear();
        state.opened = None;
        self.0.wake.notify_one();
    }
}

/// Waits for an answer that can't be hurried, but not for longer than somebody wants it.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn wait<T>(answer: &Receiver<Result<T, Fail>>, cancel: &Cancel) -> Result<T, Fail> {
    wait_unless(answer, cancel, || false)
}

/// The same, and gives up at once when `hopeless`.
fn wait_unless<T>(
    answer: &Receiver<Result<T, Fail>>,
    cancel: &Cancel,
    hopeless: impl Fn() -> bool,
) -> Result<T, Fail> {
    let start = Instant::now();
    loop {
        match answer.recv_timeout(Duration::from_millis(10)) {
            Ok(answer) => return answer,
            Err(_) if cancel.is_cancelled() => return Err(Fail::Cancelled),
            Err(RecvTimeoutError::Disconnected) => return Err(Fail::Damaged),
            Err(RecvTimeoutError::Timeout) if start.elapsed() > PATIENCE || hopeless() => {
                return Err(Fail::Blocked("time"));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// hayro promises not to panic and is young, so nobody relies on it.
fn open(bytes: &Arc<Vec<u8>>, password: &str) -> Result<Pdf, LoadPdfError> {
    let bytes = bytes.clone();
    catch_unwind(|| Pdf::new_with_password(bytes, password)).unwrap_or(Err(LoadPdfError::Invalid))
}

impl Shared {
    fn post(self: &Arc<Self>, job: Job) -> Result<(), Fail> {
        let mut state = self.state.lock();
        state.jobs.push_back(job);
        if state.running {
            self.wake.notify_one();
            return Ok(());
        }
        let shared = self.clone();
        let started = thread::Builder::new()
            .name("bex-pdf".into())
            .stack_size(STACK)
            .spawn(move || shared.run());
        match started {
            Ok(_) => state.running = true,
            Err(error) => {
                state.jobs.pop_back();
                return Err(Fail::Io(error));
            }
        }
        Ok(())
    }

    /// The next job somebody still wants, pages before text. `None` when it is time to end.
    fn next(&self) -> Option<Job> {
        let mut state = self.state.lock();
        state.now = None;
        let until = Instant::now() + IDLE;
        loop {
            state.jobs.retain(|job| !job.ticket.is_over());
            let drawing = |job: &Job| matches!(job.what, What::Draw(..));
            let first = state.jobs.iter().position(drawing).unwrap_or(0);
            if let Some(job) = state.jobs.remove(first) {
                job.ticket.start();
                state.now = Some(job.ticket.clone());
                return Some(job);
            }
            if state.closed || Instant::now() >= until {
                // Still under the lock: a job posted from here on starts a new thread.
                state.running = false;
                return None;
            }
            self.wake.wait_until(&mut state, until);
        }
    }

    fn run(self: Arc<Self>) {
        loop {
            let opened = self.state.lock().opened.take();
            let pdf = match opened.map_or_else(|| open(&self.bytes, &self.password), Ok) {
                Ok(pdf) => pdf,
                // It opened before, so this doesn't happen. Whoever waits is told, because the jobs are dropped.
                Err(error) => {
                    log::error!("pdf: opening again failed: {error}");
                    let mut state = self.state.lock();
                    state.running = false;
                    state.jobs.clear();
                    return;
                }
            };
            let more = self.serve(&pdf);
            self.kept.store(0, Relaxed);
            if !more {
                return;
            }
        }
    }

    /// Does jobs until there are none (`false`), or until the document has to be opened afresh (`true`).
    fn serve(&self, pdf: &Pdf) -> bool {
        let pages = pdf.pages();
        let incomplete = Arc::new(AtomicBool::new(false));
        let missing = Arc::new(fonts::Missing::default());
        let settings = InterpreterSettings {
            font_resolver: fonts::resolver(missing.clone()),
            warning_sink: {
                let incomplete = incomplete.clone();
                Arc::new(move |warning| {
                    log::debug!("pdf: {warning:?}");
                    incomplete.store(true, Relaxed);
                })
            },
            ..Default::default()
        };
        let current: Rc<RefCell<Option<Arc<Ticket>>>> = Rc::default();
        let watch: WatchFn = {
            let current = current.clone();
            Rc::new(move |held| {
                if held > MOST_HELD {
                    resume_unwind(Box::new(Stop::Memory));
                }
                if current.borrow().as_ref().is_some_and(|it| it.is_over()) {
                    resume_unwind(Box::new(Stop::Left));
                }
            })
        };
        let mut cache = RenderCache::new();
        cache.bounds.watch = Some(watch.clone());
        let mut text_cache = None;
        let mut unpacked = 0;
        while let Some(job) = self.next() {
            let Some(page) = pages.get(job.page) else {
                job.ticket.done();
                continue; // dropping the job answers it
            };
            incomplete.store(false, Relaxed);
            current.replace(Some(job.ticket.clone()));
            let done = catch_unwind(AssertUnwindSafe(|| match &job.what {
                What::Draw(part, reply) => {
                    let bitmap = draw(page, *part, &cache, &settings, &watch);
                    let left_out = incomplete.load(Relaxed)
                        || missing.on_page(page)
                        || leaves_annotations(page)
                        || page.raw().contains_key(CONTENTS) && page.page_stream().is_none();
                    if left_out {
                        self.left_out[job.page].store(true, Relaxed);
                    }
                    _ = reply.send(bitmap.ok_or(Fail::Damaged));
                }
                What::Text(reply) => {
                    let cache = text_cache.get_or_insert_with(InterpreterCache::new);
                    let text = text::extract(page, cache, &settings, watch.clone());
                    _ = reply.send(Ok(text));
                }
            }));
            job.ticket.done();
            if let Err(thrown) = done {
                let stop = thrown.downcast::<Stop>().ok();
                let fail = match stop.as_deref() {
                    Some(Stop::Left) => Fail::Cancelled,
                    Some(Stop::Memory) => Fail::Blocked("limit"),
                    None => Fail::Damaged,
                };
                if !matches!(fail, Fail::Cancelled) {
                    log::warn!("pdf: page {} can't be drawn: {fail}", job.page + 1);
                }
                match &job.what {
                    What::Draw(_, reply) => _ = reply.try_send(Err(fail)),
                    What::Text(reply) => _ = reply.try_send(Err(fail)),
                }
                if stop.is_none() {
                    return true; // the cache may be in any state
                }
            }
            unpacked += page.page_stream().map_or(0, <[u8]>::len);
            let kept = unpacked + cache.byte_len();
            self.kept.store(kept, Relaxed);
            if kept > KEPT {
                return true;
            }
        }
        false
    }
}

/// Whether the page has an annotation without a picture of itself that the system's renderer can draw: files may leave
/// that to the viewer, and hayro skips those without a warning.
fn leaves_annotations(page: &Page) -> bool {
    /// Hidden, or not for the screen.
    const UNSEEN: u32 = 1 << 1 | 1 << 5;
    /// Tried one by one on Windows 11. It leaves out stamps, free text and carets too.
    const DRAWN: [&[u8]; 10] = [
        b"Highlight",
        b"Underline",
        b"StrikeOut",
        b"Squiggly",
        b"Square",
        b"Circle",
        b"Line",
        b"Polygon",
        b"PolyLine",
        b"Ink",
    ];
    let Some(annotations) = page.raw().get::<Array>(ANNOTS) else {
        return false;
    };
    annotations.filter_iter::<Dict>().any(|annotation| {
        !annotation.contains_key(AP)
            && annotation.get::<u32>(F).unwrap_or(0) & UNSEEN == 0
            && match annotation.get::<Name>(SUBTYPE).as_deref() {
                Some(b"Widget") => has_text(annotation),
                Some(kind) => DRAWN.contains(&kind),
                None => false,
            }
    })
}

/// Whether a form field is filled in with text or a choice. The value may be with the field this one belongs to.
fn has_text(field: Dict) -> bool {
    let mut field = Some(field);
    for _ in 0..16 {
        let Some(at) = field else { break };
        match at.get::<Object>(V) {
            None | Some(Object::Null(_)) => field = at.get::<Dict>(PARENT),
            Some(Object::String(text)) => return !text.is_empty(),
            Some(Object::Array(choices)) => return choices.raw_iter().next().is_some(),
            // A long text may be a stream. A name is a button's state, and the system draws no button on its own.
            Some(value) => return matches!(value, Object::Stream(_)),
        }
    }
    false
}

fn draw<'a>(
    page: &'a Page<'a>,
    part: Part,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    watch: &WatchFn,
) -> Option<Bitmap> {
    let (width, height) = page.render_dimensions();
    let place = Affine::translate((-f64::from(part.at.0), -f64::from(part.at.1)))
        * Affine::scale_non_uniform(
            f64::from(part.full.0) / f64::from(width),
            f64::from(part.full.1) / f64::from(height),
        )
        * page.initial_transform(true).to_kurbo();
    let mut context = vello_cpu::RenderContext::new_with(
        part.size.0,
        part.size.1,
        vello_cpu::RenderSettings {
            num_threads: 0,
            ..Default::default()
        },
    );
    hayro::render_into(
        page,
        cache,
        settings,
        &hayro::RenderSettings::default(),
        &mut context,
        place,
    );
    context.flush();
    watch(0);
    let mut pixels = vello_cpu::Pixmap::new(part.size.0, part.size.1);
    context.render_with(
        &mut pixels,
        &mut Default::default(),
        vello_cpu::RasterizerSettings {
            target_init: vello_cpu::TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    let rgba = pixels.take_rgba8(ImageAlphaType::Alpha);
    Bitmap::from_rgba(part.size.0.into(), part.size.1.into(), rgba)
}
