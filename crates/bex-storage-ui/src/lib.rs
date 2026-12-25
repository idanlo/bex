//! The Storage tab: what takes up space on a drive, in a folder, or in a bucket.
//!
//! A tab kind for `bex-workbench`. It shows the drives, scans the one that is chosen, and draws what was found as a map
//! with the largest items beside it. The scanning is `bex-scan`; nothing here reads a disk.
//!
//! # For `bex-app`
//!
//! ```no_run
//! # use bex_core::backend::Backends;
//! # use bex_platform::{Services, register_disks};
//! # fn start(cx: &mut gpui::App) {
//! let services = Services::new();
//! let backends = Backends::new();
//! register_disks(&backends);
//! // After `bex_workbench::init`.
//! bex_storage_ui::init(&backends, &services, cx);
//! // The next visit begins with the last map.
//! bex_storage_ui::set_cache_folder("the data folder/cache/storage".into(), cx);
//! # }
//! ```
//!
//! | Whoever | calls |
//! | --- | --- |
//! | has "Show in Storage", or the free space in the status bar | [`show`], or the command `storage.show` |
//! | understands what is typed in the address bar | [`parse_address`] |
//! | deleted something, anywhere in Bex | [`items_deleted`]: the tiles go at once |
//! | moved, copied, renamed, undid something, or watches a folder | [`folders_changed`] |
//!
//! "Delete", "Copy as path", "Properties" and Quick Look are the commands `files.*` of the Files tab. Whoever registers
//! them has to look at the selection of the current tab, whatever its kind: this one has one item, or none. Both ways to
//! delete pass this tab first, which asks when they would take something that isn't on the screen.
//!
//! # How it is built
//!
//! ```text
//! bex_scan::Scan ──wakes──► StorageTab ──(background)──► Board: one folder of the tree, ready to draw
//!                               │                          │
//!                               │                          ├──► MapView: tiles on one canvas, and what the pointer is on
//!                               └── header, legend         └──► SideList: largest items, folders, files
//! ```
//!
//! A [`Board`](board::Board) holds every text and every order that a frame needs, so drawing never touches the tree. Making
//! one takes milliseconds and happens on a background thread: when the scan has something new (at most twice a second), and
//! when the person goes into a folder or changes a filter. The main thread only lays out rectangles, on a resize.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

#![warn(missing_docs)]

mod board;
mod cache;
mod drives;
mod header;
mod map;
mod picture;
mod side;
mod start;
mod tab;
mod text;
mod unreadable;

use std::{path::PathBuf, sync::Arc};

use bex_core::{Location, backend::Backends, worker::Worker};
use bex_platform::{Format, Places, Services};
use bex_scan::SizeBy;
use bex_ui::IconName;
use bex_workbench::{
    Command, CommandScope, NewTabEntry, OpenIn, TabKind, TabRequest, Workbench, keymap,
    register_action, register_command, register_tab_kind,
};
use futures::channel::oneshot;
use gpui::{App, AppContext as _, Entity, Global, WeakEntity, Window, actions};
use serde_json::Value;

pub use crate::tab::StorageTab;
use crate::{cache::Cache, drives::Drives};

/// The id of the tab kind.
pub const KIND: &str = "storage";

actions!(
    storage,
    [
        /// Reads the drive again.
        Rescan,
        /// Reads the selected folder again, or the one that is shown.
        RescanFolder,
        /// Stops the scan and keeps what was found.
        StopScan,
        /// Opens the selected folder in a Files tab.
        OpenFolder,
        /// Opens the folder that the selected item is in, with the item selected.
        OpenLocation,
        /// Shows what takes up space in the current folder.
        ShowInStorage,
    ]
);

/// What every Storage tab needs.
struct Shared {
    backends: Backends,
    places: Arc<dyn Places>,
    format: Arc<dyn Format>,
    drives: Entity<Drives>,
    /// Where the last scans are kept.
    cache: Option<Cache>,
    tabs: Vec<WeakEntity<StorageTab>>,
    /// How the tab that was used last measured: a new one starts the same way.
    by: SizeBy,
}

impl Global for Shared {}

