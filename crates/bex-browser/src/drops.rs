//! Dragging files out of the list, and dropping files on folders, breadcrumbs, tabs and the navigation pane.
//!
//! One way for all of it, also from one Bex tab to another: Windows drags, and tells the window under the pointer.
//! What it says is handed to GPUI as its own kind of file drag, so that elements find out by themselves whether the
//! pointer is on them. They only leave a note here, and the answer for Windows is made from that note.

use std::{cell::RefCell, rc::Rc, time::Duration};

use bex_core::{Location, dir::Slot, path::LocalPath};
use bex_ops::{OnConflict, Request};
use bex_platform::{
    Drag, DragItem, DragState, DropAnswer, DropEffects, DropEvent, Registration,
    default_drop_effect,
};
use bex_ui::ActiveTheme as _;
use bex_workbench::{
    DropPart, DropTarget, NavGap, PathTaker, TabItem as _, Workbench, nav_gap, path_taker,
    register_drop_targets,
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Div, DragMoveEvent, Entity, EntityId,
    ExternalPaths, FileDropEvent, Global, InteractiveElement as _, PlatformInput, Stateful,
    Styled as _, Task, WeakEntity, Window, point, px,
};

use crate::{commands::owner_of, elsewhere, pins, shared::Shared, tab::FilesTab, work::Then};

/// Resting on a tab for so long brings it to the front.
const REST_ON_TAB: Duration = Duration::from_millis(500);

/// The drag that is over one of the windows. There is one pointer, so there is at most one.
#[derive(Default)]
struct Dragging {
    paths: Rc<[LocalPath]>,
    /// What comes from S3 has no path. It can go to every place that Bex shows, and to no other program.
    ours: Rc<[Location]>,
    allowed: DropEffects,
    over: Option<Over>,
    /// The pointer is on something that wants only the paths: a terminal.
    taker: Option<PathTaker>,
    /// What is known about the place under the pointer, because thousands of files can be dragged.
    checked: Option<Checked>,
    /// The pointer is between two pinned folders, and what is dragged can be pinned there.
    pin: Option<NavGap>,
    /// Whether everything that is dragged is a folder. Only asked when the pointer gets to such a place.
    folders: Option<Folders>,
    /// The tab the pointer rests on, until it comes to the front.
    rest: Option<(EntityId, Task<()>)>,
}

impl Global for Dragging {}

/// What the disk says about what is dragged.
enum Folders {
    Asking { _answer: Task<()> },
    Known(bool),
}

/// What of S3 is being dragged out of a list, until Windows says that the drag is over.
#[derive(Default)]
struct Outgoing(Rc<RefCell<Rc<[Location]>>>);

impl Global for Outgoing {}

/// What the pointer is on.
struct Over {
    into: Location,
    /// The list, if it is one, and the folder in it.
    list: Option<(WeakEntity<FilesTab>, Option<Slot>)>,
}

struct Checked {
    into: LocalPath,
    /// One of the files is this folder, or contains it.
    inside_itself: bool,
    /// All of them are in it already.
    there: bool,
}

/// The windows that take files.
#[derive(Default)]
struct Windows(Vec<(AnyWindowHandle, Registration)>);

impl Global for Windows {}

pub(crate) fn register(cx: &mut App) {
    cx.set_global(Dragging::default());
    cx.set_global(Outgoing::default());
    cx.set_global(Windows::default());
    cx.observe_new::<Workbench>(|_, window, cx| {
        if let Some(window) = window {
            // The window is still being made.
            window.defer(cx, take_files);
        }
    })
    .detach();
    register_drop_targets(accept, cx);
}

/// Makes a window take files, in place of GPUI, which knows only "copy" and no keys.
fn take_files(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let app = cx.to_async();
    let last = RefCell::new(DropAnswer::NO);
    let drops = Shared::of(cx).services.platform.drag_drop.accept_drops(
        owner_of(window),
        Box::new(move |event| {
            // Windows can ask in the middle of an update. Then what was true a moment ago has to do.
            let answer = app
                .clone()
                .update_window(handle, |_, window, cx| dragged(event, window, cx));
            if let Ok(answer) = answer {
                *last.borrow_mut() = answer;
            }
            last.borrow().clone()
        }),
    );
    match drops {
        Ok(registration) => {
            let open = cx.windows();
            let windows = &mut cx.global_mut::<Windows>().0;
            windows.retain(|(window, _)| open.contains(window));
            windows.push((handle, registration));
        }
        Err(error) => log::debug!("this window takes no files: {error}"),
    }
}

