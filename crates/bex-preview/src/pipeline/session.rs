//! The state of a session, all of it on the main thread.

use std::{
    collections::VecDeque,
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock, atomic::AtomicBool},
    time::Instant,
};

use bex_core::{Attrs, Location};
use bex_platform::ThumbnailRequest;
use crossbeam_channel::{Receiver, unbounded};

use super::{
    Card, Counters, Env, Item, Picture, Preview, Rules, State, View,
    alarm::Alarm,
    load::{self, Depth, Doc, Event, Options, Out, Task, Tools, Want},
    pool::{Health, Job, Lane, Pool},
    shown::{Drawn, Kept, Slot, Store, Thumbs},
};
use crate::{
    api::{Bitmap, Cancel, Cost, Fact, Fail, FileKind, Key, Tier},
    model::{CardAction, CardReason, InfoCard},
    source,
};

/// The item on screen, or the one before it.
struct Current<P> {
    task: Arc<Task>,
    /// What there is to show, and whether it is final.
    preview: Option<Preview<P>>,
    /// The tier that it came from. `None` for what was kept from before a reload.
    tier: Option<Tier>,
    facts: Vec<Fact>,
    stage: Stage,
    /// When it was selected.
    since: Instant,
    /// Whether the full tier needn't wait for a rest.
    at_once: bool,
    /// Loaded without an error, so worth keeping.
    good: bool,
    poster_asked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// A worker opens the file and does what is quick.
    Opening,
    /// The full tier begins then.
    Due(Instant),
    Running,
    Done,
}

struct Viewing {
    ticket: u64,
    want: Want,
    cancel: Cancel,
}

/// The previews of one window. See the [module](super).
pub struct Session<P> {
    env: Env,
    tools: Tools,
    events: Receiver<Event>,
    convert: Rc<dyn Fn(Bitmap) -> P>,
    workers: Pool,
    ahead_worker: Pool,
    alarm: Alarm,

    px: (u16, u16),
    dark: bool,
    current: Option<Current<P>>,
    previous: Option<Current<P>>,
    /// Items to load ahead, the nearest first, each with whether it is that.
    near: VecDeque<(Item, bool)>,
    ahead: Option<Current<P>>,
    ahead_due: Option<Instant>,
    resize_due: Option<Instant>,
    reload: Option<(Item, Instant)>,
    idle_due: Option<Instant>,
    grammars_due: Option<Instant>,

    viewing: Option<Viewing>,
    /// The last one that ended, and how often it was asked for since. Stops a view from asking for ever.
    viewed: Option<(Want, bool, u32)>,
    visible: Range<usize>,

    store: Store<P>,
    thumbs: Thumbs<P>,
    dropped: Vec<P>,
    numbers: u64,
    counters: Counters,
}

impl<P: Clone> Session<P> {
    /// A session that shows nothing. No thread starts before the first [`show`](Self::show).
    ///
    /// `convert` makes the UI's picture from pixels. It runs on the main thread, in [`poll`](Self::poll).
    pub fn new(
        env: Env,
        notify: impl Fn() + Send + Sync + 'static,
        convert: impl Fn(Bitmap) -> P + 'static,
    ) -> Self {
        let (sender, events) = unbounded();
        let out = Out {
            events: sender,
            waiting: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(notify),
        };
        let idle = env.rules.idle;
        let ring = out.clone();
        Self {
            tools: Tools {
                backends: env.backends.clone(),
                blocks: env.blocks.clone(),
                providers: env.providers.clone(),
                out,
            },
            env,
            events,
            convert: Rc::new(convert),
            workers: Pool::new("bex-preview", 2, false, idle),
            ahead_worker: Pool::new("bex-prefetch", 1, true, idle),
            alarm: Alarm::new(move || ring.wake()),
            px: (800, 800),
            dark: false,
            current: None,
            previous: None,
            near: VecDeque::new(),
            ahead: None,
            ahead_due: None,
            resize_due: None,
            reload: None,
            idle_due: None,
            grammars_due: None,
            viewing: None,
            viewed: None,
            visible: 0..1,
            store: Store::default(),
            thumbs: Thumbs::default(),
            dropped: Vec::new(),
            numbers: 0,
            counters: Counters::default(),
        }
    }

    /// Shows an item, and loads `near` ahead when the selection rests: best in the order of [`nearby`](super::nearby).
    ///
    /// The same item again is no change, unless its size or time are different: then it is loaded anew, and what is
    /// shown stays until that is done.
    pub fn show(&mut self, item: Item, near: Vec<Item>) {
        self.show_at(Instant::now(), item, near);
        self.arm();
    }

    /// Shows nothing: the selection is empty, or the pane is closed. Stops all work and closes all files.
    pub fn clear(&mut self) {
        let now = Instant::now();
        self.leave();
        self.retire_previous();
        self.near.clear();
        self.ahead_due = None;
        self.cancel_ahead();
        for kept in self.store.close_documents(0) {
            self.let_go(kept);
        }
        self.idle_due = Some(now + self.env.rules.idle);
        self.arm();
    }

    /// Takes in what the workers have done and does what is due. Returns whether [`view`](Self::view) has changed.
    pub fn poll(&mut self) -> bool {
        let changed = self.poll_at(Instant::now());
        self.arm();
        changed
    }

