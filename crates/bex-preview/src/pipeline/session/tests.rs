use std::{
    fs,
    path::PathBuf,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::Duration,
};

use bex_core::{
    Attrs, Backend, Backends, Caps, Location, Time,
    location::Scheme,
    path::LocalPath,
    testing::{MemBackend, Op, at},
};
use bex_platform::Thumbnails;
use parking_lot::Mutex;

mod passed;
mod trouble;

use super::*;
use crate::{
    api::{Content, PagedDoc, Provider, Reach, Request},
    docs::noise,
    model::{TableDoc, TextDoc},
    registry,
    source::SourceReader,
};

/// A picture in these tests: its size, and an address to tell it by.
type Pic = Arc<(u32, u32)>;

/// Does what the name of the file says.
#[derive(Default)]
struct Actor {
    /// Tier and name of everything that was asked of it.
    log: Mutex<Vec<String>>,
    /// Files whose full tier waits, deaf to being cancelled: says that it has begun, and may go on.
    gates: Mutex<Vec<Gate>>,
}

/// The name of a file, "I have begun" and "go on".
type Gate = (String, Sender<()>, Receiver<()>);

impl Actor {
    fn log(&self) -> Vec<String> {
        self.log.lock().clone()
    }

    fn full(&self) -> Vec<String> {
        let full = |line: &String| line.strip_prefix("Full ").map(str::to_owned);
        self.log().iter().filter_map(full).collect()
    }

    fn gate(&self, name: &str) -> (Receiver<()>, Sender<()>) {
        let (begun, has_begun) = channel();
        let (end, may_end) = channel();
        self.gates.lock().push((name.to_owned(), begun, may_end));
        (has_begun, end)
    }

    fn wait_at(&self, name: &str) {
        let gate = {
            let mut gates = self.gates.lock();
            let at = gates.iter().position(|(gate, ..)| gate == name);
            at.map(|at| gates.remove(at))
        };
        if let Some((_, begun, may_end)) = gate {
            let _ = begun.send(());
            let _ = may_end.recv();
        }
    }
}

struct Shared(Arc<Actor>);

fn bitmap(w: u32, h: u32) -> Bitmap {
    Bitmap::from_bgra(w, h, vec![7; (w * h * 4) as usize]).unwrap()
}

impl Provider for Shared {
    fn name(&self) -> &'static str {
        "actor"
    }

    fn handles(&self, kind: FileKind) -> bool {
        matches!(
            kind,
            FileKind::Jpeg | FileKind::Pdf | FileKind::Unknown | FileKind::AsHex
        )
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        let is = |start| req.name.starts_with(start);
        Some(match tier {
            Tier::Quick if is("slow") => Cost::Fast,
            Tier::Quick => return None,
            Tier::Full if is("slow") || is("pages") => Cost::Slow,
            Tier::Full if is("heavy") => Cost::Heavy,
            Tier::Full => Cost::Fast,
        })
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        self.0.log.lock().push(format!("{tier:?} {}", req.name));
        if tier == Tier::Quick {
            emit(Content::Image(bitmap(10, 10)));
            return Ok(());
        }
        self.0.wait_at(&req.name);
        let is = |start| req.name.starts_with(start);
        if is("panic") {
            panic!("on purpose");
        }
        if is("locked") && req.password.as_deref() != Some("yes") {
            return Err(Fail::Encrypted);
        }
        if is("pages") {
            emit(Content::Pages(Arc::new(Book(self.0.clone()))));
            return Ok(());
        }
        if is("text") {
            let bytes = SourceReader::new(req.source.clone(), req.cancel.clone());
            let bytes = std::io::Read::bytes(bytes).collect::<Result<Vec<u8>, _>>()?;
            assert!(!bytes.is_empty());
        }
        req.cancel.check()?;
        // As large as asked for, but not larger than 500.
        let side = |px: u16| u32::from(px).min(500);
        emit(Content::Image(bitmap(
            side(req.key.px.0),
            side(req.key.px.1),
        )));
        Ok(())
    }

    fn facts(&self, req: &Request) -> Result<Vec<Fact>, Fail> {
        Ok(vec![("Name".into(), req.name.clone())])
    }
}

/// Thirty pages, of which the fourth is broken.
struct Book(Arc<Actor>);

impl PagedDoc for Book {
    fn page_count(&self) -> usize {
        30
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (100.0, 100.0)
    }
    fn render(&self, page: usize, px: (u16, u16), _: &Cancel) -> Result<Bitmap, Fail> {
        self.0.log.lock().push(format!("page {page} {}", px.0));
        self.0.wait_at(&format!("page {page}"));
        if page == 3 {
            return Err(Fail::Damaged);
        }
        Ok(bitmap(px.0.into(), px.1.into()))
    }
    fn text(&self, _: usize, _: &Cancel) -> Result<String, Fail> {
        Ok(String::new())
    }
    fn byte_len(&self) -> usize {
        1000
    }
}

/// A folder of real files, a session over it, and a clock that is set by hand.
struct Stage {
    folder: tempfile::TempDir,
    actor: Arc<Actor>,
    session: Session<Pic>,
    now: Instant,
    woken: Receiver<()>,
}

const WAIT: Duration = Duration::from_secs(10);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

impl Stage {
    fn new() -> Self {
        Self::with(|_| {})
    }

    fn with(change: impl FnOnce(&mut Env)) -> Self {
        let actor = Arc::new(Actor::default());
        let backends = Backends::new();
        let disk: Arc<dyn Backend> = Arc::new(MemBackend::new());
        backends.register(Scheme::Local, move |_, _| Ok(disk.clone()));
        let mut env = Env::new(backends);
        let mut providers: Vec<Arc<dyn Provider>> = vec![Arc::new(Shared(actor.clone()))];
        providers.extend(registry::providers());
        env.providers = providers.into();
        change(&mut env);
        let (wake, woken) = channel();
        let wake = move || {
            let _ = wake.send(());
        };
        let mut session = Session::new(env, wake, |b| Arc::new((b.width(), b.height())));
        session.px = (300, 300);
        Self {
            folder: tempfile::tempdir().unwrap(),
            actor,
            session,
            now: Instant::now(),
            woken,
        }
    }

    fn file(&self, name: &str) -> Item {
        self.file_with(name, name.as_bytes())
    }

    fn file_with(&self, name: &str, content: &[u8]) -> Item {
        let path: PathBuf = self.folder.path().join(name);
        if !path.exists() {
            fs::write(&path, content).unwrap();
        }
        Item {
            location: Location::Local(LocalPath::from_path(&path).unwrap()),
            entry: bex_core::Entry::file(name, content.len() as u64),
        }
    }

    fn show(&mut self, name: &str) {
        let item = self.file(name);
        self.session.show_at(self.now, item, Vec::new());
    }

    /// Lets time pass, and the session notice.
    fn pass(&mut self, time: Duration) -> bool {
        self.now += time;
        self.session.poll_at(self.now)
    }

