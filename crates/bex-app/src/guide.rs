//! The examples of `docs/building-on-the-foundation.md` that need the engines. They are here because only the app knows
//! all of them, and the last test compares the two.

use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use bex_archive::ExtractOptions;
use bex_browser::FilesTab;
use bex_core::{
    Entry, LocalPath, Location,
    dir::{Dir, ViewOptions},
    error::{Error, Result},
    job::Cancel,
};
use bex_ops::{Ask, Engine, Job, JobKind, Phase, Request};
use bex_platform::{IconOf, Image, Registration, WatchEvent};
use bex_preview::{
    Bitmap,
    pipeline::{Env, Item, Preview, State},
};
use bex_scan::{
    Found, NodeId, Overview, Query, Scan, Search, Show,
    map::{MapStyle, Rect, Tile},
};
use bex_settings::{Connections, Store};
use bex_workbench::{OpenIn, SelectedItem, TabRequest, WindowRequest, Workbench, open_window};
use futures::channel::oneshot;
use gpui::{App, TestAppContext, Window};

use crate::{services::Services, tabs};

fn icon(
    platform: &bex_platform::Services,
    folder: &LocalPath,
    entry: &Entry,
    scale: f32,
) -> oneshot::Receiver<Result<Arc<Image>>> {
    let (sender, icon) = oneshot::channel();
    let pixels = (16. * scale).round() as u32;
    let of = IconOf::entry(entry, Some(folder)); // for most files their type: no disk is touched
    let reply = move |image| _ = sender.send(image);
    platform.icons.icon(of, pixels, Box::new(reply));
    icon
}

/// Right after the folder was opened. Watching ends when the registration is dropped.
fn follow(
    platform: &bex_platform::Services,
    folder: &LocalPath,
    dir: &Dir,
) -> Result<Registration> {
    let dir = dir.downgrade();
    let changed = move |event| {
        let Some(dir) = dir.upgrade() else { return };
        match event {
            WatchEvent::Changed(notices) => dir.notice(notices),
            WatchEvent::Gone => dir.refresh(), // shows whether the folder itself is gone
        }
    };
    platform.watcher.watch(folder, Box::new(changed))
}

fn copy(operations: &Engine, items: Vec<Location>, to: Location) -> Job {
    let job = operations.start(Request::copy(items, to)); // or move_to, recycle, delete, rename, new_folder, ...
    log::debug!("{:?}", job.status().fraction);
    job
}

/// When `on_change` says that a job needs an answer. This is what "Replace if newer" does.
fn replace_older(job: &Job) {
    for question in job.questions() {
        if let Ask::Conflict(conflict) = question.ask {
            job.answer(question.id, conflict.suggested());
        }
    }
}

/// An extraction that has progress, pause, cancel and undo like a copy.
fn extract(
    services: &Services,
    archive: Location,
    to: LocalPath,
    ask: impl bex_archive::Ask + 'static, // passwords and conflicts
) -> Job {
    let (archives, backends) = (services.archives.clone(), services.backends.clone());
    let (items, into) = (vec![archive.clone()], Location::Local(to.clone()));
    let run = move |job: &bex_ops::External| {
        let options = ExtractOptions::default();
        let done = archives.extract(&backends, &archive, &to, &options, &ask, job.ctl())?;
        for made in done.created {
            let made = Location::Local(made);
            job.made(&made, &backends.for_location(&made)?.stat(&made)?);
        }
        Ok(())
    };
    let operations = &services.operations;
    operations.run(JobKind::Extract, items, Some(into), run)
}

/// Blocks: on a worker.
fn share(services: &Services, typed: &Location, cancel: &Cancel) -> Result<String> {
    // Which saved connection has the bucket of "s3://backups/nightly/db.gz".
    let at = services.s3.resolve(typed);
    let day = Duration::from_secs(24 * 60 * 60);
    Ok(services.s3.place(&at)?.share_link(&at, day, cancel)?.url)
}

fn scan(services: &Services, root: Location, wake: impl Fn() + Send + Sync + 'static) -> Scan {
    Scan::start(
        &services.backends,
        services.platform.places.clone(),
        root,
        wake,
    )
}

/// The first step belongs on a worker and is kept. The second takes microseconds, for every new size of the window.
fn tiles(scan: &Scan, width: f32, height: f32) -> Vec<Tile> {
    let overview = Overview::new(&scan.tree(), NodeId::ROOT, &Show::default());
    overview.layout(Rect::new(0., 0., width, height), &MapStyle::default())
}

fn find(services: &Services, below: Location, text: &str, results: mpsc::Sender<Found>) -> Search {
    let query = Query {
        text: text.into(),
        ..Query::default()
    };
    Search::start(&services.backends, vec![below], query, move |found| {
        _ = results.send(found)
    })
}

