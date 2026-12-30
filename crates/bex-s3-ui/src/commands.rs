//! The commands that only S3 has.

use std::time::Duration;

use bex_core::{
    Kind, Location,
    job::Cancel,
    location::{ConnId, Scheme},
};
use bex_s3::Action;
use bex_settings::SignIn;
use bex_ui::{ActiveTheme as _, ControlExt as _, IconName, TypeExt as _};
use bex_workbench::{
    AppSettings, Availability, Command, CommandScope, Dialog, DialogAnswer, MenuEntry, MenuItem,
    MenuItemKind, StatusItem, StatusSide, Workbench, register_action, register_command,
    register_status_item, show_dialog,
};
use gpui::{
    App, AppContext as _, ClipboardItem, ClipboardKind, Context, Entity, Global, IntoElement,
    Render, Role, SharedString, Styled as _, Task, Window, actions, div,
    prelude::FluentBuilder as _,
};

use crate::{
    add_location, edit_location, properties, remove_location, servers,
    state::{on_thread, places},
    trouble,
};

actions!(
    s3,
    [
        /// Opens "Add S3 location".
        AddLocation,
        /// Opens the settings of the location the tab shows.
        EditLocation,
        /// Asks, and then forgets the location the tab shows.
        RemoveLocation,
        /// Puts the address of what is selected on the clipboard, or of the folder: `https://server/bucket/key`.
        CopyAddress,
        /// Puts a link on the clipboard that works for an hour.
        CopyLinkForHour,
        /// The same for a day.
        CopyLinkForDay,
        /// The same for a week, the longest that S3 allows.
        CopyLinkForWeek,
        /// Shows what S3 knows about the selected object, or the folder.
        ShowProperties,
    ]
);

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long the status bar says what was copied.
const NOTE_STAYS: Duration = Duration::from_secs(8);

pub(crate) fn init(cx: &mut App) {
    let note = cx.new(|_| Note::default());
    cx.set_global(Notes(note));
    register_status_item(
        StatusItem {
            side: StatusSide::Left,
            order: 50,
            create: std::rc::Rc::new(|_, _, cx| cx.new(NoteView::new).into()),
        },
        cx,
    );

    let in_s3 = |scope: &CommandScope, cx: &App| is_s3(scope.location(cx).as_ref());
    let one_object = |scope: &CommandScope, cx: &App| one_object(scope, cx);
    for command in [
        Command::new("s3.add_location", "Add S3 location", AddLocation)
            .icon(IconName::Cloud)
            .enabled(|_, cx| AppSettings::get(cx).show_s3),
        Command::new("s3.edit_location", "Edit S3 location", EditLocation)
            .icon(IconName::Rename)
            .enabled(in_s3),
        Command::new("s3.remove_location", "Remove S3 location", RemoveLocation)
            .icon(IconName::Delete)
            .enabled(in_s3),
        Command::new("s3.copy_uri", "Copy S3 URI", CopyAddress)
            .icon(IconName::Link)
            .enabled(has_address),
        Command::new("s3.link_hour", "Copy link for 1 hour", CopyLinkForHour)
            .icon(IconName::Share)
            .enabled(one_object),
        Command::new("s3.link_day", "Copy link for 1 day", CopyLinkForDay)
            .icon(IconName::Share)
            .enabled(one_object),
        Command::new("s3.link_week", "Copy link for 7 days", CopyLinkForWeek)
            .icon(IconName::Share)
            .enabled(one_object),
        Command::new("s3.properties", "S3 properties", ShowProperties)
            .icon(IconName::Info)
            .enabled(|scope, cx| scope.selection(cx).count <= 1 && has_address(scope, cx)),
    ] {
        register_command(command, cx);
    }

    register_action(
        |_: &AddLocation, _, window, cx| add_location(window, cx),
        cx,
    );
    register_action(
        |_: &EditLocation, workbench, window, cx| {
            if let Some(conn) = current_location(workbench, window, cx) {
                edit_location(&conn, window, cx);
            }
        },
        cx,
    );
    register_action(
        |_: &RemoveLocation, workbench, window, cx| {
            if let Some(conn) = current_location(workbench, window, cx) {
                remove_location(&conn, window, cx);
            }
        },
        cx,
    );
    register_action(
        |_: &CopyAddress, workbench, window, cx| {
            let targets = targets(workbench, window, cx);
            copy_addresses(&targets, cx);
        },
        cx,
    );
    register_action(
        |_: &CopyLinkForHour, workbench, window, cx| link(HOUR, workbench, window, cx),
        cx,
    );
    register_action(
        |_: &CopyLinkForDay, workbench, window, cx| link(DAY, workbench, window, cx),
        cx,
    );
    register_action(
        |_: &CopyLinkForWeek, workbench, window, cx| link(WEEK, workbench, window, cx),
        cx,
    );
    register_action(
        |_: &ShowProperties, workbench, window, cx| {
            if let [location] = &*targets(workbench, window, cx) {
                properties::show(location, window, cx);
            }
        },
        cx,
    );
}