    fn poll_at(&mut self, now: Instant) -> bool {
        self.tools.out.looked();
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            changed |= self.take_in(event, now);
            if crate::text::has_grammars() {
                self.grammars_due = Some(now + self.env.rules.idle_grammars);
            }
        }
        self.tick(now) || changed
    }

    /// What to draw now.
    pub fn view(&self) -> View<'_, P> {
        self.view_at(Instant::now())
    }

    /// The box to fit pictures into, in device pixels. With `now`, a picture is decoded again at once instead of after
    /// the size has rested: for a preview that opens in another size.
    ///
    /// To zoom in, ask for more. Pictures are never enlarged, so any box that is large enough gives the picture as it
    /// is.
    pub fn set_size(&mut self, px: (u16, u16), now: bool) {
        if px == self.px {
            return;
        }
        self.px = px;
        let wait = if now {
            Default::default()
        } else {
            self.env.rules.resize_rest
        };
        self.resize_due = Some(Instant::now() + wait);
        self.arm();
    }

    /// Gives memory back, as after a while without a preview: the window was minimized.
    pub fn trim(&mut self) {
        self.idle_due = Some(Instant::now());
        self.arm();
    }

    /// Whether the theme is dark, for what is drawn on the theme's background: drawings and font samples.
    pub fn set_dark(&mut self, dark: bool) {
        if dark != self.dark {
            self.dark = dark;
            self.resize_due = Some(Instant::now());
            let themed = self.store.take_all(|_, kept| is_themed(&kept.task));
            for kept in themed {
                self.let_go(kept);
            }
            self.arm();
        }
    }

    /// Changes the rules: a limit in the settings, loading ahead while Windows saves energy.
    pub fn set_rules(&mut self, rules: Rules) {
        self.env.rules = rules;
        if !self.env.rules.prefetch {
            self.near.clear();
            self.cancel_ahead();
        }
        self.arm();
    }

    /// The rules in use, to change some of them.
    pub fn rules(&self) -> &Rules {
        &self.env.rules
    }

    /// Does what a card offers.
    ///
    /// [`EnterPassword`](CardAction::EnterPassword) needs the password: see [`unlock`](Self::unlock).
    /// [`UseWindowsPreview`](CardAction::UseWindowsPreview) is the UI's.
    pub fn act(&mut self, action: CardAction) {
        let Some(current) = &self.current else { return };
        let mut options = current.task.options.clone();
        match action {
            CardAction::ShowAsText => options.show_as = Some(FileKind::AsText),
            CardAction::ShowAsHex => options.show_as = Some(FileKind::AsHex),
            CardAction::LoadAnyway => options.asked = true,
            _ => return,
        }
        self.restart(options);
    }

    /// Tries again with a password, after a card with [`CardReason::NeedsPassword`].
    pub fn unlock(&mut self, password: &str) {
        if let Some(current) = &self.current {
            let mut options = current.task.options.clone();
            options.password = Some(password.into());
            self.restart(options);
        }
    }

    /// Shows the text in another of [`ENCODINGS`](crate::model::ENCODINGS). Quick.
    pub fn set_encoding(&mut self, encoding: &str) {
        if let Some(current) = &mut self.current
            && let Some(Preview::Text(doc)) = &current.preview
            && let Some(other) = doc.reopen_as(encoding)
        {
            // What is still being counted or coloured belongs to the old one.
            current.task.cancel.cancel();
            (current.stage, current.good) = (Stage::Done, false);
            let old = current.preview.replace(Preview::Text(other));
            self.drop_elsewhere(old);
            self.stop_viewing();
        }
    }

    /// These lines are visible. Loads the ones that are missing.
    pub fn show_lines(&mut self, lines: Range<u64>) {
        let Some(Preview::Text(doc)) = self.shown() else {
            return;
        };
        if doc.wants(lines.clone()) {
            let doc = Doc::Text(doc.clone());
            self.want(Want::Lines(lines), doc);
        }
    }

    /// These rows of a sheet are visible. Loads them if they are missing.
    pub fn show_rows(&mut self, sheet: usize, rows: Range<u64>) {
        let Some(Preview::Table(doc)) = self.shown() else {
            return;
        };
        let known = doc.sheets().get(sheet).map_or(0, |s| s.rows);
        let rows = rows.start..rows.end.min(known);
        if !rows.is_empty() && doc.rows(sheet, rows.clone()).is_none() {
            let doc = Doc::Table(doc.clone());
            self.want(Want::Rows(sheet, rows), doc);
        }
    }

    /// These pages are visible, and fit into `px` device pixels. Draws the ones that are missing or were drawn for
    /// another size, then the next one and the one before.
    pub fn show_pages(&mut self, pages: Range<usize>, px: (u16, u16)) {
        self.visible = pages.clone();
        let Some(Preview::Pages(shown)) = self.shown() else {
            return;
        };
        let count = shown.doc.page_count();
        let around = [Some(pages.end), pages.start.checked_sub(1)];
        let missing = |page: &usize| {
            let there = shown.drawn.get(page).is_some_and(|d| d.px == px);
            *page < count && !there && !shown.failed.contains(page)
        };
        let wanted = pages.chain(around.into_iter().flatten());
        let wanted: Vec<usize> = wanted.filter(missing).take(20).collect();
        if !wanted.is_empty() {
            let doc = Doc::Pages(shown.doc.clone());
            self.want(Want::Pages(wanted, px), doc);
        }
    }

    /// Pictures that are no longer used, for the UI to free on the graphics card.
    pub fn take_dropped(&mut self) -> Vec<P> {
        std::mem::take(&mut self.dropped)
    }

    /// What was done so far.
    pub fn counters(&self) -> Counters {
        let (jobs, ahead) = (self.workers.counts(), self.ahead_worker.counts());
        Counters {
            started: jobs.started,
            cancelled: jobs.cancelled,
            replaced: jobs.replaced,
            most_waiting: jobs.most_waiting,
            ahead: ahead.started,
            given_up: jobs.given_up + ahead.given_up,
            ..self.counters
        }
    }

    /// Bytes of finished previews that are kept for later.
    pub fn stored_bytes(&self) -> usize {
        self.store.bytes()
    }

    /// Whether nothing is loading, nothing is due soon and [`poll`](Self::poll) has nothing to take in.
    pub fn is_settled(&self) -> bool {
        let done = self.current.as_ref().is_none_or(|c| c.stage == Stage::Done);
        let due = [
            self.ahead_due,
            self.resize_due,
            self.reload.as_ref().map(|r| r.1),
        ];
        done && due.iter().all(Option::is_none)
            && self.ahead.is_none()
            && self.viewing.is_none()
            && self.workers.is_idle()
            && self.ahead_worker.is_idle()
            && self.events.is_empty()
    }

    // --- What happens inside, with the time as an argument so that tests can set it. ---

    fn show_at(&mut self, now: Instant, item: Item, near: Vec<Item>) {
        let rules = &self.env.rules;
        self.idle_due = Some(now + rules.idle);
        let id = source::identity(&item.location, &item.entry);
        if let Some(current) = &self.current
            && current.task.item.location == item.location
        {
            self.near = nearest_first(near);
            if current.task.key.id != id {
                self.reload = Some((item, now + rules.reload_rest));
            }
            return;
        }
        let at_once = self
            .current
            .as_ref()
            .is_none_or(|last| now.duration_since(last.since) >= rules.at_once_after);
        self.counters.shown += 1;
        self.ahead_due = Some(now + rules.prefetch_rest);
        self.near = if rules.prefetch {
            nearest_first(near)
        } else {
            VecDeque::new()
        };
        self.leave();

        let slot = Slot { id, show_as: None };
        let is_it = |c: &Current<P>| c.stage == Stage::Done && c.good && c.slot() == slot;
        if self.previous.as_ref().is_some_and(is_it) {
            self.current = self.previous.take().map(|c| Current { since: now, ..c });
            self.counters.from_store += 1;
        } else if let Some(kept) = self.store.take(&slot) {
            self.counters.from_store += 1;
            self.current = Some(Current {
                task: kept.task,
                preview: Some(kept.preview),
                tier: Some(Tier::Full),
                facts: kept.facts,
                stage: Stage::Done,
                since: now,
                at_once: true,
                good: true,
                poster_asked: true,
            });
        } else if self.ahead.as_ref().is_some_and(|a| a.slot() == slot) {
            self.counters.from_ahead += 1;
            self.current = self.ahead.take().map(|c| Current {
                since: now,
                at_once,
                ..c
            });
        } else {
            self.begin(now, item, Options::default(), at_once);
        }
        if self.current.as_ref().is_some_and(|c| c.preview.is_some()) {
            self.retire_previous();
            // It may have been made for another size.
            if self.needs_size() {
                self.resize_due = Some(now);
            }
            self.ask_poster();
        }
        // Whatever was being loaded ahead is only worth finishing if it is still near.
        let near = |c: &Current<P>| {
            let is = |(item, _): &(Item, bool)| item.location == c.task.item.location;
            self.near.iter().any(is)
        };
        if self.ahead.as_ref().is_some_and(|a| !near(a)) {
            self.cancel_ahead();
        }
        self.limit_documents();
    }

    /// Starts loading an item. What the current one shows stays, if it is the same item.
    fn begin(&mut self, now: Instant, item: Item, options: Options, at_once: bool) {
        let task = self.task(item, options);
        let local = matches!(task.item.location, Location::Local(_));
        let small = self.thumbs.get(&task.key.id);
        let thumbnail = small.is_some();
        let kind = FileKind::from_name(&task.item.entry.name.display());
        if local && !thumbnail && has_thumbnail(kind) && !task.item.entry.kind.is_container() {
            self.ask_thumbnail(&task, false);
        }
        let depth = if at_once {
            Depth::Full { thumbnail }
        } else {
            Depth::Quick { thumbnail }
        };
        self.put(Lane::Open, &task, depth);
        let keeps = self.current.take();
        let mut new = Current {
            task,
            preview: small.map(Preview::Picture),
            tier: thumbnail.then_some(Tier::Quick),
            facts: Vec::new(),
            stage: Stage::Opening,
            since: now,
            at_once,
            good: false,
            poster_asked: false,
        };
        if let Some(old) = keeps {
            new.preview = old.preview;
            new.facts = old.facts;
            new.tier = None;
        }
        self.current = Some(new);
    }

    fn task(&mut self, item: Item, options: Options) -> Arc<Task> {
        self.numbers += 1;
        Arc::new(Task {
            number: self.numbers,
            key: Key {
                id: source::identity(&item.location, &item.entry),
                part: 0,
                px: self.px,
                dark: self.dark,
            },
            item,
            options,
            cancel: Cancel::new(),
            opened: OnceLock::new(),
        })
    }

    fn put(&mut self, lane: Lane, task: &Arc<Task>, depth: Depth) {
        let (job, tools) = (task.clone(), self.tools.clone());
        let rules = self.env.rules.clone();
        let run = move || match lane {
            Lane::Full => load::full(job, &tools, &rules),
            _ => load::open(job, depth, &tools, &rules),
        };
        let pool = if depth == Depth::Ahead {
            &mut self.ahead_worker
        } else {
            &mut self.workers
        };
        pool.put(
            lane,
            Job {
                cancel: task.cancel.clone(),
                run: Box::new(run),
            },
        );
    }

    /// Asks the shell for a small picture: the one it has, or with `poster` one that it may have to make.
    fn ask_thumbnail(&self, task: &Arc<Task>, poster: bool) {
        let (Some(shell), Location::Local(path)) = (&self.env.thumbnails, &task.item.location)
        else {
            return;
        };
        let request = ThumbnailRequest {
            path: path.clone(),
            size: u32::from(self.px.0.max(self.px.1)).min(if poster { 1024 } else { 256 }),
            cached_only: !poster,
            cancel: task.cancel.clone(),
        };
        let (out, number) = (self.tools.out.clone(), task.number);
        let reply = move |image: bex_core::Result<bex_platform::Image>| {
            let bitmap = image.ok().and_then(|image| {
                Bitmap::from_premultiplied_bgra(image.width, image.height, image.pixels)
            });
            if let Some(bitmap) = bitmap {
                out.send(Event::Thumbnail {
                    number,
                    bitmap,
                    poster,
                });
            }
        };
        shell.thumbnail(request, Box::new(reply));
    }

    /// A video's card gets a picture from the shell. That can take a while and is done after everything else.
    fn ask_poster(&mut self) {
        let Some(current) = &mut self.current else {
            return;
        };
        let Some(opened) = current.task.opened.get() else {
            return;
        };
        let media = matches!(opened.kind, FileKind::Video | FileKind::Audio);
        let bare = matches!(&current.preview, Some(Preview::Card(card)) if card.picture.is_none());
        let here = !current.task.item.entry.attrs.is_dehydrated();
        if media && bare && here && current.stage == Stage::Done && !current.poster_asked {
            current.poster_asked = true;
            let task = current.task.clone();
            self.ask_thumbnail(&task, true);
        }
    }

    /// The current item is no longer the one to show.
    fn leave(&mut self) {
        self.stop_viewing();
        self.reload = None;
        self.workers.clear(Lane::Open);
        self.workers.clear(Lane::Full);
        let Some(current) = self.current.take() else {
            return;
        };
        let task = &current.task;
        if current.stage != Stage::Done {
            task.cancel.cancel();
        }
        // It must be possible to rename or delete it from now on.
        if let Some(opened) = task.opened.get() {
            let source = opened.source.clone();
            self.workers.chore(move || source.release());
        }
        if current.preview.is_some() {
            self.retire_previous();
            self.previous = Some(current);
        } else {
            self.retire(current);
        }
    }

    fn retire_previous(&mut self) {
        if let Some(previous) = self.previous.take() {
            self.retire(previous);
        }
    }

    /// Keeps what may be wanted again and lets go of the rest.
    fn retire(&mut self, old: Current<P>) {
        let slot = old.slot();
        let Some(preview) = old.preview else {
            let task = old.task;
            self.workers.chore(move || drop(task));
            return;
        };
        let kept = Kept {
            preview,
            facts: old.facts,
            task: old.task,
        };
        let limit = self.env.rules.cache;
        let gone = if old.good && old.stage == Stage::Done {
            self.store.put(slot, kept, limit)
        } else {
            vec![kept]
        };
        for kept in gone {
            self.let_go(kept);
        }
        self.limit_documents();
    }

    /// Closes the oldest documents when there are too many.
    fn limit_documents(&mut self) {
        let shown = self.shown_documents();
        let most = self.env.rules.documents.saturating_sub(shown);
        for kept in self.store.close_documents(most) {
            self.let_go(kept);
        }
    }

    /// Documents that are on screen: one, or two for a moment.
    fn shown_documents(&self) -> usize {
        let shown = [&self.current, &self.previous].into_iter().flatten();
        let preview = shown.filter_map(|c| c.preview.as_ref());
        preview.filter(|p| p.is_document()).count()
    }

    fn let_go(&mut self, kept: Kept<P>) {
        self.drop_elsewhere(Some(kept.preview));
        // The source may be the last thing that keeps a file open.
        let task = kept.task;
        self.workers.chore(move || drop(task));
    }

    /// Pictures go to the UI, and what may close files is dropped on a worker.
    fn drop_elsewhere(&mut self, preview: Option<Preview<P>>) {
        let rest = preview.and_then(|preview| preview.let_go(&mut self.dropped));
        if let Some(rest) = rest {
            self.workers.chore(move || drop(rest));
        }
    }

    fn cancel_ahead(&mut self) {
        self.ahead_worker.clear(Lane::Open);
        if let Some(ahead) = self.ahead.take() {
            ahead.task.cancel.cancel();
            self.retire(ahead);
        }
    }

    fn restart(&mut self, options: Options) {
        let now = Instant::now();
        let Some(current) = &self.current else { return };
        let item = current.task.item.clone();
        current.task.cancel.cancel();
        self.stop_viewing();
        self.begin(now, item, options, true);
        self.arm();
    }

    /// The preview of the current item, if that is what is shown.
    fn shown(&self) -> Option<&Preview<P>> {
        self.current.as_ref()?.preview.as_ref()
    }

    fn stop_viewing(&mut self) {
        self.workers.clear(Lane::View);
        self.viewed = None;
        if let Some(viewing) = self.viewing.take() {
            viewing.cancel.cancel();
        }
    }

    /// Loads a part of the current document, unless that is happening or has been tried.
    fn want(&mut self, want: Want, doc: Doc) {
        let Some(current) = &self.current else { return };
        if let Some(viewing) = &self.viewing {
            // It is of use, so let it finish: the next frame asks for the rest.
            if viewing.want.overlaps(&want) {
                return;
            }
            viewing.cancel.cancel();
        }
        if let Some((last, ok, times)) = &mut self.viewed
            && *last == want
        {
            *times += 1;
            // Text gets its colours bit by bit. What failed, or brings nothing, isn't tried for ever.
            let goes_on = *ok && matches!(want, Want::Lines(_)) && *times < 100;
            if !goes_on {
                return;
            }
        }
        self.numbers += 1;
        let (ticket, cancel) = (self.numbers, Cancel::new());
        let (task, out) = (current.task.clone(), self.tools.out.clone());
        let (wanted, flag) = (want.clone(), cancel.clone());
        self.workers.put(
            Lane::View,
            Job {
                cancel: cancel.clone(),
                run: Box::new(move || load::view(&task, &doc, &wanted, ticket, &flag, &out)),
            },
        );
        self.viewing = Some(Viewing {
            ticket,
            want,
            cancel,
        });
        self.arm();
    }

    fn take_in(&mut self, event: Event, now: Instant) -> bool {
        match event {
            Event::Opened { task, goes_on } => {
                let rules = &self.env.rules;
                let (rest, heavy_rest) = (rules.rest, rules.heavy_rest);
                if let Some(current) = self.of(task.number) {
                    let heavy = task.opened.get().is_some_and(|o| o.cost == Cost::Heavy);
                    current.stage = if goes_on {
                        Stage::Running
                    } else if heavy {
                        Stage::Due(current.since + heavy_rest)
                    } else if current.at_once {
                        Stage::Due(current.since)
                    } else {
                        Stage::Due(current.since + rest)
                    };
                }
                false
            }
            Event::Content {
                task,
                tier,
                content,
            } => {
                let preview = Preview::new(content, &*self.convert);
                self.take_content(&task, tier, preview)
            }
            Event::Facts { task, facts } => {
                let is_current = self.is_current(task.number);
                if let Some(current) = self.of(task.number) {
                    current.facts = facts;
                }
                is_current
            }
            Event::Done { task, tier, result } => self.take_end(&task, tier, result, now),
            Event::Skipped { task } => {
                if self.is_current(task.number) {
                    // It has been selected in the meantime, so load it like any other.
                    let options = task.options.clone();
                    self.current = None;
                    self.begin(now, task.item.clone(), options, true);
                } else if self
                    .ahead
                    .as_ref()
                    .is_some_and(|a| a.task.number == task.number)
                {
                    self.ahead = None;
                    self.load_ahead();
                }
                false
            }
            Event::Thumbnail {
                number,
                bitmap,
                poster,
            } => self.take_thumbnail(number, bitmap, poster),
            Event::Page {
                number,
                page,
                px,
                result,
            } => {
                let (visible, most) = (self.visible.clone(), self.env.rules.pages);
                let drawn = result.map(|bitmap| Drawn {
                    picture: Picture::new(bitmap, &*self.convert),
                    px,
                });
                let is_current = self.is_current(number);
                let mut dropped = std::mem::take(&mut self.dropped);
                let pages = self.of(number).and_then(|c| c.preview.as_mut());
                match (pages, drawn) {
                    (Some(Preview::Pages(pages)), Ok(drawn)) => {
                        pages.add(page, drawn, &visible, most, &mut dropped);
                    }
                    (Some(Preview::Pages(pages)), Err(e)) => {
                        log::debug!("page {page}: {e}");
                        pages.failed.insert(page);
                    }
                    (_, Ok(drawn)) => dropped.push(drawn.picture.image),
                    (_, Err(_)) => {}
                }
                self.dropped = dropped;
                is_current
            }
            Event::Viewed { ticket, ok } => {
                let Some(viewing) = self.viewing.take_if(|v| v.ticket == ticket) else {
                    return false;
                };
                match &mut self.viewed {
                    Some((last, was_ok, _)) if *last == viewing.want => *was_ok = ok,
                    viewed => *viewed = Some((viewing.want, ok, 0)),
                }
                true
            }
        }
    }

    fn is_current(&self, number: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.task.number == number)
    }

    /// The item that a task is loading: the current one or the one loaded ahead.
    fn of(&mut self, number: u64) -> Option<&mut Current<P>> {
        [&mut self.current, &mut self.ahead]
            .into_iter()
            .flatten()
            .find(|c| c.task.number == number)
    }

    fn take_content(&mut self, task: &Arc<Task>, tier: Tier, mut preview: Preview<P>) -> bool {
        let id = task.key.id.clone();
        // Small pictures are kept apart: they outlive the large one.
        if tier == Tier::Quick
            && let Preview::Picture(picture) = preview
        {
            let limit = self.env.rules.thumbnails;
            preview = Preview::Picture(self.thumbs.put(id, picture, limit, &mut self.dropped));
        }
        let is_current = self.is_current(task.number);
        let Some(current) = self.of(task.number) else {
            // Too late to be shown, but not to be kept: the work is done.
            if let Preview::Picture(_) = &preview
                && tier == Tier::Full
                && task.key.px == self.px
                && !self.store.has(&task.slot())
            {
                self.retire(Current::finished(task.clone(), preview));
            } else {
                self.drop_elsewhere(Some(preview));
            }
            return false;
        };
        // Nothing gets worse: neither after the full tier has answered, nor while the same file is loaded anew.
        if tier == Tier::Quick && current.preview.is_some() && current.tier != Some(Tier::Quick) {
            self.drop_elsewhere(Some(preview));
            return false;
        }
        let old = current.preview.take();
        let old_tier = current.tier.replace(tier);
        let mut gone = None;
        let mut taken = false;
        let own = |small: Picture<P>| Picture {
            shared: false,
            ..small
        };
        // A small picture stays of use: as a card's picture, and until the first page has been drawn.
        match (old, &mut preview) {
            (Some(Preview::Picture(small)), Preview::Card(card))
                if card.picture.is_none() && old_tier == Some(Tier::Quick) =>
            {
                taken = small.shared;
                card.picture = Some(own(small));
            }
            (Some(Preview::Picture(small)), Preview::Pages(pages))
                if old_tier == Some(Tier::Quick) =>
            {
                taken = small.shared;
                pages.cover = Some(own(small));
            }
            // The same document, further on. Its pages stay.
            (Some(Preview::Pages(old)), Preview::Pages(new)) if Arc::ptr_eq(&old.doc, &new.doc) => {
                *new = old;
            }
            (old, _) => gone = old,
        }
        current.preview = Some(preview);
        if is_current {
            self.viewed = None;
            self.retire_previous();
        }
        if taken {
            self.thumbs.give(&task.key.id);
        }
        self.drop_elsewhere(gone);
        is_current
    }

    fn take_thumbnail(&mut self, number: u64, bitmap: Bitmap, poster: bool) -> bool {
        let is_current = self.is_current(number);
        let convert = self.convert.clone();
        let Some(current) = self.of(number) else {
            return false;
        };
        // A card gets it whenever it comes: one that says that a file is too large, for example.
        if let Some(Preview::Card(card)) = &mut current.preview
            && card.picture.is_none()
        {
            card.picture = Some(Picture::new(bitmap, &*convert));
            return is_current;
        }
        if poster {
            return false;
        }
        let better = match (&current.preview, current.tier) {
            (None, _) => true,
            (Some(Preview::Picture(old)), Some(Tier::Quick)) => {
                old.size.0 * old.size.1 < bitmap.width() * bitmap.height()
            }
            _ => false,
        };
        let task = current.task.clone();
        let new = Preview::Picture(Picture::new(bitmap, &*self.convert));
        if better {
            self.take_content(&task, Tier::Quick, new)
        } else {
            self.drop_elsewhere(Some(new));
            false
        }
    }

    fn take_end(
        &mut self,
        task: &Arc<Task>,
        tier: Tier,
        result: Result<(), Fail>,
        now: Instant,
    ) -> bool {
        let is_current = self.is_current(task.number);
        let Some(current) = self.of(task.number) else {
            return false;
        };
        match (tier, result) {
            (Tier::Quick, Ok(())) => return false,
            (_, Err(Fail::Cancelled)) => return false,
            (Tier::Full, Ok(())) => {
                current.stage = Stage::Done;
                current.good = current.tier == Some(Tier::Full);
                if !current.good {
                    log::warn!("a provider succeeded without showing anything");
                    self.fail(task, Fail::Damaged);
                }
            }
            (_, Err(fail)) => {
                current.stage = Stage::Done;
                log::debug!("no preview of {}: {fail}", task.item.entry.name.display());
                // Half a list is better than none. Half a picture never gets here.
                if current.tier != Some(Tier::Full) {
                    self.fail(task, fail);
                }
            }
        }
        if is_current {
            self.ask_poster();
            if self.needs_size() {
                self.resize_due.get_or_insert(now);
            }
        } else if let Some(done) = self.ahead.take() {
            self.retire(done);
            self.load_ahead();
        }
        is_current
    }

    /// Shows a card that says why there is no preview.
    fn fail(&mut self, task: &Arc<Task>, fail: Fail) {
        let info = explain(fail, task);
        // Nothing that will be different the next time is kept.
        let lasting = !matches!(
            info.reason,
            Some(CardReason::ReadFailed(_) | CardReason::TookTooLong)
        );
        let card = Preview::Card(Card {
            info,
            picture: None,
        });
        self.take_content(task, Tier::Full, card);
        if let Some(current) = self.of(task.number) {
            current.good = lasting;
        }
    }

    /// Whether the current picture was made for another size or theme than it is shown in now.
    fn needs_size(&self) -> bool {
        let Some(current) = &self.current else {
            return false;
        };
        if current.stage != Stage::Done || current.tier != Some(Tier::Full) {
            return false;
        }
        let key = &current.task.key;
        let kind = current.task.opened.get().map(|o| o.kind);
        if key.dark != self.dark && is_themed(&current.task) {
            return true;
        }
        match &current.preview {
            Some(Preview::Picture(picture)) if key.px != self.px => {
                let (had, has) = (key.px, self.px);
                // A picture that didn't fill its box was not shrunk, and fits as it is into any larger one.
                let whole = picture.size.0 < had.0.into() && picture.size.1 < had.1.into();
                let fits = picture.size.0 <= has.0.into() && picture.size.1 <= has.1.into();
                kind == Some(FileKind::Svg) || !(whole && fits)
            }
            Some(Preview::Card(_)) => key.px != self.px && kind == Some(FileKind::Font),
            _ => false,
        }
    }

    /// Does what is due. Returns whether the view has changed.
    fn tick(&mut self, now: Instant) -> bool {
        let is_due = |due: Option<Instant>| due.is_some_and(|due| due <= now);
        let mut changed = false;
        if let Some((item, _)) = self.reload.take_if(|(_, due)| *due <= now)
            && let Some(current) = &self.current
        {
            let options = current.task.options.clone();
            current.task.cancel.cancel();
            self.stop_viewing();
            self.begin(now, item, options, true);
        }
        if let Some(current) = &mut self.current
            && let Stage::Due(due) = current.stage
            && due <= now
        {
            current.stage = Stage::Running;
            let task = current.task.clone();
            self.put(Lane::Full, &task, Depth::Full { thumbnail: true });
        }
        if is_due(self.resize_due) && self.current.as_ref().is_none_or(|c| c.stage == Stage::Done) {
            self.resize_due = None;
            if self.needs_size() {
                self.decode_again();
            }
        }
        if is_due(self.ahead_due) {
            self.ahead_due = None;
            self.load_ahead();
        }
        if is_due(self.idle_due) {
            self.idle_due = None;
            let gone = self.store.shrink(self.env.rules.idle_cache);
            for kept in gone {
                self.let_go(kept);
            }
            let limit = self.env.rules.thumbnails / 4;
            self.thumbs.shrink(limit, &mut self.dropped);
            let blocks = self.env.blocks.clone();
            self.workers.chore(move || blocks.clear());
            self.grammars_due = None;
            self.workers.chore(crate::text::forget_grammars);
            changed = true; // there are pictures to free
        }
        if is_due(self.grammars_due) {
            self.grammars_due = None;
            self.workers.chore(crate::text::forget_grammars);
        }
        if self.previous.is_some() && now >= self.hold_until() {
            self.retire_previous();
            changed = true;
        }
        // What was ready before the spinner's time never shows one, so only its coming is a change.
        if self.is_empty() && now >= self.spinner_at() {
            changed = true;
        }
        let rules = &self.env.rules;
        if self.workers.check(now, rules.stuck, rules.most_stuck) == Health::Stuck {
            self.stop_viewing();
            self.workers.clear(Lane::Open);
            self.workers.clear(Lane::Full);
            if let Some(current) = &self.current
                && current.stage != Stage::Done
            {
                let task = current.task.clone();
                let took = Fail::Blocked(TOO_LONG);
                changed |= self.take_end(&task, Tier::Full, Err(took), now);
            }
        }
        changed
    }

    /// Decodes the current picture for the size and theme of now. The old one is stretched meanwhile.
    fn decode_again(&mut self) {
        let Some(current) = &self.current else { return };
        let (item, options) = (current.task.item.clone(), current.task.options.clone());
        let opened = current.task.opened.get().cloned();
        let task = self.task(item, options);
        if let Some(opened) = opened {
            let _ = task.opened.set(opened);
        }
        if let Some(current) = &mut self.current {
            current.task = task.clone();
            current.stage = Stage::Running;
            self.put(Lane::Full, &task, Depth::Full { thumbnail: true });
        }
    }

    /// Loads the next neighbour that isn't there yet.
    fn load_ahead(&mut self) {
        if self.ahead.is_some() || self.ahead_due.is_some() {
            return;
        }
        while let Some((item, nearest)) = self.near.pop_front() {
            let id = source::identity(&item.location, &item.entry);
            let slot = Slot { id, show_as: None };
            let shown = [&self.current, &self.previous];
            let shown = shown.into_iter().flatten().any(|c| c.slot() == slot);
            // Quick to rule out: nothing is touched that isn't here or costs a download.
            let here = matches!(item.location, Location::Local(_))
                && !item.entry.kind.is_container()
                && !item.entry.attrs.intersects(Attrs::APP_ALIAS)
                && !item.entry.attrs.is_dehydrated();
            if shown || !here || self.store.has(&slot) {
                continue;
            }
            // Few documents are open at once. The nearest may push out the one behind, but not the other way round.
            let kind = FileKind::from_name(&item.entry.name.display());
            let documents = self.store.documents() + self.shown_documents();
            if is_document(kind) && !nearest && documents >= self.env.rules.documents {
                continue;
            }
            let task = self.task(item, Options::default());
            self.put(Lane::Open, &task, Depth::Ahead);
            self.ahead = Some(Current {
                task,
                preview: None,
                tier: None,
                facts: Vec::new(),
                stage: Stage::Running,
                since: Instant::now(),
                at_once: true,
                good: false,
                poster_asked: false,
            });
            return;
        }
    }

    fn is_empty(&self) -> bool {
        self.current.as_ref().is_some_and(|c| c.preview.is_none())
    }

    /// When loading the current item could begin.
    fn could_begin(&self) -> Instant {
        let rules = &self.env.rules;
        match &self.current {
            Some(c) if c.at_once => c.since,
            Some(c) => c.since + rules.rest,
            None => Instant::now(),
        }
    }

    fn hold_until(&self) -> Instant {
        self.could_begin() + self.env.rules.hold_previous
    }

    fn spinner_at(&self) -> Instant {
        self.could_begin() + self.env.rules.spinner
    }

    fn view_at(&self, now: Instant) -> View<'_, P> {
        let Some(current) = &self.current else {
            return View {
                item: None,
                preview: None,
                facts: &[],
                state: State::Nothing,
            };
        };
        let mut view = View {
            item: Some(&current.task.item),
            preview: current.preview.as_ref(),
            facts: &current.facts,
            state: match current.stage {
                Stage::Done => State::Ready,
                _ => State::Loading,
            },
        };
        if view.preview.is_none() {
            let previous = self.previous.as_ref().and_then(|p| p.preview.as_ref());
            view.state = if previous.is_some() && now < self.hold_until() {
                view.preview = previous;
                State::Previous
            } else if now < self.spinner_at() {
                State::Waiting
            } else {
                State::Slow
            };
        }
        view
    }

    /// Sets the alarm for the next moment at which something is due.
    fn arm(&mut self) {
        let now = Instant::now();
        let mut next = [
            self.ahead_due,
            self.idle_due,
            self.grammars_due,
            self.reload.as_ref().map(|(_, due)| *due),
            None,
            None,
            None,
            None,
        ];
        if let Some(current) = &self.current {
            if current.stage == Stage::Done {
                next[4] = self.resize_due;
            }
            if let Stage::Due(due) = current.stage {
                next[5] = Some(due);
            }
            if self.is_empty() {
                next[6] = [self.hold_until(), self.spinner_at()]
                    .into_iter()
                    .find(|at| *at > now);
            }
        }
        next[7] = self.workers.check_at(now, self.env.rules.stuck);
        self.alarm.set(next.into_iter().flatten().min());
    }
}