/// One for each window, on its main thread. `wake` makes that thread call `poll`.
fn previews(
    services: &Services,
    wake: impl Fn() + Send + Sync + 'static,
) -> bex_preview::pipeline::Session<Arc<Bitmap>> {
    let mut env = Env::new(services.backends.clone());
    env.thumbnails = Some(services.platform.thumbnails.clone());
    // With GPUI the last parameter makes a `RenderImage`.
    let mut session = bex_preview::pipeline::Session::new(env, wake, Arc::new);
    session.set_size((1200, 1600), true); // of the pane, in pixels of the screen
    session
}

/// A terminal for tests of the view. A real one is `Session::start`, and everything after it is the same.
fn terminal() -> (bex_term::Session, bex_term::Screen) {
    let size = bex_term::Size::new(80, 24);
    let session = bex_term::Session::detached(size, bex_term::Options::default());
    session.feed(b"C:\\Users\\me> dir\r\n");
    let mut screen = bex_term::Screen::new();
    session.update(&mut screen); // before drawing a frame, and only then
    (session, screen)
}

/// The largest first, in the current tab if it shows files.
fn largest_first(window: &Window, cx: &mut App) {
    let workbench = Workbench::of(window, cx);
    let tab = workbench.and_then(|workbench| Some(workbench.read(cx).active_tab()?.view()));
    if let Some(Ok(files)) = tab.map(|tab| tab.downcast::<FilesTab>()) {
        files.update(cx, |files, cx| files.sort_by(SortBy::Size, cx));
    }
}

/// The person dropped something. Progress, conflicts, failures and "Undo" are taken care of.
fn dropped(items: Vec<Location>, folder: Location, window: &Window, cx: &mut App) {
    let items = items.into_iter().map(Into::into).collect();
    bex_ops_ui::copy(items, folder, window, cx);
}

/// A job that you started yourself, for example with `engine.run(..)`: its questions come up in this window.
fn started(job: &Job, window: &Window, cx: &mut App) {
    bex_ops_ui::follow(job, window, cx);
}

/// Before a file is replaced or its drive is removed: nothing holds it open any more.
fn let_go(window: &mut Window, cx: &mut App) {
    bex_preview_ui::close_files(window, cx);
}

/// Space, for a tab that handles the key itself.
fn quick_look(window: &mut Window, cx: &mut App) {
    if !bex_preview_ui::is_quick_look_open(window, cx) {
        bex_preview_ui::open_quick_look(window, cx);
    }
}

/// A terminal in this folder, with the shell from Settings, and what takes up space there. Each in a tab of its own.
fn look_closer(folder: LocalPath, window: &mut Window, cx: &mut App) {
    bex_terminal_ui::open(Some(folder.clone()), None, OpenIn::NewTab, window, cx);
    bex_storage_ui::show(Location::Local(folder), OpenIn::NewTab, window, cx);
}

/// After an operation: Storage tabs that know these places take the tiles away at once, and read only these folders again.
fn tell_storage(deleted: &[Location], changed_folders: &[Location], cx: &mut App) {
    bex_storage_ui::items_deleted(deleted, cx);
    bex_storage_ui::folders_changed(changed_folders, cx);
}

/// "Delete" in a Storage tab. It is greyed out until somebody says what it does.
fn let_storage_delete(operations: Engine, cx: &mut App) {
    let delete = move |items: Vec<SelectedItem>, permanently, _: &mut Window, _: &mut App| {
        let items: Vec<_> = items.into_iter().map(|item| item.location).collect();
        // The real one asks first, and calls `items_deleted` when the job is done.
        operations.start(match permanently {
            true => Request::delete(items),
            false => Request::recycle(items),
        });
    };
    bex_storage_ui::set_delete_handler(delete, cx);
}

/// What a tab shows when an S3 place can't be listed: a sentence, and the names of the buttons below it.
fn why_not(error: &Error, place: &Location, cx: &App) -> Option<(String, Vec<&'static str>)> {
    let trouble = bex_s3_ui::trouble(error, place, bex_s3_ui::Action::List, cx)?;
    // A button calls `bex_s3_ui::follow(remedy, place, window, cx)`. False means: try again.
    let buttons = trouble.remedies.iter().map(|remedy| remedy.label());
    Some((trouble.text.to_string(), buttons.collect()))
}

fn services(folder: &std::path::Path) -> Services {
    Services::new(
        bex_platform::Services::fallback(),
        Store::in_memory(Connections::default()),
        folder.join("journal"),
    )
}

const SOON: Duration = Duration::from_secs(20);

