//! Shares and network drives: signing in, mapping and disconnecting them, and places that can't be reached at the moment.

use std::{ops::ControlFlow, sync::Arc, time::Duration};

use bex_core::{
    Location, Name,
    backend::Backend,
    dir::{LoadState, Notice},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    path::LocalPath,
};
use bex_platform::{DriveKind, Registration, Reply, WatchEvent};
use bex_ui::IconName;
use bex_workbench::{
    Command, Dialog, DialogAnswer, MenuEntry, MenuItem, TabEvent, register_action,
    register_command, show_dialog,
};
use futures::{
    StreamExt as _,
    channel::{
        mpsc::{self, UnboundedSender},
        oneshot,
    },
    future::{Either, select},
};
use gpui::{App, AppContext as _, Context, SharedString, Task, Window, actions};

use crate::{
    commands::owner_of,
    listing::Listing,
    messages::{Answer, Message, waits_for},
    places::DriveInfo,
    shared::{Shared, measure_drives},
    tab::FilesTab,
    words::{self, NoBin},
};

actions!(
    network,
    [
        /// Windows' own "Map network drive".
        MapDrive,
    ]
);

/// When a place is looked for after something has changed. A network has names and servers a while after it is there.
const LOOKS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_secs(4),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

pub(crate) fn register(cx: &mut App) {
    register_action(|_: &MapDrive, _, window, cx| map_drive(window, cx), cx);
    register_command(
        Command::new("network.map_drive", "Map network drive\u{2026}", MapDrive)
            .icon(IconName::MapDrive),
        cx,
    );
}

/// Whether a place is on another computer. Asks nobody.
fn is_remote(place: &Location, cx: &App) -> bool {
    match place {
        Location::Archive { file, .. } => is_remote(file, cx),
        Location::Local(path) if path.is_unc() => true,
        Location::Local(path) => Shared::of(cx).places.read(cx).is_network(&path.root()),
        _ => false,
    }
}

/// Why the Recycle Bin can't take what is in a folder: Windows has one on fixed disks only. The engine finds out about
/// the rest, such as a file that is larger than the bin.
pub(crate) fn no_bin(folder: &Listing) -> Option<NoBin> {
    let Some(path) = folder.location().local() else {
        return Some(NoBin::S3);
    };
    let caps = folder.snapshot.caps()?;
    if path.is_unc() || (caps.remote && !caps.recycle_bin) {
        return Some(NoBin::Network);
    }
    (!caps.recycle_bin).then_some(NoBin::Drive)
}

/// What to say when another user name may open a share.
pub(crate) fn needs_sign_in(listing: &Listing, cx: &App) -> Option<Message> {
    /// This PC may not use a share without a user name.
    const GUESTS_ARE_BLOCKED: u32 = 1272;
    let (LoadState::Failed(error), place) = (listing.snapshot.state(), listing.location()) else {
        return None;
    };
    let path = place.local()?;
    let nobody = error.kind() == ErrorKind::Auth && error.reason().is_none()
        || error.code() == Some(GUESTS_ARE_BLOCKED);
    // Below the share the server knows who we are, and has said no.
    let somebody_else = error.kind() == ErrorKind::AccessDenied && path.is_root();
    if !(nobody || somebody_else) || !is_remote(place, cx) {
        return None;
    }
    let text = if nobody {
        format!("{} needs a user name and password.", waits_for(place))
    } else {
        "You don't have permission to open this folder.".into()
    };
    Some(Message {
        text,
        more: None,
        answers: vec![Answer::SignIn, Answer::TryAgain],
    })
}

/// Whether a folder can be opened. Not `stat`, which has nothing to say about a server.
fn is_there(backend: &dyn Backend, folder: &Location) -> bool {
    let mut found = false;
    let listed = backend.list(folder, &Cancel::new(), &mut |_| {
        found = true;
        ControlFlow::Break(())
    });
    found || listed.is_ok()
}

