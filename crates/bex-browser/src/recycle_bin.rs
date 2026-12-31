//! The way to the Recycle Bin: its row in the navigation pane, its menu, and files that are dropped on it. What is in it
//! is shown by File Explorer.

use std::rc::Rc;

use bex_core::{Location, error::ErrorKind, path::LocalPath};
use bex_ops::Request;
use bex_ui::IconName;
use bex_workbench::{
    AppSettings, Command, Destination, Dialog, DialogAnswer, MenuEntry, MenuItem, NavNode,
    NavSection, OpenIn, PathTaker, Workbench, register_action, register_address_words,
    register_command, register_nav_section, show_dialog,
};
use gpui::{App, AppContext as _, Context, Entity, SharedString, Task, Window, actions};

use crate::{
    commands::owner_of,
    network::{answer_of, ask, why},
    places::Places,
    shared::Shared,
    words,
    work::Then,
};

const NAME: &str = "Recycle Bin";
const CANNOT_OPEN: &str = "Can't open the Recycle Bin";

actions!(
    recycle_bin,
    [
        /// Opens it in File Explorer.
        OpenRecycleBin,
    ]
);

pub(crate) fn register(cx: &mut App) {
    register_action(|_: &OpenRecycleBin, _, window, cx| open(window, cx), cx);
    register_command(
        Command::new("recycle_bin.open", "Open Recycle Bin", OpenRecycleBin).icon(IconName::Delete),
        cx,
    );
    register_address_words(
        |text, _, cx| {
            let is_it = text.eq_ignore_ascii_case(NAME);
            is_it.then(|| {
                let asked = ask(cx, |shell, reply| shell.open_recycle_bin(reply));
                cx.spawn(async move |_| match answer_of(asked).await {
                    Ok(()) => Ok(Destination::Elsewhere),
                    Err(error) => Err(format!("{CANNOT_OPEN}. {}", why(&error)).into()),
                })
            })
        },
        cx,
    );
    let places = Shared::of(cx).places.clone();
    let row = cx.new(|cx| {
        cx.observe(&places, |_, _, cx| cx.notify()).detach();
        Row { places }
    });
    // Between Home and Pinned.
    register_nav_section(50, row, cx);
}

/// A section that is one row, as Home is: it stands above the pinned folders and can't be moved or unpinned.
struct Row {
    places: Entity<Places>,
}

impl NavSection for Row {
    fn nodes(&self, cx: &App) -> Vec<NavNode> {
        let icon = self.places.read(cx).recycle_bin().source();
        let mut node = NavNode::new("nav.recyclebin", NAME, icon);
        node.description = Some("Opens in File Explorer".into());
        node.takes_paths = Some(PathTaker {
            tag: NAME.into(),
            moves: true,
            take: Rc::new(recycle),
        });
        vec![node]
    }

    fn set_expanded(&mut self, _: &SharedString, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    fn activate(
        &mut self,
        _: &SharedString,
        _: OpenIn,
        _: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open(window, cx);
    }

    fn menu(
        &mut self,
        _: &SharedString,
        _: &Entity<Workbench>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<MenuEntry> {
        vec![
            MenuItem::new("open", "Open").on_choose(open).into(),
            // Whether there is something in it would have to be asked before the menu opens.
            MenuItem::new("emptyrecyclebin", "Empty Recycle Bin")
                .icon(IconName::Delete)
                .on_choose(empty)
                .into(),
        ]
    }
}

fn open(window: &mut Window, cx: &mut App) {
    let asked = ask(cx, |shell, reply| shell.open_recycle_bin(reply));
    let opened: Task<()> = window.spawn(cx, async move |cx| {
        if let Err(error) = answer_of(asked).await {
            cx.update(|window, cx| failed(CANNOT_OPEN, &error, window, cx))
                .ok();
        }
    });
    opened.detach();
}

/// Windows asks before it deletes anything.
fn empty(window: &mut Window, cx: &mut App) {
    let owner = owner_of(window);
    let asked = ask(cx, |shell, reply| shell.empty_recycle_bin(owner, reply));
    let emptied: Task<()> = window.spawn(cx, async move |cx| {
        let answer = answer_of(asked).await;
        cx.update(|window, cx| match answer {
            Ok(()) => crate::shared::measure_drives(cx),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let work = Shared::of(cx).work.clone();
                work.update(cx, |work, cx| {
                    work.tell("The Recycle Bin is empty already.".into(), cx);
                });
            }
            Err(error) => failed("Can't empty the Recycle Bin", &error, window, cx),
        })
        .ok();
    });
    emptied.detach();
}

fn failed(title: &'static str, error: &bex_core::Error, window: &mut Window, cx: &mut App) {
    if error.is_cancelled() {
        return;
    }
    log::warn!("{title}: {error}");
    let dialog = Dialog::new("recyclebin", title, "Close")
        .message(why(error))
        .without_cancel();
    show_dialog(dialog, window, cx);
}

/// What Delete does, for files that were dropped here. Where there is no Recycle Bin the engine asks whether to delete
/// for good.
fn recycle(paths: &[LocalPath], window: &mut Window, cx: &mut App) {
    let items: Vec<Location> = paths.iter().cloned().map(Location::Local).collect();
    if !AppSettings::get(cx).confirm_recycle {
        return recycle_now(items, window, cx);
    }
    let name = match paths {
        [] => return,
        [first, ..] => first.name_or_root().display().into_owned(),
    };
    let (title, button) = words::recycle_question(&name, items.len());
    let dialog = Dialog::new("delete", title, button).on_answer(move |answer, window, cx| {
        if answer == DialogAnswer::Primary {
            recycle_now(items, window, cx);
        }
    });
    show_dialog(dialog, window, cx);
}

fn recycle_now(items: Vec<Location>, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let mut tabs = Shared::tabs(cx);
    tabs.retain(|tab| tab.read(cx).window == handle);
    // Dragged out of a list, they are what is selected there, and the list goes on at the next item.
    let from = tabs.iter().find(|tab| {
        let selected = tab.read(cx).sources(cx);
        selected.len() == items.len() && selected.iter().zip(&items).all(|(a, b)| a.at.is_same(b))
    });
    if let Some(tab) = from.cloned() {
        return tab.update(cx, |tab, cx| {
            let items = tab.sources(cx);
            tab.delete_now(items, false, window, cx);
        });
    }
    let request = Request::recycle(items);
    match tabs.first() {
        // It is followed by a tab, for its questions. Any one of this window will do.
        Some(tab) => tab
            .clone()
            .update(cx, |tab, cx| tab.start(request, Then::Select, window, cx)),
        None => _ = Shared::of(cx).services.ops.start(request),
    }
}