/// Something happened to a drag over a window.
pub(crate) fn dragged(event: DropEvent, window: &mut Window, cx: &mut App) -> DropAnswer {
    let scale = window.scale_factor();
    let at = |state: DragState| point(px(state.x as f32 / scale), px(state.y as f32 / scale));
    match event {
        DropEvent::Enter {
            paths,
            allowed,
            state,
        } => {
            let files = ExternalPaths(paths.iter().map(LocalPath::to_path_buf).collect());
            let ours = match paths.is_empty() {
                true => cx.global::<Outgoing>().0.borrow().clone(),
                false => Rc::default(),
            };
            *cx.global_mut::<Dragging>() = Dragging {
                paths: paths.into(),
                ours,
                allowed,
                ..Dragging::default()
            };
            let event = FileDropEvent::Entered {
                position: at(state),
                paths: files,
            };
            look(event, state, window, cx).0
        }
        DropEvent::Over(state) => {
            let position = at(state);
            look(FileDropEvent::Pending { position }, state, window, cx).0
        }
        DropEvent::Leave => {
            over(window, cx);
            DropAnswer::NO
        }
        DropEvent::Drop(state) => {
            let position = at(state);
            let (answer, into) = look(FileDropEvent::Pending { position }, state, window, cx);
            let tab = cx.global::<Dragging>().over.as_ref().and_then(|over| {
                let (tab, _) = over.list.as_ref()?;
                tab.upgrade()
            });
            let taker = cx.global_mut::<Dragging>().taker.take();
            let pin = cx.global_mut::<Dragging>().pin.take();
            let Dragging { paths, ours, .. } = over(window, cx);
            if let Some(taker) = taker {
                (taker.take)(&paths, window, cx);
            } else if let Some(gap) = pin {
                pins::place(&dragged_places(&paths, &ours), gap.before.as_ref(), cx);
            } else if let Some(into) = into.filter(|_| !answer.effect.is_empty()) {
                let paths = paths.iter().cloned().map(Location::Local);
                let from = ours.iter().cloned().chain(paths).collect();
                put(from, into, answer.effect, tab, window, cx);
            }
            answer
        }
    }
}

/// Lets the elements say what the pointer is on, and answers with what a drop would do there.
fn look(
    event: FileDropEvent,
    state: DragState,
    window: &mut Window,
    cx: &mut App,
) -> (DropAnswer, Option<Location>) {
    cx.global_mut::<Dragging>().over = None;
    path_taker(cx);
    nav_gap(cx);
    window.dispatch_event(PlatformInput::FileDrop(event), cx);
    let taker = path_taker(cx);
    if let Some(gap) = nav_gap(cx) {
        let answer = look_at_gap(cx);
        let takes = !answer.effect.is_empty();
        gap.show(takes, cx);
        let dragging = cx.global_mut::<Dragging>();
        // The row under the pointer has said that it takes them, too.
        (dragging.over, dragging.taker) = (None, None);
        dragging.pin = takes.then_some(gap);
        return (answer, None);
    }
    let dragging = cx.global_mut::<Dragging>();
    dragging.pin = None;
    let takes = |taker: &PathTaker| match taker.moves {
        true => dragging.allowed.contains(DropEffects::MOVE) && can_be_recycled(&dragging.paths),
        // Always "copy": after that no program deletes its files.
        false => dragging.allowed.contains(DropEffects::COPY) && !dragging.paths.is_empty(),
    };
    dragging.taker = taker.filter(|taker| dragging.over.is_none() && takes(taker));
    if let Some(taker) = &dragging.taker {
        let answer = match taker.moves {
            true => DropAnswer::new(DropEffects::MOVE, "Move to %1", taker.tag.as_str()),
            false => DropAnswer::new(DropEffects::COPY, taker.tag.as_str(), ""),
        };
        return (answer, None);
    }
    if let (Some(Over { into, .. }), [_, ..]) = (&dragging.over, &*dragging.ours) {
        let answer = look_from_s3(&dragging.ours, into);
        return (answer, Some(into.clone()));
    }
    let into = match &dragging.over {
        Some(Over { into, .. }) if elsewhere::takes_files(into) => {
            if !dragging.allowed.contains(DropEffects::COPY) || dragging.paths.is_empty() {
                return (DropAnswer::NO, None);
            }
            let answer = DropAnswer::new(DropEffects::COPY, "Upload to %1", into.title());
            return (answer, Some(into.clone()));
        }
        Some(Over {
            into: Location::Local(into),
            ..
        }) if !into.is_server() => into.clone(),
        _ => return (DropAnswer::NO, None),
    };
    let Some(first) = dragging.paths.first() else {
        return (DropAnswer::NO, None);
    };
    let same_volume = first.root().is_same(&into.root());
    // Dragged from anywhere: a whole drive or share can be copied, and never moved.
    let mut allowed = dragging.allowed;
    if dragging.paths.iter().any(LocalPath::is_root) {
        allowed.remove(DropEffects::MOVE);
    }
    let checked = match &dragging.checked {
        Some(checked) if checked.into == into => checked,
        _ => {
            let inside = |path: &LocalPath| into.is_same(path) || into.is_inside(path);
            let there = |path: &LocalPath| path.parent().is_some_and(|at| at.is_same(&into));
            dragging.checked.insert(Checked {
                inside_itself: dragging.paths.iter().any(inside),
                there: dragging.paths.iter().all(there),
                into: into.clone(),
            })
        }
    };
    let effect = default_drop_effect(state, same_volume, allowed);
    let name = || into.name_or_root().display().into_owned();
    let answer = if checked.inside_itself {
        DropAnswer::new(DropEffects::empty(), "Can't move here", "")
    } else if effect == DropEffects::MOVE && !checked.there {
        DropAnswer::new(effect, "Move to %1", name())
    } else if effect == DropEffects::COPY {
        DropAnswer::new(effect, "Copy to %1", name())
    } else {
        DropAnswer::NO
    };
    (answer, Some(Location::Local(into)))
}

