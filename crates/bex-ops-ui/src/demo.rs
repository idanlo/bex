//! `bex.exe --ops-demo`: a tab whose buttons start real jobs, so that every state of the flyout and every dialog can be
//! reached and tested without a file list.
//!
//! Everything happens in one folder, `C:\BexTest\ops`, which the test machines have for this
//! (`docs/testing/seed-corpus.md`). The demo makes its own files in `demo` there and removes only those. It never writes
//! anywhere else, whatever is pressed. The list beside the buttons shows one of its folders; what is selected in it is
//! what the commands and their keys work on.
//!
//! "Not enough space" copies to a disk that only exists in memory and takes one megabyte: nothing real gets full.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use bex_core::{
    Backend, Backends, Entry, Location, Name, NameRef, location::Scheme, testing::MemBackend,
};
use bex_ops::Source;
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, Icon, IconName, IconSource, Label, Scrollbar,
    TypeExt as _, metrics,
};
use bex_workbench::{
    BarItem, CommandBarLayout, SelectedItem, StatusText, TabEvent, TabItem, TabKind, TabRequest,
    TabSelection, context, register_tab_kind, set_default_tab,
};
use gpui::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{Deletion, OperationsEvent, text};

const KIND: &str = "ops-demo";
/// The column of buttons.
const BUTTONS_WIDTH: Pixels = px(560.);

/// Where everything happens.
#[derive(Clone)]
struct Folders {
    /// The test tree of the machine: 326 files, 638 MB. Only read.
    tree: PathBuf,
    /// The demo's own folder.
    demo: PathBuf,
    from: PathBuf,
    to: PathBuf,
}

impl Folders {
    fn new() -> Self {
        // There is no such folder on a Mac, where this only serves to look at the layout.
        let ops = if cfg!(windows) {
            PathBuf::from(r"C:\BexTest\ops")
        } else {
            std::env::temp_dir().join("bex-ops-demo")
        };
        Self::inside(&ops)
    }

    fn inside(ops: &Path) -> Self {
        let demo = ops.join("demo");
        Self {
            tree: ops.join("src"),
            from: demo.join("from"),
            to: demo.join("to"),
            demo,
        }
    }

    fn reset(&self) -> io::Result<()> {
        if self.demo.exists() {
            free(&self.demo);
            fs::remove_dir_all(&self.demo)?;
        }
        fs::create_dir_all(&self.from)?;
        fs::create_dir_all(&self.to)
    }
}

/// What to do with the files a step has made.
#[derive(Clone, Copy)]
enum Act {
    Copy,
    Move,
    /// Two jobs at once, so that one waits for the other's disk.
    CopyTwice,
    Recycle,
    Delete,
    /// To a name with another extension.
    Rename,
    /// To [`SMALL_DISK`].
    CopyToSmallDisk,
    /// The files are only made: to be copied by hand.
    Nothing,
}

struct Step {
    id: &'static str,
    name: &'static str,
    make: fn(&Folders) -> io::Result<Vec<PathBuf>>,
    act: Act,
}

const fn step(
    id: &'static str,
    name: &'static str,
    make: fn(&Folders) -> io::Result<Vec<PathBuf>>,
    act: Act,
) -> Step {
    Step {
        id,
        name,
        make,
        act,
    }
}

