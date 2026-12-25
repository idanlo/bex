//! Decoders that hang, answers that come late, files that never rest, and all of it at once.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

use super::*;

fn items(stage: &Stage, names: &[&str]) -> Vec<Item> {
    names.iter().map(|name| stage.file(name)).collect()
}

impl Stage {
    fn show_with(&mut self, name: &str, near: &[&str]) {
        let (item, near) = (self.file(name), items(self, near));
        self.session.show_at(self.now, item, near);
    }

    fn is_ready(&self) -> bool {
        self.state() == State::Ready && self.picture() == Some((300, 300))
    }
}

#[test]
fn a_neighbour_that_hangs_holds_nothing_up() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("b.bak");
    stage.show_with("a.bak", &["b.bak", "c.bak"]);
    stage.settle();
    stage.pass(ms(120));
    begun.recv_timeout(WAIT).unwrap();
    // It is on its way, so it gets a moment. Then the foreground does it.
    stage.pass(ms(1000));
    stage.show_with("b.bak", &["c.bak", "d.bak"]);
    assert_eq!(stage.session.counters().from_ahead, 1);
    stage.pass(ms(149));
    assert_eq!(stage.actor.full(), ["a.bak", "b.bak"]);
    stage.pass(ms(1));
    stage.until("the one that hung", Stage::is_ready);
    assert_eq!(
        stage.session.view_at(stage.now).facts[0].1.as_ref(),
        "b.bak"
    );

    // The next one waits for the worker that hangs. It isn't waited for: it begins at once.
    stage.pass(ms(200));
    stage.show_with("c.bak", &["d.bak", "e.bak"]);
    stage.until("the one behind it", Stage::is_ready);
    assert_eq!(stage.session.counters().given_up, 0);

    // And loading ahead goes on without the thread that hangs.
    stage.pass(ms(200));
    stage.pass(ms(2000));
    stage.until("a new thread", |s| s.actor.full().contains(&"e.bak".into()));
    assert_eq!(stage.session.counters().given_up, 1);
    end.send(()).unwrap();
    stage.settle();
    assert!(stage.session.is_settled());
}

#[test]
fn a_neighbour_that_is_slow_wins_if_it_ends_first() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("b.bak");
    let (again, end_again) = stage.actor.gate("b.bak");
    stage.show_with("a.bak", &["b.bak"]);
    stage.settle();
    stage.pass(ms(200));
    begun.recv_timeout(WAIT).unwrap();
    stage.show("b.bak");
    stage.pass(ms(150));
    again.recv_timeout(WAIT).unwrap(); // both are at it now
    end.send(()).unwrap();
    stage.until("the one from ahead", Stage::is_ready);
    assert!(stage.session.current.as_ref().unwrap().rival.is_none());
    end_again.send(()).unwrap();
    stage.settle();
    assert!(stage.is_ready());
    // The other one was told to stop, and gave nothing.
    assert_eq!(stage.session.counters().cancelled, 1);
    assert!(stage.session.late.is_empty());

    // Left in the middle of a race, both stop.
    let (begun, end) = stage.actor.gate("c.bak");
    let (again, end_again) = stage.actor.gate("c.bak");
    stage.pass(ms(1000));
    stage.show_with("a.bak", &["c.bak"]);
    stage.pass(ms(200));
    begun.recv_timeout(WAIT).unwrap();
    stage.show("c.bak");
    stage.pass(ms(150));
    again.recv_timeout(WAIT).unwrap();
    stage.show("d.bak");
    end.send(()).unwrap();
    end_again.send(()).unwrap();
    stage.pass(ms(80));
    stage.settle();
    assert_eq!(
        stage.session.view_at(stage.now).facts[0].1.as_ref(),
        "d.bak"
    );
    assert_eq!(stage.session.counters().cancelled, 2);
}

#[test]
fn a_late_picture_is_kept_with_its_facts() {
    let mut stage = Stage::new();
    stage.show("a.bak");
    while !stage.session.workers.is_idle() {
        thread::sleep(ms(1));
    }
    // The key comes before the main thread has looked at the answer.
    stage.now += ms(500);
    stage.show("b.bak");
    stage.settle();
    stage.pass(ms(1000));
    stage.show("a.bak");
    let view = stage.session.view_at(stage.now);
    assert_eq!(view.state, State::Ready);
    assert_eq!(view.facts, [("Name".into(), "a.bak".into())]);
    assert_eq!(stage.session.counters().from_store, 1);
    assert_eq!(stage.actor.full(), ["a.bak", "b.bak"]);
}