impl<P> Drop for Session<P> {
    fn drop(&mut self) {
        for current in [&self.current, &self.ahead].into_iter().flatten() {
            current.task.cancel.cancel();
        }
        if let Some(viewing) = &self.viewing {
            viewing.cancel.cancel();
        }
    }
}

impl<P> Current<P> {
    fn slot(&self) -> Slot {
        self.task.slot()
    }

    fn finished(task: Arc<Task>, preview: Preview<P>) -> Self {
        Self {
            task,
            preview: Some(preview),
            tier: Some(Tier::Full),
            facts: Vec::new(),
            stage: Stage::Done,
            since: Instant::now(),
            at_once: true,
            good: true,
            poster_asked: false,
        }
    }
}

impl Task {
    fn slot(&self) -> Slot {
        Slot {
            id: self.key.id.clone(),
            show_as: self.options.show_as,
        }
    }
}

/// The rule that is named when a decoder hangs.
const TOO_LONG: &str = "took-too-long";

/// Kinds that Windows makes thumbnails of.
fn has_thumbnail(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(
        kind,
        Jpeg | Png
            | Gif
            | Bmp
            | Tiff
            | WebP
            | Heif
            | Avif
            | JpegXl
            | CameraRaw
            | Pdf
            | Pptx
            | Video
            | Audio
    )
}