const GROUPS: &[(&str, &[Step])] = &[
    (
        "Operations",
        &[
            step("tree", "Copy the test tree (326 files)", tree, Act::Copy),
            step("big", "Copy three 200 MB files", big, Act::Copy),
            step("two", "Copy twice at once", twice, Act::CopyTwice),
            step("few", "Copy 12 small files", few, Act::Copy),
            step("move", "Move 12 small files", few, Act::Move),
            step("many", "Copy 3,000 small files", many, Act::Copy),
        ],
    ),
    (
        "Questions",
        &[
            step("conflicts", "Names that are taken", taken, Act::Copy),
            step("conflict", "One name that is taken", one_taken, Act::Copy),
            step(
                "conflicts40",
                "40 names that are taken",
                many_taken,
                Act::Move,
            ),
        ],
    ),
    (
        "Problems",
        &[
            step("open", "A file that is open", open, Act::Move),
            step("denied", "A file without permission", denied, Act::Copy),
            step("readonly", "Replace a read-only file", read_only, Act::Copy),
            step("gone", "A file that is gone", gone, Act::Copy),
            step("full", "Not enough space", three, Act::CopyToSmallDisk),
            step("several", "Several problems", several, Act::Move),
        ],
    ),
    (
        "Deleting and renaming",
        &[
            step("recycle", "Delete three files", three, Act::Recycle),
            step("delete", "Delete three permanently", three, Act::Delete),
            step("deleteone", "Delete one permanently", one, Act::Delete),
            step(
                "toolarge",
                "Delete a small and a huge file",
                huge,
                Act::Recycle,
            ),
            step(
                "nobin",
                "Delete on a network drive",
                on_a_share,
                Act::Recycle,
            ),
            step("rename", "Change an extension", one, Act::Rename),
            step("make", "Make 12 files to copy by hand", few, Act::Nothing),
        ],
    ),
];

/// A file with something in it, changed this many minutes ago.
fn write(at: &Path, size: usize, minutes: u64) -> io::Result<PathBuf> {
    if let Some(folder) = at.parent() {
        fs::create_dir_all(folder)?;
    }
    free(at);
    fs::write(at, vec![b'x'; size])?;
    let file = fs::File::options().write(true).open(at)?;
    file.set_modified(SystemTime::now() - Duration::from_secs(minutes * 60))?;
    Ok(at.to_owned())
}

fn tree(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    children(&folders.tree)
}

fn big(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    children(&folders.tree.join("big"))
}

/// The two folders that [`Act::CopyTwice`] copies to.
const TWICE: [&str; 2] = ["first", "second"];

fn twice(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    for name in TWICE {
        fs::create_dir_all(folders.to.join(name))?;
    }
    big(folders)
}

fn children(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<_> = fs::read_dir(folder)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    found.sort();
    Ok(found)
}

fn few(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let stamp = stamp();
    (1..=12)
        .map(|index| {
            let name = format!("Photo {stamp} ({index}).jpg");
            write(&folders.from.join(name), 40_000 * index, index as u64)
        })
        .collect()
}

fn many(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let folder = folders.from.join(format!("Many {}", stamp()));
    for index in 0..3000 {
        write(
            &folder.join(format!("{}/note {index:04}.txt", index / 100)),
            2_000,
            0,
        )?;
    }
    Ok(vec![folder])
}

fn three(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let stamp = stamp();
    ["report.pdf", "plan.docx", "costs.xlsx"]
        .into_iter()
        .map(|name| write(&folders.from.join(format!("{stamp} {name}")), 1_700_000, 90))
        .collect()
}

fn one(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    Ok(vec![write(
        &folders.from.join(format!("notes {}.txt", stamp())),
        900,
        5,
    )?])
}

/// One newer, one older and one identical, as in the mockup.
fn taken(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let mut items = Vec::new();
    for (name, new, old) in [
        (
            "Rack layout B2 rev 7.pdf",
            (3_785_000, 60),
            (3_754_000, 7000),
        ),
        ("Switch inventory (3).xlsx", (486_000, 200), (491_000, 20)),
        (
            "Datacenter move runbook.docx",
            (1_080_000, 3000),
            (1_080_000, 3000),
        ),
    ] {
        items.push(write(&folders.from.join(name), new.0, new.1)?);
        write(&folders.to.join(name), old.0, old.1)?;
    }
    // Dates that are the same to the tick, which two calls to the clock are not.
    let same = "Datacenter move runbook.docx";
    let date = fs::metadata(folders.from.join(same))?.modified()?;
    fs::File::options()
        .write(true)
        .open(folders.to.join(same))?
        .set_modified(date)?;
    Ok(items)
}

fn one_taken(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    write(&folders.to.join("report.pdf"), 900_000, 4000)?;
    Ok(vec![write(
        &folders.from.join("report.pdf"),
        1_200_000,
        30,
    )?])
}