/// Not a whole drive, and not what is in the Recycle Bin already. One drag comes from one folder.
fn can_be_recycled(paths: &[LocalPath]) -> bool {
    let is_in_bin = |path: &LocalPath| {
        let mut above = std::iter::successors(path.parent(), LocalPath::parent);
        above.any(|folder| {
            let name = folder.file_name();
            name.is_some_and(|name| name.display().eq_ignore_ascii_case("$Recycle.Bin"))
        })
    };
    paths
        .first()
        .is_some_and(|path| !path.is_root() && !is_in_bin(path))
}

fn dragged_places(paths: &[LocalPath], ours: &[Location]) -> Vec<Location> {
    let paths = paths.iter().cloned().map(Location::Local);
    ours.iter().cloned().chain(paths).collect()
}

/// What dropping something between two pinned folders does: folders are pinned there, and nothing else is taken. Nothing
/// happens to the folders, so it is a link for the program they come from, or a copy where it allows no link. Never a move:
/// after that it might delete them.
fn look_at_gap(cx: &mut App) -> DropAnswer {
    let dragging = cx.global::<Dragging>();
    let effects = [DropEffects::LINK, DropEffects::COPY];
    let effect = effects
        .into_iter()
        .find(|effect| dragging.allowed.contains(*effect));
    let Some(effect) = effect else {
        return DropAnswer::NO;
    };
    let places = dragged_places(&dragging.paths, &dragging.ours);
    match &dragging.folders {
        Some(Folders::Known(true)) => {}
        // Windows asks again and again, also while the pointer rests.
        Some(_) => return DropAnswer::NO,
        None => return ask_for_folders(places, cx),
    }
    let name = match &places[..] {
        [] => return DropAnswer::NO,
        [folder] => Shared::of(cx).places.read(cx).title(folder).to_string(),
        folders => format!("{} folders", folders.len()),
    };
    DropAnswer::new(effect, "Pin %1", name)
}

/// Finds out on a worker whether all of these are folders. Until then nothing can be dropped.
fn ask_for_folders(places: Vec<Location>, cx: &mut App) -> DropAnswer {
    let backends = Shared::of(cx).services.backends.clone();
    let looked = cx.background_spawn(async move {
        places.iter().all(|at| match at {
            Location::S3 { key, .. } => key.is_empty() || key.ends_with('/'),
            Location::Local(path) if path.is_server() => false,
            Location::Local(path) if path.is_root() => true,
            _ => backends
                .for_location(at)
                .and_then(|disk| disk.stat(at))
                .is_ok_and(|entry| entry.kind.is_container()),
        })
    });
    let answer = cx.spawn(async move |cx| {
        let all = looked.await;
        // The drag is still the same: this task goes with it.
        cx.update(|cx| cx.global_mut::<Dragging>().folders = Some(Folders::Known(all)));
    });
    cx.global_mut::<Dragging>().folders = Some(Folders::Asking { _answer: answer });
    DropAnswer::NO
}

