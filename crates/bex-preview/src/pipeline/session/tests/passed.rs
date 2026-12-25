//! Photos that are left while they are decoded, and documents that are closed: what stays of them.

use std::path::Path;

use bex_platform::give_way::give_way;

use super::*;
use crate::pipeline::Pages;

impl Stage {
    /// Whose preview is on screen, and which item is selected.
    fn names(&self) -> (Option<String>, String) {
        let view = self.session.view_at(self.now);
        let name = |item: &Item| item.entry.name.display().to_string();
        (view.preview_of.map(name), name(view.item.unwrap()))
    }

    fn pages(&self) -> &Pages<Pic> {
        match self.session.view_at(self.now).preview {
            Some(Preview::Pages(pages)) => pages,
            _ => panic!("no document"),
        }
    }

    /// Looks at a document and moves on after a while.
    fn read(&mut self, name: &str) {
        self.show(name);
        self.settle();
        self.session.show_pages(0..1, (300, 300));
        self.settle();
        self.pass(ms(1000));
    }

    fn slot(item: &Item) -> Slot {
        let id = source::identity(&item.location, &item.entry);
        Slot { id, show_as: None }
    }

    /// Shows a document whose file was saved again, up to the moment at which a worker is about to open it.
    fn saved_again(&mut self, name: &str) -> (Item, Sender<()>) {
        let (begun, end) = self.actor.gate(name);
        let mut item = self.file(name);
        item.entry.modified = Time::from_unix(1, 0);
        self.session.show_at(self.now, item.clone(), Vec::new());
        self.pass(ms(300));
        self.until("the reload", |_| begun.try_recv().is_ok());
        assert_eq!(self.names().0.as_deref(), Some(name));
        (item, end)
    }

    fn first_pages_drawn(&self) -> usize {
        let log = self.actor.log();
        log.iter().filter(|line| *line == "page 0 300").count()
    }
}

/// Whether this process has the file open. The Mac names another device for what is seen through `/dev/fd`.
#[cfg(unix)]
fn is_open(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let it = fs::metadata(path).unwrap().ino();
    let open = fs::read_dir("/dev/fd").unwrap().flatten();
    let mut open = open.filter_map(|fd| fs::metadata(fd.path()).ok());
    open.any(|open| open.ino() == it)
}

#[test]
fn a_photo_that_was_passed_goes_by_while_the_key_is_held() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("0.jpg");
    stage.show("0.jpg");
    begun.recv_timeout(WAIT).unwrap();
    stage.pass(ms(33));
    let (_, never) = stage.actor.gate("pages-1.bak");
    stage.show("pages-1.bak");
    assert_eq!((stage.state(), stage.picture()), (State::Waiting, None));
    stage.pass(ms(20));
    end.send(()).unwrap();
    stage.until("the photo", |s| s.state() == State::Previous);
    // It says whose it is, and the header has the name of the selected file all the time.
    assert_eq!(stage.picture(), Some((300, 300)));
    assert_eq!(
        stage.names(),
        (Some("0.jpg".into()), "pages-1.bak".to_owned())
    );
    assert_eq!(stage.session.view_at(stage.now).outdated, Some(ms(20)));

    // The selection rests, and it goes: a tenth of a second after the last step and not after it came.
    stage.pass(ms(79));
    assert_eq!(stage.state(), State::Previous);
    assert!(stage.pass(ms(1)));
    assert_eq!((stage.state(), stage.picture()), (State::Waiting, None));
    never.send(()).unwrap();
    stage.settle();
    assert_eq!(stage.state(), State::Ready);

    // Nothing of the work is lost, and its facts are there too.
    stage.pass(ms(1000));
    stage.show("0.jpg");
    let view = stage.session.view_at(stage.now);
    assert_eq!(view.state, State::Ready);
    assert_eq!(view.facts, [("Name".into(), "0.jpg".into())]);
    assert_eq!(stage.actor.full(), ["0.jpg", "pages-1.bak"]);
}

#[test]
fn a_photo_stays_for_a_moment_only_while_the_key_goes_on() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("0.jpg");
    stage.show("0.jpg");
    begun.recv_timeout(WAIT).unwrap();
    stage.pass(ms(33));
    stage.show("pages-1.bak");
    end.send(()).unwrap();
    stage.until("the photo", |s| s.state() == State::Previous);
    // Others are selected every 33 ms, and none of them has anything to show.
    for i in 2..12 {
        stage.pass(ms(33));
        stage.show(&format!("pages-{i}.bak"));
        let stays = (i - 1) * 33 < 100;
        assert_eq!(stage.state() == State::Previous, stays, "{i}");
    }
}