/// The nearest folder above a missing one that is there, and what is missing in it.
pub(crate) fn nearest_above(
    backend: &dyn Backend,
    missing: &Location,
) -> Option<(LocalPath, Name)> {
    let mut missing = missing.clone();
    loop {
        let above = missing.parent()?;
        let path = above.local()?.clone();
        if is_there(backend, &above) {
            return Some((path, missing.file_name()?));
        }
        missing = above;
    }
}

/// Whether a watched folder may have something of this name now.
pub(crate) fn may_have(event: &WatchEvent, name: &Name) -> bool {
    match event {
        WatchEvent::Changed(notices) => notices.iter().any(|notice| match notice {
            Notice::Added(new) | Notice::Modified(new) | Notice::Renamed { to: new, .. } => {
                new.as_ref().eq_ignore_case(name.as_ref())
            }
            Notice::Removed(_) => false,
            Notice::Rescan => true,
        }),
        // One further up has to be watched.
        WatchEvent::Gone => true,
    }
}

/// A place that is looked for until it is there.
pub(crate) struct Sought {
    place: Location,
    look: UnboundedSender<()>,
    _network: Option<Registration>,
    _task: Task<()>,
}

impl FilesTab {
    /// After every attempt to show a place: starts to look for one that isn't there, and stops when it is. The message
    /// stays on the screen meanwhile, since a server that is gone takes half a minute to say so.
    pub(crate) fn seek(&mut self, cx: &mut Context<Self>) {
        let Some(listing) = self
            .listing
            .as_ref()
            .filter(|listing| listing.is_finished())
        else {
            return;
        };
        let place = listing.location();
        let missing = place.local().is_some()
            && matches!(listing.snapshot.state(), LoadState::Failed(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Offline | ErrorKind::Auth));
        if !missing {
            self.sought = None;
            return;
        }
        if matches!(&self.sought, Some(sought) if sought.place.is_same(place)) {
            return;
        }
        let place = place.clone();
        measure_drives(cx); // the space of a drive that is gone is not free any more
        let (look, mut looks) = mpsc::unbounded();
        let remote = is_remote(&place, cx);
        let network = remote.then(|| {
            let look = look.clone();
            let changed = Arc::new(move || _ = look.unbounded_send(()));
            let places = &Shared::of(cx).services.platform.places;
            places
                .on_network_changed(changed)
                .inspect_err(|error| log::debug!("the network is not followed: {error}"))
                .ok()
        });
        let backends = Shared::of(cx).services.backends.clone();
        let watcher = Shared::of(cx).services.platform.watcher.clone();
        let (at, asks) = (place.clone(), look.clone());
        let task = cx.spawn(async move |this, cx| {
            // Whoever makes a folder on this PC again is seen in the folder above it. On a network, a folder that is
            // watched is an open file, and the drive can't be disconnected.
            let mut above: Option<(LocalPath, Option<Registration>)> = None;
            let mut waits = LOOKS[..usize::from(!remote)].iter();
            loop {
                let again = match waits.next() {
                    Some(&wait) => {
                        let timer = cx.background_executor().timer(wait);
                        match select(timer, looks.next()).await {
                            Either::Left(_) => false,
                            Either::Right((Some(()), _)) => true,
                            Either::Right((None, _)) => return,
                        }
                    }
                    None => match looks.next().await {
                        Some(()) => true,
                        None => return,
                    },
                };
                if again {
                    waits = LOOKS.iter();
                    continue;
                }
                let (backends, place) = (backends.clone(), at.clone());
                let looking = cx.background_spawn(async move {
                    let backend = backends.for_location(&place)?;
                    let there = is_there(&*backend, &place);
                    let above = (!there && !remote).then(|| nearest_above(&*backend, &place));
                    Ok::<_, Error>((there, above.flatten()))
                });
                match looking.await {
                    Ok((true, _)) => {
                        waits = [].iter();
                        this.update(cx, |tab, cx| tab.is_back(&at, cx)).ok();
                    }
                    Ok((false, Some((folder, missing))))
                        if !matches!(&above, Some((known, _)) if known.is_same(&folder)) =>
                    {
                        let asks = asks.clone();
                        let on_event = move |event| {
                            if may_have(&event, &missing) {
                                asks.unbounded_send(()).ok();
                            }
                        };
                        let watch = watcher
                            .watch(&folder, Box::new(on_event))
                            .inspect_err(|error| log::debug!("nobody watches for it: {error}"))
                            .ok();
                        above = Some((folder, watch));
                        // It may have come between the look and the watch.
                        waits = LOOKS[..1].iter();
                    }
                    _ => {}
                }
            }
        });
        self.sought = Some(Sought {
            place,
            look,
            _network: network.flatten(),
            _task: task,
        });
    }