    /// Waits until the workers have answered everything, without letting time pass.
    fn settle(&mut self) {
        let start = Instant::now();
        loop {
            self.session.poll_at(self.now);
            let pools = [&self.session.workers, &self.session.ahead_worker];
            if pools.iter().all(|p| p.is_idle()) && self.session.events.is_empty() {
                return;
            }
            assert!(
                start.elapsed() < WAIT,
                "it never ends: {:?}",
                self.actor.log()
            );
            thread::sleep(ms(1));
        }
    }

    /// Waits for something, without letting time pass. Also while a decoder hangs.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            self.session.poll_at(self.now);
            assert!(start.elapsed() < WAIT, "{what}: {:?}", self.state());
            thread::sleep(ms(1));
        }
    }

    fn state(&self) -> State {
        self.session.view_at(self.now).state
    }

    fn picture(&self) -> Option<(u32, u32)> {
        match self.session.view_at(self.now).preview {
            Some(Preview::Picture(picture)) => Some(picture.size),
            _ => None,
        }
    }

    fn card(&self) -> &Card<Pic> {
        match self.session.view_at(self.now).preview {
            Some(Preview::Card(card)) => card,
            _ => panic!("no card"),
        }
    }

    fn reason(&self) -> Option<CardReason> {
        self.card().info.reason.clone()
    }
}

#[test]
fn a_single_press_is_loaded_at_once() {
    let mut stage = Stage::new();
    assert_eq!(stage.state(), State::Nothing);
    stage.show("a.bak");
    assert_eq!(stage.state(), State::Waiting);
    stage.settle();
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Ready, Some((300, 300)))
    );
    let view = stage.session.view();
    assert_eq!(view.facts, [("Name".into(), "a.bak".into())]);
    assert_eq!(&*view.item.unwrap().entry.name.display(), "a.bak");
    stage.woken.recv_timeout(WAIT).unwrap();

    // The small picture comes first where the large one takes longer.
    stage.now += ms(500);
    stage.show("slow.bak");
    stage.settle();
    assert_eq!(
        stage.actor.log(),
        ["Full a.bak", "Quick slow.bak", "Full slow.bak"]
    );
}

#[test]
fn a_held_key_loads_only_where_it_stops() {
    let mut stage = Stage::new();
    stage.show("slow-0.bak");
    stage.settle();
    for i in 1..=60 {
        stage.pass(ms(33));
        stage.show(&format!("slow-{i}.bak"));
        assert_eq!(
            stage
                .session
                .view_at(stage.now)
                .item
                .unwrap()
                .entry
                .name
                .display(),
            format!("slow-{i}.bak")
        );
        if i % 7 == 0 {
            stage.settle();
            assert_eq!(
                (stage.state(), stage.picture()),
                (State::Loading, Some((10, 10)))
            );
        }
    }
    stage.settle();
    assert_eq!(stage.actor.full(), ["slow-0.bak"]);
    stage.pass(ms(79));
    stage.settle();
    assert_eq!(stage.actor.full().len(), 1);
    stage.pass(ms(1));
    stage.settle();
    assert_eq!(stage.actor.full(), ["slow-0.bak", "slow-60.bak"]);
    assert_eq!(stage.picture(), Some((300, 300)));
    let counters = stage.session.counters();
    assert_eq!(counters.shown, 61);
    assert!(counters.most_waiting <= 1, "{counters:?}");
    assert!(counters.started + counters.replaced <= 63, "{counters:?}");
}

#[test]
fn a_held_key_never_leaves_a_picture_under_another_name() {
    let mut stage = Stage::new();
    // Too much for a held key, each of them. Nothing small is there either.
    stage.show("pages-0.bak");
    stage.settle();
    let mut left = None;
    for i in 1..=60 {
        stage.pass(ms(33));
        stage.show(&format!("pages-{i}.bak"));
        let since = *left.get_or_insert(stage.now);
        for _ in 0..3 {
            stage.settle();
            let late = stage.now.duration_since(since) >= ms(100);
            let state = stage.state();
            assert_eq!(state == State::Previous, !late, "{i}: {state:?}");
            assert!(!late || stage.session.view_at(stage.now).preview.is_none());
            assert_ne!(state, State::Slow, "no spinner while a key is held");
            stage.pass(ms(10));
        }
    }
    stage.pass(ms(80));
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
}

#[test]
fn a_held_key_shows_what_is_quick() {
    let mut stage = Stage::new();
    for i in 0..30 {
        stage.pass(ms(33));
        stage.show(&format!("{i}.bak"));
        stage.settle();
        assert_eq!(stage.state(), State::Ready, "{i}");
    }
}

#[test]
fn a_held_key_loads_the_one_after_the_next() {
    let mut stage = Stage::new();
    let name = |i: u32| format!("slow-{i}.bak");
    let mut ready = 0;
    for i in 0..40 {
        stage.pass(ms(33));
        let item = stage.file(&name(i));
        let near = [i + 1, i + 2].map(|i| stage.file(&name(i))).to_vec();
        stage.session.show_at(stage.now, item, near);
        ready += u32::from(stage.state() == State::Ready);
        stage.settle();
    }
    assert!(ready >= 36, "{ready}");
    // Text needs none of that.
    let near = ["a.txt", "b.log"].map(|name| stage.file(name)).to_vec();
    let before = stage.session.counters().ahead;
    stage.pass(ms(33));
    let item = stage.file("c.txt");
    stage.session.show_at(stage.now, item, near);
    stage.settle();
    stage.pass(ms(500));
    stage.settle();
    assert_eq!(stage.session.counters().ahead, before);
}

#[test]
fn a_web_page_is_quick_once_the_browser_runs() {
    let page = b"<p>hello</p>";
    let mut stage = Stage::new();
    let item = stage.file_with("a.html", page);
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    let is = |stage: &Stage, web: bool| match stage.session.view_at(stage.now).preview {
        Some(Preview::Web(_)) => assert!(web),
        Some(Preview::Text(_)) => assert!(!web),
        _ => panic!("neither the page nor its source"),
    };
    is(&stage, false);
    stage.pass(ms(250));
    stage.settle();
    is(&stage, true);

    let rules = Rules {
        warm_browser: true,
        ..stage.session.rules().clone()
    };
    stage.session.set_rules(rules);
    let item = stage.file_with("b.html", page);
    stage.pass(ms(33));
    stage.session.show_at(stage.now, item, Vec::new());
    // The page before is not replaced by a source that nobody has time to read.
    assert_eq!(stage.state(), State::Previous);
    stage.settle();
    is(&stage, true);
    assert_eq!(stage.state(), State::Ready);
}

#[test]
fn heavy_things_wait_longer() {
    let mut stage = Stage::new();
    stage.show("heavy.bak");
    stage.settle();
    stage.pass(ms(249));
    stage.settle();
    assert!(stage.actor.full().is_empty());
    assert_eq!(stage.state(), State::Waiting);
    stage.pass(ms(1));
    stage.settle();
    assert_eq!(stage.actor.full(), ["heavy.bak"]);
}