#[test]
fn nothing_is_loaded_ahead_when_that_is_off() {
    let mut stage = Stage::with(|env| env.rules.prefetch = false);
    stage.show_with("a.bak", &["b.bak"]);
    stage.settle();
    stage.pass(ms(50));
    // The listing was refreshed, and the same item is shown again.
    stage.show_with("a.bak", &["b.bak"]);
    stage.pass(ms(200));
    stage.settle();
    assert_eq!(stage.actor.full(), ["a.bak"]);
}

#[test]
fn a_file_that_never_rests_is_loaded_again_now_and_then() {
    let mut stage = Stage::new();
    let mut log = stage.file("a.bak");
    stage.session.show_at(stage.now, log.clone(), Vec::new());
    stage.settle();
    for i in 0..200 {
        stage.pass(ms(150));
        log.entry.modified = Time::from_unix(1_700_000_000 + i, 0);
        // The UI may say the same thing more than once.
        for _ in 0..2 {
            stage.session.show_at(stage.now, log.clone(), Vec::new());
        }
        stage.settle();
        assert_eq!(stage.picture(), Some((300, 300)));
    }
    // Thirty seconds.
    let loads = stage.actor.full().len();
    assert!((25..=31).contains(&loads), "{loads}");

    // One that takes long to load isn't loaded all the time, and is left to end.
    let (begun, end) = stage.actor.gate("a.bak");
    stage.pass(ms(1000));
    begun.recv_timeout(WAIT).unwrap();
    for i in 0..20 {
        log.entry.modified = Time::from_unix(1_800_000_000 + i, 0);
        stage.session.show_at(stage.now, log.clone(), Vec::new());
        stage.pass(ms(100));
    }
    assert_eq!(stage.state(), State::Loading);
    end.send(()).unwrap();
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    let loads = stage.actor.full().len();
    stage.pass(ms(7900));
    stage.settle();
    assert_eq!(stage.actor.full().len(), loads);
    stage.pass(ms(101));
    stage.settle();
    assert_eq!(stage.actor.full().len(), loads + 1);
    assert!(stage.session.is_settled());

    // Unless it never does.
    let (begun, end) = stage.actor.gate("a.bak");
    log.entry.modified = Time::from_unix(1_900_000_000, 0);
    stage.session.show_at(stage.now, log.clone(), Vec::new());
    stage.pass(ms(200));
    begun.recv_timeout(WAIT).unwrap();
    log.entry.modified = Time::from_unix(1_900_000_001, 0);
    stage.session.show_at(stage.now, log, Vec::new());
    stage.pass(ms(9_999));
    assert_eq!(stage.actor.full().len(), loads + 2);
    stage.pass(ms(1));
    stage.until("the newer version", Stage::is_ready);
    end.send(()).unwrap();
}