#[test]
fn the_examples_work() {
    let temp = tempfile::tempdir().unwrap();
    let services = services(temp.path());
    let path = |name: &str| LocalPath::from_path(&temp.path().join(name)).unwrap();
    let at = |name: &str| Location::Local(path(name));
    for folder in ["in", "out", "unpacked"] {
        std::fs::create_dir(temp.path().join(folder)).unwrap();
    }
    std::fs::write(temp.path().join("in/notes.txt"), "some notes").unwrap();
    std::fs::write(temp.path().join("out/notes.txt"), "older").unwrap();
    let entry = services.backends.for_location(&at("in/notes.txt")).unwrap();
    let entry = entry.stat(&at("in/notes.txt")).unwrap();

    let image = icon(&services.platform, &path("in"), &entry, 1.5);
    let image = futures::executor::block_on(image).unwrap().unwrap();
    assert_eq!(image.width, 24);

    let dir = services
        .folders
        .open(at("in"), ViewOptions::default(), || {});
    let watched = follow(&services.platform, &path("in"), &dir);
    // The Mac has no watcher, which is an ordinary error.
    assert_eq!(watched.is_err(), cfg!(not(windows)));

    let job = copy(&services.operations, vec![at("in/notes.txt")], at("out"));
    assert_eq!(job.wait_for(SOON), Phase::NeedsAnswer);
    replace_older(&job);
    assert!(job.wait_for(SOON).is_over());

    let zip = path("out.zip");
    let (options, ctl) = (Default::default(), Default::default());
    let made = services
        .archives
        .create_zip(&services.backends, &[at("in")], &zip, &options, &ctl);
    let made = Location::Local(made.unwrap().file);
    let job = extract(
        &services,
        made,
        path("unpacked"),
        bex_archive::Answers::default(),
    );
    assert_eq!(job.wait_for(SOON), Phase::Finished);
    assert_eq!(job.outcome().unwrap().results, [at("unpacked/out")]);

    let (wake, woken) = mpsc::channel();
    let scan = scan(&services, at("unpacked"), move || _ = wake.send(()));
    while scan.status().phase != bex_scan::Phase::Done {
        woken.recv_timeout(SOON).unwrap();
    }
    assert!(!tiles(&scan, 800., 600.).is_empty());

    let (results, found) = mpsc::channel();
    let search = find(&services, at("unpacked"), "notes", results);
    let Found::Hits(hits) = found.recv_timeout(SOON).unwrap() else {
        panic!("no hits")
    };
    assert_eq!(hits.len(), 1);
    drop(search);

    let (wake, woken) = mpsc::channel();
    let mut session = previews(&services, move || _ = wake.send(()));
    session.show(
        Item {
            location: at("in/notes.txt"),
            entry,
        },
        Vec::new(),
    );
    while session.view().state != State::Ready {
        woken.recv_timeout(SOON).unwrap();
        session.poll();
    }
    assert!(matches!(session.view().preview, Some(Preview::Text(_))));

    let (_session, screen) = terminal();
    assert!(screen.rows()[0].text().starts_with(r"C:\Users\me> dir"));

    let nowhere = Location::parse("s3://nobody-has-this/x").unwrap();
    assert!(share(&services, &nowhere, &Cancel::new()).is_err());
}

#[gpui::test]
async fn the_examples_with_tabs_work(cx: &mut TestAppContext) {
    let (_folder, services) = tabs::tests::start(cx);
    let request = WindowRequest {
        tabs: vec![TabRequest::new(bex_storage_ui::KIND)],
        ..WindowRequest::default()
    };
    let opening = cx.update(|cx| open_window(request, cx));
    let window = opening.await.expect("the window opens");
    let folder = LocalPath::parse(r"C:\Users").expect("a path");
    let act = |_: &mut Workbench, window: &mut Window, cx: &mut gpui::Context<Workbench>| {
        window.defer(cx, |window, cx| look_closer(folder, window, cx));
    };
    window.update(cx, act).expect("the window is there");
    cx.run_until_parked();
    let kinds = window.read_with(cx, |workbench, cx| {
        let kinds = workbench.tabs().map(|tab| tab.kind(cx));
        kinds.collect::<Vec<_>>()
    });
    let (storage, terminal) = (bex_storage_ui::KIND, bex_terminal_ui::KIND);
    let mut kinds = kinds.expect("the window is there");
    kinds.sort_unstable();
    assert_eq!(kinds, [storage, storage, terminal]);

    cx.update(|cx| {
        let_storage_delete(services.operations.clone(), cx);
        tell_storage(&[], &[Location::parse(r"C:\Users").unwrap()], cx);
        // Only S3's own errors are explained.
        let logs = Location::parse("s3://logs/").unwrap();
        assert_eq!(why_not(&Error::unsupported(), &logs, cx), None);
    });
}

/// Every block of the guide that names this file is in it, word for word.
#[test]
fn the_guide_shows_this_code() {
    let guide = include_str!("../../../docs/building-on-the-foundation.md");
    let here = include_str!("guide.rs");
    let mark = "// crates/bex-app/src/guide.rs\n";
    let blocks = guide
        .split("```")
        .filter_map(|block| block.split_once(mark));
    let mut count = 0;
    for (_, block) in blocks {
        // Where something is left out, the guide has an empty line between two items.
        for item in block.split("\n\n") {
            assert!(here.contains(item.trim()), "not in guide.rs:\n{item}");
        }
        count += 1;
    }
    assert_ne!(count, 0, "no block names this file");
}