#[test]
fn what_was_there_stays_for_a_moment() {
    let mut stage = Stage::new();
    stage.show("a.bak");
    stage.settle();
    let (begun, end) = stage.actor.gate("b.bak");
    stage.pass(ms(1000));
    stage.show("b.bak");
    begun.recv_timeout(WAIT).unwrap();
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Previous, Some((300, 300)))
    );
    assert!(!stage.pass(ms(99)));
    assert_eq!(stage.state(), State::Previous);
    assert!(stage.pass(ms(1)));
    assert_eq!((stage.state(), stage.picture()), (State::Waiting, None));
    assert!(!stage.pass(ms(299)));
    assert!(stage.pass(ms(1)));
    assert_eq!(stage.state(), State::Slow);
    end.send(()).unwrap();
    stage.settle();
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Ready, Some((300, 300)))
    );
}

#[test]
fn late_answers_are_kept_but_not_shown() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("a.bak");
    stage.show("a.bak");
    begun.recv_timeout(WAIT).unwrap();
    stage.pass(ms(1000));
    stage.show("b.jpg");
    end.send(()).unwrap();
    stage.settle();
    let view = stage.session.view_at(stage.now);
    assert_eq!(view.facts, [("Name".into(), "b.jpg".into())]);
    // The first one looked at its flag and gave nothing.
    stage.pass(ms(1000));
    stage.show("a.bak");
    stage.settle();
    assert_eq!(stage.actor.full(), ["a.bak", "b.jpg", "a.bak"]);
}

#[test]
fn going_back_costs_nothing() {
    let mut stage = Stage::new();
    for name in ["a.bak", "b.bak", "c.bak"] {
        stage.show(name);
        stage.settle();
        stage.pass(ms(1000));
    }
    for name in ["b.bak", "a.bak"] {
        stage.show(name);
        assert_eq!(stage.state(), State::Ready);
        assert_eq!(stage.session.view().facts[0].1.to_string(), name);
        stage.pass(ms(1000));
    }
    stage.settle();
    assert_eq!(stage.actor.full().len(), 3);
    assert_eq!(stage.session.counters().from_store, 2);
    assert!(stage.session.take_dropped().is_empty());
}

#[test]
fn the_store_has_a_limit() {
    // Five pictures of 360 KB fit, with what comes with each, and one more is on screen.
    const EACH: usize = 360_000 + 2048;
    let mut stage = Stage::with(|env| env.rules.cache = 5 * EACH + 10);
    for i in 0..10 {
        stage.show(&format!("{i}.bak"));
        stage.settle();
        stage.pass(ms(1000));
        assert!(stage.session.stored_bytes() <= 5 * EACH);
    }
    assert_eq!(stage.session.take_dropped().len(), 4);
    stage.show("3.bak");
    assert_eq!(stage.state(), State::Previous);
    stage.settle();

    // Somebody looks at it for a while.
    stage.session.env.rules.idle_cache = 3 * EACH;
    stage.now = stage.session.idle_due.unwrap();
    stage.pass(ms(0));
    assert_eq!(stage.state(), State::Ready);
    assert!(stage.session.stored_bytes() <= 3 * EACH);

    // Nobody does.
    stage.session.clear();
    stage.session.env.rules.idle_cache = 2 * EACH;
    let due = stage.session.idle_due.unwrap();
    stage.now = due;
    stage.pass(ms(0));
    assert_eq!(stage.session.stored_bytes(), 2 * EACH);
    assert_eq!(stage.state(), State::Nothing);
}

#[test]
fn neighbours_come_ahead() {
    let mut stage = Stage::new();
    let near = ["b.bak", "slow-c.bak", "heavy.bak"].map(|name| stage.file(name));
    let mut far = stage.file("cloud.bak");
    far.entry.attrs = Attrs::from_windows(0x40_0020, 0);
    let item = stage.file("a.bak");
    let near = near.into_iter().chain([far]).collect();
    stage.session.show_at(stage.now, item, near);
    stage.settle();
    assert_eq!(stage.actor.full(), ["a.bak"]);
    stage.pass(ms(120));
    stage.settle();
    assert_eq!(
        stage.actor.log(),
        ["Full a.bak", "Full b.bak", "Full slow-c.bak"]
    );
    assert_eq!(stage.session.counters().ahead, 3); // the heavy one was opened, and left at that
    assert!(stage.session.is_settled());

    stage.show("b.bak");
    assert_eq!(stage.state(), State::Ready);
    assert_eq!(stage.session.view().facts[0].1.to_string(), "b.bak");
}

#[test]
fn a_neighbour_that_is_on_its_way_is_not_loaded_twice() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("b.bak");
    let (item, near) = (stage.file("a.bak"), vec![stage.file("b.bak")]);
    stage.session.show_at(stage.now, item, near);
    stage.settle();
    stage.pass(ms(200));
    begun.recv_timeout(WAIT).unwrap();
    stage.show("b.bak");
    assert_eq!(stage.state(), State::Previous);
    end.send(()).unwrap();
    stage.settle();
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Ready, Some((300, 300)))
    );
    assert_eq!(stage.actor.full(), ["a.bak", "b.bak"]);
    assert_eq!(stage.session.counters().from_ahead, 1);

    // A heavy one that was only looked at is loaded properly once it is selected.
    let (item, near) = (stage.file("c.bak"), vec![stage.file("heavy.bak")]);
    stage.session.show_at(stage.now + ms(500), item, near);
    stage.now += ms(500);
    stage.settle();
    stage.now += ms(200);
    stage.session.tick(stage.now); // it is with the worker, but the answer has not been taken in
    stage.show("heavy.bak");
    stage.settle();
    stage.pass(ms(250));
    stage.settle();
    assert_eq!(stage.actor.full().last().unwrap(), "heavy.bak");
    assert_eq!(stage.state(), State::Ready);
}

#[test]
fn cards_say_why() {
    let mut stage = Stage::new();
    stage.show("panic.bak");
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::Damaged));

    stage.pass(ms(1000));
    stage.show("locked.bak");
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::NeedsPassword(false)));
    assert_eq!(stage.card().info.actions, [CardAction::EnterPassword]);
    stage.session.unlock("no");
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::NeedsPassword(true)));
    stage.session.unlock("yes");
    stage.settle();
    assert_eq!(stage.picture(), Some((300, 300)));

    stage.pass(ms(1000));
    let item = stage.file_with("empty.bak", b"");
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::Empty));

    // Gone in the meantime.
    stage.pass(ms(1000));
    let item = stage.file("gone.bak");
    fs::remove_file(stage.folder.path().join("gone.bak")).unwrap();
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(
        stage.reason(),
        Some(CardReason::ReadFailed(Unreadable::Gone))
    );
}