/// What dropping things from S3 does: a copy, wherever that is.
fn look_from_s3(ours: &[Location], into: &Location) -> DropAnswer {
    let (text, name) = match into {
        Location::Local(path) if !path.is_server() => {
            ("Download to %1", path.name_or_root().display().into_owned())
        }
        at if elsewhere::takes_files(at) => ("Copy to %1", at.title()),
        _ => return DropAnswer::NO,
    };
    // A folder has everything in it whose name starts with its own.
    let is_inside = |folder: &Location| match (folder, into) {
        (
            Location::S3 { conn, bucket, key },
            Location::S3 {
                conn: to_conn,
                bucket: to_bucket,
                key: to,
            },
        ) => (conn, bucket) == (to_conn, to_bucket) && key.ends_with('/') && to.starts_with(&**key),
        _ => false,
    };
    if ours.iter().any(is_inside) {
        return DropAnswer::new(DropEffects::empty(), "Can't copy here", "");
    }
    let there = |at: &Location| at.parent().is_some_and(|folder| folder.is_same(into));
    if ours.iter().all(there) {
        return DropAnswer::NO;
    }
    DropAnswer::new(DropEffects::COPY, text, name)
}

/// The drag has gone. Returns what was dragged.
fn over(window: &mut Window, cx: &mut App) -> Dragging {
    let dragging = std::mem::take(cx.global_mut::<Dragging>());
    window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Exited), cx);
    dragging
}

/// Starts copying or moving what was dropped.
fn put(
    from: Vec<Location>,
    into: Location,
    effect: DropEffects,
    tab: Option<Entity<FilesTab>>,
    window: &mut Window,
    cx: &mut App,
) {
    let request = if effect == DropEffects::MOVE {
        Request::move_to(from, into)
    } else {
        Request::copy(from, into)
    }
    .on_conflict(OnConflict::Ask);
    // The job is followed by a tab, for its questions and what they are about. Any one of this window will do.
    let handle = window.window_handle();
    let tab = tab.or_else(|| {
        let tabs = Shared::tabs(cx);
        tabs.into_iter().find(|tab| tab.read(cx).window == handle)
    });
    match tab {
        Some(tab) => tab.update(cx, |tab, cx| tab.start(request, Then::Select, window, cx)),
        None => _ = Shared::of(cx).services.ops.start(request),
    }
}

/// Lets files be dropped on a tab, a breadcrumb or a row of the navigation pane.
fn accept(
    element: Stateful<Div>,
    target: DropTarget,
    workbench: &WeakEntity<Workbench>,
) -> Stateful<Div> {
    let DropTarget { location, part } = target;
    let takes = matches!(location, Location::Local(_)) || elsewhere::takes_files(&location);
    if !takes && !matches!(part, DropPart::Tab(_)) {
        return element;
    }
    let workbench = workbench.clone();
    let element = element.on_drag_move(
        move |event: &DragMoveEvent<ExternalPaths>, window, cx: &mut App| {
            if !event.bounds.contains(&event.event.position) {
                return;
            }
            cx.global_mut::<Dragging>().over = Some(Over {
                into: location.clone(),
                list: None,
            });
            if let DropPart::Tab(tab) = part {
                rest_on(tab, &workbench, window, cx);
            }
        },
    );
    if !takes {
        return element;
    }
    element.drag_over::<ExternalPaths>(|style, _, _, cx| {
        // Close to its edge the pointer is between two pinned folders, and this one gets nothing.
        match cx.global::<Dragging>().over {
            Some(_) => style.bg(cx.theme().colors.bex_selection_fill_hover),
            None => style,
        }
    })
}

/// Brings the tab to the front that the pointer stays on, to drop something in the list behind it.
fn rest_on(tab: EntityId, workbench: &WeakEntity<Workbench>, window: &mut Window, cx: &mut App) {
    let known = cx.global::<Dragging>().rest.as_ref();
    if known.is_some_and(|(known, _)| *known == tab) {
        return;
    }
    let workbench = workbench.clone();
    let wait = window.spawn(cx, async move |cx| {
        cx.background_executor().timer(REST_ON_TAB).await;
        cx.update(|window, cx| {
            let on = &cx.global::<Dragging>().over;
            // It has gone on to the list or out of the window.
            if on.as_ref().is_none_or(|over| over.list.is_some()) {
                return;
            }
            workbench
                .update(cx, |workbench, cx| {
                    let index = workbench.tabs().position(|t| t.entity_id() == tab);
                    if let Some(index) = index {
                        workbench.activate_tab(index, window, cx);
                    }
                })
                .ok();
        })
        .ok();
    });
    cx.global_mut::<Dragging>().rest = Some((tab, wait));
}

