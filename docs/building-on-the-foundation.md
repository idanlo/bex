# Building on the foundation

How to add things to Bex, with code to start from, and how to use [the engines](#the-engines). The Rust blocks without
a file name are compiled by `cargo test -p bex-workbench --doc`; the ones that name a file are copied from it. When
something here no longer compiles, the test says so: fix both.

Every public item is documented where it is defined. Start with the first pages of `bex-workbench`, `bex-ui` and
`bex-core::dir`; they have longer examples. [`architecture.md`](architecture.md) has the rules, and
[`design/ux-spec.md`](design/ux-spec.md) every string, key and automation id. The three rules that shape all of the code
below:

1. The main thread never waits. Ask on a thread, get the answer through a channel.
2. A view draws only what it has. Something new arrived: keep it, `cx.notify()`, and the next frame shows it.
3. Nothing ticks. A window that nobody touches uses no CPU.

## How the start goes

`crates/bex-app/src/main.rs` starts GPUI while a thread reads the settings. Then it calls every crate's `init` and opens
the window. An `init` registers and returns; it reads no disk and asks Windows nothing. **What a crate needs from others
are parameters of its `init`** (`bex_platform::Services`, `Backends`, `DirEngine`, the operations `Engine`), and
`crates/bex-app/src/services.rs` is the only place that knows how those are built. There is no global to fetch services from. Three things are globals,
because everybody reads them: the theme (`cx.theme()`), the settings (`AppSettings`, `AppState`) and the arrangement of
the window (`ShellLayout`).

```rust
use bex_workbench::{AppSettings, AppState};
use gpui::App;

fn init(cx: &mut App) {
    // Read them whenever you need them. It costs a lock and no disk.
    let _show_hidden = AppSettings::get(cx).show_hidden;
    // Change them. It is on the disk half a second later.
    AppState::update(cx, |state| state.navigation_width = Some(280.));
    // Hear of every change, whoever made it.
    cx.observe_global::<AppSettings>(|cx| {
        let _show_hidden = AppSettings::get(cx).show_hidden;
    })
    .detach();
}
```

A new setting is a field of `Settings` in `bex-settings`, one that Bex keeps by itself a field of `State`. Missing and
damaged values become the default, so old files stay valid. If the setting is about the whole window, apply it in
`apply` in `crates/bex-workbench/src/saved.rs`; otherwise observe it where it is shown.

## A kind of tab

A tab is a view that implements `TabItem`. Four methods have no default: `kind`, `title`, `icon`, and `Focusable`'s
handle. Everything else says what the bars around it show, and the window asks for it when it draws them. So a tab never
updates a bar; it emits a `TabEvent` that says what changed.

```rust
use bex_core::Location;
use bex_ui::{ControlExt as _, IconName, IconSource};
use bex_workbench::{
    BarItem, CommandBarLayout, NewTabEntry, StatusText, TabEvent, TabItem, TabKind, TabRequest, context,
    register_tab_kind,
};
use gpui::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    Render, Role, SharedString, Styled as _, Window, div,
};

struct StorageTab {
    place: Location,
    files: usize,
    focus_handle: FocusHandle,
}

impl StorageTab {
    fn found(&mut self, files: usize, cx: &mut Context<Self>) {
        self.files += files;
        cx.notify(); // this view
        cx.emit(TabEvent::Status); // the status bar, which is another one
    }
}

impl EventEmitter<TabEvent> for StorageTab {}

impl Focusable for StorageTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TabItem for StorageTab {
    fn kind(&self) -> &'static str {
        "storage"
    }
    fn title(&self, _: &App) -> SharedString {
        format!("Storage ({})", self.place.title()).into()
    }
    fn icon(&self, _: &App) -> IconSource {
        IconName::Storage.into()
    }
    // With a location the address, "Reopen closed tab" and the next start work by themselves.
    fn location(&self, _: &App) -> Option<Location> {
        Some(self.place.clone())
    }
    fn command_bar(&self, _: &App) -> CommandBarLayout {
        CommandBarLayout { items: vec![BarItem::labelled("storage.rescan")], ..Default::default() }
    }
    fn status(&self, _: &App) -> Vec<StatusText> {
        vec![StatusText { id: "count".into(), text: format!("{} files", self.files).into() }]
    }
    // A tab in the background stops what only its picture needs.
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if active {
            self.found(0, cx);
        }
    }
}

impl Render for StorageTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .control("storage.map", Role::List, "Map")
            .key_context(context::STORAGE) // which keys of the keymap apply here
            .track_focus(&self.focus_handle)
            .size_full()
    }
}

fn init(cx: &mut App) {
    register_tab_kind(
        TabKind::new("storage", 200, |request, _workbench, _window, cx| {
            let place = request.location.clone().unwrap_or(Location::ThisPc);
            Ok(cx.new(|cx| StorageTab {
                place,
                files: 0,
                focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            }))
        })
        .entries(|_| {
            vec![NewTabEntry {
                id: "newstoragetab".into(),
                name: "Storage".into(),
                icon: IconName::Storage.into(),
                request: TabRequest::new("storage"),
            }]
        }),
        cx,
    );
}
```

- `TabKind::serves` says which locations the kind opens when somebody only has a place: the address bar, a pinned folder,
  `Workbench::open_location`. The first kind in order that says yes gets it. Leave it out for a tab that is only opened by name.
- To be restored with more than its location, return JSON from `save_state`; the factory finds it in `request.state`.
- `TabItem::selection` is how the preview, Quick Look and the commands learn what is selected. For a folder it is
  `TabSelection::from_snapshot(&snapshot, &selection)`.

## A command and its key

An action is what a key or a button sends. A `Command` is its name, icon and the question whether it works now. The command
bar, menus, tooltips and the palette are all made from the command.

```rust
use bex_ui::IconName;
use bex_workbench::{Availability, Command, CommandScope, context, register_command};
use gpui::{App, actions};

actions!(storage, [Rescan, ShowLargest]);

fn init(cx: &mut App) {
    register_command(
        Command::new("storage.rescan", "Rescan", Rescan)
            .icon(IconName::Refresh)
            .enabled(|scope: &CommandScope, cx: &App| match scope.location(cx) {
                Some(_) => Availability::Enabled,
                None => Availability::DisabledBecause("There is nothing to scan here.".into()),
            }),
        cx,
    );
    // Only for a key that docs/design/ux-spec.md does not have.
    register_command(
        Command::new("storage.show_largest", "Show largest files", ShowLargest).key("ctrl-l", context::STORAGE),
        cx,
    );
}
```

**The keys of ux-spec.md are already there**, in `crates/bex-workbench/src/keymap.rs`, by command id: registering
`files.rename` gives it F2. A test fails when a key is in two places or the document has one that is missing.

The view that does the work listens for the action with `.on_action(cx.listener(..))`, on the element that has the key
context. It is called when the keyboard is in that view, also for a click in the command bar. An action for the whole
window, wherever the keyboard is, goes through `register_action`. The movement keys arrive as `actions::MoveInList`, which
says where to and what to do with the selection.

## A section of the navigation pane

An entity that answers with rows. `nodes` is called while drawing, so it answers from memory. One entity serves all windows.

```rust
use bex_core::Location;
use bex_ui::IconName;
use bex_workbench::{AppState, NavNode, NavSection, OpenIn, Workbench, register_nav_section};
use gpui::{App, AppContext as _, Context, Entity, SharedString, Window};

struct Recent {
    places: Vec<Location>,
}

impl Recent {
    const ID: &str = "nav.recent";

    fn rows(&self) -> Vec<NavNode> {
        let row = |place: &Location| {
            let id = format!("{}:{}", Self::ID, place.title());
            NavNode::new(id, place.title(), IconName::Folder).location(place.clone())
        };
        self.places.iter().map(row).collect()
    }
}

impl NavSection for Recent {
    fn nodes(&self, cx: &App) -> Vec<NavNode> {
        let closed = AppState::get(cx).closed_sections.iter().any(|id| id == Self::ID);
        vec![NavNode::header(Self::ID, "Recent", !closed, self.rows())]
    }

    fn set_expanded(&mut self, _: &SharedString, expanded: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppState::update(cx, |state| {
            state.closed_sections.retain(|id| id != Self::ID);
            if !expanded {
                state.closed_sections.push(Self::ID.into());
            }
        });
        cx.notify();
    }

    fn activate(
        &mut self,
        id: &SharedString,
        open_in: OpenIn,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row = self.rows().into_iter().find(|row| row.id == *id);
        if let Some(place) = row.and_then(|row| row.location) {
            workbench.update(cx, |workbench, cx| {
                workbench.open_location(place, None, open_in, window, cx);
            });
        }
    }
}

fn init(cx: &mut App) {
    let section = cx.new(|_| Recent { places: Vec::new() });
    register_nav_section(150, section, cx); // Home 0, Pinned 100, This PC 200
}
```

The row of the current tab is highlighted by itself: `NavNode::location` and `TabItem::location` lead to the same key.
`menu` gives a row its context menu, `reveal` opens the rows that lead to the current place. A drive's row has a `meter`,
a `detail` ("71.4 GB free") and a `description` for screen readers; `crates/bex-browser/src/nav.rs` fills them.

## Something in the status bar

Texts of the tab itself come from `TabItem::status`. A `StatusItem` is for what belongs to the window. Its view is made
once per window and follows the tab in front by itself.

```rust
use std::rc::Rc;

use bex_ui::{ActiveTheme as _, ControlExt as _};
use bex_workbench::{StatusItem, StatusSide, TabEvent, Workbench, WorkbenchEvent, register_status_item};
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Role, SharedString, Styled as _,
    Window, div,
};

/// The name of the one selected item.
struct Selected {
    text: Option<SharedString>,
}

impl Selected {
    fn new(workbench: &Entity<Workbench>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(workbench, |this, workbench, event, cx| {
            if let WorkbenchEvent::ActiveTabChanged | WorkbenchEvent::ActiveTabUpdated(TabEvent::Selection) = event {
                let tab = workbench.read(cx).active_tab().map(|tab| tab.selection(cx));
                let item = tab.and_then(|selection| selection.single());
                this.text = item.map(|item| item.entry.name.display().into_owned().into());
                cx.notify();
            }
        })
        .detach();
        Self { text: None }
    }
}

impl Render for Selected {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div().text_color(colors.text_fill_color_secondary).children(
            self.text.clone().map(|text| div().control("status.selected", Role::Label, text.clone()).child(text)),
        )
    }
}

fn init(cx: &mut App) {
    register_status_item(
        StatusItem {
            side: StatusSide::Right,
            order: 50,
            create: Rc::new(|workbench, _window, cx| cx.new(|cx| Selected::new(workbench, cx)).into()),
        },
        cx,
    );
}
```

## A dialog, a menu, a panel

`show_dialog` asks something. The answer comes later, so the closure holds the view weakly.

```rust
use bex_workbench::{Dialog, DialogAnswer, show_dialog};
use gpui::{Context, Window};

struct List {
    busy: bool,
}

fn ask_to_empty(window: &mut Window, cx: &mut Context<List>) {
    let list = cx.weak_entity();
    let dialog = Dialog::new("emptybin", "Permanently delete all 12 items?", "Empty Recycle Bin")
        .message("You can't undo this.")
        .start_on_cancel() // for what cannot be undone
        .for_tab(cx.entity_id()) // it goes away with its tab
        .on_answer(move |answer, _window, cx| {
            if answer == DialogAnswer::Primary {
                list.update(cx, |list, cx| {
                    list.busy = true;
                    cx.notify();
                })
                .ok(); // the tab can be gone by now
            }
        });
    show_dialog(dialog, window, cx);
}
```

Anything else above the window is a view with a focus handle that emits `DismissEvent` when it wants to close.

```rust
use bex_ui::{ActiveTheme as _, ControlExt as _, metrics};
use bex_workbench::{OverlayOptions, Placement, context, show_overlay};
use gpui::{
    App, AppContext as _, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, Render, Role, Styled as _, Window, div,
};

struct Panel {
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div()
            .control("palette", Role::Dialog, "Command palette")
            .key_context(context::PALETTE)
            .track_focus(&self.focus_handle)
            .w(metrics::DIALOG_MAX_WIDTH)
            .p(metrics::SPACE_M)
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_quarternary)
    }
}

fn show_panel(window: &mut Window, cx: &mut App) {
    let panel = cx.new(|cx| Panel { focus_handle: cx.focus_handle() });
    // `.without_focus()` leaves the keyboard in the list, as Quick Look does.
    show_overlay(panel, OverlayOptions::panel(Placement::Center), window, cx);
}
```

The stack draws the shadow, moves the panel in, closes it with Esc and gives the keyboard back.

A menu is a list of `MenuEntry` for `show_menu`. Take the lines from the commands where there is one:
`MenuItem::command("files.rename", &scope, cx)` brings name, icon, key and whether it is enabled. **Build it in
`window.defer`**, because asking a command reads your view, which is borrowed inside its own handlers. `open_menu` in
`crates/bex-browser/src/context_menu.rs` does it.

## Settings, search and address words of your own

A row on the settings page. It is a function, because a row is made again whenever a setting changes. The page shows only
what something obeys, so rows for settings that exist already appear by themselves once their crate is there:
Terminal with a tab kind `terminal`, Preview with a registered preview.

```rust
use bex_workbench::{SettingRow, SettingsSection, register_settings_rows, settings_rows_changed};
use gpui::App;

fn init(cx: &mut App) {
    register_settings_rows(
        SettingsSection::S3,
        |_cx| {
            vec![
                SettingRow::new("s3.connections", "Connections")
                    .explanation("2 connections")
                    .button("s3.add", "Add connection\u{2026}", |_window, _cx| {}),
            ]
        },
        cx,
    );
    // When what the rows show changed and it is no setting:
    settings_rows_changed(cx);
}
```

The search box belongs to the window, the search to the tab. The box calls `TabItem::search` after every letter and asks
for `search_state` again after `TabEvent::Search`.

```rust
use bex_workbench::{SearchScope, SearchState, StatusText, TabEvent};
use gpui::{Context, EventEmitter};

struct Files {
    search: SearchState,
}

impl EventEmitter<TabEvent> for Files {}

impl Files {
    /// `TabItem::search`: with `None` the search is over.
    fn search(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        self.search.scopes = vec![SearchScope::Subfolders, SearchScope::ThisFolder];
        self.search.found = query.map(|_| 0);
        self.search.running = query.is_some();
        // Start a job here. Raise `found` as its results arrive, and say so the same way.
        cx.emit(TabEvent::Search);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// For `TabItem::status`: "1,214 results, searching\u{2026}" in place of the number of items.
    fn count(&self) -> Option<StatusText> {
        self.search.status()
    }
}
```

Places come to the address bar by themselves when a `Backend` is registered for them: it completes and checks paths by
asking the backend on a thread. `register_address_words` is for words that are no place, as `cmd` and `powershell` open a
terminal, and `Workbench::open_location` opens any place in the tab kind that serves it.

A field that asks for a folder ("Extract to") understands the same text through `find_folder`. Do not call the resolver
of the address bar for that: it starts programs, and the text of a field may be half typed.

```rust
use bex_core::Location;
use bex_workbench::find_folder;
use gpui::{App, SharedString, Task};

/// Keep the task: dropping it stops the lookup, after another letter for example.
fn extract_to(typed: &str, folder: &Location, cx: &mut App) -> Task<Result<Location, SharedString>> {
    // The error is a sentence for `TextField::set_error`.
    find_folder(typed, Some(folder), cx)
}
```

## A control

Controls live in `bex-ui`, keep no state, and report what the person did. The first page of `bex-ui` has a complete one
and the rules behind it, and `bex.exe --gallery` shows all of them. In a feature crate, compose what is there. What every
element that can be clicked or read needs:

```rust
use bex_ui::{ActiveTheme as _, ControlExt as _, FocusExt as _, TypeExt as _, metrics};
use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};

fn tile(index: usize, name: SharedString, selected: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let colors = theme.colors;
    div()
        // The automation id of ux-spec.md section 21, the role, and what a screen reader says.
        .control(format!("home.pinned:{index}"), Role::ListItem, name.clone())
        .aria_selected(selected)
        // Colours, sizes and text styles are tokens. No literals.
        .h(theme.sizes.row_height)
        .px(metrics::SPACE_M)
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .type_list(&theme.fonts)
        .text_color(colors.text_fill_color_primary)
        .when(selected, |tile| tile.bg(colors.bex_selection_fill))
        .hover(|style| style.bg(colors.subtle_fill_color_secondary))
        .focus_ring(&theme) // for the keyboard only
        .child(name)
        .on_click(|_, _window, _cx| { /* a cx.listener(..) in a view */ })
}
```

## List a folder

`DirEngine::open` returns at once. Threads read, sort and filter, and publish a `Snapshot`: an immutable list in order. The
callback only wakes the view, which then takes the newest one.

```rust
use std::{rc::Rc, sync::Arc};

use bex_core::{
    Location,
    dir::{Dir, DirEngine, LoadState, Selection, Snapshot, ViewOptions},
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{Context, Task};

struct Folder {
    dir: Dir, // dropping it ends the listing
    snapshot: Arc<Snapshot>, // what is on the screen
    selection: Rc<Selection>,
    _updates: Task<()>,
}

impl Folder {
    fn open(engine: &DirEngine, place: Location, cx: &mut Context<Self>) -> Self {
        let (wake, mut woken) = mpsc::unbounded();
        let dir = engine.open(place, ViewOptions::default(), move || {
            wake.unbounded_send(()).ok(); // on the thread that sorts: nothing slow here
        });
        let updates = cx.spawn(async move |folder, cx| {
            while let Some(()) = woken.next().await {
                while woken.try_recv().is_ok() {} // only the newest counts
                if folder.update(cx, |folder, cx| folder.changed(cx)).is_err() {
                    break;
                }
            }
        });
        Self { snapshot: dir.snapshot(), dir, selection: Rc::default(), _updates: updates }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let now = self.dir.snapshot();
        let earlier = std::mem::replace(&mut self.snapshot, now.clone());
        Rc::make_mut(&mut self.selection).follow(&earlier, &now); // rows moved, files stay selected
        if let LoadState::Failed(error) = now.state() {
            log::debug!("{error}");
        }
        cx.notify();
    }
}
```

- Draw rows with `uniform_list`, from `snapshot.rows(range)`. A row number is valid for one snapshot; to remember an item
  keep its `Slot`. Prepare texts in a `RowCache`, not in every frame. `ScrollAnchor` keeps the first visible file in place.
- The order, the filter and hidden files are `dir.set_view(..)`. `dir.refresh()` reads again.
- After an operation of ours call `dir.apply(changes)`, for a watcher's events `dir.notice(notices)`.
- S3, archives and disks all come through the same call. What a place can do is `snapshot.caps()`; never ask what it is.

## Ask Windows something

Every trait of `bex_platform::Services` says which calls are quick, which ask, and which block.

- **Quick** ones, such as all of `Format`: call them where you are.
- **Asking** ones take a reply that runs on another thread. Send it through a channel.
- **Blocking** ones run on a `Worker`: a named thread that starts with the first job and ends five seconds after the last.

```rust
use bex_core::{path::LocalPath, worker::Worker};
use bex_platform::{KnownFolder, Services, VolumeInfo, VolumeProbe};
use futures::channel::oneshot;
use gpui::Context;

#[derive(Default)]
struct Facts {
    downloads: Option<LocalPath>,
    volume: Option<VolumeInfo>,
}

impl Facts {
    /// Blocks: a worker asks. Keep the `Worker` if you ask often.
    fn find_downloads(&mut self, services: &Services, cx: &mut Context<Self>) {
        let (sender, answer) = oneshot::channel();
        let places = services.places.clone();
        Worker::new("bex-places").post(move || {
            sender.send(places.known_folder(KnownFolder::Downloads)).ok();
        });
        cx.spawn(async move |facts, cx| {
            if let Ok(downloads) = answer.await {
                facts
                    .update(cx, |facts, cx| {
                        facts.downloads = downloads;
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach(); // or keep the task: dropping it forgets the answer
    }

    /// Asks: it returns at once, and a server that is off blocks nobody.
    fn measure(&mut self, probe: &VolumeProbe, at: &LocalPath, cx: &mut Context<Self>) {
        let (sender, answer) = oneshot::channel();
        probe.ask(at, move |info| {
            sender.send(info).ok();
        });
        cx.spawn(async move |facts, cx| {
            if let Ok(Ok(info)) = answer.await {
                facts
                    .update(cx, |facts, cx| {
                        facts.volume = Some(info);
                        cx.notify();
                    })
                    .ok();
            }
        })
        .detach();
    }
}
```

`cx.background_spawn` is for short work of the processor. Anything that can wait for a disk, a server or the shell blocks
the other users of that pool, so it gets a `Worker`.

On the Mac, `Services::fallback()` has no recycle bin, no dragging and no watcher. Those calls answer
`ErrorKind::Unsupported`: handle that like any other failure, because it also comes from Windows, for a share without a
recycle bin or a file without a thumbnail.

## The engines

`Services` in `crates/bex-app/src/services.rs` has one of each: `platform`, `backends`, `folders`, `operations`,
`archives`, `s3` and `connections`. All are cheap to clone. Hand your crate what it needs as parameters of its `init`.
A scan, a search, a preview session and a terminal belong to one tab or window: make them there.

None of them knows GPUI. Their `wake`, `notify` and reply functions run on other threads and only send into a channel,
as in the sections above. Dropping a scan, a search, a terminal or a registration ends it.

The examples of this section are compiled and run by `cargo test -p bex-app`.

### Icons, thumbnails, menus, opening files

`platform.icons`, `.thumbnails` and `.shell` answer once, on another thread, or with `Cancelled` when newer requests
pushed yours out.

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

- Repeated requests return the same `Arc`: key a texture by its address, and keep the `Arc` as long as the texture.
  Pixels are BGRA with straight alpha, as GPUI wants them. An icon can be smaller than asked, never larger.
- Links and junctions don't have their arrow yet: draw `IconOf::LinkArrow` over them. Shortcuts have it.
- `Thumbnails::thumbnail` with `cached_only: true` while the list scrolls, then `false` for rows that stay. Set the
  request's `cancel` when the row leaves the screen. `Unsupported` means: show the icon.
- `Shell::open`, `properties`, `reveal_in_explorer`, `type_names`, `apps_for`, `new_items`. For the native menu call
  `prepare_menu` on mouse down, then `show_menu`: `MenuChoice::Ours(verb)` is one that Bex has to do itself, such as
  `rename`. Ignore verbs you don't know.

### What changes outside

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

`places.on_drives_changed`, `places.on_network_changed`, `system.on_change`, `clipboard.on_change` and
`shell.on_types_changed` are for everything else, and also return a registration. They say that something changed, not
what: ask again.

### Clipboard, dragging, secrets

- **Copy and cut**: `clipboard.set_files(owner, &FilesOnClipboard { paths, intent })`. **Paste**: `files(reply)`, and
  after a paste that moved, `files_were_moved(files, reply)`. It only empties the clipboard; telling Explorer more makes
  it delete the originals. `has_files()` is quick and says whether Paste is enabled.
- **Drops**: `drag_drop.accept_drops(owner, handler)` once per window. The handler runs inside a Windows callback: it asks
  no disk, and answers with `DropAnswer::new(default_drop_effect(..), "Move to %1", "invoices")`. Bex does the moving.
  **Drags**: `start_drag` from `on_mouse_move` after 4 px. This replaces GPUI's own `on_drag` and `on_drop` for files.
- `Owner` is the window's HWND: `HasWindowHandle::window_handle(window)`, written like this, because GPUI's `Window` has a
  method of the same name.
- `secrets.get`, `set`, `delete` block. They are the Windows Credential Manager, under `Bex/<key>`.

### Copy, move, delete, undo

One `Engine` for the whole app. A job runs on its own threads; draw `job.status()` while it is on screen, ten times a
second at most, and hear of everything else through `on_change`.

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

- `job.pause()`, `resume()`, `cancel()`. `engine.undo()` takes back the last one and `redo()` does it again, each as a
  job of its own. `next_undo()` says what it would be, for "Undo move".
- Conflicts and errors never stop the rest of a job. An item that needs an answer waits in `job.questions()`.
- `Request::recycle` can come back with a problem that offers `Answer::DeletePermanently`. Send that only after the
  person was asked.
- `engine.run(..)` puts the work of another engine into the same list, as here:

### Archives

An archive is a folder: `location.enter_archive()` gives a location that `folders.open` lists and `backends` reads.
Extracting and packing block, so run them as a job.

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

- `Ask` is called on the thread of the job and may wait there for a dialog: for a password, for all conflicts in one
  question, and for archives that unpack to suspiciously much. `Answers` is for code without a person.
- Damaged and refused files are in `Summary::problems`, and the rest is extracted. An error means that nothing was.
- When reading fails with `ErrorKind::Auth`, call `archives.set_password` and try again. `create_zip` makes one.
- Typed text says it with its end: `C:\a.zip` is the file, `C:\a.zip\` its inside. When a person opens the item, that
  is `enter_archive()`.
- When the last tab leaves an archive, call `archives.forget(&file)`: its list, its unpacked copy and its password go at
  once, and not only after five minutes.

### S3

`s3://bucket/prefix/` is a location like any other. What only S3 has is behind `s3.place(&at)`: `share_link`,
`storage_class`, `restore`, `create_bucket`, `check_access`, `open_uploads`.

```rust,ignore
// crates/bex-app/src/guide.rs
/// Blocks: on a worker.
fn share(services: &Services, typed: &Location, cancel: &Cancel) -> Result<String> {
    // Which saved connection has the bucket of "s3://backups/nightly/db.gz".
    let at = services.s3.resolve(typed);
    let day = Duration::from_secs(24 * 60 * 60);
    Ok(services.s3.place(&at)?.share_link(&at, day, cancel)?.url)
}
```

- `s3.save(connection, secret)`, `remove` and `test` are for the dialog. `Tested::text` and `Refused::text` are the
  sentences of ux-spec.md. For any other error `Problem::of(&error)` has them, in `explain`.
- `stat`, `open_read` and `open_write` take no `Cancel`. Put them inside `cancel.watch(|| ..)`, and a request that hangs
  ends when the flag is set.

### What takes up space, and search

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

- `scan.tree()` is a finished picture that never changes: a new one comes every 500 ms while the scan runs. A `NodeId`
  belongs to its tree. To keep a selection, keep the `Location` and call `tree.find`.
- `tile_at` and `tile_towards` in `bex_scan::map` are the mouse and the arrow keys. `scan.remove` takes items out right
  after a delete, `scan.refresh` reads some folders again.
- `Found::Hits` come in batches, `Found::Done` once at the end, but not after `stop`.

### Previews

`bex_preview::pipeline::Session` turns the selected item into something to draw. It waits for a rest, loads the
neighbours ahead, shows the thumbnail first, and keeps the last previews.

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

- The selection changed: `session.show(Item { location, entry }, near)`, with the neighbours in the order of `nearby(..)`.
- Woken: `if session.poll() { cx.notify() }`, then give everything in `session.take_dropped()` to `drop_image`.
- Drawing: `session.view()`. While a document is on screen say what is visible with `show_lines`, `show_rows` or
  `show_pages`, in every frame.
- `Preview::Web` is a file from somebody else: whoever shows it has to block scripts and the network.
- A new format is an `api::Provider` and one line in `registry.rs`, before `Cards`.

### A terminal

```rust,ignore
// crates/bex-app/src/guide.rs
/// A terminal for tests of the view. A real one is `Session::start`, and everything after it is the same.
fn terminal() -> (bex_term::Session, bex_term::Screen) {
    let size = bex_term::Size::new(80, 24);
    let session = bex_term::Session::detached(size, bex_term::Options::default());
    session.feed(b"C:\\Users\\me> dir\r\n");
    let mut screen = bex_term::Screen::new();
    session.update(&mut screen); // before drawing a frame, and only then
    (session, screen)
}
```

- `shells::installed()` blocks: once, on a worker. `shells::choose` picks one, `Launch::new(shell, folder)` says where.
- When `wake` came: `session.take_news()` has the title, the folder, the bell and whether the screen changed. Draw rows by
  their `stamp()`: the same stamp is the same row.
- Keys go through `keys::action` and the mouse through `mouse::encode`, which know what the terminal keeps for itself.
- Before Bex ends, close every session and call `wait_closed` off the main thread.

## The parts of the window

What the crates above the engines have to offer each other. They don't know each other: `open_workbench` in
`crates/bex-app/src/main.rs` calls their `init` and connects them, and the order there matters. When two crates register a
command with the same id, the later one counts, and the Files tab comes last because it knows its list.

The blocks that name `crates/bex-app/src/guide.rs` are compiled by `cargo test -p bex-app`.

### Controls

`bex-ui` has the text field, the column header, scroll bars, breadcrumbs, menus, a dropdown, radio buttons, progress, info
bars and badges. The table on the first page of the crate says which one to take when. Controls that remember something are
entities and emit events; all others are built again in every `render`.

```rust
use bex_ui::{TextField, TextFieldEvent};
use gpui::{AppContext as _, Context, Entity, Subscription, Window};

struct Filter {
    field: Entity<TextField>,
    _changed: Subscription,
}

impl Filter {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextField::new("palette.filter", "Filter", window, cx).placeholder("Type a command")
        });
        let changed = cx.subscribe(&field, |_, field, event, cx| {
            // Enter, Esc, Tab, Up and Down are for whoever has the field: bind them around it.
            if matches!(event, TextFieldEvent::Changed) {
                log::debug!("{}", field.read(cx).text());
                cx.notify();
            }
        });
        Self { field, _changed: changed }
    }
}
```

A file name, or a sentence that can begin with one, is drawn by `Label`, or with `bex_ui::name_from_left` around the text
of a plain `.child(..)`. Otherwise a Hebrew or Arabic first letter puts the extension at the left. Where the text may take
several rows it is a `bex_ui::Sentence` instead, or a long Hebrew name begins in the second one. Both are for drawing only:
never for an accessible name, the clipboard or a path. The text inside a file keeps its own direction.

### Menus and dropdowns

Entries for `show_menu` come from commands, or are made by hand. A submenu that has to be looked up is a `LazySubmenu` with
a `Task`; it says "Loading…" until that is done.

```rust
use bex_ui::IconName;
use bex_workbench::{MenuEntry, MenuItem, MenuOptions, Placement, Workbench, show_menu};
use gpui::{App, Pixels, Point, Window};

fn open_menu(at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        let Some(workbench) = Workbench::of(window, cx) else { return };
        let scope = workbench.read(cx).command_scope(window, cx);
        let mut entries: Vec<MenuEntry> = Vec::new();
        // Name, icon, key and whether it can be done now. Nothing when nobody has registered it.
        entries.extend(MenuItem::command("files.open", &scope, cx).map(MenuEntry::from));
        entries.push(MenuEntry::Separator);
        let pin = MenuItem::new("pin", "Pin to Quick access").icon(IconName::Pin);
        entries.push(pin.disabled_because("It is there already").into());
        let options = MenuOptions {
            name: "Context menu".into(),
            placement: Placement::At(at),
            by_keyboard: false, // true chooses the first line and leaves the motion out
        };
        show_menu(entries, options, window, cx);
    });
}
```

`Dropdown` is the box with a list, as on the settings page. It is drawn with the choice it has now, and `on_change` says
which one was taken.

### The window

`init_addresses(backends, places, cx)` makes the address bar understand paths and names, completes them, and asks no server
while somebody types. `open_session(launch, cx)` opens the windows from last time, or the folder of the command line, and
`Instance::claim` in `bex-platform` hands a second start to the Bex that runs already. A settings page row that nothing
obeys is not shown: whoever starts to obey `folder_sizes`, `confirm_recycle` or `open_folders_from_other_apps` says so.

```rust
use bex_workbench::{OpenIn, Workbench, setting_is_obeyed};
use bex_core::Location;
use gpui::{App, Window};

fn init(cx: &mut App) {
    setting_is_obeyed("folder_sizes", cx);
}

/// In the kind of tab that is for this place.
fn show(place: Location, window: &mut Window, cx: &mut App) {
    if let Some(workbench) = Workbench::of(window, cx) {
        workbench.update(cx, |workbench, cx| {
            workbench.open_location(place, None, OpenIn::NewTab, window, cx);
        });
    }
}
```

### The Files tab

`bex-browser` registers the kind `files`, which serves every folder that a `Backend` can list, an archive too. Other crates
rarely need it: `TabItem::location` and `TabItem::selection` say where a tab is and what is selected. Its own functions are
for what only a list has.

```rust,ignore
// crates/bex-app/src/guide.rs
/// The largest first, in the current tab if it shows files.
fn largest_first(window: &Window, cx: &mut App) {
    let workbench = Workbench::of(window, cx);
    let tab = workbench.and_then(|workbench| Some(workbench.read(cx).active_tab()?.view()));
    if let Some(Ok(files)) = tab.map(|tab| tab.downcast::<FilesTab>()) {
        files.update(cx, |files, cx| files.sort_by(SortBy::Size, cx));
    }
}
```

`s3://` places are its work too. What only `bex-s3-ui` knows about them, the names, the reasons why a server says no and
the extra lines of the menus, comes in through the trait `Elsewhere`; `S3Words` in `crates/bex-app/src/tabs.rs` is the
one that does it. Listing, downloads, uploads and deleting go through `DirEngine` and the operations like everywhere else.

- `set_quick_look`, `set_operations_ui`, `set_elsewhere` and `set_place_menu` are the places where `bex-app` puts something
  in. `init_features` in its `main.rs` calls everything in the right order, and tests start Bex with it.
- `FilesTab::all(cx)` has the tabs of every window, for a crate whose places changed: `failure()` says why one shows a
  message, `refresh(cx)` reads it again, `belongs_at(place, cx)` sends it elsewhere without a step to go back to.
- Its commands `files.*` replace the ones that `bex-ops-ui` registered before. In a tab of another kind they hand on to
  those, so Delete and Properties work in Storage as they did.
- The tab emits `TabEvent::Selection` also when the selected file is renamed or written, so a preview is never old.

### Operations

`bex-ops-ui` shows every job of the one `Engine`: the line in the status bar, the flyout, the questions and what is said at
the end with its "Undo". It has the commands for tabs that have none of their own. From another crate:

```rust,ignore
// crates/bex-app/src/guide.rs
/// The person dropped something. Progress, conflicts, failures and "Undo" are taken care of.
fn dropped(items: Vec<Location>, folder: Location, window: &Window, cx: &mut App) {
    let items = items.into_iter().map(Into::into).collect();
    bex_ops_ui::copy(items, folder, window, cx);
}

/// A job that you started yourself, for example with `engine.run(..)`: its questions come up in this window.
fn started(job: &Job, window: &Window, cx: &mut App) {
    bex_ops_ui::follow(job, window, cx);
}
```

`bex_ops_ui::delete` asks what has to be asked: before deleting for good, where a drive has no Recycle Bin, and always when
the settings say so. Never start a `Request::delete` for a person without it.

### The preview pane and Quick Look

`bex-preview-ui` follows the selection of the current tab, whatever kind that is. A tab gets previews by answering
`TabItem::selection` and emitting `TabEvent::Selection`.

```rust,ignore
// crates/bex-app/src/guide.rs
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
```

HTML is shown by WebView2 with scripts and the network blocked. It starts with the first HTML file and ends a minute after
the last one.

## The other kinds of tab

`crates/bex-app/src/tabs.rs` starts Terminal, Storage and S3, after what registers `files.*`: Storage has Ctrl+Enter for
itself, and the command that is registered last gets a key first. It also says which words of the address bar open them,
and has the two lines that the menu of a folder or a drive gets from them (`tabs::menu_entries`). The view at the right end
of the status bar, "71.4 GB free of 476 GB", is in `place.rs` beside it.

Most of Bex needs nothing from the three crates: `TabRequest::new("terminal").location(..)`, the commands `terminal.new`,
`terminal.open_here`, `storage.show` and `s3.add_location`, and `Workbench::open_location` for an S3 place do it by name.

`tabs.rs` is also where they hear of each other: Storage of what the operations changed (`Engine::on_change`), the Files
tab of S3 locations that were edited or removed, and Settings of the shells and of the saved locations.

### Terminal

`bex-terminal-ui`. Shells are looked for half a second after the start, on a thread. `shells(cx)` is the list for Settings,
empty until then, and `on_shells` calls back when they are known. `request_for_address` knows `cmd`, `powershell`, `pwsh` and `wsl`.

```rust,ignore
// crates/bex-app/src/guide.rs
/// A terminal in this folder, with the shell from Settings, and what takes up space there. Each in a tab of its own.
fn look_closer(folder: LocalPath, window: &mut Window, cx: &mut App) {
    bex_terminal_ui::open(Some(folder.clone()), None, OpenIn::NewTab, window, cx);
    bex_storage_ui::show(Location::Local(folder), OpenIn::NewTab, window, cx);
}
```

- A tab closes its shell when it goes, and that takes a moment. `main` calls `wait_for_shells` after the last window, or a
  Command Prompt on a share would leave its drive letter behind.

### Storage

`bex-storage-ui`. It scans by itself; what it can't know is what the rest of Bex does to files. Whoever deletes, moves or
copies says so:

```rust,ignore
// crates/bex-app/src/guide.rs
/// After an operation: Storage tabs that know these places take the tiles away at once, and read only these folders again.
fn tell_storage(deleted: Vec<Location>, changed_folders: &[Location], cx: &mut App) {
    bex_storage_ui::items_deleted(deleted, cx);
    bex_storage_ui::folders_changed(changed_folders, cx);
}
```

- "Delete", "Copy as path", "Properties" and Quick Look in it are the commands `files.*`. Whoever registers them looks at
  the selection of the current tab, whatever its kind. The tab itself says no to what Windows uses, such as the page file:
  that is `TabItem::refusal`.
- The last scan of a place is kept in `cache/storage` of the data folder, and a later visit begins with it.

### S3 in the window

`bex-s3-ui`: the dialog, the S3 section of the navigation pane, and its commands. Listing a place is the work of the Files
tab, through `DirEngine` like any folder. What it asks this crate:

```rust,ignore
// crates/bex-app/src/guide.rs
/// What a tab shows when an S3 place can't be listed: a sentence, and the names of the buttons below it.
fn why_not(error: &Error, place: &Location, cx: &App) -> Option<(String, Vec<gpui::SharedString>)> {
    let trouble = bex_s3_ui::trouble(error, place, bex_s3_ui::Action::List, cx)?;
    // A button calls `bex_s3_ui::follow(&trouble, remedy, place, window, cx)`. False means: try again.
    let buttons = trouble.remedies.iter().map(|remedy| trouble.label(*remedy));
    Some((trouble.text.to_string(), buttons.collect()))
}
```

- `title(at, cx)` and `address(at, cx)` are what a tab and its address bar call a place: a saved location has a name.
- Subscribe to `places(cx)`. After `PlacesEvent::Saved(saved)` a location has other settings: read again, at
  `saved.place_for(at)`, which is another place when the person has corrected a wrong bucket. After `PlacesEvent::Reach`
  ask `is_back(error, at, cx)`, and refresh a tab that shows an error; and while a listing runs, `waiting(at, cx)`, which
  has the sentence and the "Stop" for a server that is busy for more than 30 seconds.
- `menu_entries(scope, cx)` are its lines for a row's context menu, `storage_class_name` the text of that column.

## A bex-cli command

One file in `crates/bex-cli/src/commands/` and two lines in its `mod.rs` (`mod known;` and `known::COMMAND` in `COMMANDS`).
It may block: there is no window. This is most of `commands/stat.rs`:

```rust,ignore
use std::{io::Write, time::Instant};

use super::ms;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "stat",
    usage: "<place>",
    about: "Prints one item, the volume it is on, and what can be done there.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let place = args.place()?;
    args.done()?; // complains about anything that is left
    let backend = context.backends.for_location(&place)?;
    let start = Instant::now();
    let entry = backend.stat(&place)?;
    let took = start.elapsed();
    let (out, format) = (&mut context.out, &context.services.format);
    writeln!(out, "name      {}", entry.name.display())?;
    writeln!(out, "size      {}", format.size(entry.size))?;
    writeln!(out, "took      {:.3} ms", ms(took))?;
    Ok(())
}
```

Give every engine one. It is the quickest way to see an engine work on a real Windows, and the only way to measure it
without a window.

## Tests

**Engines** test against memory. `MemBackend` can also fail, stall or fill up at a chosen call.

```rust
use std::sync::{Arc, mpsc};

use bex_core::{
    backend::Backends,
    dir::{DirEngine, LoadState, ViewOptions},
    location::Scheme,
    sort::NaturalKeyer,
    testing::{MemBackend, at},
};

let disk = MemBackend::new();
disk.add_file(&at(r"C:\folder\b.txt"), "second");
disk.add_file(&at(r"C:\folder\a.txt"), "first");
let backends = Backends::new();
backends.register(Scheme::Local, move |_, _| Ok(Arc::new(disk.clone())));

let (wake, woken) = mpsc::channel();
let engine = DirEngine::new(backends, Arc::new(NaturalKeyer));
let dir = engine.open(at(r"C:\folder"), ViewOptions::default(), move || _ = wake.send(()));
while *dir.snapshot().state() != LoadState::Done {
    woken.recv().unwrap();
}
let snapshot = dir.snapshot();
let names: Vec<_> = snapshot.rows(0..2).map(|item| item.name.display().into_owned()).collect();
assert_eq!(names, ["a.txt", "b.txt"]);
```

**Views** test in a window that GPUI simulates. This one is in `crates/bex-workbench/src/saved.rs`:

```rust,ignore
#[gpui::test]
fn what_a_person_arranges_is_kept(cx: &mut TestAppContext) {
    let files = SavedFiles::default(); // in memory
    start(&files, cx); // Theme::init, crate::init, init_saved
    cx.update(|cx| {
        ShellLayout::update(cx, |layout| {
            layout.side_tabs = true;
            layout.nav_width = px(280.);
        });
    });
    assert_eq!(files.settings.get().tab_position, TabPosition::Side);
    assert_eq!(files.state.get().navigation_width, Some(280.));
}
```

The crate needs `gpui` with the `test-support` feature as a dev-dependency. `Fixture` in `crates/bex-workbench/src/tests.rs`
is the pattern for a whole window: it presses keys, clicks an automation id, and reads the accessibility tree. The
simulated window knows no fonts and no Windows, so it proves behaviour, not looks.

**Windows code** has tests behind `cfg(windows)`, which only type-check on the Mac. Prove it with a `bex-cli` command or
the app in a VM.

## Build, look, measure

```text
tools/check -p <crate>                      formatting, lints here and for Windows, tests: while you work
tools/check                                 the same for everything: before you hand over
tools/build-win                             the .exe files, in ~/.cache/bex/out/<checkout>/
tools/build-win --release --stage <name>    to measure, or beside another build
tools/vm/lane acquire --owner <task>        a VM of your own for some minutes
tools/vm/lane release <n> --owner <task>    give it back, always
```

In the VM, `run.ps1` copies the build to `C:\dev\run\<stage>` and starts it with an empty data folder. `-KeepData` keeps
the one from before, to see whether something is remembered. It also starts Bex with `BEX_LAYOUT=no-offer`, without the card
that offers Win+E at the first start, because every run there is a first one. `-Offer` leaves that out.

```text
powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\run.ps1 -Stage bex -Env "BEX_LOG=debug,BEX_THEME=dark"
```

| Variable | |
| --- | --- |
| `BEX_LOG` | `error` to `trace`. The log is `data\logs\bex.log` in that folder |
| `BEX_PERF=1` | Writes the times of the start and of opening folders to the log. Add your own with `bex_settings::perf::mark("first rows")`, and `perf::span` for a duration |
| `BEX_THEME` | `light` or `dark` |
| `BEX_LAYOUT` | `side`, `collapsed`, `top`, `preview`, `no-preview`, and `no-offer` for a start without the card that offers Win+E: it isn't shown and nothing is noted |
| `BEX_PRETEND` | Windows has no Mica to give, as if this were another PC: `19045` (or any older build number), `server`, `remote`. It only decides about the window background |
| `BEX_DATA_DIR` | Another data folder. `run.ps1` sets it |

Variables hold for one run and are not saved.

1. Look at the tree with `vmpal_tree`, twice: the first read switches accessibility on. Every control should be there with
   the id of ux-spec.md section 21. Then take a screenshot with `maxWidth: 1440`, in light and in dark.
2. To measure, take a release build and run `Z:\bex\tools\vm\measure.ps1 -Stage <name>`: start-up, idle, memory and size, from
   fresh processes that no accessibility tool has read. [`testing/baseline.md`](testing/baseline.md) has the numbers of the
   foundation to compare with.
3. `taskkill /IM bex.exe`, then release the lane. Never hold one while you think or build.

[`testing/vm.md`](testing/vm.md) has the pitfalls, [`testing/seed-corpus.md`](testing/seed-corpus.md) the test files.