#[test]
fn a_photo_that_is_late_is_given_up_when_the_selection_rests() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("0.jpg");
    stage.show("0.jpg");
    begun.recv_timeout(WAIT).unwrap();
    let left = stage.session.current.as_ref().unwrap().task.clone();
    stage.pass(ms(33));
    stage.show("1.jpg");
    stage.until("the selected one", |s| s.state() == State::Ready);
    assert!(!left.cancel.is_cancelled());
    stage.pass(ms(99));
    assert!(!left.cancel.is_cancelled());
    stage.pass(ms(1));
    assert!(left.cancel.is_cancelled() && stage.session.passed.is_empty());
    end.send(()).unwrap();
    stage.settle();
    assert_eq!(stage.names().0.as_deref(), Some("1.jpg"));
    assert!(stage.session.late.is_empty());
    assert!(stage.session.is_settled());
}

#[test]
fn one_photo_at_a_time_is_finished_and_not_for_ever() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("0.jpg");
    let (next, end_next) = stage.actor.gate("1.jpg");
    stage.show("0.jpg");
    begun.recv_timeout(WAIT).unwrap();
    let first = stage.session.current.as_ref().unwrap().task.clone();
    stage.pass(ms(33));
    stage.show("1.jpg");
    next.recv_timeout(WAIT).unwrap();
    let second = stage.session.current.as_ref().unwrap().task.clone();
    stage.pass(ms(33));
    stage.show("2.jpg");
    // The second one stops, so the selected one has a worker.
    assert!(!first.cancel.is_cancelled() && second.cancel.is_cancelled());
    end_next.send(()).unwrap();
    stage.until("the selected one", |s| s.state() == State::Ready);
    // The first hangs. While the key goes on nothing else would stop it.
    let mut held = ms(33);
    let mut i = 0;
    while held < ms(500) {
        assert!(!first.cancel.is_cancelled(), "{held:?}");
        stage.pass(ms(33));
        held += ms(33);
        stage.show(&format!("pages-{i}.bak"));
        i += 1;
    }
    stage.pass(ms(1));
    assert!(first.cancel.is_cancelled());
    end.send(()).unwrap();
}

#[test]
fn going_back_to_a_photo_goes_on_with_it() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("0.jpg");
    stage.show("0.jpg");
    begun.recv_timeout(WAIT).unwrap();
    stage.pass(ms(33));
    stage.show("1.bak");
    stage.pass(ms(33));
    stage.show("0.jpg");
    end.send(()).unwrap();
    stage.until("the photo", |s| {
        s.state() == State::Ready && s.names().0.as_deref() == Some("0.jpg")
    });
    stage.settle();
    let log = stage.actor.full();
    assert_eq!(log.iter().filter(|name| *name == "0.jpg").count(), 1);
}

#[test]
fn a_file_that_was_passed_can_be_renamed_moved_and_deleted_while_it_is_decoded() {
    let _alone = crate::source::ALONE.lock();
    let operations: [fn(&Path, &Path) -> std::io::Result<()>; 3] = [
        |path, _| fs::rename(path, path.with_file_name("new.jpg")),
        |path, sub| fs::rename(path, sub.join("text.jpg")),
        |path, _| fs::remove_file(path),
    ];
    for operation in operations {
        let mut stage = Stage::new();
        let (begun, end) = stage.actor.gate("text.jpg");
        stage.show("text.jpg");
        begun.recv_timeout(WAIT).unwrap();
        stage.pass(ms(33));
        let (_, never) = stage.actor.gate("pages-1.bak");
        stage.show("pages-1.bak");
        let path = stage.folder.path().join("text.jpg");
        let sub = stage.folder.path().join("sub");
        fs::create_dir(&sub).unwrap();
        let start = Instant::now();
        // The Mac would rename an open file too, so look: it is open, and closed for the operation.
        #[cfg(unix)]
        assert!(is_open(&path));
        give_way(|_| {
            #[cfg(unix)]
            assert!(!is_open(&path));
            operation(&path, &sub).unwrap();
        });
        assert!(start.elapsed() < ms(100), "{:?}", start.elapsed());
        assert!(!path.exists());
        end.send(()).unwrap();
        // It can't be read to its end. Nobody is told: it is not the one that is selected.
        stage.until("its end", |s| s.session.passed.is_empty());
        assert_eq!((stage.state(), stage.picture()), (State::Waiting, None));
        never.send(()).unwrap();
        stage.pass(ms(80));
        stage.settle();
        assert_eq!(stage.state(), State::Ready);
    }
}