/// What went wrong is told apart, and its text goes no further: see also the type of [`CardReason::ReadFailed`].
#[test]
fn errors_become_reasons() {
    use bex_core::{Error, ErrorKind, Reason};
    let of = |error: Error, in_archive| unreadable(error.into(), in_archive);
    let read = CardReason::ReadFailed;
    for (kind, why) in [
        (ErrorKind::NotFound, Unreadable::Gone),
        (ErrorKind::AccessDenied, Unreadable::NoPermission),
        (ErrorKind::Auth, Unreadable::NoPermission),
        (ErrorKind::InUse, Unreadable::InUse),
        (ErrorKind::Offline, Unreadable::OutOfReach),
        (ErrorKind::Unsupported, Unreadable::Other),
        (ErrorKind::Other, Unreadable::Other),
    ] {
        let error = Error::new(kind).at(&bex_core::testing::at(r"C:\work\pack.zip\long.csv"));
        assert_eq!(of(error, false), read(why), "{kind:?}");
    }
    let locked = || Error::because(Reason::NeedsPassword);
    assert_eq!(of(locked(), true), read(Unreadable::LockedArchive));
    let archived = Error::because(Reason::Archived);
    assert_eq!(of(archived, false), read(Unreadable::Archived));
    let damaged = Error::because(Reason::Damaged);
    assert_eq!(of(damaged, false), CardReason::Damaged);
    let plain = std::io::Error::other("the helper can't be limited");
    assert_eq!(unreadable(plain, false), read(Unreadable::Other));
}

#[test]
fn large_files_are_loaded_when_asked_for() {
    let mut stage = Stage::with(|env| env.rules.largest_local = 3);
    stage.show("large.jpg");
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::TooLarge(9)));
    assert_eq!(stage.card().info.actions, [CardAction::LoadAnyway]);
    assert!(stage.actor.full().is_empty());
    stage.session.act(CardAction::LoadAnyway);
    stage.settle();
    assert_eq!(stage.picture(), Some((300, 300)));
}

#[test]
fn any_file_can_be_shown_as_text() {
    let mut stage = Stage::new();
    let item = stage.file_with("a.xyz", b"\x00\x01hello");
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    stage.session.act(CardAction::ShowAsText);
    stage.settle();
    let view = stage.session.view();
    let Some(Preview::Text(doc)) = view.preview else {
        panic!()
    };
    assert!(doc.lines(0..1)[0].as_ref().unwrap().text.ends_with("hello"));
}

fn cloud_file(stage: &Stage, name: &str) -> Item {
    let mut item = stage.file(name);
    item.entry.attrs = Attrs::from_windows(0x40_0020, 0);
    item
}

#[test]
fn placeholders_are_read_only_when_asked_for() {
    let mut stage = Stage::new();
    let item = cloud_file(&stage, "a.jpg");
    // If it were opened, this would say that it is gone.
    fs::rename(
        stage.folder.path().join("a.jpg"),
        stage.folder.path().join("b"),
    )
    .unwrap();
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::NotOnThisDevice(5)));
    fs::rename(
        stage.folder.path().join("b"),
        stage.folder.path().join("a.jpg"),
    )
    .unwrap();
    stage.session.act(CardAction::LoadAnyway);
    stage.settle();
    assert_eq!(stage.picture(), Some((300, 300)));
}

#[test]
fn hanging_decoders_are_given_up() {
    let mut stage = Stage::new();
    let mut ends = Vec::new();
    // Two hang in the two threads, and the next two in the ones that replace those.
    for i in 0..4 {
        let name = format!("hang-{i}.bak");
        let (begun, end) = stage.actor.gate(&name);
        ends.push(end);
        stage.show(&name);
        stage.pass(ms(0));
        // The second of them has hung for long enough by the time of the fourth.
        if i == 2 {
            assert_eq!(stage.state(), State::Waiting);
            stage.pass(ms(2000));
        }
        begun.recv_timeout(WAIT).unwrap();
        stage.pass(ms(1000));
    }
    assert_eq!(stage.session.counters().given_up, 2);
    stage.show("b.bak");
    stage.pass(ms(0));
    assert_eq!(stage.state(), State::Waiting);
    stage.pass(ms(2000));
    assert_eq!(stage.reason(), Some(CardReason::TookTooLong));
    for end in ends {
        end.send(()).unwrap();
    }
    stage.settle();
    stage.pass(ms(1000));
    stage.show("c.bak");
    stage.settle();
    assert_eq!(stage.picture(), Some((300, 300)));
}

/// As the files of this PC are after a few on a share whose server doesn't answer.
#[test]
fn files_that_hang_keep_no_other_place_waiting() {
    let store = MemBackend::new();
    let backend: Arc<dyn Backend> = Arc::new(store.clone());
    let mut stage = Stage::with(move |env| {
        env.backends
            .register(Scheme::S3, move |_, _| Ok(backend.clone()));
    });
    let elsewhere = |name: &str| {
        let at = at(&format!("s3://bucket/{name}"));
        store.add_dir(&at.parent().unwrap());
        store.add_file(&at, name.repeat(10));
        Item {
            entry: store.stat(&at).unwrap(),
            location: at,
        }
    };
    let mut ends = Vec::new();
    // Two that are given up, and two in the threads that replace those.
    for i in 0..4 {
        let name = format!("hang-{i}.bak");
        let (begun, end) = stage.actor.gate(&name);
        ends.push(end);
        stage.show(&name);
        stage.pass(ms(0));
        if i == 2 {
            stage.pass(ms(2000));
        }
        begun.recv_timeout(WAIT).unwrap();
        stage.pass(ms(1000));
    }
    assert_eq!(stage.session.counters().given_up, 2);
    // Others there would hang as well.
    stage.show("b.bak");
    stage.pass(ms(0));
    stage.pass(ms(2000));
    assert_eq!(stage.reason(), Some(CardReason::TookTooLong));
    // Not so what is on another drive.
    for name in ["a.txt", "b.txt"] {
        stage
            .session
            .show_at(stage.now, elsewhere(name), Vec::new());
        stage.pass(ms(0));
        stage.pass(ms(2000));
        let start = Instant::now();
        while stage.state() != State::Ready {
            assert!(start.elapsed() < WAIT, "{:?}", stage.state());
            std::thread::sleep(ms(5));
            stage.pass(ms(0));
        }
        assert!(matches!(
            stage.session.view().preview,
            Some(Preview::Text(_))
        ));
    }
    for end in ends {
        end.send(()).unwrap();
    }
    stage.settle();
}

#[test]
fn another_size() {
    let mut stage = Stage::new();
    stage.show("a.bak");
    stage.settle();
    stage.session.set_size((400, 400), false);
    let due = stage.session.resize_due.unwrap();
    stage.now = due - ms(1);
    stage.pass(ms(0));
    stage.settle();
    assert_eq!(stage.picture(), Some((300, 300)));
    stage.pass(ms(1));
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Loading, Some((300, 300)))
    );
    stage.settle();
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Ready, Some((400, 400)))
    );
    assert_eq!(stage.session.take_dropped().len(), 1);

    // It has only 500, so more room changes nothing.
    stage.session.set_size((600, 600), true);
    stage.now = Instant::now() + ms(10);
    stage.pass(ms(0));
    stage.settle();
    assert_eq!(stage.picture(), Some((500, 500)));
    stage.session.set_size((900, 900), true);
    stage.now = Instant::now() + ms(20);
    stage.pass(ms(0));
    stage.settle();
    assert_eq!(stage.actor.full().len(), 3);
}