    /// Something has happened after which a place that wasn't there may be: the tab or the window came to the front,
    /// or somebody signed in.
    pub(crate) fn seek_again(&self) {
        if let Some(sought) = &self.sought {
            sought.look.unbounded_send(()).ok();
        }
    }

    fn is_back(&mut self, place: &Location, cx: &mut Context<Self>) {
        let failed = self.listing.as_ref().is_some_and(|listing| {
            listing.location().is_same(place)
                && matches!(listing.snapshot.state(), LoadState::Failed(_))
        });
        if failed {
            self.try_again(cx);
        }
    }

    /// "Sign in": Windows asks for the user name and the password in its own window.
    pub(crate) fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.place().clone();
        let Some(path) = place.local().cloned() else {
            return;
        };
        let owner = owner_of(window);
        let server = waits_for(&place);
        let asked = ask(cx, |shell, reply| shell.sign_in(owner, path, reply));
        cx.spawn_in(window, async move |tab, cx| {
            let answer = answer_of(asked).await;
            tab.update_in(cx, |tab, window, cx| match answer {
                Ok(()) => {
                    if tab.place().is_same(&place) {
                        tab.try_again(cx);
                    }
                    let this = cx.entity();
                    for other in Shared::tabs(cx) {
                        if other != this {
                            other.read(cx).seek_again();
                        }
                    }
                }
                Err(error) => say(format!("Can't connect to {server}"), &error, window, cx),
            })
            .ok();
        })
        .detach();
    }
}

type Shell = dyn bex_platform::Shell;

/// Asks Windows something that may show a window. The answer takes as long as the person does.
fn ask(cx: &App, question: impl FnOnce(&Shell, Reply<()>)) -> oneshot::Receiver<Result<()>> {
    let (reply, answer) = oneshot::channel();
    let shell = &Shared::of(cx).services.platform.shell;
    question(&**shell, Box::new(move |result| _ = reply.send(result)));
    answer
}

async fn answer_of(asked: oneshot::Receiver<Result<()>>) -> Result<()> {
    asked.await.unwrap_or_else(|_| Err(Error::unsupported()))
}

/// Says why something didn't work. Not when the person has changed their mind.
fn say(title: String, error: &Error, window: &mut Window, cx: &mut App) {
    if error.is_cancelled() {
        return;
    }
    log::warn!("{title}: {error}");
    let dialog = Dialog::new("network", title, "Close")
        .message(why(error))
        .without_cancel();
    show_dialog(dialog, window, cx);
}

/// Why something with a server didn't work, in Windows' words where they help.
pub(crate) fn why(error: &Error) -> String {
    /// `ERROR_SESSION_CREDENTIAL_CONFLICT`. Windows' own text names nothing that a person could look for.
    const OTHER_USER: u32 = 1219;
    if error.code() == Some(OTHER_USER) {
        return "This PC is already connected to that server with another user name, and Windows allows only one at a time. Disconnect the network drives of that server and try again. If there are none, sign out of Windows first."
            .into();
    }
    match words::system(error) {
        Some(text) => format!("Windows says: {text}"),
        None => "Windows doesn't say why.".into(),
    }
}

/// "Map network drive…". The new drive shows up by itself, as any other does.
fn map_drive(window: &mut Window, cx: &mut App) {
    let owner = owner_of(window);
    let asked = ask(cx, |shell, reply| shell.map_drive(owner, reply));
    window
        .spawn(cx, async move |cx| {
            let answer = answer_of(asked).await;
            cx.update(|window, cx| match answer {
                Ok(()) => {
                    for tab in Shared::tabs(cx) {
                        tab.read(cx).seek_again();
                    }
                }
                Err(error) => say("Can't map a network drive".into(), &error, window, cx),
            })
            .ok();
        })
        .detach();
}