/// Kinds that stay open while they are shown.
fn is_document(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(kind, Pdf | Pptx | Xlsx | OtherSheet | Csv | Tsv)
}

fn nearest_first(near: Vec<Item>) -> VecDeque<(Item, bool)> {
    let near = near.into_iter().enumerate();
    near.map(|(at, item)| (item, at == 0)).collect()
}

/// Whether what is drawn depends on the theme.
fn is_themed(task: &Task) -> bool {
    let kind = task.opened.get().map(|o| o.kind);
    matches!(kind, Some(FileKind::Font))
}

/// From an error to a card with the reason and what can be done about it.
fn explain(fail: Fail, task: &Task) -> InfoCard {
    use CardAction::*;
    let (reason, actions): (_, &[CardAction]) = match fail {
        Fail::Cancelled | Fail::Unsupported => (CardReason::NoPreview, &[ShowAsHex]),
        Fail::Encrypted => {
            let wrong = task.options.password.is_some();
            (CardReason::NeedsPassword(wrong), &[EnterPassword])
        }
        Fail::Damaged => (CardReason::Damaged, &[ShowAsHex]),
        Fail::TooLarge(len) => (CardReason::TooLarge(len), &[LoadAnyway]),
        Fail::Blocked("placeholder") => (
            CardReason::NotOnThisDevice(task.item.entry.size),
            &[LoadAnyway],
        ),
        Fail::Blocked(TOO_LONG) => (CardReason::TookTooLong, &[]),
        Fail::Blocked(rule) => (CardReason::Blocked(rule.into()), &[ShowAsHex]),
        Fail::Io(e) => (CardReason::ReadFailed(e.to_string().into()), &[]),
    };
    InfoCard {
        reason: Some(reason),
        actions: actions.to_vec(),
        ..InfoCard::default()
    }
}

#[cfg(test)]
mod tests;