fn is_s3(location: Option<&Location>) -> bool {
    location.is_some_and(|location| location.scheme() == Scheme::S3)
}

/// Runs while drawing: looks at one item at most.
fn has_address(scope: &CommandScope, cx: &App) -> bool {
    let selection = scope.selection(cx);
    let at = match selection.focused.filter(|_| selection.count > 0) {
        Some(item) => Some(item.location),
        None => scope.location(cx),
    };
    // The list of buckets of an account has no address of its own.
    matches!(at, Some(Location::S3 { bucket, .. }) if !bucket.is_empty())
}

/// Links are for objects. A folder in S3 is only a part of a name.
fn one_object(scope: &CommandScope, cx: &App) -> Availability {
    let Some(at) = scope.location(cx).filter(|at| is_s3(Some(at))) else {
        return Availability::Disabled;
    };
    let is_public = |c: &bex_settings::Connection| c.sign_in == SignIn::None;
    if places(cx)
        .read(cx)
        .connection_of(&at)
        .as_ref()
        .is_some_and(is_public)
    {
        let why = "A link needs a sign-in, and this location has none.";
        return Availability::DisabledBecause(why.into());
    }
    let selection = scope.selection(cx);
    let is_object = selection
        .focused
        .is_some_and(|item| item.entry.kind == Kind::File);
    match selection.count {
        1 if is_object => Availability::Enabled,
        _ => Availability::DisabledBecause("Select one object. Folders have no links.".into()),
    }
}

/// The selected items, or the folder if nothing is selected. Only those in S3.
fn targets(workbench: &Entity<Workbench>, window: &Window, cx: &App) -> Vec<Location> {
    let scope = workbench.read(cx).command_scope(window, cx);
    let selected = scope.selection(cx).items();
    let mut all: Vec<Location> = selected.into_iter().map(|item| item.location).collect();
    if all.is_empty() {
        all.extend(scope.location(cx));
    }
    all.retain(|location| is_s3(Some(location)));
    all
}

fn current_location(workbench: &Entity<Workbench>, window: &Window, cx: &App) -> Option<ConnId> {
    let at = workbench.read(cx).command_scope(window, cx).location(cx)?;
    let connection = places(cx).read(cx).connection_of(&at)?;
    Some(connection.conn_id())
}

fn link(time: Duration, workbench: &Entity<Workbench>, window: &mut Window, cx: &mut App) {
    if let [location] = &*targets(workbench, window, cx) {
        copy_link(location, time, window, cx);
    }
}

/// Puts addresses on the clipboard, one to a line: `https://server/bucket/key`. They name the server, so that the address bar
/// finds it again. They are no links: whoever opens one has to sign in. See [`copy_link`].
pub fn copy_addresses(locations: &[Location], cx: &mut App) {
    let addresses = {
        let places = places(cx).read(cx);
        let resolved = locations.iter().map(|location| places.s3.resolve(location));
        servers::addresses(resolved, &places.connections())
    };
    if !addresses.is_empty() {
        cx.write_clipboard(
            ClipboardKind::Standard,
            ClipboardItem::new_string(addresses.join("\r\n")),
        );
        let text = match addresses.len() {
            1 => "Copied the S3 URI".into(),
            count => format!("Copied {count} S3 URIs"),
        };
        note(text, cx);
    }
}

/// Puts a link to an object on the clipboard. Whoever has it can read the object without signing in, until it expires:
/// after `time`, 7 days at most. It is made on this PC.
pub fn copy_link(location: &Location, time: Duration, window: &mut Window, cx: &mut App) {
    let places = places(cx).read(cx);
    let (s3, format) = (places.s3.clone(), places.format.clone());
    let at = location.clone();
    let making = on_thread(move || s3.place(&at)?.share_link(&at, time, &Cancel::new()));
    let at = location.clone();
    window
        .spawn(cx, async move |cx| {
            let made = making.await;
            cx.update(|window, cx| match made {
                Ok(link) => {
                    cx.write_clipboard(
                        ClipboardKind::Standard,
                        ClipboardItem::new_string(link.url),
                    );
                    let end = format.date_time(link.expires);
                    note(format!("Copied a link that works until {end}"), cx);
                }
                Err(error) => {
                    log::warn!("can't make a link: {error}");
                    let text = trouble(&error, &at, Action::Read, cx)
                        .map_or_else(|| error.to_string().into(), |trouble| trouble.text);
                    let dialog = Dialog::new("s3link", "Can't make a link", "Close")
                        .message(text)
                        .without_cancel();
                    show_dialog(dialog, window, cx);
                }
            })
            .ok();
        })
        .detach();
}