pub(crate) fn map_drive_entry() -> MenuEntry {
    MenuItem::new("mapnetworkdrive", "Map network drive\u{2026}")
        .icon(IconName::MapDrive)
        .on_choose(map_drive)
        .into()
}

/// "Disconnect", for a drive that is a share.
pub(crate) fn disconnect_entry(place: &Location, drives: &[DriveInfo]) -> Option<MenuEntry> {
    let drive = drives.iter().find(|drive| drive.location.is_same(place))?;
    if drive.drive.kind != DriveKind::Network {
        return None;
    }
    let (place, name) = (drive.location.clone(), drive.name.clone());
    let entry = MenuItem::new("disconnect", "Disconnect")
        .icon(IconName::Disconnect)
        .on_choose(move |window, cx| {
            disconnect(place.clone(), name.clone(), false, window, cx);
        });
    Some(entry.into())
}

/// Takes a drive letter away. `anyway`: also when files on it are open.
fn disconnect(
    drive: Location,
    name: SharedString,
    anyway: bool,
    window: &mut Window,
    cx: &mut App,
) {
    /// `ERROR_OPEN_FILES` and `ERROR_DEVICE_IN_USE`.
    const IN_USE: [Option<u32>; 2] = [Some(2401), Some(2404)];
    /// The preview closes its file on another thread. Only what is open after this is somebody else's.
    const LETTING_GO: [Duration; 3] = [
        Duration::from_millis(200),
        Duration::from_millis(400),
        Duration::from_millis(800),
    ];
    let Some(root) = drive.local().cloned() else {
        return;
    };
    // A folder that is watched is an open file for Windows.
    let on_it = {
        let root = root.clone();
        move |tab: &FilesTab| {
            let place = tab.place().local();
            place.is_some_and(|place| place.is_inside(&root))
        }
    };
    for tab in Shared::tabs(cx) {
        tab.update(cx, |tab, cx| {
            let row_height = tab.row_height;
            if on_it(tab)
                && let Some(listing) = &mut tab.listing
            {
                listing.stop_watching();
                listing.stale = true;
                // So is a file in the preview. It is selected again if the drive stays.
                listing.put_selection_away(row_height);
                cx.emit(TabEvent::Selection);
            }
        });
    }
    window
        .spawn(cx, async move |cx| {
            let mut waits = LETTING_GO.iter();
            let answer = loop {
                let asked = cx.update(|_, cx| {
                    let root = root.clone();
                    ask(cx, |shell, reply| shell.disconnect(root, anyway, reply))
                });
                let answer = match asked {
                    Ok(asked) => answer_of(asked).await,
                    Err(_) => return, // the window is gone
                };
                match (&answer, waits.next()) {
                    (Err(error), Some(&wait)) if !anyway && IN_USE.contains(&error.code()) => {
                        cx.background_executor().timer(wait).await;
                    }
                    _ => break answer,
                }
            };
            cx.update(|window, cx| {
                // They say that the drive is gone, or go on as before.
                for tab in Shared::tabs(cx) {
                    tab.update(cx, |tab, cx| {
                        if on_it(tab) {
                            tab.watch_again(cx);
                        }
                    });
                }
                match answer {
                    Err(error) if !anyway && IN_USE.contains(&error.code()) => {
                        let dialog = Dialog::new(
                            "disconnect",
                            format!("Disconnect {name}?"),
                            "Disconnect anyway",
                        )
                        .message(
                            "Files on it are open. Changes in them that are not saved can be lost.",
                        )
                        .start_on_cancel()
                        .on_answer(move |answer, window, cx| {
                            if answer == DialogAnswer::Primary {
                                disconnect(drive, name, true, window, cx);
                            }
                        });
                        show_dialog(dialog, window, cx);
                    }
                    Err(error) => say(format!("Can't disconnect {name}"), &error, window, cx),
                    Ok(()) => {}
                }
            })
            .ok();
        })
        .detach();
}