#[test]
fn nothing_goes_on_when_the_pane_is_closed() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("0.jpg");
    stage.show("0.jpg");
    begun.recv_timeout(WAIT).unwrap();
    let left = stage.session.current.as_ref().unwrap().task.clone();
    stage.pass(ms(33));
    stage.show("pages-1.bak");
    assert!(!left.cancel.is_cancelled());
    stage.session.clear();
    assert!(left.cancel.is_cancelled() && stage.session.passed.is_empty());
    end.send(()).unwrap();
    stage.settle();
    assert_eq!(stage.state(), State::Nothing);
}

#[test]
fn a_closed_document_shows_its_first_page_at_once() {
    let mut stage = Stage::new();
    for i in 0..4 {
        stage.read(&format!("pages-{i}.bak"));
    }
    assert!(stage.session.store.documents() < 3);
    let (begun, end) = stage.actor.gate("pages-0.bak");
    let before = stage.actor.log().len();
    stage.show("pages-0.bak");
    // The page, the facts and the number of pages are there, and nothing is drawn from what is not open.
    assert_eq!(stage.state(), State::Loading);
    assert_eq!(stage.names().0.as_deref(), Some("pages-0.bak"));
    assert_eq!(stage.session.view().facts[0].1.as_ref(), "pages-0.bak");
    let pages = stage.pages();
    assert!(pages.is_remembered());
    assert_eq!(pages.page(0).unwrap().size, (300, 300));
    assert_eq!(
        (pages.doc.page_count(), pages.page(1).is_none()),
        (30, true)
    );
    stage.session.show_pages(0..2, (300, 300));
    begun.recv_timeout(WAIT).unwrap();
    assert_eq!(stage.actor.log()[before..], ["Full pages-0.bak"]);
    // Left before it was open again, it is still known.
    stage.pass(ms(1000));
    stage.show("a.bak");
    end.send(()).unwrap();
    stage.settle();
    let (_, end) = stage.actor.gate("pages-0.bak");
    stage.pass(ms(1000));
    stage.show("pages-0.bak");
    assert!(stage.pages().is_remembered());
    end.send(()).unwrap();
    stage.settle();
    // Now it is the document itself, and its page is drawn anew: the file may have changed behind the listing's back.
    assert_eq!(stage.state(), State::Ready);
    assert!(!stage.pages().is_remembered() && stage.pages().page(0).is_some());
    assert_eq!(stage.actor.log().last().unwrap(), "page 0 300");
    stage.session.show_pages(0..1, (300, 300));
    stage.settle();
    assert!(stage.pages().page(1).is_some());
}

#[test]
fn a_first_page_goes_when_the_file_has_changed() {
    let mut stage = Stage::new();
    for i in 0..4 {
        stage.read(&format!("pages-{i}.bak"));
    }
    let mut item = stage.file("pages-0.bak");
    let slot = Slot {
        id: source::identity(&item.location, &item.entry),
        show_as: None,
    };
    assert!(stage.session.store.has_cover(&slot));
    item.entry.modified = Time::from_unix(1, 0);
    let (_, end) = stage.actor.gate("pages-0.bak");
    let bytes = stage.session.stored_bytes();
    stage.session.show_at(stage.now, item, Vec::new());
    assert!(!stage.session.store.has_cover(&slot));
    assert_eq!(stage.state(), State::Previous);
    assert_ne!(stage.names().0.as_deref(), Some("pages-0.bak"));
    assert!(stage.session.stored_bytes() < bytes);
    end.send(()).unwrap();
}

#[test]
fn first_pages_are_kept_within_the_limit() {
    // Each is 360 KB. The documents themselves take 1000 bytes, and their pages count too.
    let mut stage = Stage::with(|env| env.rules.cache = 2 << 20);
    for i in 0..20 {
        stage.read(&format!("pages-{i}.bak"));
        assert!(stage.session.stored_bytes() <= 2 << 20);
        drop(stage.session.take_dropped());
    }
    let covers = |stage: &Stage| {
        let known = |i: &usize| {
            let item = stage.file(&format!("pages-{i}.bak"));
            let id = source::identity(&item.location, &item.entry);
            stage.session.store.has_cover(&Slot { id, show_as: None })
        };
        (0..20).filter(known).collect::<Vec<_>>()
    };
    // The newest ones, and not the two that are open.
    let there = covers(&stage);
    assert!(
        there.len() >= 2 && there.iter().all(|i| *i >= 12),
        "{there:?}"
    );
    // Without a preview for a while hardly anything stays.
    stage.session.env.rules.idle_cache = 400_000;
    stage.session.clear();
    stage.now = stage.session.idle_due.unwrap();
    stage.pass(ms(0));
    assert!(stage.session.stored_bytes() <= 400_000);
    assert_eq!(covers(&stage), [19]);
}