/// Real files and the reader of texts: what the preview has after each way in which a file changes.
#[test]
fn a_text_that_changes_is_read_again() {
    fn text(stage: &Stage) -> String {
        let Some(Preview::Text(doc)) = stage.session.view_at(stage.now).preview else {
            panic!("no text");
        };
        let lines = doc.lines(0..doc.line_count().0);
        let lines = lines.iter().map(|line| line.as_ref().unwrap());
        lines.map(|line| line.text.as_ref()).collect()
    }
    let mut stage = Stage::new();
    let first = "one line of text ".repeat(20);
    let mut item = stage.file_with("notes.txt", first.as_bytes());
    stage.session.show_at(stage.now, item.clone(), Vec::new());
    stage.settle();
    assert_eq!(text(&stage), first);

    let path = stage.folder.path().join("notes.txt");
    let mut at = 0;
    let mut changed = |stage: &mut Stage, len: usize| {
        at += 1;
        item.entry.size = len as u64;
        item.entry.modified = Time::from_unix(1_700_000_000 + at, 0);
        stage.session.show_at(stage.now, item.clone(), Vec::new());
        // What was there stays until the file has rested.
        stage.pass(ms(199));
        stage.settle();
        let before = stage.session.numbers;
        stage.pass(ms(1));
        assert_eq!(stage.session.numbers, before + 1, "loaded once more");
        stage.settle();
        assert_eq!(stage.state(), State::Ready);
        stage.pass(ms(1000));
    };
    for now in [
        format!("{first}and more"),
        first.repeat(2),
        "short".into(),
        first.clone(),
    ] {
        fs::write(&path, &now).unwrap();
        changed(&mut stage, now.len());
        assert_eq!(text(&stage), now);
    }
    // Written beside it and renamed over it, as most editors save.
    let beside = stage.folder.path().join("notes.tmp");
    fs::write(&beside, "from an editor").unwrap();
    fs::rename(&beside, &path).unwrap();
    changed(&mut stage, 14);
    assert_eq!(text(&stage), "from an editor");
    // Deleted and made again.
    fs::remove_file(&path).unwrap();
    fs::write(&path, "made again").unwrap();
    changed(&mut stage, 10);
    assert_eq!(text(&stage), "made again");
    // Emptied, and filled again.
    fs::write(&path, "").unwrap();
    changed(&mut stage, 0);
    assert_eq!(stage.reason(), Some(CardReason::Empty));
    fs::write(&path, "filled").unwrap();
    changed(&mut stage, 6);
    assert_eq!(text(&stage), "filled");
    // And then it is quiet: nothing is due any more.
    stage.pass(ms(60_000));
    stage.settle();
    assert!(stage.session.is_settled() && stage.session.reload.is_none());
}

/// On a slow share, reading the lines on the screen takes longer than a log rests. If each change gave that up, they would
/// never be shown.
#[test]
fn a_change_does_not_give_up_the_lines_on_the_screen() {
    let mut stage = Stage::new();
    let text = "a line of a log that is on a share\n".repeat(100);
    let mut item = stage.file_with("app.log", text.as_bytes());
    stage.session.show_at(stage.now, item.clone(), Vec::new());
    stage.settle();
    stage.pass(ms(1000));
    let mut second = 0;
    let mut changes = |stage: &mut Stage| {
        second += 1;
        item.entry.modified = Time::from_unix(1_700_000_000 + second, 0);
        stage.session.show_at(stage.now, item.clone(), Vec::new());
    };
    // They have been read for this long, and the share doesn't answer.
    let reads = |stage: &mut Stage, since: Instant| {
        let cancel = Cancel::new();
        stage.session.viewing = Some(Viewing {
            ticket: u64::MAX,
            want: Want::Lines(50..90),
            cancel: cancel.clone(),
            since,
        });
        cancel
    };

    let now = stage.now;
    let (cancel, before) = (reads(&mut stage, now), stage.session.numbers);
    for _ in 0..9 {
        changes(&mut stage);
        stage.pass(ms(1100));
        assert!(!cancel.is_cancelled());
    }
    assert_eq!(stage.session.numbers, before);
    // One that never ends is given up in the end.
    stage.pass(ms(100));
    assert!(cancel.is_cancelled());
    assert_eq!(stage.session.numbers, before + 1);
    stage.settle();
    assert_eq!(stage.state(), State::Ready);

    // They come after three seconds. What the file is now waits four times as long, as after a load that took so long.
    stage.pass(ms(1000));
    let cancel = reads(&mut stage, Instant::now() - ms(3000));
    changes(&mut stage);
    let (ticket, before) = (u64::MAX, stage.session.numbers);
    let ends = Event::Viewed { ticket, ok: true };
    assert!(stage.session.take_in(ends, stage.now));
    assert!(!cancel.is_cancelled());
    stage.pass(ms(11_900));
    assert_eq!(stage.session.numbers, before);
    stage.pass(ms(1000));
    assert_eq!(stage.session.numbers, before + 1);
    stage.settle();
    assert!(stage.session.reload.is_none() && stage.session.is_settled());
}

#[test]
fn an_old_preview_says_whose_it_is() {
    let mut stage = Stage::new();
    stage.show("first.bak");
    stage.settle();
    assert_eq!(stage.session.view_at(stage.now).outdated, None);
    stage.pass(ms(1000));
    for i in 0..30u32 {
        stage.show(&format!("{i}.bak"));
        let view = stage.session.view_at(stage.now);
        let name = |item: Option<&Item>| item.map(|i| i.entry.name.display().to_string());
        assert_eq!(view.state, State::Previous);
        assert_eq!(name(view.item), Some(format!("{i}.bak")));
        assert_eq!(name(view.preview_of), Some("first.bak".into()));
        assert_eq!(view.outdated, Some(i * ms(33)));
        stage.settle();
        if stage.is_ready() {
            return; // no: only where the key stops
        }
        stage.pass(ms(33));
    }
}

