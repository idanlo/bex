//! An open document, drawn by hayro on a thread of its own.
//!
//! hayro's cache of fonts and glyphs borrows the document and can't move between threads, so one thread owns both.
//! It ends a few seconds after its last page and takes everything with it but the file's bytes; the next page opens
//! the document again, which takes a millisecond for a small file and about ten for one of 700 pages.

use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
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
    RenderCache,
    hayro_interpret::{InterpreterCache, InterpreterSettings, TransformExt},
    hayro_syntax::{
        LoadPdfError, Pdf,
        object::{
            Array, Dict, Name, Object,
            dict::keys::{ANNOTS, AP, F, PARENT, SUBTYPE, V},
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
/// hayro can't be stopped inside a page. Whoever waits gives up after this; the thread goes on until it is done.
const PATIENCE: Duration = Duration::from_secs(30);
/// hayro keeps the unpacked instructions of every page it has drawn. Past this much we start afresh.
const UNPACKED: usize = 48 << 20;

pub struct Document(Arc<Shared>);

struct Shared {
    bytes: Arc<Vec<u8>>,
    password: Box<str>,
    state: Mutex<State>,
    wake: Condvar,
    /// For each page, whether drawing it left something out.
    left_out: Box<[AtomicBool]>,
    /// Bytes of unpacked page instructions the thread holds, for the cache's accounting.
    unpacked: AtomicUsize,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    running: bool,
    closed: bool,
    /// The document as [`Document::open`] opened it, until the thread takes it.
    opened: Option<Pdf>,
}

struct Job {
    page: usize,
    cancel: Cancel,
    what: What,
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
            unpacked: AtomicUsize::new(0),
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
        self.0.unpacked.load(Relaxed)
    }

    fn ask<T>(
        &self,
        page: usize,
        cancel: &Cancel,
        what: impl FnOnce(SyncSender<Result<T, Fail>>) -> What,
    ) -> Result<T, Fail> {
        // Room for the answer, so that the thread never waits for somebody who has left.
        let (reply, answer) = sync_channel(1);
        self.0.post(Job {
            page,
            cancel: cancel.clone(),
            what: what(reply),
        })?;
        wait(&answer, cancel)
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
pub fn wait<T>(answer: &Receiver<Result<T, Fail>>, cancel: &Cancel) -> Result<T, Fail> {
    let start = Instant::now();
    loop {
        match answer.recv_timeout(Duration::from_millis(10)) {
            Ok(answer) => return answer,
            Err(_) if cancel.is_cancelled() => return Err(Fail::Cancelled),
            Err(RecvTimeoutError::Disconnected) => return Err(Fail::Damaged),
            Err(RecvTimeoutError::Timeout) if start.elapsed() > PATIENCE => {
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
        let until = Instant::now() + IDLE;
        loop {
            state.jobs.retain(|job| !job.cancel.is_cancelled());
            let drawing = |job: &Job| matches!(job.what, What::Draw(..));
            let first = state.jobs.iter().position(drawing).unwrap_or(0);
            if let Some(job) = state.jobs.remove(first) {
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
            self.unpacked.store(0, Relaxed);
            if !more {
                return;
            }
        }
    }

    /// Does jobs until there are none (`false`), or until the document has to be opened afresh (`true`).
    fn serve(&self, pdf: &Pdf) -> bool {
        let pages = pdf.pages();
        let incomplete = Arc::new(AtomicBool::new(false));
        let no_font = Arc::new(AtomicBool::new(false));
        let settings = InterpreterSettings {
            font_resolver: fonts::resolver(no_font.clone()),
            warning_sink: {
                let incomplete = incomplete.clone();
                Arc::new(move |warning| {
                    log::debug!("pdf: {warning:?}");
                    incomplete.store(true, Relaxed);
                })
            },
            ..Default::default()
        };
        let cache = RenderCache::new();
        let mut text_cache = None;
        let mut unpacked = 0;
        while let Some(job) = self.next() {
            let Some(page) = pages.get(job.page) else {
                continue; // dropping the job answers it
            };
            incomplete.store(false, Relaxed);
            let done = catch_unwind(AssertUnwindSafe(|| match &job.what {
                What::Draw(part, reply) => {
                    let bitmap = draw(page, *part, &cache, &settings);
                    // A missing font is only asked for once, so it counts for every page after that.
                    if incomplete.load(Relaxed) || no_font.load(Relaxed) || leaves_annotations(page)
                    {
                        self.left_out[job.page].store(true, Relaxed);
                    }
                    _ = reply.send(bitmap.ok_or(Fail::Damaged));
                }
                What::Text(reply) => {
                    let cache = text_cache.get_or_insert_with(InterpreterCache::new);
                    _ = reply.send(Ok(text::extract(page, cache, &settings)));
                }
            }));
            if done.is_err() {
                log::warn!("pdf: page {} can't be drawn", job.page + 1);
                match &job.what {
                    What::Draw(_, reply) => _ = reply.try_send(Err(Fail::Damaged)),
                    What::Text(reply) => _ = reply.try_send(Err(Fail::Damaged)),
                }
                return true; // the cache may be in any state
            }
            unpacked += page.page_stream().map_or(0, <[u8]>::len);
            self.unpacked.store(unpacked, Relaxed);
            if unpacked > UNPACKED {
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