#[test]
fn a_changed_file_is_loaded_again_when_it_rests() {
    let mut stage = Stage::new();
    stage.show("a.bak");
    stage.settle();
    for round in 1..4 {
        let mut item = stage.file("a.bak");
        item.entry.modified = Time::from_unix(round, 0);
        stage.pass(ms(150));
        stage.session.show_at(stage.now, item, Vec::new());
        assert_eq!(
            (stage.state(), stage.picture()),
            (State::Ready, Some((300, 300)))
        );
    }
    stage.settle();
    assert_eq!(stage.actor.full().len(), 1);
    stage.pass(ms(200));
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Loading, Some((300, 300)))
    );
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    assert_eq!(stage.actor.full().len(), 2);
}

#[test]
fn what_bex_has_written_is_loaded_again_at_once() {
    let mut stage = Stage::new();
    stage.show("a.bak");
    stage.settle();
    assert!(!stage.session.view().is_old);
    let mut item = stage.file("a.bak");
    item.entry.modified = Time::from_unix(1, 0);
    stage.session.written(item.clone());
    assert_eq!(stage.state(), State::Loading);
    assert!(stage.session.view().is_old);
    // The listing says it as well, a moment later.
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    assert!(!stage.session.view().is_old);
    stage.pass(ms(1_000));
    stage.settle();
    assert_eq!(stage.actor.full().len(), 2);
    // Another file is none of its business.
    let other = stage.file("b.bak");
    stage.session.written(other);
    assert_eq!(stage.state(), State::Ready);
    // Left before it was there: the old one is not kept for the next time.
    let mut item = stage.file("a.bak");
    item.entry.modified = Time::from_unix(2, 0);
    stage.session.written(item.clone());
    stage.show("b.bak");
    assert!(stage.session.view().is_old);
    stage.settle();
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert!(!stage.session.view().is_old);
    assert_eq!(stage.actor.full().len(), 4);
}

#[test]
fn pages_are_drawn_where_one_looks() {
    let mut stage = Stage::new();
    stage.show("pages.bak");
    stage.settle();
    let drawn = |stage: &Stage| -> Vec<usize> {
        let Some(Preview::Pages(pages)) = stage.session.view().preview else {
            panic!()
        };
        (0..30).filter(|p| pages.page(*p).is_some()).collect()
    };
    assert_eq!(drawn(&stage), [0]);
    stage.session.show_pages(0..1, (300, 300));
    stage.settle();
    stage.session.show_pages(2..4, (300, 300));
    stage.settle();
    assert_eq!(drawn(&stage), [0, 1, 2, 4]);
    // The broken one is not tried again, and neither is anything that is there.
    let count = stage.actor.log().len();
    stage.session.show_pages(2..4, (300, 300));
    stage.settle();
    assert_eq!(stage.actor.log().len(), count);
    let Some(Preview::Pages(pages)) = stage.session.view().preview else {
        panic!()
    };
    assert!(pages.is_broken(3) && !pages.is_broken(2));
    // Another size: what is visible comes first.
    stage.session.show_pages(1..2, (200, 200));
    stage.settle();
    assert_eq!(
        stage.actor.log()[count..],
        ["page 1 200", "page 2 200", "page 0 200"]
    );
}

/// Scrolling on while the file is loaded again must not mark pages of the new document as broken, or draw old ones for
/// it.
#[test]
fn pages_of_the_old_document_are_not_those_of_the_new_one() {
    let mut stage = Stage::new();
    stage.show("pages.bak");
    stage.settle();
    let (begun, may_end) = stage.actor.gate("pages.bak");
    let mut item = stage.file("pages.bak");
    item.entry.modified = Time::from_unix(1, 0);
    stage.session.show_at(stage.now, item, Vec::new());
    stage.pass(ms(10_000));
    begun.recv_timeout(WAIT).unwrap();
    let count = stage.actor.log().len();
    stage.session.show_pages(3..5, (300, 300));
    stage.pass(ms(0));
    may_end.send(()).unwrap();
    stage.settle();
    // Only the first page of the new one, which comes by itself.
    assert_eq!(stage.actor.log()[count..], ["page 0 300"]);
    let Some(Preview::Pages(pages)) = stage.session.view().preview else {
        panic!()
    };
    assert!(!pages.is_broken(3) && pages.page(4).is_none());
    stage.session.show_pages(4..5, (300, 300));
    stage.settle();
    let Some(Preview::Pages(pages)) = stage.session.view().preview else {
        panic!()
    };
    assert!(pages.page(4).is_some());
}

#[test]
fn drawn_pages_have_a_limit() {
    let mut stage = Stage::with(|env| env.rules.pages = 3 * 360_000);
    stage.show("pages.bak");
    stage.settle();
    stage.session.show_pages(10..12, (300, 300));
    stage.settle();
    let Some(Preview::Pages(pages)) = stage.session.view().preview else {
        panic!()
    };
    let there: Vec<usize> = (0..30).filter(|p| pages.page(*p).is_some()).collect();
    assert_eq!(there.len(), 3);
    assert!(there.contains(&10) && there.contains(&11), "{there:?}");
}

#[test]
fn only_a_few_documents_are_open() {
    let mut stage = Stage::new();
    for i in 0..5 {
        stage.show(&format!("pages-{i}.bak"));
        stage.settle();
        stage.pass(ms(1000));
        let open = stage.session.store.documents() + stage.session.shown_documents();
        assert!(open <= 2, "{open}");
    }
    stage.session.clear();
    assert_eq!(stage.session.store.documents(), 0);
}

#[test]
fn lines_come_when_they_are_needed() {
    let mut stage = Stage::new();
    let text: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
    let item = stage.file_with("a.txt", text.as_bytes());
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    let doc = |stage: &Stage| -> Arc<dyn TextDoc> {
        match stage.session.view().preview {
            Some(Preview::Text(doc)) => doc.clone(),
            _ => panic!("no text"),
        }
    };
    assert_eq!(doc(&stage).line_count(), (100_000, true));
    assert!(doc(&stage).lines(90_000..90_001)[0].is_none());
    stage.session.show_lines(90_000..90_050);
    stage.settle();
    assert_eq!(
        &*doc(&stage).lines(90_000..90_001)[0].as_ref().unwrap().text,
        "line 90000"
    );
    // Nothing is missing, so nobody works.
    let started = stage.session.counters().started;
    for _ in 0..10 {
        stage.session.show_lines(90_000..90_050);
        stage.settle();
    }
    assert_eq!(stage.session.counters().started, started);

    // The file is gone: one try, not one for every frame.
    stage.session.show_lines(0..1);
    stage.settle();
    fs::remove_file(stage.folder.path().join("a.txt")).unwrap();
    stage
        .session
        .current
        .as_ref()
        .unwrap()
        .task
        .opened
        .get()
        .unwrap()
        .source
        .release();
    let started = stage.session.counters().started;
    for _ in 0..10 {
        stage.session.show_lines(50_000..50_050);
        stage.settle();
    }
    assert_eq!(stage.session.counters().started, started + 1);
}