#[test]
fn a_page_behind_a_password_or_far_away_is_not_kept() {
    let mut stage = Stage::new();
    stage.read("pages-0.bak");
    stage.show("pages-1.bak");
    stage.settle();
    stage.session.unlock("yes");
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
    stage.pass(ms(1000));
    stage.session.clear();
    let has = |stage: &Stage, item: Item| {
        let id = source::identity(&item.location, &item.entry);
        stage.session.store.has_cover(&Slot { id, show_as: None })
    };
    assert!(has(&stage, stage.file("pages-0.bak")));
    assert!(!has(&stage, stage.file("pages-1.bak")));

    // On a network drive.
    let mut stage = Stage::with(|env| {
        let share = MemBackend::new();
        share.set_caps(Caps {
            remote: true,
            ..Caps::default()
        });
        let backends = Backends::new();
        backends.register(Scheme::Local, move |_, _| Ok(Arc::new(share.clone())));
        env.backends = backends;
    });
    stage.read("pages-0.bak");
    stage.pass(ms(1000));
    stage.settle();
    assert!(!stage.pages().is_remembered());
    stage.session.clear();
    assert!(!has(&stage, stage.file("pages-0.bak")));
}

#[test]
fn the_first_page_is_drawn_once() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("page 0");
    stage.show("pages.bak");
    begun.recv_timeout(WAIT).unwrap();
    stage.until("the document", |s| s.state() == State::Loading);
    // The pane asks for what it shows in every frame, and the worker that opened the document is at it.
    for _ in 0..50 {
        stage.session.show_pages(0..1, (300, 300));
        stage.pass(ms(2));
        thread::sleep(ms(2));
    }
    // The next page was ready before, as with a plan on the first one.
    assert!(stage.pages().page(1).is_some() && stage.pages().page(0).is_none());
    end.send(()).unwrap();
    stage.settle();
    stage.session.show_pages(0..1, (300, 300));
    stage.settle();
    let log = stage.actor.log();
    assert_eq!(
        log.iter().filter(|line| line.starts_with("page 0")).count(),
        1
    );
    assert_eq!(log.iter().filter(|line| *line == "page 1 300").count(), 1);
    assert!(stage.pages().page(0).is_some() && stage.pages().page(1).is_some());
}

#[test]
fn a_first_page_that_is_loaded_ahead_is_not_left_to_that_worker() {
    let mut stage = Stage::new();
    let (begun, end) = stage.actor.gate("page 0");
    // Nor does it need another page to be ready.
    let (_, end_next) = stage.actor.gate("page 1");
    let item = stage.file("a.bak");
    let near = vec![stage.file("pages-1.bak")];
    stage.session.show_at(stage.now, item, near);
    stage.settle();
    stage.pass(ms(1000));
    stage.until("the first page", |_| begun.try_recv().is_ok());
    stage.show("pages-1.bak");
    assert!(stage.session.current.as_ref().unwrap().by_ahead);
    stage.until("the document", |s| {
        s.names().0.as_deref() == Some("pages-1.bak")
    });
    let start = Instant::now();
    while stage.pages().page(0).is_none() {
        assert!(start.elapsed() < WAIT, "{:?}", stage.actor.log());
        stage.session.show_pages(0..1, (300, 300));
        stage.pass(ms(1));
        thread::sleep(ms(1));
    }
    // The other one is still at it, and was not told to stop: it also finds the facts.
    assert_eq!(stage.first_pages_drawn(), 2);
    end.send(()).unwrap();
    end_next.send(()).unwrap();
    stage.settle();
    assert_eq!(stage.state(), State::Ready);
}