/// The entries that only things in S3 have, for the menu of a list: "Copy S3 URI", "Copy link" and "Properties". Empty
/// when the tab is somewhere else.
pub fn menu_entries(scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
    if !is_s3(scope.location(cx).as_ref()) {
        return Vec::new();
    }
    let mut entries: Vec<MenuEntry> = Vec::new();
    entries.extend(MenuItem::command("s3.copy_uri", scope, cx).map(MenuEntry::from));
    let is_object = {
        let selection = scope.selection(cx);
        selection.count == 1
            && selection
                .focused
                .is_some_and(|item| item.entry.kind == Kind::File)
    };
    if is_object {
        let choice = |id: &str, name: &'static str| {
            let command = MenuItem::command(id, scope, cx)?;
            let disabled = !Command::find(id, cx)?.is_enabled(scope, cx);
            let action = Command::find(id, cx)?.action().boxed_clone();
            let item = MenuItem::new(command.id().trim_start_matches("menu.").to_owned(), name)
                .disabled(disabled)
                .on_choose(move |window, cx| Workbench::run(&*action, window, cx));
            Some(MenuEntry::from(item))
        };
        let times = [
            choice("s3.link_hour", "1 hour"),
            choice("s3.link_day", "1 day"),
            choice("s3.link_week", "7 days"),
        ];
        entries.push(
            MenuItem::new("copylink", "Copy link")
                .icon(IconName::Share)
                .kind(MenuItemKind::Submenu(times.into_iter().flatten().collect()))
                .into(),
        );
    }
    entries.push(MenuEntry::Separator);
    if let Some(command) = Command::find("s3.properties", cx) {
        let action = command.action().boxed_clone();
        entries.push(
            MenuItem::new("properties", "Properties")
                .icon(IconName::Info)
                .shortcut(command.shortcut())
                .disabled(!command.is_enabled(scope, cx))
                .on_choose(move |window, cx| Workbench::run(&*action, window, cx))
                .into(),
        );
    }
    entries
}

/// Asks, and then forgets a location.
pub(crate) fn ask_to_remove(conn: &ConnId, window: &mut Window, cx: &mut App) {
    let places = places(cx);
    let Some(connection) = places.read(cx).connections().get(conn).cloned() else {
        return;
    };
    let title = format!("Remove \u{201C}{}\u{201D} from Bex?", connection.name);
    let conn = conn.clone();
    let dialog = Dialog::new("s3remove", title, "Remove")
        .message("The bucket and its files stay as they are.")
        .on_answer(move |answer, _, cx| {
            if answer == DialogAnswer::Primary {
                places.update(cx, |places, cx| places.remove(conn, cx));
            }
        });
    show_dialog(dialog, window, cx);
}

/// The last thing that happened where nobody would see it: something is on the clipboard now.
#[derive(Default)]
struct Note {
    text: Option<SharedString>,
    leaves: Option<Task<()>>,
}

struct Notes(Entity<Note>);
impl Global for Notes {}

pub(crate) fn note(text: impl Into<SharedString>, cx: &mut App) {
    let note = cx.global::<Notes>().0.clone();
    note.update(cx, |note, cx| {
        note.text = Some(text.into());
        note.leaves = Some(cx.spawn(async move |note, cx| {
            cx.background_executor().timer(NOTE_STAYS).await;
            note.update(cx, |note, cx| {
                note.text = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    });
}

struct NoteView(Entity<Note>);

impl NoteView {
    fn new(cx: &mut Context<Self>) -> Self {
        let note = cx.global::<Notes>().0.clone();
        cx.observe(&note, |_, _, cx| cx.notify()).detach();
        Self(note)
    }
}

impl Render for NoteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div().when_some(self.0.read(cx).text.clone(), |view, text| {
            use gpui::ParentElement as _;
            view.child(
                div()
                    .control("status.s3", Role::Status, text.clone())
                    .type_list(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(bex_ui::name_from_left(text)),
            )
        })
    }
}