/// Whoever goes to the end of a huge file and back again doesn't have the rest of it read for nothing.
#[test]
fn scrolling_back_ends_the_search() {
    let mut stage = Stage::new();
    let text: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
    let item = stage.file_with("a.txt", text.as_bytes());
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    stage.session.show_lines(90_000..90_050);
    let cancel = stage.session.viewing.as_ref().unwrap().cancel.clone();
    stage.session.show_lines(0..40);
    assert!(cancel.is_cancelled() && stage.session.viewing.is_none());
    // And it can be asked for once more.
    stage.session.show_lines(90_000..90_050);
    stage.settle();
    let Some(Preview::Text(doc)) = stage.session.view().preview else {
        panic!("no text")
    };
    assert!(doc.lines(90_000..90_001)[0].is_some());
}

#[test]
fn a_file_that_was_replaced_is_loaded_anew() {
    use bex_platform::give_way::give_way;
    let _alone = crate::source::ALONE.lock();
    let text = |word: &str| -> String { (0..100_000).map(|n| format!("{word} {n}\n")).collect() };
    let mut stage = Stage::new();
    let item = stage.file_with("a.txt", text("old").as_bytes());
    stage.session.show_at(stage.now, item.clone(), Vec::new());
    stage.settle();
    let line = |stage: &Stage, n: u64| match stage.session.view().preview {
        Some(Preview::Text(doc)) => doc.lines(n..n + 1)[0].as_ref().map(|l| l.text.to_string()),
        _ => panic!("no text"),
    };
    assert_eq!(line(&stage, 0).as_deref(), Some("old 0"));

    let path = stage.folder.path().join("a.txt");
    give_way(|_| fs::write(&path, text("newer")).unwrap());
    // The rest is not there any more, and the listing doesn't say so yet. Nothing of the new file is taken for the old.
    stage.session.show_lines(90_000..90_010);
    stage.settle();
    assert_eq!(line(&stage, 0).as_deref(), Some("old 0"));
    // The same item once more, as with any change of the selection, makes no difference.
    stage.session.show_at(stage.now, item, Vec::new());
    stage.pass(ms(10_000));
    stage.settle();
    assert_eq!(line(&stage, 0).as_deref(), Some("newer 0"));
    stage.session.show_lines(90_000..90_010);
    stage.settle();
    assert_eq!(line(&stage, 90_000).as_deref(), Some("newer 90000"));
}

#[test]
fn a_file_replaced_while_it_loads_shows_no_error() {
    use bex_platform::give_way::give_way;
    let _alone = crate::source::ALONE.lock();
    let mut stage = Stage::new();
    let (begun, may_end) = stage.actor.gate("text.bak");
    stage.show("text.bak");
    begun.recv_timeout(WAIT).unwrap();
    let path = stage.folder.path().join("text.bak");
    give_way(|_| fs::write(&path, "another one").unwrap());
    may_end.send(()).unwrap();
    stage.settle();
    assert!(stage.session.view().preview.is_none());
    stage.pass(ms(10_000));
    stage.settle();
    assert_eq!(
        (stage.state(), stage.picture()),
        (State::Ready, Some((300, 300)))
    );
}

fn table(stage: &Stage) -> Arc<dyn TableDoc> {
    match stage.session.view().preview {
        Some(Preview::Table(doc)) => doc.clone(),
        _ => panic!("no table"),
    }
}

/// Draws these rows of a sheet as the window does: again and again, with no more of them than are known.
fn look_at(stage: &mut Stage, sheet: usize, rows: Range<u64>) {
    for _ in 0..5 {
        let known = table(stage).sheets()[sheet].rows;
        stage
            .session
            .show_rows(sheet, rows.start.min(known)..rows.end.min(known));
        stage.settle();
    }
}

#[test]
fn every_sheet_has_its_rows() {
    let rows = |count: u64| -> String {
        let row = |i| format!(r#"<row r="{i}"><c r="A{i}"><v>{i}</v></c></row>"#);
        (1..=count).map(row).collect()
    };
    let file = crate::docs::sheet::tests::xlsx(&[
        ("Summary", "", &rows(20)),
        ("Trips", "", &rows(3000)),
        ("Broken", "", "<row r=\"1\"><c r=\"A1\"><v>1</w></row>"),
        ("Empty", "", ""),
    ]);
    let mut stage = Stage::new();
    let item = stage.file_with("costs.xlsx", &file);
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    let sheet = |stage: &Stage, at: usize| {
        let sheet = &table(stage).sheets()[at];
        (sheet.rows, sheet.complete)
    };
    assert_eq!(sheet(&stage, 0), (20, true));
    assert_eq!(sheet(&stage, 1), (0, false), "nobody has looked at it yet");

    // The first rows come before all the others.
    stage.session.show_rows(1, 0..0);
    stage.settle();
    assert_eq!(sheet(&stage, 1), (256, false));
    assert!(table(&stage).rows(1, 0..40).is_some());
    look_at(&mut stage, 1, 0..40);
    assert_eq!(sheet(&stage, 1), (3000, true));
    let last = table(&stage).rows(1, 2999..3000).unwrap();
    assert_eq!(&*last[0][0].text, "3000");
    look_at(&mut stage, 3, 0..40);
    assert_eq!(sheet(&stage, 3), (0, true));

    // What can't be read is tried once, not for every frame.
    let started = stage.session.counters().started;
    look_at(&mut stage, 2, 0..40);
    assert_eq!(stage.session.counters().started, started + 1);
    look_at(&mut stage, 1, 0..40);
    assert_eq!(stage.session.counters().started, started + 1);
}

#[test]
fn a_long_sheet_that_is_only_looked_at_is_not_read_to_its_end() {
    let row = |i| format!(r#"<row r="{i}"><c r="A{i}"><v>{i}</v></c></row>"#);
    let rows: String = (1..=5000).map(row).collect();
    let file = crate::docs::sheet::tests::xlsx(&[("Trips", "", &rows)]);
    let mut stage = Stage::new();
    let item = stage.file_with("trips.xlsx", &file);
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    let known = |stage: &Stage| table(stage).sheets()[0].rows;
    assert_eq!(known(&stage), 256);
    // The window draws them, and somebody leaves again.
    table(&stage).rows(0, 0..40);
    stage.session.show_rows(0, 0..40);
    stage.until("it has begun", |s| s.session.counters().started == 2);
    let trips = table(&stage);
    stage.show("a.bak");
    stage.settle();
    assert_eq!(trips.sheets()[0].rows, 256);
}

#[test]
fn a_word_file_counts_with_its_text() {
    let photo = noise(17 << 20);
    let text = b"<w:document><w:body><w:p><w:r><w:t>Report</w:t></w:r></w:p></w:body></w:document>";
    let file = crate::docs::pack(&[
        ("word/document.xml", text),
        ("word/media/image1.jpg", &photo),
    ]);
    // Larger than what waits for a longer rest, and than what is loaded unasked.
    let mut stage = Stage::with(|env| env.rules.largest_local = 2 << 20);
    let report = stage.file_with("report.docx", &file);
    stage.session.show_at(stage.now, report.clone(), Vec::new());
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    let blocks = |stage: &Stage| match stage.session.view_at(stage.now).preview {
        Some(Preview::Blocks(blocks)) => blocks.len(),
        _ => 0,
    };
    assert_eq!(blocks(&stage), 1);
    let size = file.len() as u64;
    let opened = |stage: &Stage| {
        let task = &stage.session.current.as_ref().unwrap().task;
        let opened = task.opened.get().unwrap();
        (opened.cost, opened.source.held_bytes())
    };
    assert!(size > 16 << 20);
    assert_eq!(opened(&stage), (Cost::Slow, 0), "nothing of it is kept");

    // It is loaded ahead, too.
    let mut stage = Stage::new();
    let (letter, report) = (stage.file("a.bak"), stage.file_with("report.docx", &file));
    stage
        .session
        .show_at(stage.now, letter, vec![report.clone()]);
    stage.settle();
    stage.pass(ms(500));
    stage.settle();
    assert_eq!(stage.session.counters().ahead, 1);
    let started = stage.session.counters().started;
    stage.session.show_at(stage.now, report, Vec::new());
    assert_eq!((blocks(&stage), stage.state()), (1, State::Ready));
    assert_eq!(stage.session.counters().started, started);

    // One whose text is what is large is still asked about, with the size of the file.
    let mut stage = Stage::with(|env| env.rules.largest_local = 10);
    let report = stage.file_with("report.docx", &file);
    stage.session.show_at(stage.now, report, Vec::new());
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::TooLarge(size)));
}