impl Shared {
    fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Registers the Storage tab and its commands. Call it after `bex_workbench::init`.
pub fn init(backends: &Backends, services: &Services, cx: &mut App) {
    let drives = cx.new(|_| Drives::new(services.places.clone()));
    cx.set_global(Shared {
        backends: backends.clone(),
        places: services.places.clone(),
        format: services.format.clone(),
        drives,
        cache: None,
        tabs: Vec::new(),
        by: SizeBy::default(),
    });
    register_tab_kind(
        TabKind::new(KIND, 200, |request, workbench, window, cx| {
            let tab = cx.new(|cx| StorageTab::new(request, workbench, window, cx));
            let tabs = &mut cx.global_mut::<Shared>().tabs;
            tabs.retain(|tab| tab.upgrade().is_some());
            tabs.push(tab.downgrade());
            Ok(tab)
        })
        .serves(can_show)
        .entries(|_| {
            vec![NewTabEntry {
                id: "newstoragetab".into(),
                name: "Storage".into(),
                icon: IconName::Storage.into(),
                request: TabRequest::new(KIND),
            }]
        }),
        cx,
    );
    register_commands(cx);
    register_action(
        |_: &ShowInStorage, workbench, window, cx| {
            let scope = workbench.read(cx).command_scope(window, cx);
            if let Some(place) = place_to_show(&scope, cx) {
                show(place, OpenIn::NewTab, window, cx);
            }
        },
        cx,
    );
}

/// Keeps the last scan of a place in a folder of its own, so that a later visit shows the map at once and reads the drive
/// again behind it. Without this every visit begins with an empty map.
///
/// The folder is made when there is something to put in it. It holds at most eight files, 23 MB for a drive with 430,000
/// files, and not more than 200 MB together unless one alone is larger.
pub fn set_cache_folder(folder: PathBuf, cx: &mut App) {
    cx.global_mut::<Shared>().cache = Some(Cache::new(folder));
}

/// Opens what takes up space in a place: a drive, a folder, a share, a bucket or a prefix.
pub fn show(place: Location, open_in: OpenIn, window: &mut Window, cx: &mut App) {
    if let Some(workbench) = Workbench::of(window, cx) {
        workbench.update(cx, |workbench, cx| {
            workbench.open(request(place), open_in, window, cx);
        });
    }
}

/// The tab that shows what takes up space in a place, for menus and for `Workbench::open`.
pub fn request(place: Location) -> TabRequest {
    TabRequest::new(KIND).location(place)
}

/// What the address bar text of a Storage tab stands for: `Storage` is the list of drives, and `Storage > C:\Users` a
/// folder. `None` when the text is about something else.
pub fn parse_address(text: &str) -> Option<TabRequest> {
    let rest = text.trim();
    let word = rest.get(.."storage".len())?;
    if !word.eq_ignore_ascii_case("storage") {
        return None;
    }
    let rest = rest["storage".len()..].trim_start();
    if rest.is_empty() {
        return Some(TabRequest::new(KIND));
    }
    let place = Location::parse(rest.strip_prefix('>')?.trim()).ok()?;
    can_show(&place).then(|| request(place))
}

/// Items are gone. Their tiles go away in every Storage tab, and what is around them becomes that much smaller.
///
/// Items that no Storage tab knows are fine. There can be any number of them: they are looked up on the threads of the
/// scans. A `Vec` or an `Arc` is passed on as it is, a slice is copied.
pub fn items_deleted(items: impl Into<Arc<[Location]>>, cx: &mut App) {
    let tabs = open_tabs(cx);
    if tabs.is_empty() {
        return;
    }
    let items = items.into();
    for tab in tabs {
        tab.read(cx).items_deleted(items.clone());
    }
}

/// Something changed in these folders. Every Storage tab that knows them looks at them again, and only at them.
pub fn folders_changed(folders: &[Location], cx: &mut App) {
    for tab in open_tabs(cx) {
        tab.read(cx).folders_changed(folders);
    }
}

fn open_tabs(cx: &App) -> Vec<Entity<StorageTab>> {
    let tabs = cx.try_global::<Shared>().map(|shared| &shared.tabs);
    tabs.into_iter()
        .flatten()
        .filter_map(WeakEntity::upgrade)
        .collect()
}

/// Runs something that may block, on a thread of its own that ends with it.
///
/// Not GPUI's `spawn_blocking`: the threads of its pool never end and wake twice a second for as long as Bex runs, see
/// docs/research/gpui.md, "Frames and idling".
fn on_thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let (answer, answered) = oneshot::channel();
    Worker::new(name).post(move || _ = answer.send(work()));
    answered
}

/// Whether a scan can start there.
fn can_show(place: &Location) -> bool {
    match place {
        Location::Local(path) => !path.is_server(),
        Location::S3 { bucket, .. } => !bucket.is_empty(),
        _ => false,
    }
}

/// The selected folder, drive, share or bucket, or else the place itself.
fn place_to_show(scope: &CommandScope, cx: &App) -> Option<Location> {
    let selected = scope.selection(cx).single();
    selected
        .filter(|item| item.entry.kind.is_container())
        .map(|item| item.location)
        .or_else(|| scope.location(cx))
        .filter(can_show)
}

fn register_commands(cx: &mut App) {
    let tab = |ask: fn(&StorageTab) -> bool| {
        move |scope: &CommandScope, cx: &App| {
            let tab = scope.tab_as::<StorageTab>();
            tab.is_some_and(|tab| ask(tab.read(cx)))
        }
    };
    const HERE: &str = keymap::IN_STORAGE;
    let commands = [
        Command::new("storage.show", "Show in Storage", ShowInStorage)
            .icon(IconName::Storage)
            .enabled(|scope, cx| {
                scope.tab_as::<StorageTab>().is_none() && place_to_show(scope, cx).is_some()
            }),
        Command::new("storage.rescan", "Rescan", Rescan)
            .icon(IconName::Refresh)
            .enabled(tab(StorageTab::can_rescan)),
        Command::new("storage.stop", "Stop", StopScan)
            .icon(IconName::Stop)
            .enabled(tab(StorageTab::is_scanning)),
        Command::new(
            "storage.rescan_folder",
            "Scan this folder again",
            RescanFolder,
        )
        .icon(IconName::Refresh)
        .enabled(tab(|tab| {
            tab.can_rescan() && tab.folder_to_rescan().is_some()
        })),
        // Not "open", which its menus have a second time, for a folder's "Open" and for the settings. Two lines with one id
        // end a debug build, and in a release build a screen reader gets only the first.
        Command::new("storage.open", "Open in new tab", OpenFolder)
            .automation_id("commands.openinnewtab")
            .icon(IconName::OpenNew)
            .enabled(tab(|tab| tab.folder_to_open().is_some()))
            .key("ctrl-enter", HERE),
        Command::new("storage.open_location", "Open file location", OpenLocation)
            .icon(IconName::FolderOpen)
            .enabled(tab(|tab| tab.picked().is_some())),
    ];
    for command in commands {
        register_command(command, cx);
    }
}

/// What a tab saves: which place was scanned, when it shows a folder inside of it.
fn saved_root(state: Option<&Value>) -> Option<Location> {
    Location::from_key(state?.get("root")?.as_str()?).filter(can_show)
}