#[test]
fn small_things_are_counted_too() {
    let mut stage = Stage::with(|env| {
        env.providers = registry::providers().into();
        env.rules.kept = 100;
    });
    for i in 0..300u32 {
        let item = stage.file_with(&format!("{i}.bin"), &[1, 0, 2, 0, 0, 3, 0, 0, 9]);
        stage.session.show_at(stage.now, item, Vec::new());
        stage.settle();
        stage.pass(ms(300));
    }
    assert!(stage.session.stored_bytes() >= 100 << 10);
    let kept = |stage: &Stage| stage.session.store.len();
    assert_eq!(kept(&stage), 100);
    stage.session.clear();
    stage.now = stage.session.idle_due.unwrap();
    stage.pass(ms(0));
    assert_eq!(kept(&stage), 25);

    // Text that was unpacked is held by the source, not by the lines.
    let text = "2026-12-24 08:00:01 INFO one line of a log\n".repeat(50_000);
    let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut packed, text.as_bytes()).unwrap();
    let packed = packed.finish().unwrap();
    let before = stage.session.stored_bytes();
    for name in ["a.log.gz", "b.log.gz"] {
        let item = stage.file_with(name, &packed);
        stage.session.show_at(stage.now, item, Vec::new());
        stage.settle();
        stage.pass(ms(1000));
        let text_shown = matches!(
            stage.session.view_at(stage.now).preview,
            Some(Preview::Text(_))
        );
        assert!(text_shown);
    }
    stage.show("a.jpg");
    stage.settle();
    stage.show("c.jpg");
    let held = stage.session.stored_bytes() - before;
    assert!(held > 2 * text.len(), "{held}");
}

/// The listing said that it is here, but the cloud's program has moved its content away since.
#[cfg(windows)]
#[test]
fn a_file_that_has_gone_to_the_cloud_is_not_fetched_back() {
    let mut stage = Stage::new();
    let item = stage.file("a.jpg");
    let path = stage.folder.path().join("a.jpg");
    let marked = std::process::Command::new("attrib")
        .arg("+O")
        .arg(&path)
        .status();
    assert!(marked.unwrap().success());
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::NotOnThisDevice(5)));
    assert!(stage.actor.log().is_empty());
    stage.session.act(CardAction::LoadAnyway);
    stage.settle();
    assert!(stage.is_ready());
}

/// Counts what is read through it.
struct Counting(MemBackend, Arc<AtomicU64>);

struct Counted(Box<dyn std::io::Read + Send>, Arc<AtomicU64>);

impl std::io::Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.0.read(buf)?;
        self.1.fetch_add(count as u64, Relaxed);
        Ok(count)
    }
}

impl Backend for Counting {
    fn caps(&self) -> Caps {
        self.0.caps()
    }
    fn volume(&self, at: &Location) -> bex_core::VolumeKey {
        self.0.volume(at)
    }
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<bex_core::Entry>) -> std::ops::ControlFlow<()>,
    ) -> bex_core::Result<()> {
        self.0.list(at, cancel, sink)
    }
    fn stat(&self, at: &Location) -> bex_core::Result<bex_core::Entry> {
        self.0.stat(at)
    }
    fn open_read(
        &self,
        at: &Location,
        range: Option<Range<u64>>,
    ) -> bex_core::Result<Box<dyn std::io::Read + Send>> {
        let reader = self.0.open_read(at, range)?;
        Ok(Box::new(Counted(reader, self.1.clone())))
    }
    fn open_write(
        &self,
        at: &Location,
        opt: &bex_core::WriteOpts,
    ) -> bex_core::Result<Box<dyn bex_core::Sink + '_>> {
        self.0.open_write(at, opt)
    }
    fn create_dir(&self, at: &Location) -> bex_core::Result<()> {
        self.0.create_dir(at)
    }
    fn delete(&self, at: &Location) -> bex_core::Result<()> {
        self.0.delete(at)
    }
    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> std::ops::ControlFlow<()>,
    ) -> bex_core::Result<Vec<(Location, bex_core::Error)>> {
        self.0.delete_many(items, cancel, progress)
    }
}

