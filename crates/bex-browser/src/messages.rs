//! What the list says when it has no rows to show, and the texts of the status bar (ux-spec.md, sections 19 and 20).

use bex_core::{
    Location,
    dir::LoadState,
    error::{Error, ErrorKind, Reason},
    path::LocalPath,
};
use bex_platform::KnownFolder;
use bex_ui::{ActiveTheme as _, Button, ControlExt as _, TypeExt as _, metrics};
use bex_workbench::AppSettings;
use gpui::{
    AnyElement, App, ClipboardItem, Context, IntoElement, ParentElement as _, Role, SharedString,
    Styled as _, Window, div,
};

use crate::{
    elsewhere,
    listing::Listing,
    places::{Places, drive_of},
    shared::Shared,
    tab::{FilesTab, Slow},
    words,
};

/// What a button below a message does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    TryAgain,
    Stop,
    ShowHidden,
    GoToDownloads,
    GoHome,
    CopyDetails,
    SearchSubfolders,
    SignIn,
    EnterPassword,
    /// A button of [`crate::elsewhere::Trouble`], with its number.
    Elsewhere(SharedString, usize),
}

impl Answer {
    fn text(&self) -> SharedString {
        let text = match self {
            Self::TryAgain => "Try again",
            Self::Stop => "Stop",
            Self::ShowHidden => "Show hidden items",
            Self::GoToDownloads => "Go to Downloads",
            Self::GoHome => "Go home",
            Self::CopyDetails => "Copy details",
            Self::SearchSubfolders => "Search subfolders",
            Self::SignIn => "Sign in",
            Self::EnterPassword => "Enter password\u{2026}",
            Self::Elsewhere(name, _) => return name.clone(),
        };
        text.into()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Message {
    pub text: String,
    pub more: Option<String>,
    pub answers: Vec<Answer>,
}

impl Message {
    fn new(text: impl Into<String>, answers: &[Answer]) -> Self {
        Self {
            text: text.into(),
            more: None,
            answers: answers.to_vec(),
        }
    }
}

/// What to say instead of rows. `None` while there are rows, or while they may still come.
pub(crate) fn message(
    listing: &Listing,
    slow: Slow,
    search: Option<&str>,
    cx: &App,
) -> Option<Message> {
    if let Some(message) = crate::network::needs_sign_in(listing, cx) {
        return Some(message);
    }
    let snapshot = &listing.snapshot;
    match snapshot.state() {
        LoadState::Failed(error) => {
            let at = listing.location();
            let theirs = elsewhere::of(at, cx).and_then(|e| e.trouble(error, at, cx));
            let places = Shared::of(cx).places.read(cx);
            return Some(theirs.map_or_else(|| failed(at, error, places), their_words));
        }
        LoadState::Loading
            if snapshot.is_empty() && slow == Slow::Text && listing.tally.is_some() =>
        {
            let what = listing.location().title();
            return Some(Message::new(
                format!("Still searching “{what}”\u{2026}"),
                &[Answer::Stop],
            ));
        }
        // The rows from before have gone, and nothing else has come so far.
        LoadState::Loading if snapshot.is_empty() && listing.tally.is_some() => {
            let what = listing.location().title();
            return Some(Message::new(format!("Searching “{what}”\u{2026}"), &[]));
        }
        LoadState::Loading if snapshot.is_empty() && slow == Slow::Text => {
            let what = waits_for(listing.location());
            return Some(Message::new(
                format!("Still waiting for {what}\u{2026}"),
                &[Answer::Stop],
            ));
        }
        LoadState::Loading => return None,
        LoadState::Stopped if snapshot.is_empty() && listing.tally.is_some() => {
            return Some(Message::new("The search was stopped.", &[Answer::TryAgain]));
        }
        LoadState::Stopped if snapshot.is_empty() => {
            return Some(Message::new("Loading was stopped.", &[Answer::TryAgain]));
        }
        _ => {}
    }
    if !snapshot.is_empty() {
        return None;
    }
    if let Some(search) = search {
        return Some(crate::search::nothing_found(listing, search));
    }
    Some(match snapshot.hidden() {
        0 if listing.nothing_there => Message {
            more: Some("Check the address. What you upload here makes the folder.".into()),
            ..Message::new(
                format!("There's nothing in S3 at “{}”.", listing.location().title()),
                &[],
            )
        },
        0 => Message::new("This folder is empty.", &[]),
        1 => Message::new("This folder has 1 hidden item.", &[Answer::ShowHidden]),
        hidden => Message::new(
            format!("This folder has {hidden} hidden items."),
            &[Answer::ShowHidden],
        ),
    })
}

fn their_words(trouble: elsewhere::Trouble) -> Message {
    let buttons = trouble.buttons.into_iter().enumerate();
    let answers: Vec<_> = buttons
        .map(|(index, name)| Answer::Elsewhere(name, index))
        .collect();
    Message::new(trouble.text, &answers)
}

/// The server, the drive or the folder that takes so long.
pub(crate) fn waits_for(location: &Location) -> String {
    match location.local() {
        Some(path) => match path.server() {
            Some(server) => format!(r"\\{}", server.display()),
            None => path.root().display().into_owned(),
        },
        None => location.title(),
    }
}

/// Whether an error is about the share a place is on, and not about a folder in it that was moved or deleted.
fn is_share_gone(location: &Location, error: &Error) -> bool {
    /// `ERROR_DEV_NOT_EXIST` and `ERROR_BAD_NET_NAME`: the server is there, and doesn't share this any more.
    const NOT_SHARED: [Option<u32>; 2] = [Some(55), Some(67)];
    NOT_SHARED.contains(&error.code())
        // Nobody moves or renames a whole share where we could see it.
        || error.kind() == ErrorKind::NotFound && location.local().is_some_and(LocalPath::is_root)
}

/// `\\server\share`.
fn share_of(location: &Location) -> String {
    let path = location.local().map(LocalPath::root);
    path.map_or_else(
        || location.title(),
        |root| root.display().trim_end_matches('\\').to_owned(),
    )
}

pub(crate) fn failed(location: &Location, error: &Error, places: &Places) -> Message {
    // A drive that is not there explains it, whatever Windows says about the folder.
    let drive = drive_of(location);
    if let Some(name) = drive.as_ref().and_then(|root| places.name_of_removed(root)) {
        return Message::new(format!("{name} was removed."), &[Answer::GoHome]);
    }
    let name = places.title(location);
    let on_share = drive.as_ref().is_some_and(|root| places.is_network(root));
    let drive = drive.map_or(name.clone(), |root| places.title(&Location::Local(root)));
    let on_server = location.local().is_some_and(|path| path.is_unc());
    if let Location::Archive { file, .. } = location {
        let archive = places.title(file);
        if crate::locked::is_locked(location, error) {
            return Message::new(
                format!("\u{201C}{archive}\u{201D} is protected."),
                &[Answer::EnterPassword],
            );
        }
        // One of those with another extension: it would have gone to Windows otherwise.
        if let (ErrorKind::Unsupported, Some(kind @ ("RAR" | "CAB"))) = (error.kind(), error.text())
        {
            return Message::new(format!("Bex can't open {kind} archives."), &[]);
        }
        if bex_archive::is_damaged(error) {
            return Message::new(
                format!("\u{201C}{archive}\u{201D} is damaged or is not an archive."),
                &[Answer::TryAgain],
            );
        }
    }
    let share_gone = (on_server || on_share) && is_share_gone(location, error);
    match (error.kind(), error.reason()) {
        (_, Some(Reason::NoDisk)) => {
            Message::new(format!("There's no disk in {drive}."), &[Answer::TryAgain])
        }
        (_, Some(Reason::Locked)) => {
            Message::new(format!("{drive} is locked."), &[Answer::TryAgain])
        }
        (_, Some(Reason::Damaged)) => Message::new(
            "Windows can't read this folder. The drive may be damaged.",
            &[Answer::TryAgain],
        ),
        (_, Some(Reason::NeedsPassword | Reason::WrongPassword)) => Message::new(
            format!("\u{201C}{name}\u{201D} is locked with a password."),
            &[],
        ),
        (kind, None) if on_share && (kind == ErrorKind::Offline || share_gone) => Message {
            more: Some("Check the network or VPN.".into()),
            ..Message::new(
                format!("Can't reach {drive}."),
                &[Answer::TryAgain, Answer::GoHome],
            )
        },
        // The server answers, so it is the share that is named.
        (_, None) if share_gone => Message {
            more: Some("Check the network or VPN.".into()),
            ..Message::new(
                format!("Can't reach {}.", share_of(location)),
                &[Answer::TryAgain],
            )
        },
        (ErrorKind::NotFound, _) => Message {
            more: Some("It may have been moved, renamed or deleted.".into()),
            ..Message::new(
                format!("\u{201C}{name}\u{201D} isn't here any more."),
                &[Answer::GoToDownloads, Answer::TryAgain],
            )
        },
        (ErrorKind::AccessDenied, _) => Message::new(
            "You don't have permission to open this folder.",
            &[Answer::TryAgain],
        ),
        (ErrorKind::Offline, _) if on_server => Message {
            more: Some("Check the network or VPN.".into()),
            ..Message::new(
                format!("Can't reach {}.", waits_for(location)),
                &[Answer::TryAgain],
            )
        },
        (ErrorKind::Offline, _) => Message::new(
            format!("Can't reach {name}."),
            &[Answer::TryAgain, Answer::GoHome],
        ),
        (ErrorKind::Auth, _) => Message::new(
            format!("{} needs a user name and password.", waits_for(location)),
            &[Answer::TryAgain],
        ),
        _ => Message {
            more: words::system(error),
            ..Message::new(
                "Something went wrong opening this folder.",
                &[Answer::TryAgain, Answer::CopyDetails],
            )
        },
    }
}

/// Everything that is known, for somebody who can do something with it. Not for a message: it has our own word for the
/// kind of error in it.
pub(crate) fn details(error: &Error) -> String {
    error.to_string()
}

impl FilesTab {
    pub(crate) fn render_message(&self, message: Message, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let spoken: SharedString = match &message.more {
            Some(more) => format!("{} {more}", message.text).into(),
            None => message.text.clone().into(),
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(metrics::SPACE_XL)
            .gap(metrics::SPACE_XS)
            .type_body(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .control("files.message", Role::Label, spoken)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(metrics::SPACE_XS)
                    .child(
                        div()
                            .text_center()
                            .child(bex_ui::Sentence::new(message.text)),
                    )
                    .children(message.more.map(|more| {
                        div()
                            .text_center()
                            .text_color(colors.text_fill_color_secondary)
                            .child(more)
                    })),
            )
            .children((!message.answers.is_empty()).then(|| {
                div()
                    .mt(metrics::SPACE_M)
                    .flex()
                    // A button of another crate can have the name of a server on it.
                    .flex_wrap()
                    .justify_center()
                    .gap(metrics::SPACE_S)
                    .children(
                        message
                            .answers
                            .into_iter()
                            .enumerate()
                            .map(|(index, answer)| {
                                let text = answer.text();
                                let press =
                                    cx.listener(move |tab, _: &bex_ui::Press, window, cx| {
                                        // The button may be gone soon, and the keyboard with it.
                                        window.focus(&tab.focus_handle, cx);
                                        tab.answer_message(answer.clone(), window, cx);
                                    });
                                let button =
                                    Button::new(format!("files.message.action:{index}"), text);
                                match self.message_stops.get(index) {
                                    Some(stop) => button.track_focus(stop),
                                    None => button,
                                }
                                .on_press(press)
                            }),
                    )
            }))
            .into_any_element()
    }

    pub(crate) fn answer_message(
        &mut self,
        answer: Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Answer::Elsewhere(name, button) => {
                let at = self.place().clone();
                let (Some(elsewhere), Some(error)) = (elsewhere::of(&at, cx), self.failure())
                else {
                    return;
                };
                let tab = cx.weak_entity();
                // A dialog looks at the current tab, which is being changed right now.
                window.defer(cx, move |window, cx| {
                    let answered = elsewhere.answer(button, &name, &error, &at, window, cx);
                    tab.update(cx, |tab, cx| {
                        if answered {
                            // It can have something else to say now.
                            cx.notify();
                        } else {
                            tab.try_again(cx);
                        }
                    })
                    .ok();
                });
            }
            Answer::TryAgain => self.try_again(cx),
            Answer::SearchSubfolders => {
                self.scope = bex_workbench::SearchScope::Subfolders;
                self.search_again(false, cx);
            }
            Answer::SignIn => self.sign_in(window, cx),
            Answer::EnterPassword => self.ask_password(None, false, window, cx),
            Answer::Stop => _ = self.stop_loading(cx),
            Answer::ShowHidden => {
                AppSettings::update(cx, |settings| settings.show_hidden = true);
            }
            Answer::GoToDownloads => {
                let places = Shared::of(cx).places.read(cx);
                let downloads = places.known(KnownFolder::Downloads).cloned();
                self.go(downloads.map_or(Location::Home, Location::Local), None, cx);
            }
            Answer::GoHome => self.go(Location::Home, None, cx),
            Answer::CopyDetails => {
                if let Some(listing) = &self.listing
                    && let LoadState::Failed(error) = listing.snapshot.state()
                {
                    let text = format!("{}\n{}", listing.location(), details(error));
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        ClipboardItem::new_string(text),
                    );
                }
            }
        }
    }
}

/// "26 items, 2 hidden" and "3 items selected, 1.86 GB".
pub(crate) fn status(listing: &Listing, searching: bool, cx: &App) -> Vec<SharedString> {
    let format = &Shared::of(cx).services.platform.format;
    let snapshot = &listing.snapshot;
    let items = |count: usize| match count {
        1 => "1 item".to_owned(),
        count => format!("{} items", format.number(count as u64)),
    };
    let mut count = if searching {
        match snapshot.len() {
            1 => "1 result".to_owned(),
            results => format!("{} results", format.number(results as u64)),
        }
    } else {
        items(snapshot.len())
    };
    match snapshot.state() {
        LoadState::Failed(_) => return Vec::new(),
        LoadState::Loading if searching => count.push_str(", searching\u{2026}"),
        _ if crate::search::is_full(listing) => count = format!("First {count}"),
        LoadState::Loading if snapshot.is_empty() => return Vec::new(),
        LoadState::Loading => count.push_str(", loading\u{2026}"),
        LoadState::Partial => count = format!("First {count}, more when you scroll"),
        _ if snapshot.hidden() > 0 && !searching => {
            count = format!(
                "{count}, {} hidden",
                format.number(snapshot.hidden() as u64)
            );
        }
        _ => {}
    }
    let mut texts = vec![count.into()];
    if !listing.selection.is_empty() {
        let summary = listing.selection.summary(snapshot);
        let selected = summary.files + summary.folders;
        let mut text = format!("{} selected", items(selected));
        // Folders that nobody has counted say nothing about a size, unless files add up to something.
        if summary.files > 0 || (summary.complete && summary.bytes > 0) {
            text = format!("{text}, {}", format.size(summary.bytes));
            if !summary.complete {
                text.push('+');
            }
        }
        texts.push(text.into());
    }
    texts
}