fn many_taken(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let mut items = Vec::new();
    for index in 1..=40u64 {
        let name = format!("Invoice {index:03}.pdf");
        items.push(write(&folders.from.join(&name), 20_000, index * 10)?);
        write(&folders.to.join(&name), 21_000, 200)?;
    }
    Ok(items)
}

fn open(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let at = write(&folders.from.join("Q4 capacity review.pptx"), 50_000, 5)?;
    hold(&at)?;
    Ok(vec![at])
}

fn denied(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let at = write(&folders.from.join("hosts"), 2_000, 5)?;
    deny(&at);
    Ok(vec![at])
}

fn read_only(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let old = write(&folders.to.join("plan.docx"), 80_000, 4000)?;
    let mut permissions = fs::metadata(&old)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&old, permissions)?;
    Ok(vec![write(&folders.from.join("plan.docx"), 90_000, 5)?])
}

fn gone(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let at = write(&folders.from.join("notes.txt"), 10, 5)?;
    fs::remove_file(&at)?;
    Ok(vec![at])
}

/// A file that says it is larger than any Recycle Bin and takes no room itself.
fn huge(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let at = write(&folders.from.join("win-build.vhdx"), 10, 5)?;
    run("fsutil", &["sparse", "setflag", &at.to_string_lossy()]);
    fs::File::options()
        .write(true)
        .open(&at)?
        .set_len(8 << 40)?;
    let mut items = one(folders)?;
    items.push(at);
    Ok(items)
}

fn several(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let mut items = few(folders)?;
    items.extend(open(folders)?);
    items.extend(gone(folders)?);
    let second = write(&folders.from.join("budget.xlsx"), 50_000, 5)?;
    hold(&second)?;
    items.push(second);
    Ok(items)
}

/// The same folder by way of the network, which has no Recycle Bin. It needs a Windows that shares its drive with itself.
fn on_a_share(folders: &Folders) -> io::Result<Vec<PathBuf>> {
    let at = write(&folders.from.join("old.bak"), 40_000, 5)?;
    let text = at.to_string_lossy();
    let Some(rest) = text.strip_prefix(r"C:\") else {
        return Ok(vec![at.clone()]);
    };
    Ok(vec![PathBuf::from(format!(r"\\localhost\C$\{rest}"))])
}

/// Different at every press, so that files of an earlier one are not in the way.
fn stamp() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() % 100_000)
}

/// Keeps a file open for a minute, as a program that edits it does.
fn hold(at: &Path) -> io::Result<()> {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.share_mode(1); // others may read it
    }
    let file = options.open(at)?;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        drop(file);
    });
    Ok(())
}

/// Takes the right to read a file away from everybody.
fn deny(at: &Path) {
    run("icacls", &[&at.to_string_lossy(), "/deny", "*S-1-1-0:(R)"]);
}

/// Undoes [`deny`] and read-only, so that files can be made again.
fn free(at: &Path) {
    if !at.exists() || !cfg!(windows) {
        return;
    }
    let path = at.to_string_lossy();
    if at.is_dir() {
        run("icacls", &[&path, "/reset", "/T", "/C", "/Q"]);
        run("attrib", &["-R", &format!(r"{path}\*"), "/S"]);
    } else if fs::File::options().write(true).open(at).is_err() {
        run("icacls", &[&path, "/reset", "/Q"]);
        run("attrib", &["-R", &path]);
    }
}

/// Runs one of Windows' own tools and waits for it. The demo's worker thread does this and nothing else in Bex.
fn run(program: &str, arguments: &[&str]) {
    let mut command = std::process::Command::new(program);
    command.args(arguments);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    match command.output() {
        Ok(output) if output.status.success() => {}
        Ok(output) => log::warn!("{program}: {}", output.status),
        Err(error) => log::warn!("{program}: {error}"),
    }
}

/// The disk that is always too small, in memory.
pub(crate) const SMALL_DISK: &str = "s3://small-disk/backup/";

/// Makes the demo the tab that windows start with. In `backends` it takes the place of S3, which the demo doesn't have.
pub fn init(backends: &Backends, cx: &mut App) {
    add_small_disk(backends);
    init_with(Folders::new(), cx);
}