#[test]
fn a_log_in_an_archive_is_not_unpacked_for_its_start() {
    let store = MemBackend::new();
    let read = Arc::new(AtomicU64::new(0));
    let backend: Arc<dyn Backend> = Arc::new(Counting(store.clone(), read.clone()));
    let mut stage = Stage::with(move |env| {
        env.providers = registry::providers().into();
        env.backends
            .register(Scheme::Archive, move |_, _| Ok(backend.clone()));
    });
    let at = at(r"C:\logs.zip\app.log");
    store.add_dir(&at.parent().unwrap());
    store.add_file(&at, "2026-12-24 08:00:01 INFO one line\n".repeat(1_000_000));
    let item = Item {
        entry: store.stat(&at).unwrap(),
        location: at,
    };
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    let most = 200 << 10;
    assert!(read.load(Relaxed) < most, "{}", read.load(Relaxed));
    let shown = stage.session.shown().unwrap();
    let bytes = shown.bytes();
    assert!((64 << 10..1 << 20).contains(&bytes), "{bytes}");
    // Further down it goes on, as far as somebody scrolls.
    stage.session.show_lines(10_000..10_050);
    stage.settle();
    let Some(Preview::Text(doc)) = stage.session.shown() else {
        panic!()
    };
    assert!(doc.lines(10_000..10_050).iter().all(Option::is_some));
    assert!(read.load(Relaxed) < 2 << 20);
}

#[test]
fn a_table_in_an_archive_goes_on_to_its_last_row() {
    let store = MemBackend::new();
    let backend: Arc<dyn Backend> = Arc::new(store.clone());
    let mut stage = Stage::with(move |env| {
        env.providers = registry::providers().into();
        env.backends
            .register(Scheme::Archive, move |_, _| Ok(backend.clone()));
    });
    // One that is in memory after the first reads, and one that is not.
    for (name, count) in [("small.csv", 5000), ("large.csv", 60_000)] {
        let at = at(&format!(r"C:\tables.zip\{name}"));
        store.add_dir(&at.parent().unwrap());
        let text: String = (0..count).map(|i| format!("{i},CUST-{i:05}\n")).collect();
        store.add_file(&at, text);
        let item = Item {
            entry: store.stat(&at).unwrap(),
            location: at,
        };
        stage.pass(ms(1000));
        stage.session.show_at(stage.now, item, Vec::new());
        stage.settle();
        let known = |stage: &Stage| table(stage).sheets()[0].rows;
        // The end of what is known is on the screen, again and again.
        for _ in 0..300 {
            let end = known(&stage);
            look_at(&mut stage, 0, end.saturating_sub(21)..end);
            if known(&stage) == end {
                break;
            }
        }
        assert_eq!(known(&stage), count, "{name}");
    }
}

// --- All at once ---

/// A picture that says which file it is of.
struct Tag {
    file: u32,
    id: u64,
}

/// Takes different times over files, fails with some, panics in some, and doesn't listen in others.
struct Moody;

fn tagged(file: u32, w: u32, h: u32) -> Bitmap {
    let mut bytes = vec![0; (w * h * 4) as usize];
    bytes[..4].copy_from_slice(&(file | 0xFF00_0000).to_le_bytes()); // opaque, so that it survives
    Bitmap::from_bgra(w, h, bytes).unwrap()
}

fn number(name: &str) -> u32 {
    name.split('.').next().unwrap().parse().unwrap()
}

fn work(us: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_micros(us) {
        std::hint::spin_loop();
    }
}