/// A session over files that are on a network drive.
fn on_a_share() -> Stage {
    Stage::with(|env| {
        let share = MemBackend::new();
        share.set_caps(Caps {
            remote: true,
            ..Caps::default()
        });
        let share: Arc<dyn Backend> = Arc::new(share);
        env.backends
            .register(Scheme::Local, move |_, _| Ok(share.clone()));
    })
}

/// A Word file of 17 MB, nearly all of it a photo.
fn report() -> Vec<u8> {
    let text = b"<w:document><w:body><w:p><w:r><w:t>Report</w:t></w:r></w:p></w:body></w:document>";
    crate::docs::pack(&[
        ("word/document.xml", text),
        ("word/media/image1.jpg", &noise(17 << 20)),
    ])
}

/// What the current item costs, and how much of its file has been read and kept.
fn opened_far(stage: &Stage) -> (Cost, usize) {
    let task = &stage.session.current.as_ref().unwrap().task;
    let opened = task.opened.get().unwrap();
    assert_eq!(opened.source.reach(), Reach::Share);
    (opened.cost, opened.source.held_bytes())
}

#[test]
fn a_word_file_on_a_share_that_is_passed_is_not_read() {
    let mut stage = on_a_share();
    let report = stage.file_with("report.docx", &report());
    stage.show("a.bak");
    stage.settle();
    stage.pass(ms(50));
    stage.session.show_at(stage.now, report, Vec::new());
    stage.settle();
    assert_eq!(
        opened_far(&stage),
        (Cost::Slow, 4096),
        "only its first bytes"
    );
    // The selection rests: now it is read, without the longer wait for heavy files.
    stage.pass(ms(81));
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    let view = stage.session.view_at(stage.now);
    assert!(matches!(view.preview, Some(Preview::Blocks(blocks)) if blocks.len() == 1));
}

#[test]
fn what_loading_ahead_left_alone_is_not_loaded_in_full_while_a_key_is_held() {
    let mut stage = on_a_share();
    let report = stage.file_with("report.docx", &report());
    stage.show("a.bak");
    stage.settle();
    stage.pass(ms(33));
    let (b, c) = (stage.file("b.bak"), stage.file("c.bak"));
    // The one after the next is loaded ahead, which on a share comes to nothing.
    stage.session.show_at(stage.now, b, vec![c, report.clone()]);
    let start = Instant::now();
    while !stage.session.ahead_worker.is_idle() {
        assert!(start.elapsed() < WAIT);
        thread::sleep(ms(1));
    }
    assert!(stage.session.ahead.is_some());
    // It is selected before anybody has heard of that.
    stage.now += ms(33);
    stage.session.show_at(stage.now, report, Vec::new());
    assert_eq!(stage.session.counters().from_ahead, 1);
    stage.settle();
    assert_eq!(
        opened_far(&stage),
        (Cost::Slow, 4096),
        "only its first bytes"
    );
    stage.pass(ms(81));
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
}

#[test]
fn a_long_csv_file_has_all_its_rows() {
    let mut stage = Stage::new();
    let text: String = (0..100_000).map(|i| format!("{i},order\n")).collect();
    let item = stage.file_with("orders.csv", text.as_bytes());
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    let sheet = &table(&stage).sheets()[0];
    assert_eq!((sheet.rows, sheet.complete), (100_000, true));
    look_at(&mut stage, 0, 99_960..100_000);
    let last = table(&stage).rows(0, 99_999..100_000).unwrap();
    assert_eq!(&*last[0][0].text, "99999");
}

#[test]
fn another_encoding() {
    let mut stage = Stage::new();
    let item = stage.file_with(
        "a.txt",
        b"\xF9\xEC\xE5\xED \xF2\xE5\xEC\xED, \xF9\xEC\xE5\xED",
    );
    stage.session.show_at(stage.now, item, Vec::new());
    stage.settle();
    let first = |stage: &mut Stage| {
        stage.session.show_lines(0..1);
        stage.settle();
        let Some(Preview::Text(doc)) = stage.session.view().preview else {
            panic!()
        };
        let line = doc.lines(0..1)[0].clone().unwrap();
        (doc.encoding().to_string(), line.text.to_string())
    };
    assert_eq!(
        first(&mut stage),
        ("Windows-1255".into(), "שלום עולם, שלום".into())
    );
    stage.session.set_encoding("windows-1252");
    assert_eq!(first(&mut stage).0, "Windows-1252");
    assert!(first(&mut stage).1.starts_with("ùìåí"));
}

/// Answers with small pictures, from another thread.
struct Shell(Mutex<Vec<(String, bool)>>);