fn add_small_disk(backends: &Backends) {
    let small = MemBackend::new();
    small.set_capacity(1_000_000);
    if let Ok(at) = Location::parse(SMALL_DISK) {
        small.add_dir(&at);
    }
    let small: Arc<dyn Backend> = Arc::new(small);
    backends.register(Scheme::S3, move |_, _| Ok(small.clone()));
}

/// The same in another folder than the one of the test machines, for the tests of this crate.
#[cfg(test)]
pub(crate) fn init_inside(ops: &Path, backends: &Backends, cx: &mut App) {
    add_small_disk(backends);
    init_with(Folders::inside(ops), cx);
}

fn init_with(folders: Folders, cx: &mut App) {
    register_tab_kind(
        TabKind::new(KIND, 0, move |_, _, _, cx| {
            let folders = folders.clone();
            Ok(cx.new(|cx| Demo::new(folders, cx)))
        }),
        cx,
    );
    set_default_tab(TabRequest::new(KIND), cx);
}

struct Demo {
    folders: Folders,
    /// The folder in the list.
    shown: PathBuf,
    entries: Vec<SelectedItem>,
    /// By name: after something was made or deleted, another file is in the same place of the list.
    selected: BTreeSet<Name>,
    /// Everything is being deleted and made again. Nothing can be started meanwhile.
    resetting: bool,
    /// What went wrong while files were made.
    trouble: Option<SharedString>,
    focus: FocusHandle,
    buttons: Vec<FocusHandle>,
    scroll: ScrollHandle,
    _finished: Option<Subscription>,
}

impl EventEmitter<TabEvent> for Demo {}

impl Focusable for Demo {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Demo {
    fn new(folders: Folders, cx: &mut Context<Self>) -> Self {
        let count = GROUPS.iter().map(|(_, steps)| steps.len()).sum::<usize>() + 5;
        let mut demo = Self {
            shown: folders.to.clone(),
            folders,
            entries: Vec::new(),
            selected: BTreeSet::new(),
            resetting: false,
            trouble: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            buttons: (0..count)
                .map(|_| cx.focus_handle().tab_index(0).tab_stop(true))
                .collect(),
            scroll: ScrollHandle::new(),
            _finished: crate::operations(cx).map(|operations| {
                cx.subscribe(&operations, |demo: &mut Self, _, event, cx| match event {
                    OperationsEvent::Finished { .. } => demo.read(cx),
                    OperationsEvent::CutChanged => cx.notify(),
                })
            }),
        };
        demo.reset(cx);
        demo
    }