impl Provider for Moody {
    fn name(&self) -> &'static str {
        "moody"
    }

    fn handles(&self, _: FileKind) -> bool {
        true
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        let n = number(&req.name);
        match tier {
            Tier::Quick => (!n.is_multiple_of(3)).then_some(Cost::Fast),
            Tier::Full => Some(match n % 7 {
                0 => Cost::Heavy,
                1 | 2 => Cost::Slow,
                _ => Cost::Fast,
            }),
        }
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let n = number(&req.name);
        if tier == Tier::Quick {
            work(200);
            emit(Content::Image(tagged(n, 16, 16)));
            return Ok(());
        }
        for _ in 0..n % 40 {
            work(500);
            if !n.is_multiple_of(5) {
                req.cancel.check()?;
            }
        }
        match n {
            n if n % 11 == 3 => panic!("on purpose"),
            n if n % 13 == 4 => return Err(Fail::Damaged),
            _ => {}
        }
        if req.name.ends_with(".pdf") {
            emit(Content::Pages(Arc::new(MoodyBook(n))));
            return Ok(());
        }
        let side = |px: u16| u32::from(px).min(120);
        emit(Content::Image(tagged(
            n,
            side(req.key.px.0),
            side(req.key.px.1),
        )));
        Ok(())
    }

    fn facts(&self, req: &Request) -> Result<Vec<Fact>, Fail> {
        work(300);
        Ok(vec![("Name".into(), req.name.clone())])
    }
}

/// Its pages say which file they are of, and some can't be drawn.
struct MoodyBook(u32);