#[test]
fn a_page_of_what_the_file_was_is_not_kept_as_what_it_is() {
    // The new file was opened, and the selection moved on before anything of it came.
    let mut stage = Stage::new();
    stage.read("pages-0.bak");
    let (item, end) = stage.saved_again("pages-0.bak");
    stage.show("1.bak");
    stage.pass(ms(1000));
    stage.show("2.bak");
    end.send(()).unwrap();
    stage.settle();
    stage.pass(ms(200));
    assert!(!stage.session.store.has_cover(&Stage::slot(&item)));

    // Its first page had come, and the facts not yet.
    let mut stage = Stage::new();
    stage.read("pages-0.bak");
    let (item, end) = stage.saved_again("pages-0.bak");
    let slot = Stage::slot(&item);
    let current = stage.session.current.as_mut().unwrap();
    assert!(!current.facts.is_empty());
    let task = current.task.clone();
    let doc = Preview::Pages(Pages::new(Arc::new(Book(stage.actor.clone()))));
    stage
        .session
        .take_content(&task, Tier::Full, doc, stage.now);
    let page = Event::Page {
        number: task.number,
        page: 0,
        px: (300, 300),
        result: Ok(bitmap(300, 300)),
    };
    stage.session.take_in(page, stage.now);
    stage.show("1.bak");
    stage.pass(ms(1000));
    stage.show("2.bak");
    end.send(()).unwrap();
    stage.settle();
    let cover = stage.session.store.take_cover(&slot).unwrap();
    assert!(cover.facts.is_empty(), "{:?}", cover.facts);
}

#[test]
fn a_kept_page_does_not_go_over_to_the_file_that_took_its_place() {
    let mut stage = Stage::new();
    for i in 0..4 {
        stage.read(&format!("pages-{i}.bak"));
    }
    // It is on the screen again, and before it is open the file changes.
    let (begun, end) = stage.actor.gate("pages-0.bak");
    stage.show("pages-0.bak");
    begun.recv_timeout(WAIT).unwrap();
    assert!(stage.pages().is_remembered());
    let mut item = stage.file("pages-0.bak");
    item.entry.modified = Time::from_unix(1, 0);
    stage.session.show_at(stage.now, item.clone(), Vec::new());
    let (drawing, may_end) = stage.actor.gate("page 0");
    stage.pass(ms(10_000));
    stage.until("the new one", |_| drawing.try_recv().is_ok());
    stage.until("its document", |s| !s.pages().is_remembered());
    assert!(stage.pages().page(0).is_none());
    stage.show("1.bak");
    stage.pass(ms(1000));
    stage.show("2.bak");
    end.send(()).unwrap();
    may_end.send(()).unwrap();
    stage.settle();
    stage.pass(ms(200));
    assert!(!stage.session.store.has_cover(&Stage::slot(&item)));
}

#[test]
fn a_kept_page_goes_when_it_can_not_be_drawn_any_more() {
    let mut stage = Stage::new();
    for i in 0..4 {
        stage.read(&format!("pages-{i}.bak"));
    }
    let (begun, end) = stage.actor.gate("page 0");
    stage.show("pages-0.bak");
    begun.recv_timeout(WAIT).unwrap();
    stage.until("the document", |s| !s.pages().is_remembered());
    assert!(stage.pages().page(0).is_some());
    drop(stage.session.take_dropped());
    let page = Event::Page {
        number: stage.session.current.as_ref().unwrap().task.number,
        page: 0,
        px: (300, 300),
        result: Err(Fail::Damaged),
    };
    assert!(stage.session.take_in(page, stage.now));
    assert!(stage.pages().is_broken(0) && stage.pages().page(0).is_none());
    assert_eq!(stage.session.take_dropped().len(), 1);
    end.send(()).unwrap();
}

#[test]
fn the_worker_that_loads_ahead_goes_on_with_what_comes_next_while_there_is_something_to_see() {
    for something in [true, false] {
        let mut stage = Stage::new();
        let (begun, end) = stage.actor.gate("1.jpg");
        let near = vec![stage.file("1.jpg")];
        let item = stage.file("0.jpg");
        stage.session.show_at(stage.now, item, near);
        stage.settle();
        stage.pass(ms(1000));
        stage.until("the next one", |_| begun.try_recv().is_ok());
        stage.show("1.jpg");
        let task = stage.session.current.as_ref().unwrap().task.clone();
        assert!(stage.session.current.as_ref().unwrap().by_ahead);
        stage.pass(ms(if something { 33 } else { 101 }));
        assert_eq!(stage.picture().is_some(), something);
        stage.show("pages-1.bak");
        assert_eq!(task.cancel.is_cancelled(), something);
        end.send(()).unwrap();
        stage.settle();
    }
}