    /// Starts over with empty folders.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.resetting = true;
        cx.notify();
        let folders = self.folders.clone();
        let work = cx.background_spawn(async move { folders.reset() });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |demo, cx| {
                demo.resetting = false;
                demo.trouble = done.err().map(|error| error.to_string().into());
                demo.read(cx);
            })
            .ok();
        })
        .detach();
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let folder = self.shown.clone();
        let read = cx.background_spawn(async move {
            children(&folder)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|path| item(&path))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let entries = read.await;
            this.update(cx, |demo, cx| {
                demo.entries = entries;
                let entries = &demo.entries;
                demo.selected
                    .retain(|name| entries.iter().any(|item| item.entry.name == *name));
                cx.emit(TabEvent::Selection);
                cx.emit(TabEvent::Status);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.shown = folder;
        self.selected.clear();
        cx.emit(TabEvent::Location);
        self.read(cx);
    }

    fn press(&mut self, step: &'static Step, window: &mut Window, cx: &mut Context<Self>) {
        let folders = self.folders.clone();
        let make = step.make;
        let made = cx.background_spawn(async move {
            let items = make(&folders)?;
            Ok::<_, io::Error>(items.iter().map(|path| source(path)).collect::<Vec<_>>())
        });
        let to = self.folders.to.clone();
        cx.spawn_in(window, async move |this, cx| {
            let made = made.await;
            this.update_in(cx, |demo, window, cx| {
                demo.trouble = None;
                match made {
                    Ok(items) => act(step.act, items, &to, window, cx),
                    Err(error) => demo.trouble = Some(format!("{}: {error}", step.name).into()),
                }
                demo.read(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn click(&mut self, index: usize, add: bool, cx: &mut Context<Self>) {
        if !add {
            self.selected.clear();
        }
        let Some(item) = self.entries.get(index) else {
            return;
        };
        let name = item.entry.name.clone();
        if !self.selected.remove(&name) {
            self.selected.insert(name);
        }
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let words = crate::operations(cx);
        let rows: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let selected = self.selected.contains(&item.entry.name);
                let name = item.entry.name.display().into_owned();
                let size = match (&words, item.entry.kind.is_container()) {
                    (Some(words), false) => words.read(cx).words.size(item.entry.size),
                    _ => String::new(),
                };
                let cut = crate::is_cut(&item.location, cx);
                div()
                    .control(format!("demo.row:{index}"), Role::ListItem, name.clone())
                    .aria_selected(selected)
                    .flex()
                    .items_center()
                    .gap(metrics::SPACE_S)
                    .h(theme.sizes.row_height)
                    .px(metrics::SPACE_S)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .when(selected, |row| row.bg(colors.bex_selection_fill))
                    .when(cut, |row| row.opacity(0.5))
                    .child(Icon::new(if item.entry.kind.is_container() {
                        IconName::Folder
                    } else {
                        IconName::Copy
                    }))
                    .child(div().flex_1().min_w_0().child(Label::new(name)))
                    .child(
                        div()
                            .text_color(colors.text_fill_color_secondary)
                            .child(size),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |demo, event: &gpui::MouseDownEvent, _, cx| {
                            demo.click(index, event.modifiers.control, cx);
                        }),
                    )
            })
            .collect();
        div()
            .control("demo.list", Role::List, "Files")
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus)
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("demo.rows")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pr(metrics::SCROLLBAR_LANE)
                    .type_list(&theme.fonts)
                    .children(rows),
            )
            .child(Scrollbar::vertical("demo.scrollbar", &self.scroll))
    }
}

/// Everything about an item that the engine and the dialogs like to know.
fn item(path: &Path) -> Option<SelectedItem> {
    let source = source(path);
    Some(SelectedItem {
        location: source.at,
        entry: source.entry?,
    })
}

fn source(path: &Path) -> Source {
    let at = location(path);
    let entry = fs::symlink_metadata(path).ok().and_then(|found| {
        let name = path.file_name()?.to_string_lossy();
        let mut entry = if found.is_dir() {
            Entry::folder(&*name)
        } else {
            Entry::file(&*name, found.len())
        };
        let modified = found.modified().ok()?;
        let since = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        entry.modified = bex_core::Time::from_unix(since.as_secs() as i64, since.subsec_nanos());
        Some(entry)
    });
    Source { at, entry }
}

fn location(path: &Path) -> Location {
    Location::parse(&path.to_string_lossy()).unwrap_or(Location::Home)
}

fn act(act: Act, items: Vec<Source>, to: &Path, window: &mut Window, cx: &mut App) {
    let into = location(to);
    match act {
        Act::Copy => {
            crate::copy(items, into, window, cx);
        }
        Act::CopyTwice => {
            for name in TWICE {
                crate::copy(items.clone(), location(&to.join(name)), window, cx);
            }
        }
        Act::CopyToSmallDisk => match Location::parse(SMALL_DISK) {
            Ok(small) => {
                crate::copy(items, small, window, cx);
            }
            Err(error) => log::warn!("{SMALL_DISK}: {error:?}"),
        },
        Act::Move => {
            crate::move_to(items, into, window, cx);
        }
        Act::Recycle => crate::delete(items, Deletion::ToRecycleBin, window, cx),
        Act::Delete => crate::delete(items, Deletion::Permanent, window, cx),
        Act::Rename => {
            for item in items {
                let name = text::name(&item.at).replace(".txt", ".md");
                crate::rename(item, NameRef::new(&name).to_name(), window, cx);
            }
        }
        Act::Nothing => {}
    }
}

impl TabItem for Demo {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, _: &App) -> SharedString {
        "Operations demo".into()
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Copy.into()
    }

    fn location(&self, _: &App) -> Option<Location> {
        Some(location(&self.shown))
    }

    fn selection(&self, _: &App) -> TabSelection {
        let items: Vec<_> = self
            .entries
            .iter()
            .filter(|item| self.selected.contains(&item.entry.name))
            .cloned()
            .collect();
        TabSelection::new(items.last().cloned(), true, items.len(), move || {
            items.clone()
        })
    }

    fn command_bar(&self, _: &App) -> CommandBarLayout {
        CommandBarLayout {
            items: vec![
                BarItem::labelled("files.new_folder"),
                BarItem::Divider,
                BarItem::icon("files.cut"),
                BarItem::icon("files.copy"),
                BarItem::icon("files.paste"),
                BarItem::icon("files.rename"),
                BarItem::icon("files.delete"),
                BarItem::Divider,
                BarItem::labelled("files.undo"),
                BarItem::labelled("files.redo"),
            ],
            ..CommandBarLayout::default()
        }
    }

    fn status(&self, _: &App) -> Vec<StatusText> {
        let count = |count: usize| match count {
            1 => "1 item".to_owned(),
            count => format!("{count} items"),
        };
        let mut texts = vec![StatusText {
            id: "count".into(),
            text: count(self.entries.len()).into(),
        }];
        if !self.selected.is_empty() {
            texts.push(StatusText {
                id: "selection".into(),
                text: format!("{} selected", count(self.selected.len())).into(),
            });
        }
        texts
    }
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let mut stops = self.buttons.iter();
        let mut groups = Vec::new();
        for (name, steps) in GROUPS {
            let buttons: Vec<_> = steps
                .iter()
                .zip(&mut stops)
                .map(|(step, stop)| {
                    Button::new(format!("demo.{}", step.id), step.name)
                        .disabled(self.resetting)
                        .track_focus(stop)
                        .on_press(cx.listener(move |demo, _, window, cx| {
                            demo.press(step, window, cx);
                        }))
                })
                .collect();
            groups.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_S)
                    .child(div().type_body_strong(&theme.fonts).child(*name))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(metrics::SPACE_S)
                            .children(buttons),
                    ),
            );
        }
        let from = self.folders.from.clone();
        let to = self.folders.to.clone();
        let shows_from = self.shown == from;
        let mut stop = || stops.next().cloned().unwrap_or_else(|| cx.focus_handle());
        let bar = [
            Button::new("demo.from", "from")
                .accent(shows_from)
                .track_focus(&stop())
                .on_press(cx.listener(move |demo, _, _, cx| demo.show(from.clone(), cx))),
            Button::new("demo.to", "to")
                .accent(!shows_from)
                .track_focus(&stop())
                .on_press(cx.listener(move |demo, _, _, cx| demo.show(to.clone(), cx))),
            Button::new("demo.refresh", "Read again")
                .track_focus(&stop())
                .on_press(cx.listener(|demo, _, _, cx| demo.read(cx))),
            Button::new("demo.reset", "Start over")
                .track_focus(&stop())
                .disabled(self.resetting)
                .on_press(cx.listener(|demo, _, _, cx| demo.reset(cx))),
        ];
        div()
            .size_full()
            .flex()
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .id("demo.buttons")
                    .w(BUTTONS_WIDTH)
                    .flex_none()
                    .h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_L)
                    .p(metrics::SPACE_L)
                    .children(groups)
                    .when_some(self.trouble.clone(), |column, trouble| {
                        column.child(
                            div()
                                .control("demo.trouble", Role::Label, trouble.clone())
                                .type_body(&theme.fonts)
                                .text_color(colors.system_fill_color_critical)
                                .child(trouble),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_S)
                    .p(metrics::SPACE_L)
                    .border_l_1()
                    .border_color(colors.divider_stroke_color_default)
                    .child(div().flex().gap(metrics::SPACE_S).children(bar))
                    .child(self.render_list(cx)),
            )
    }
}