impl PagedDoc for MoodyBook {
    fn page_count(&self) -> usize {
        3
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (100.0, 100.0)
    }
    fn render(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Bitmap, Fail> {
        work(u64::from(self.0 % 9) * 1000);
        cancel.check()?;
        if page == 2 {
            return Err(Fail::Damaged);
        }
        Ok(tagged(self.0, px.0.into(), px.1.into()))
    }
    fn text(&self, _: usize, _: &Cancel) -> Result<String, Fail> {
        Ok(String::new())
    }
    fn byte_len(&self) -> usize {
        100
    }
}

struct MoodyShell;

impl Thumbnails for MoodyShell {
    fn thumbnail(
        &self,
        request: ThumbnailRequest,
        reply: bex_platform::Reply<bex_platform::Image>,
    ) {
        let n = number(&request.path.file_name().unwrap().display());
        let side = if n.is_multiple_of(2) { 12 } else { 24 };
        thread::spawn(move || {
            work(u64::from(n % 5) * 400);
            reply(Ok(bex_platform::Image {
                width: side,
                height: side,
                pixels: tagged(n, side, side).into_bytes(),
            }));
        });
    }
}

impl<P> Session<P> {
    fn unsettled(&self) -> String {
        let name = |c: &Current<P>| c.task.item.entry.name.display().to_string();
        let what = |c: &Option<Current<P>>| c.as_ref().map(|c| (name(c), c.stage, c.tier));
        format!(
            "current {:?}, ahead {:?}, to load ahead {:?}, resize {:?}, reload {:?}, viewing {}, idle {} {}, events {}",
            what(&self.current),
            what(&self.ahead),
            self.ahead_due,
            self.resize_due,
            self.reload.is_some(),
            self.viewing.is_some(),
            self.workers.is_idle(),
            self.ahead_worker.is_idle(),
            self.events.len(),
        )
    }
}

/// `BEX_STRESS=60` runs it for a minute.
#[test]
fn all_at_once() {
    let seconds = std::env::var("BEX_STRESS")
        .ok()
        .and_then(|s| s.parse().ok());
    let length = Duration::from_secs(seconds.unwrap_or(2));
    let folder = tempfile::tempdir().unwrap();
    let files: Vec<Item> = (0..200u32)
        .map(|n| {
            let kind = match n % 4 {
                0 => "jpg",
                1 if n % 3 == 0 => "pdf",
                _ => "bak",
            };
            let name = format!("{n}.{kind}");
            let path = folder.path().join(&name);
            fs::write(&path, [1, 2, 3]).unwrap();
            Item {
                location: Location::Local(LocalPath::from_path(&path).unwrap()),
                entry: bex_core::Entry::file(name.as_str(), 3),
            }
        })
        .collect();
    let backends = Backends::new();
    let disk: Arc<dyn Backend> = Arc::new(MemBackend::new());
    backends.register(Scheme::Local, move |_, _| Ok(disk.clone()));
    let mut env = Env::new(backends);
    env.providers = vec![Arc::new(Moody) as Arc<dyn Provider>].into();
    env.thumbnails = Some(Arc::new(MoodyShell));
    env.rules = Rules {
        cache: 1 << 20,
        thumbnails: 20_000,
        rest: ms(8),
        heavy_rest: ms(20),
        prefetch_rest: ms(10),
        ahead_patience: ms(3),
        at_once_after: ms(15),
        hold_previous: ms(10),
        reload_rest: ms(10),
        reload_most: ms(20),
        idle: ms(200),
        ..env.rules
    };
    let (wake, woken) = channel();
    let made = Arc::new(AtomicU64::new(0));
    let counter = made.clone();
    let mut session: Session<Arc<Tag>> = Session::new(
        env,
        move || {
            let _ = wake.send(());
        },
        move |bitmap| {
            let first = *bitmap.bytes().first_chunk().unwrap();
            Arc::new(Tag {
                file: u32::from_le_bytes(first) & 0xFFFF,
                id: counter.fetch_add(1, Relaxed),
            })
        },
    );
    session.set_size((100, 100), true);

    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) % below
    };
    let mut dropped: HashMap<u64, u32> = HashMap::new();
    let mut ready = 0;
    let mut check = |session: &Session<Arc<Tag>>| {
        let view = session.view();
        let Some(item) = view.preview_of else { return };
        let picture = match view.preview {
            Some(Preview::Picture(picture)) => Some(&picture.image),
            Some(Preview::Card(card)) => card.picture.as_ref().map(|p| &p.image),
            Some(Preview::Pages(pages)) => pages.page(0).map(|p| &p.image),
            _ => None,
        };
        let name = item.entry.name.display().to_string();
        if let Some(picture) = picture {
            assert_eq!(picture.file, number(&name), "{:?}", view.state);
        }
        if view.state == State::Ready && matches!(view.preview, Some(Preview::Picture(_))) {
            ready += 1;
            assert_eq!(view.facts, [("Name".into(), name.as_str().into())]);
        }
    };
    let mut at = 0;
    let start = Instant::now();
    while start.elapsed() < length {
        match random(100) {
            0..70 => {
                at = match random(10) {
                    0 => random(200) as usize,
                    1 | 2 => (at + 199) % 200,
                    _ => (at + 1) % 200,
                };
                let near = super::super::super::nearby(at, None, files.len());
                let near = near.map(|i| files[i].clone()).collect();
                session.show(files[at].clone(), near);
            }
            70..73 => session.set_size((60 + random(100) as u16, 100), random(2) == 0),
            73..75 => session.trim(),
            75..77 => session.clear(),
            77..79 => session.act(CardAction::ShowAsHex),
            79..83 => {
                let mut item = files[at].clone();
                item.entry.modified = Time::from_unix(random(3) as i64, 0);
                session.show(item, Vec::new());
            }
            83..85 => session.set_dark(random(2) == 0),
            _ => {}
        }
        check(&session);
        let pause = [50, 500, 3000, 12_000, 30_000][random(5) as usize];
        let until = Instant::now() + Duration::from_micros(pause);
        // Now and then everything comes to rest, woken by nothing but the session itself.
        let rest = random(60) == 0;
        let began = Instant::now();
        while if rest {
            !session.is_settled()
        } else {
            Instant::now() < until
        } {
            assert!(
                began.elapsed() < WAIT,
                "it never comes to rest: {}",
                session.unsettled()
            );
            // The last file is closed after the last answer, and nobody is woken for that: hence the short waits.
            let wait = until.saturating_duration_since(Instant::now());
            let wait = if rest { ms(20) } else { wait };
            if woken.recv_timeout(wait).is_err() {
                continue;
            }
            session.poll();
            session.show_pages(0..1, (90, 90));
            for picture in session.take_dropped() {
                *dropped.entry(picture.id).or_default() += 1;
            }
            check(&session);
        }
        if rest {
            assert!([State::Ready, State::Nothing].contains(&session.view().state));
        }
    }
    assert!(ready > 10, "{ready}");

    // In the end every picture has been given back, once.
    session.clear();
    session.env.rules.idle_cache = 0;
    session.env.rules.thumbnails = 0;
    session.trim();
    let began = Instant::now();
    while dropped.len() < made.load(Relaxed) as usize {
        assert!(
            began.elapsed() < WAIT,
            "{} pictures leaked",
            made.load(Relaxed) as usize - dropped.len()
        );
        let _ = woken.recv_timeout(ms(20));
        session.poll();
        for picture in session.take_dropped() {
            *dropped.entry(picture.id).or_default() += 1;
        }
    }
    assert!(dropped.values().all(|times| *times == 1));
    assert!(session.late.is_empty() && session.passed.is_empty());
}