impl FilesTab {
    /// Files are dragged over the list.
    pub(crate) fn dragged_over(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = event.event.position;
        if !event.bounds.contains(&at) {
            return;
        }
        self.scroll_at_edge(at);
        let folder = self.row_at(at).and_then(|row| {
            let snapshot = &self.ready()?.snapshot;
            let item = snapshot.row(row)?;
            let into = snapshot.location_of(item.slot)?;
            // Dropping on one of the dragged folders does nothing, but it is what the pointer is on.
            let takes = matches!(into, Location::Local(_)) || elsewhere::takes_files(&into);
            (item.kind.is_container() && takes).then_some((into, item.slot))
        });
        let this = cx.weak_entity();
        let (into, slot) = match folder {
            Some((into, slot)) => (into, Some(slot)),
            None => (self.place().clone(), None),
        };
        let dragging = cx.global_mut::<Dragging>();
        dragging.over = Some(Over {
            into,
            list: Some((this, slot)),
        });
        dragging.rest = None;
    }

    /// The folder in this list that files would be dropped in.
    pub(crate) fn drop_row(&self, cx: &Context<Self>) -> Option<Slot> {
        let over = cx.try_global::<Dragging>()?.over.as_ref()?;
        let (tab, slot) = over.list.as_ref()?;
        slot.filter(|_| tab.entity_id() == cx.entity_id())
    }

    /// Hands the selected files to Windows, which drags them from here on.
    pub(crate) fn drag_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The button comes up in Windows' hands, not in ours.
        self.pointer = crate::mouse::Pointer::default();
        cx.notify();
        let ours = self.chosen_elsewhere(cx);
        if !ours.is_empty() {
            return drag_ours(ours, window, cx);
        }
        if let Location::Archive { .. } = self.place() {
            // Not the folders: they would need a report of what is missing from them.
            let files = self.selection(cx).items().into_iter();
            let files = files.filter(|item| !item.entry.kind.is_container());
            let files = files.map(|item| item.location).collect();
            return self.drag_from_archive(files, window, cx);
        }
        let Some(listing) = self.ready() else {
            return;
        };
        let Some(folder) = listing.location().local() else {
            return;
        };
        let items: Vec<DragItem> = listing
            .selection
            .selected_rows(&listing.snapshot)
            .filter_map(|item| DragItem::new(item.folder.local().unwrap_or(folder), &item))
            .collect();
        if items.is_empty() {
            return;
        }
        // Shares stay where they are, also when another program is what they are dropped on.
        let allowed = match self.changeable() {
            Some(_) => DropEffects::all(),
            None => DropEffects::COPY | DropEffects::LINK,
        };
        let drag = Drag {
            items,
            allowed,
            image: None,
            right_button: false,
        };
        let done = Box::new(|result| {
            did_not_work(result);
        });
        let service = Shared::of(cx).services.platform.drag_drop.clone();
        if let Err(error) = service.start_drag(owner_of(window), drag, done) {
            log::warn!("cannot drag files: {error}");
        }
    }
}

#[cfg(test)]
pub(crate) fn set_outgoing(ours: Vec<Location>, cx: &App) {
    *cx.global::<Outgoing>().0.borrow_mut() = ours.into();
}

/// Notes why a drag failed. That the button came up before it started is no failure.
fn did_not_work(result: bex_core::error::Result<DropEffects>) {
    if let Err(error) = result
        && !error.is_cancelled()
    {
        log::warn!("the drag did not work: {error}");
    }
}

/// Drags things of S3. Other programs see that there is a drag, and nothing in it they could take.
fn drag_ours(ours: Vec<Location>, window: &Window, cx: &App) {
    let outgoing = cx.global::<Outgoing>().0.clone();
    *outgoing.borrow_mut() = ours.into();
    let drag = Drag {
        items: Vec::new(),
        allowed: DropEffects::COPY,
        image: None,
        right_button: false,
    };
    let dragged = outgoing.clone();
    let done = Box::new(move |result| {
        *dragged.borrow_mut() = Rc::default();
        did_not_work(result);
    });
    let service = Shared::of(cx).services.platform.drag_drop.clone();
    if let Err(error) = service.start_drag(owner_of(window), drag, done) {
        *outgoing.borrow_mut() = Rc::default();
        log::warn!("cannot drag from S3: {error}");
    }
}