impl Thumbnails for Shell {
    fn thumbnail(
        &self,
        request: ThumbnailRequest,
        reply: bex_platform::Reply<bex_platform::Image>,
    ) {
        let name = request.path.file_name().unwrap().display().to_string();
        self.0.lock().push((name, request.cached_only));
        let side = if request.cached_only { 20 } else { 40 };
        thread::spawn(move || {
            reply(Ok(bex_platform::Image {
                width: side,
                height: side,
                pixels: vec![255; (side * side * 4) as usize],
            }));
        });
    }
}

#[test]
fn the_shell_helps_with_small_pictures() {
    let shell = Arc::new(Shell(Mutex::default()));
    let mut stage = Stage::with(|env| env.thumbnails = Some(shell.clone()));
    let (begun, end) = stage.actor.gate("a.jpg");
    stage.show("a.jpg");
    begun.recv_timeout(WAIT).unwrap();
    let until = |stage: &mut Stage, done: &dyn Fn(&Stage) -> bool| {
        let start = Instant::now();
        while !done(stage) {
            assert!(start.elapsed() < WAIT);
            stage.pass(ms(0));
            thread::sleep(ms(1));
        }
    };
    until(&mut stage, &|s| s.picture() == Some((20, 20)));
    end.send(()).unwrap();
    until(&mut stage, &|s| s.picture() == Some((300, 300)));
    // The small one is kept: it is what is shown first when the large one is gone.
    assert!(stage.session.take_dropped().is_empty());

    // A file that isn't here still has a picture.
    stage.pass(ms(1000));
    let item = cloud_file(&stage, "cloud.jpg");
    stage.session.show_at(stage.now, item, Vec::new());
    until(
        &mut stage,
        &|s| matches!(s.session.view_at(s.now).preview, Some(Preview::Card(card)) if card.picture.is_some()),
    );
    assert_eq!(stage.reason(), Some(CardReason::NotOnThisDevice(9)));

    let asked = shell.0.lock().clone();
    assert_eq!(asked, [("a.jpg".into(), true), ("cloud.jpg".into(), true)]);
}

#[test]
fn remote_files_are_read_in_parts_and_not_ahead() {
    let store = MemBackend::new();
    store.set_caps(Caps {
        remote: true,
        ..Caps::default()
    });
    let backend: Arc<dyn Backend> = Arc::new(store.clone());
    let mut stage = Stage::with(move |env| {
        env.backends
            .register(Scheme::S3, move |_, _| Ok(backend.clone()));
    });
    let line = "0123456789\n";
    let item = |name: &str| {
        let at = at(&format!("s3://bucket/{name}"));
        store.add_dir(&at.parent().unwrap());
        store.add_file(&at, line.repeat(1_000_000));
        Item {
            entry: store.stat(&at).unwrap(),
            location: at,
        }
    };
    let (first, second) = (item("a.txt"), item("b.txt"));
    stage.session.show_at(stage.now, first, vec![second]);
    stage.settle();
    stage.pass(ms(500));
    stage.settle();
    assert_eq!(
        store.calls(Op::OpenRead),
        1,
        "one block of eleven megabytes"
    );
    let view = stage.session.view();
    let Some(Preview::Text(doc)) = view.preview else {
        panic!()
    };
    assert!(!doc.line_count().1);
    assert_eq!(view.state, State::Ready);

    // A table grows when its last row is on the screen.
    stage.pass(ms(1000));
    let orders = item("orders.csv");
    stage.session.show_at(stage.now, orders, Vec::new());
    stage.settle();
    let known = |stage: &Stage| table(stage).sheets()[0].rows;
    assert_eq!(known(&stage), 256);
    look_at(&mut stage, 0, 0..40);
    assert_eq!(known(&stage), 256);
    stage.session.show_rows(0, 216..256);
    stage.settle();
    assert_eq!(known(&stage), 512);
    // Its end is nothing to look for: that would be the whole file.
    assert!(!stage.session.show_last_row(0, 472..512));
    stage.settle();
    assert_eq!(known(&stage), 768);

    // Too large for a picture.
    stage.pass(ms(1000));
    let photo = item("c.jpg");
    stage.session.show_at(stage.now, photo, Vec::new());
    stage.settle();
    assert_eq!(stage.reason(), Some(CardReason::TooLarge(11_000_000)));
}

#[test]
fn a_table_in_an_archive_has_an_end() {
    let store = MemBackend::new();
    let backend: Arc<dyn Backend> = Arc::new(store.clone());
    let mut stage = Stage::with(move |env| {
        env.backends
            .register(Scheme::Archive, move |_, _| Ok(backend.clone()));
    });
    let mut rows_of = |name: &str, rows: usize| {
        let at = at(&format!(r"C:\a.zip\{name}"));
        store.add_dir(&at.parent().unwrap());
        store.add_file(&at, "0123456789\n".repeat(rows));
        let item = Item {
            entry: store.stat(&at).unwrap(),
            location: at,
        };
        stage.pass(ms(1000));
        stage.session.show_at(stage.now, item, Vec::new());
        stage.settle();
        let known = |stage: &Stage| {
            let sheet = &table(stage).sheets()[0];
            (sheet.rows, sheet.complete)
        };
        let first = known(&stage);
        assert!(stage.session.show_last_row(0, 0..40));
        stage.settle();
        (first, known(&stage))
    };
    assert_eq!(rows_of("small.csv", 5_000), ((5_000, true), (5_000, true)));
    // All of a large one would stay in memory, so that is done only for somebody who wants to see its end.
    assert_eq!(
        rows_of("large.csv", 1_600_000),
        ((256, false), (1_600_000, true))
    );
}

#[test]
fn it_all_ends() {
    let mut stage = Stage::with(|env| {
        env.rules.idle = ms(50);
        env.rules.rest = ms(5);
    });
    let item = stage.file("slow.bak");
    let near = vec![stage.file("b.bak")];
    stage.session.show(item, near);
    // Woken by the session alone, as the UI is.
    let start = Instant::now();
    while !stage.session.is_settled() {
        let _ = stage.woken.recv_timeout(ms(200));
        stage.session.poll();
        assert!(start.elapsed() < WAIT);
    }
    assert_eq!(stage.actor.full(), ["slow.bak", "b.bak"]);
    stage.session.clear();
    while stage.session.workers.threads() + stage.session.ahead_worker.threads() > 0 {
        let _ = stage.woken.recv_timeout(ms(10));
        stage.session.poll();
        assert!(start.elapsed() < WAIT);
    }
    while stage.woken.recv_timeout(ms(100)).is_ok() {
        stage.session.poll();
    }
    assert!(stage.session.idle_due.is_none());
    assert_eq!(stage.session.view().state, State::Nothing);
}

#[test]
fn reach_of_test_files() {
    let stage = Stage::new();
    let item = stage.file("a.bak");
    let env = &stage.session.env;
    let source = source::open(
        &env.backends,
        &env.blocks,
        &item.location,
        &item.entry,
        false,
    );
    assert_eq!(source.unwrap().reach(), Reach::Local);
}
