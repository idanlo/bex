//! What text in the address bar means on a real computer: paths, `..\releases`, `%TEMP%`, `~`, `shell:downloads`,
//! `file:///C:/My%20files`, `notepad notes.txt`. ux-spec.md section 5 has the table.
//!
//! Every question to a disk or a server is asked on a thread that belongs to that drive or share. A server that does not
//! answer therefore holds up its own thread and nothing else, and one more question waits behind it at the most.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use bex_core::{
    Attrs, Backends, Cancel, ConnId, Entry, Error, ErrorKind, Kind, LocalPath, Location, Name,
    Reason, Scheme,
    sort::{NaturalKeyer, SortKeyer as _},
    worker::Worker,
};
use bex_platform::{KnownFolder, Owner, Places};
use bex_ui::{IconName, IconSource};
use futures::{FutureExt as _, channel::oneshot};
use gpui::{App, AppContext as _, AsyncApp, Global, SharedString, Task};
use parking_lot::Mutex;
use serde_json::json;

use crate::{
    AddressResolver, AppState, Destination, Suggestion, TabRequest, not_found,
    register_address_resolver, registry::Registry, session,
};

/// How long Enter waits to hear whether a place exists. After that the tab goes there, and says itself that it is waiting.
/// A program is not looked for longer than this either.
const PATIENCE: Duration = Duration::from_secs(1);
/// What a guess gets at least, after the ones before it have used up the time: enough for a disk in this computer.
const LEAST_PATIENCE: Duration = Duration::from_millis(100);
/// How long a place that exists is asked for the true spelling of the folders above it, while somebody waits.
const SPELLING: Duration = Duration::from_millis(50);
/// The same beside a folder that is open already.
const SPELLING_BESIDE: Duration = Duration::from_secs(5);
/// The spelling is not told before this: the place that it is about has to be open by then.
const SPELLING_AFTER: Duration = Duration::from_millis(10);
/// How long suggestions wait for a folder before the history is shown without it. The folder follows when it is read.
const SUGGEST_AFTER: Duration = Duration::from_millis(250);
/// How long the content of a folder is good for. Every letter asks for the same folder again.
const FRESH: Duration = Duration::from_secs(10);
/// Folders that are kept: the one being typed in and the ones on the way back up.
const KEPT_FOLDERS: usize = 4;
/// Names that are kept of one folder. More than anybody reads, and a folder can have millions.
const KEPT_NAMES: usize = 20_000;
/// Folders in the list, and places from the history after them.
const FOLDERS_SHOWN: usize = 30;
const HISTORY_SHOWN: usize = 6;
/// Lines of the "Recent locations" list.
const RECENT_SHOWN: usize = 20;
/// Drives and servers that can be asked at the same time. Only ones that hang count for long.
const LANES: usize = 12;

/// Lets another crate answer for text that is neither a place on a disk nor a known name. `None` when it isn't its own.
pub(crate) type AddressWords = Rc<
    dyn Fn(&str, Option<&Location>, &mut App) -> Option<Task<Result<Destination, SharedString>>>,
>;

/// Makes real paths, names and programs work in the address bar and in the palette. Call it once, after [`crate::init`].
///
/// `backends` is asked for folders and files, `places` for Downloads, Documents and so on. Both only on other threads.
pub fn init_addresses(backends: Backends, places: Arc<dyn Places>, cx: &mut App) {
    let addresses = Addresses::new(
        backends,
        Known::new(places, |name| std::env::var(name).ok()),
        Arc::new(OfWindows),
    );
    cx.set_global(addresses.clone());
    register_address_resolver(addresses, cx);
}

impl Global for Addresses {}

/// The real [`AddressResolver`]. Clones share everything.
#[derive(Clone)]
pub(crate) struct Addresses {
    known: Arc<Known>,
    listing: Arc<Listing>,
    lookups: Arc<Lanes>,
    spelling: Arc<Lanes>,
    programs: Arc<dyn Programs>,
    backends: Backends,
    /// The folder that suggestions did not wait for, and the text it was for.
    late: Rc<RefCell<Option<(String, Typed)>>>,
}

impl Addresses {
    fn new(backends: Backends, known: Known, programs: Arc<dyn Programs>) -> Self {
        Self {
            programs,
            known: Arc::new(known),
            listing: Arc::new(Listing {
                backends: backends.clone(),
                lanes: Lanes::new("bex-complete"),
                state: Mutex::default(),
            }),
            lookups: Arc::new(Lanes::new("bex-address")),
            spelling: Arc::new(Lanes::new("bex-spelling")),
            backends,
            late: Rc::default(),
        }
    }

    /// The place that a path means, waiting about this long for a disk or a server. `None` if there is none. Several can
    /// be asked for at the same time.
    pub(crate) async fn find_place(
        &self,
        text: &str,
        base: Option<&Location>,
        patience: Duration,
        cx: &mut AsyncApp,
    ) -> Option<Destination> {
        let guessing = cx.background_spawn({
            let (known, text, base) = (self.known.clone(), text.to_owned(), base.cloned());
            async move { guesses(&text, base.as_ref(), &known, [].iter()) }
        });
        let found = self.first_of(guessing.await, patience, Spell::First, cx);
        found.await.map(|(place, _)| place)
    }

    /// The folder that Windows has named, by its whole path: a folder called `%TEMP%` or `backup.zip` is that folder.
    pub(crate) async fn find_exact(
        &self,
        path: &str,
        patience: Duration,
        cx: &mut AsyncApp,
    ) -> Option<Destination> {
        let guesses = exactly(path);
        let found = self.first_of(guesses, patience, Spell::First, cx).await;
        found.map(|(place, _)| place)
    }

    /// The first guess that exists, or that nobody can say doesn't. And whether the disk has written only the last name of
    /// the place that was asked for, so that the folders above it may be written in another way.
    async fn first_of(
        &self,
        guesses: Vec<Guess>,
        patience: Duration,
        spell: Spell,
        cx: &mut AsyncApp,
    ) -> Option<(Destination, bool)> {
        let until = cx.background_executor().now() + patience;
        // The suggestions have read the folder above it a moment ago: it is there, and it is a folder.
        if let Some(Guess { at, sure: true }) = guesses.first()
            && spell.for_place(at) == Spell::Beside
            && let Some(at) = self.listing.just_seen(at)
        {
            let place = Destination::Place {
                location: at,
                select: None,
            };
            return Some((place, true));
        }
        for Guess { at, sure } in guesses {
            let spell = spell.for_place(&at);
            // Pages always exist. For S3 the tab asks: it has the sign-in, and it can say what is wrong.
            if matches!(at.scheme(), Scheme::Page | Scheme::S3) {
                let place = Destination::Place {
                    location: at,
                    select: None,
                };
                return Some((place, false));
            }
            let answer = {
                let left = until.saturating_duration_since(cx.background_executor().now());
                let left = left.max(LEAST_PATIENCE);
                let mut timer = cx.background_executor().timer(left).fuse();
                let mut entry = self.look(&at, spell).fuse();
                futures::select_biased! {
                    entry = entry => entry.ok(),
                    _ = timer => None,
                }
            };
            match answer {
                Some(Ok((at, entry))) => return Some((found(at, entry), spell == Spell::Beside)),
                // `backup.zip\` can be a folder with that name, and the next guess says so.
                Some(Err(error))
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Unsupported)
                        || error_is_about_the_name(&error) => {}
                // Not allowed, or no answer yet. The tab shows which, and can wait and try again.
                _ if sure => {
                    let place = Destination::Place {
                        location: at,
                        select: None,
                    };
                    return Some((place, false));
                }
                _ => {}
            }
        }
        None
    }

    /// Asks what is at a place, and how the place is really written: all of it, or the last name if the rest is asked for
    /// beside.
    fn look(
        &self,
        at: &Location,
        spell: Spell,
    ) -> oneshot::Receiver<bex_core::Result<(Location, Entry)>> {
        let (answer, receiver) = oneshot::channel();
        let (backends, place) = (self.backends.clone(), at.clone());
        self.lookups.queue(at, move || {
            // Behind one that a server held up for long. Nobody waits for it any more.
            if answer.is_canceled() {
                return;
            }
            let found = backends.for_location(&place).and_then(|backend| {
                let entry = backend.stat(&place)?;
                // An archive opens as a place of its own, and nobody could tell that one later how it is written.
                let is_archive = entry.kind == Kind::File && entry.name.as_ref().is_archive();
                let spelled = match (spell, &place) {
                    (Spell::Beside, Location::Local(path)) if !is_archive => {
                        let folder = path.parent().filter(|_| path.file_name().is_some());
                        let spelled = folder.and_then(|folder| folder.join(&entry.name));
                        spelled.map_or_else(|| place.clone(), Location::Local)
                    }
                    _ => {
                        let last = Some(entry.name.clone());
                        let until = Instant::now() + SPELLING;
                        true_spelling(&place, last, |folder| {
                            let folder = Location::Local(folder.clone());
                            let asked = (Instant::now() < until).then(|| backend.stat(&folder));
                            Some(asked?.ok()?.name)
                        })
                    }
                };
                Ok((spelled, entry))
            });
            answer.send(found).ok();
        });
        receiver
    }

    /// Asks how the path of a place is written that is being opened as it was typed, and tells it if that is different.
    /// `last`: the last name is right already.
    fn spell_beside(&self, at: &Location, last: bool, cx: &AsyncApp) {
        let Location::Local(path) = at else {
            return;
        };
        let folders = std::iter::successors(Some(path.clone()), LocalPath::parent);
        let unsure = folders.skip(last as usize);
        if unsure.filter(|path| path.file_name().is_some()).count() == 0 {
            return;
        }
        let (answer, answered) = oneshot::channel();
        let cancel = Cancel::new();
        // A lane of its own, where the latest question counts: the next address does not wait for the names in this one.
        self.spelling.run(at, cancel.clone(), {
            let (backends, listing, at) = (self.backends.clone(), self.listing.clone(), at.clone());
            let last = last.then(|| path.file_name().map(|name| name.to_name()));
            move || {
                let until = Instant::now() + SPELLING_BESIDE;
                let Ok(backend) = backends.for_location(&at) else {
                    return;
                };
                let spelled = true_spelling(&at, last.flatten(), |folder| {
                    if let Some(name) = listing.spelling_of(folder) {
                        return Some(name);
                    }
                    let asks = Instant::now() < until && !cancel.is_cancelled();
                    let asked = asks.then(|| backend.stat(&Location::Local(folder.clone())));
                    Some(asked?.ok()?.name)
                });
                answer.send(spelled).ok();
            }
        });
        let typed = at.clone();
        cx.spawn(async move |cx| {
            let opens = cx.background_executor().timer(SPELLING_AFTER);
            let Ok(spelled) = answered.await else {
                return;
            };
            if spelled != typed {
                opens.await;
                cx.update(|cx| tell(&Spelling { typed, spelled }, cx));
            }
        })
        .detach();
    }

    /// Runs `notepad notes.txt` in the folder of the tab.
    async fn run_program(
        &self,
        text: &str,
        base: Option<&Location>,
        cx: &mut AsyncApp,
    ) -> Result<Destination, SharedString> {
        let Some((name, arguments)) = command_line(text) else {
            return Err(not_found(text));
        };
        let folder = base.and_then(Location::local).cloned();
        // The prompt for an administrator belongs to the window. Windows are not in use in here, unlike in `resolve`.
        let owner = cx.update(|cx| {
            let window = cx.active_window();
            window.map_or(Owner::NONE, |window| session::owner(window, cx))
        });
        let (found, mut finding) = oneshot::channel();
        let (started, starting) = oneshot::channel();
        // A thread of its own each time. `PATH` can lead to a server that is off, and Windows can have a question that
        // stays open for as long as the person likes.
        let worker = Worker::with_idle("bex-run", Duration::ZERO);
        worker.post({
            let (known, programs, name) = (self.known.clone(), self.programs.clone(), name.clone());
            move || {
                let Some(program) = programs.find(&name) else {
                    return;
                };
                // Nobody waits any more: the person has read that there is no such thing, or gave up. It must not
                // start now.
                if found.send(()).is_err() {
                    return;
                }
                let folder = folder.or_else(|| known.folder(KnownFolder::Profile));
                let result = programs.start(owner, &program, &arguments, folder.as_ref());
                started.send(result).ok();
            }
        });
        let mut timer = cx.background_executor().timer(PATIENCE).fuse();
        let is_found = futures::select_biased! {
            found = finding => found.is_ok(),
            _ = timer => {
                // From here on the thread cannot start it any more. It may have been quicker by a hair.
                finding.close();
                matches!(finding.try_recv(), Ok(Some(())))
            }
        };
        if !is_found {
            return Err(not_found(text));
        }
        match starting.await {
            Ok(Err(error)) if !error.is_cancelled() => {
                log::warn!("could not start {name}: {error}");
                Err(did_not_start(&name, &error))
            }
            // It runs, or the person said no to the administrator prompt and knows that.
            _ => Ok(Destination::Elsewhere),
        }
    }
}

/// When the folders above a place are asked how they are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spell {
    /// Before the answer: whoever asked keeps the path.
    First,
    /// Beside the opening of the place, which starts with the path as it was typed. Each folder is several questions to
    /// a server, one after the other.
    Beside,
}

impl Spell {
    /// A folder above the place may be written in Windows' short way: `C:\LONGFO~1\sub`, and `%TEMP%` on some computers.
    /// Its real name differs in more than capitals, so for an open folder it would be another place. It is asked first.
    fn for_place(self, at: &Location) -> Self {
        let is_short = |name: &str| {
            let mut after = name.split('~').skip(1);
            after.any(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        };
        let folders =
            std::iter::successors(at.local().and_then(LocalPath::parent), LocalPath::parent);
        let mut names =
            folders.filter_map(|folder| Some(folder.file_name()?.display().into_owned()));
        match names.any(|name| is_short(&name)) {
            true => Self::First,
            false => self,
        }
    }
}

/// A place that was opened as it was typed, and how the disk writes it. See [`on_spelling`].
#[derive(Clone, Debug)]
pub struct Spelling {
    typed: Location,
    spelled: Location,
}

impl Spelling {
    /// How the disk writes a place, if that is the one that was typed or in it. `None` for others, when it is written like
    /// that already, and when more than capitals differs: what is open at the one is not at the other.
    pub fn of(&self, at: &Location) -> Option<Location> {
        // What is in an archive was looked up in it, and S3 has only one spelling.
        at.local()?;
        let mut names = at.names_below(&self.typed)?.into_iter();
        let spelled = names.try_fold(self.spelled.clone(), |at, name| {
            at.child(&name, Kind::Folder)
        })?;
        (spelled != *at && spelled.is_same(at)).then_some(spelled)
    }
}

type Listener = Rc<dyn Fn(&Spelling, &mut App)>;

#[derive(Default)]
struct Listeners(Vec<Listener>);

impl Global for Listeners {}

/// Hears how places are really written that opened from the address bar: `C:\Users\sam` for `c:\USERS\sam`. The tab opens
/// with what was typed, because asking takes time on a server, and corrects its address when this comes.
pub fn on_spelling(listener: impl Fn(&Spelling, &mut App) + 'static, cx: &mut App) {
    cx.default_global::<Listeners>().0.push(Rc::new(listener));
}

fn tell(spelling: &Spelling, cx: &mut App) {
    let recent = &AppState::get(cx).recent_locations;
    if recent.iter().any(|place| spelling.of(&place.0).is_some()) {
        AppState::update(cx, |state| {
            for place in &mut state.recent_locations {
                if let Some(spelled) = spelling.of(&place.0) {
                    place.0 = spelled;
                }
            }
        });
    }
    let listeners = cx.default_global::<Listeners>().0.clone();
    for listener in listeners {
        listener(spelling, cx);
    }
}

/// How sure it is that a place is meant.
#[derive(Clone, Debug, PartialEq)]
struct Guess {
    at: Location,
    /// The text can't mean anything else, so when nobody says that it doesn't exist, it is gone to.
    sure: bool,
}

impl AddressResolver for Addresses {
    fn resolve(
        &self,
        text: &str,
        base: Option<&Location>,
        cx: &mut App,
    ) -> Task<Result<Destination, SharedString>> {
        let text = text.trim().to_owned();
        let base = base.cloned();
        // Before the browser: the address can be that of a bucket on a server that the person has saved.
        if text.contains("://")
            && let Some(answer) = ask_words(&text, base.as_ref(), cx)
        {
            return answer;
        }
        if is_web(&text) {
            cx.open_url(&text);
            return Task::ready(Ok(Destination::Elsewhere));
        }
        let recent = AppState::get(cx);
        let guessing = cx.background_spawn({
            let (known, text, base) = (self.known.clone(), text.clone(), base.clone());
            async move {
                let recent = recent.recent_locations.iter().map(|place| &place.0);
                guesses(&text, base.as_ref(), &known, recent)
            }
        });
        let this = self.clone();
        cx.spawn(async move |cx| {
            let found = this.first_of(guessing.await, PATIENCE, Spell::Beside, cx);
            if let Some((place, as_typed)) = found.await {
                let place = into_archive(place);
                if as_typed && let Destination::Place { location, select } = &place {
                    // What is selected has its right name. The folder it is in was not asked.
                    this.spell_beside(location, select.is_none(), cx);
                }
                return Ok(place);
            }
            let words = cx.update(|cx| {
                ask_words(&text, base.as_ref(), cx).or_else(|| own_words(&text, base.as_ref(), cx))
            });
            if let Some(answer) = words {
                return answer.await;
            }
            if let Some(shell) = shell_folder_of_explorer(&text) {
                cx.update(|cx| cx.open_url(&shell));
                return Ok(Destination::Elsewhere);
            }
            this.run_program(&text, base.as_ref(), cx).await
        })
    }

    fn resolve_place(
        &self,
        text: &str,
        base: Option<&Location>,
        cx: &mut App,
    ) -> Task<Result<Destination, SharedString>> {
        let (this, text, base) = (self.clone(), text.to_owned(), base.cloned());
        cx.spawn(async move |cx| {
            let place = this.find_place(&text, base.as_ref(), PATIENCE, cx).await;
            place.ok_or_else(|| not_found(&text))
        })
    }

    fn suggest(&self, text: &str, base: Option<&Location>, cx: &mut App) -> Task<Vec<Suggestion>> {
        self.late.take();
        let text = text.trim_start().to_owned();
        if text.trim().is_empty() || is_web(&text) {
            return Task::ready(Vec::new());
        }
        let state = AppState::get(cx);
        let (known, listing) = (self.known.clone(), self.listing.clone());
        let base = base.cloned();
        let late = self.late.clone();
        cx.spawn(async move |cx| {
            let typed = cx.background_spawn({
                let (known, text) = (known.clone(), text.clone());
                async move {
                    (
                        Typed::new(&text, base.as_ref(), &known),
                        known.matching(&text),
                    )
                }
            });
            let (typed, named) = typed.await;
            let mut folders = Vec::new();
            if let Some(typed) = typed {
                let mut timer = cx.background_executor().timer(SUGGEST_AFTER).fuse();
                let mut listed = listing.ask(&typed.folder).fuse();
                let names = futures::select_biased! {
                    names = listed => names.ok(),
                    _ = timer => {
                        *late.borrow_mut() = Some((text.clone(), typed.clone()));
                        None
                    }
                };
                if let Some(names) = names {
                    folders = matching_folders(&names, &typed);
                }
            }
            with_history(
                folders,
                named,
                &text,
                state.recent_locations.iter().map(|p| &p.0),
            )
        })
    }

    fn suggest_later(&self, text: &str, cx: &mut App) -> Option<Task<Vec<Suggestion>>> {
        let (late_text, typed) = self.late.take()?;
        if late_text != text.trim_start() {
            return None;
        }
        let state = AppState::get(cx);
        let (known, listing) = (self.known.clone(), self.listing.clone());
        Some(cx.spawn(async move |cx| {
            let names = listing.ask(&typed.folder).await.unwrap_or_default();
            let text = late_text.clone();
            let named = cx
                .background_spawn(async move { known.matching(&text) })
                .await;
            with_history(
                matching_folders(&names, &typed),
                named,
                &late_text,
                state.recent_locations.iter().map(|p| &p.0),
            )
        }))
    }

    fn recent(&self, cx: &App) -> Vec<Suggestion> {
        let state = AppState::get(cx);
        let recent = state.recent_locations.iter().take(RECENT_SHOWN);
        recent.map(|place| suggest_place(&place.0)).collect()
    }
}

/// A name that Windows would never allow: it isn't there, whatever the error is called.
fn error_is_about_the_name(error: &Error) -> bool {
    error.reason() == Some(Reason::BadName)
}

fn is_web(text: &str) -> bool {
    let start = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    start.starts_with("http://") || start.starts_with("https://")
}

fn ask_words(
    text: &str,
    base: Option<&Location>,
    cx: &mut App,
) -> Option<Task<Result<Destination, SharedString>>> {
    let all = Registry::get(cx).address_words.clone();
    all.iter().find_map(|words| words(text, base, cx))
}

/// Words that open a tab, if the crate that shows it is there.
fn own_words(
    text: &str,
    base: Option<&Location>,
    cx: &App,
) -> Option<Task<Result<Destination, SharedString>>> {
    let word = text.to_lowercase();
    let word = word.strip_suffix(".exe").unwrap_or(&word);
    let has = |kind: &str| Registry::get(cx).tab_kinds.iter().any(|k| k.id == kind);
    let request = match word {
        "cmd" | "powershell" | "pwsh" | "wsl" if has("terminal") => {
            let mut request = TabRequest::with_state("terminal", json!({ "shell": word }));
            request.location = base.filter(|base| base.local().is_some()).cloned();
            request
        }
        "storage" if has("storage") => TabRequest::new("storage"),
        "settings" if has("settings") => TabRequest::new("settings"),
        _ => return None,
    };
    Some(Task::ready(Ok(Destination::Tab(request))))
}

/// `shell:appsfolder` and other names that are no real folder.
fn shell_folder_of_explorer(text: &str) -> Option<String> {
    let name = text.get(..6)?;
    let rest = &text[6..];
    let plain = |c: char| c.is_alphanumeric() || c == ' ' || c == '-' || c == '_';
    (name.eq_ignore_ascii_case("shell:") && !rest.is_empty() && rest.chars().all(plain))
        .then(|| format!("shell:{rest}"))
}

/// A path as `file:///C:/My%20files` and `file://server/share`, which browsers and mail programs copy.
fn file_address(text: &str) -> Option<String> {
    let start = text.get(..7)?;
    if !start.eq_ignore_ascii_case("file://") {
        return None;
    }
    // What follows these is a place in a web page.
    let rest = text[start.len()..].split(['#', '?']).next()?;
    let path = percent_decoded(rest)?.replace('/', "\\");
    let inside = path.trim_start_matches('\\');
    let inside = match inside.get(..10) {
        Some(host) if host.eq_ignore_ascii_case("localhost\\") => &inside[host.len()..],
        _ => inside,
    };
    let has_drive = inside.chars().nth(1).is_some_and(|c| c == ':' || c == '|');
    match has_drive {
        true => Some(inside.replacen('|', ":", 1)),
        // Three separators and no drive is a file on this computer without a drive. There is no such thing in Windows.
        false if path.starts_with('\\') && !path.starts_with(r"\\") => None,
        false => (!inside.is_empty()).then(|| format!(r"\\{inside}")),
    }
}

/// `%20` is a space. `None` when what comes out is no text.
fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let digit = |at: usize| (*after.get(at)? as char).to_digit(16);
        match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => {
                bytes.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            _ => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

/// `c:\users\SAM` as the disk writes it: `C:\Users\sam`. The disk only gives the name of the last part, so the folders on
/// the way are asked too, with `name_of`. Those that it has no name for stay as they were typed. `last` is the name of the
/// last part, if that is known. Blocks.
fn true_spelling(
    at: &Location,
    last: Option<Name>,
    name_of: impl Fn(&LocalPath) -> Option<Name>,
) -> Location {
    let Location::Local(path) = at else {
        return at.clone();
    };
    // A drive, a share, a server.
    if path.file_name().is_none() {
        return at.clone();
    }
    let mut names = vec![
        last.or_else(|| name_of(path))
            .unwrap_or_else(|| path.name_or_root()),
    ];
    let mut above = path.parent();
    while let Some(folder) = above.filter(|folder| folder.file_name().is_some()) {
        names.push(name_of(&folder).unwrap_or_else(|| folder.name_or_root()));
        above = folder.parent();
    }
    let root = Some(path.root());
    let spelled = names
        .iter()
        .rev()
        .fold(root, |folder, name| folder?.join(name));
    spelled.map_or_else(|| at.clone(), Location::Local)
}

/// Where an item that exists is shown: a folder itself, a file in its folder.
fn found(at: Location, entry: Entry) -> Destination {
    if entry.kind.is_container() {
        return Destination::Place {
            location: at,
            select: None,
        };
    }
    match (&at, at.parent()) {
        // The inside of an archive is a place although the archive is a file.
        (Location::Archive { inner, .. }, _) if inner.is_empty() => Destination::Place {
            location: at,
            select: None,
        },
        (_, Some(parent)) => Destination::Place {
            location: parent,
            select: Some(entry.name),
        },
        (_, None) => Destination::Place {
            location: at,
            select: None,
        },
    }
}

/// The path of an archive opens it, as a double click on it does. Only where a person goes to a place: a field that asks
/// for a folder still means the one that the archive is in.
fn into_archive(found: Destination) -> Destination {
    match found {
        Destination::Place {
            location,
            select: Some(name),
        } if name.as_ref().is_archive() => match location.child(&name, Kind::File) {
            Some(file) => Destination::Place {
                location: file.enter_archive(),
                select: None,
            },
            None => Destination::Place {
                location,
                select: Some(name),
            },
        },
        other => other,
    }
}

/// What the text can mean as a place, the likeliest first.
fn guesses<'a>(
    text: &str,
    base: Option<&'a Location>,
    known: &Known,
    recent: impl Iterator<Item = &'a Location>,
) -> Vec<Guess> {
    let mut all = Vec::new();
    let mut add = |at: Location, sure: bool| {
        let plain = at.without_archives();
        let is_new = |all: &[Guess], at: &Location| all.iter().all(|g| g.at != *at);
        if is_new(&all, &at) {
            all.push(Guess { at, sure });
        }
        if is_new(&all, &plain) {
            all.push(Guess { at: plain, sure });
        }
    };
    let expanded = file_address(text).unwrap_or_else(|| known.expand(text));
    if let Some(folder) = shell_folder(&expanded, known) {
        add(folder.into(), true);
        return all;
    }
    // A name first means what is here, as in a command prompt.
    if is_relative(&expanded)
        && let Some(at) = below(base, &expanded)
    {
        add(at, false);
    }
    if let Some(at) = known.named(&expanded) {
        add(at, true);
    }
    if let Ok(at) = Location::parse(&expanded) {
        add(with_connection(at, base, recent), true);
    }
    all
}

/// As [`guesses`], for text that nobody typed.
fn exactly(path: &str) -> Vec<Guess> {
    let Ok(at) = Location::parse(path) else {
        return Vec::new();
    };
    let mut all = vec![at.without_archives()];
    if all[0] != at {
        all.push(at);
    }
    all.into_iter().map(|at| Guess { at, sure: true }).collect()
}

/// Whether text says where it starts by itself.
fn is_relative(text: &str) -> bool {
    LocalPath::parse(text).is_none() && !text.contains("://")
}

/// A relative path from the folder of the tab.
fn below(base: Option<&Location>, text: &str) -> Option<Location> {
    match base? {
        Location::Local(folder) => {
            let path = folder.resolve(text)?;
            // Read again, for `backup.zip\docs`.
            let mut whole = path.to_string();
            if text.ends_with(['\\', '/']) && !whole.ends_with(['\\', '/']) {
                whole.push('\\');
            }
            Some(Location::parse(&whole).unwrap_or(Location::Local(path)))
        }
        place @ (Location::S3 { .. } | Location::Archive { .. }) => {
            let mut at = place.clone();
            for part in text.split(['\\', '/']).filter(|part| !part.is_empty()) {
                at = match part {
                    "." => at,
                    ".." => at.parent()?,
                    name => at.child(name, Kind::Folder)?,
                };
            }
            Some(at)
        }
        Location::Home | Location::ThisPc => None,
    }
}

/// The saved connection of a bucket, as far as it can be told: the one the tab uses, or the one it was opened with before.
fn with_connection<'a>(
    at: Location,
    base: Option<&'a Location>,
    recent: impl Iterator<Item = &'a Location>,
) -> Location {
    let bucket_of = |at: &Location| match at {
        Location::S3 { conn, bucket, .. } => Some((conn.clone(), bucket.clone())),
        _ => None,
    };
    let Some((_, bucket)) = bucket_of(&at) else {
        return at;
    };
    let conn: Option<ConnId> = base
        .into_iter()
        .chain(recent)
        .filter_map(bucket_of)
        .find(|(conn, other)| *other == bucket && !conn.is_unresolved())
        .map(|(conn, _)| conn);
    match conn {
        Some(conn) => at.with_conn(&conn),
        None => at,
    }
}

// Names and variables

/// What this computer calls its folders. Asked once, on another thread: the first question can take 50 ms.
struct Known {
    places: Arc<dyn Places>,
    folders: OnceLock<HashMap<KnownFolder, LocalPath>>,
    variable: fn(&str) -> Option<String>,
}

/// The names that a person can type, with the folder they stand for.
const NAMES: [(&str, KnownFolder); 7] = [
    ("Desktop", KnownFolder::Desktop),
    ("Documents", KnownFolder::Documents),
    ("Downloads", KnownFolder::Downloads),
    ("Music", KnownFolder::Music),
    ("OneDrive", KnownFolder::OneDrive),
    ("Pictures", KnownFolder::Pictures),
    ("Videos", KnownFolder::Videos),
];

impl Known {
    fn new(places: Arc<dyn Places>, variable: fn(&str) -> Option<String>) -> Self {
        Self {
            places,
            folders: OnceLock::new(),
            variable,
        }
    }

    /// Blocks the first time.
    fn folder(&self, which: KnownFolder) -> Option<LocalPath> {
        let ask = || {
            let folders = KnownFolder::ALL.into_iter();
            let found = folders.filter_map(|f| Some((f, self.places.known_folder(f)?)));
            found.collect()
        };
        self.folders.get_or_init(ask).get(&which).cloned()
    }

    /// The place with this name: `Downloads`, `This PC`.
    fn named(&self, text: &str) -> Option<Location> {
        let same = |name: &str| text.eq_ignore_ascii_case(name);
        if same("home") {
            return Some(Location::Home);
        }
        if same("this pc") {
            return Some(Location::ThisPc);
        }
        let (_, folder) = NAMES.into_iter().find(|(name, _)| same(name))?;
        self.folder(folder).map(Into::into)
    }

    /// Places whose name starts like the text.
    fn matching(&self, text: &str) -> Vec<Suggestion> {
        let typed = text.trim().to_lowercase();
        if typed.is_empty() || typed.contains(['\\', '/', ':']) {
            return Vec::new();
        }
        let starts = |name: &str| name.to_lowercase().starts_with(&typed);
        let pages = [("Home", Location::Home), ("This PC", Location::ThisPc)];
        let folders = NAMES.into_iter().filter(|(name, _)| starts(name));
        let folders = folders.filter_map(|(_, folder)| self.folder(folder));
        pages
            .into_iter()
            .filter(|(name, _)| starts(name))
            .map(|(_, page)| page)
            .chain(folders.map(Location::Local))
            .map(|at| suggest_place(&at))
            .collect()
    }

    /// Puts in what `~` and `%NAME%` stand for. A variable that doesn't exist stays as it is.
    fn expand(&self, text: &str) -> String {
        let text = text.trim();
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        if let Some(after) = text.strip_prefix('~')
            && (after.is_empty() || after.starts_with(['\\', '/']))
            && let Some(home) = self.folder(KnownFolder::Profile)
        {
            out.push_str(&home.to_string());
            rest = after;
        }
        while let Some((before, after)) = rest.split_once('%') {
            out.push_str(before);
            let value = after
                .split_once('%')
                .filter(|(name, _)| !name.is_empty())
                .and_then(|(name, after)| Some(((self.variable)(name)?, after)));
            match value {
                Some((value, after)) => {
                    // What follows brings its own separator.
                    out.push_str(value.trim_end_matches(['\\', '/']));
                    rest = after;
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// The real folder that a `shell:` name stands for. ux-spec.md leaves the others to File Explorer.
fn shell_folder(text: &str, known: &Known) -> Option<LocalPath> {
    let name = text
        .get(..6)
        .filter(|start| start.eq_ignore_ascii_case("shell:"))?;
    let name = text[name.len()..].trim().to_lowercase();
    let start_menu = |below: &str| {
        let roaming = known.folder(KnownFolder::RoamingAppData)?;
        roaming.resolve(&format!(r"Microsoft\Windows\{below}"))
    };
    let variable = |name: &str, below: &str| {
        let folder = LocalPath::parse(&(known.variable)(name)?)?;
        if below.is_empty() {
            Some(folder)
        } else {
            folder.resolve(below)
        }
    };
    match name.as_str() {
        "profile" => known.folder(KnownFolder::Profile),
        "desktop" => known.folder(KnownFolder::Desktop),
        "downloads" => known.folder(KnownFolder::Downloads),
        "personal" | "documents" | "my documents" => known.folder(KnownFolder::Documents),
        "my pictures" | "pictures" => known.folder(KnownFolder::Pictures),
        "my music" | "music" => known.folder(KnownFolder::Music),
        "my video" | "videos" => known.folder(KnownFolder::Videos),
        "onedrive" => known.folder(KnownFolder::OneDrive),
        "appdata" => known.folder(KnownFolder::RoamingAppData),
        "local appdata" => known.folder(KnownFolder::LocalAppData),
        "startup" => start_menu(r"Start Menu\Programs\Startup"),
        "programs" => start_menu(r"Start Menu\Programs"),
        "start menu" => start_menu("Start Menu"),
        "sendto" => start_menu("SendTo"),
        "recent" => start_menu("Recent"),
        "templates" => start_menu("Templates"),
        "common startup" => variable(
            "ProgramData",
            r"Microsoft\Windows\Start Menu\Programs\Startup",
        ),
        "common appdata" => variable("ProgramData", ""),
        "public" => variable("PUBLIC", ""),
        "windows" => variable("SystemRoot", ""),
        "system" => variable("SystemRoot", "System32"),
        "programfiles" => variable("ProgramFiles", ""),
        "programfilesx86" => variable("ProgramFiles(x86)", ""),
        _ => None,
    }
}

// Programs

/// Finds and starts programs. Both block, so not on the main thread. Tests have their own, which starts nothing.
trait Programs: Send + Sync {
    fn find(&self, name: &str) -> Option<PathBuf>;
    fn start(
        &self,
        owner: Owner,
        program: &Path,
        arguments: &str,
        folder: Option<&LocalPath>,
    ) -> bex_core::Result<()>;
}

/// The programs of this computer.
struct OfWindows;

impl Programs for OfWindows {
    fn find(&self, name: &str) -> Option<PathBuf> {
        bex_platform::find_program(name)
    }

    fn start(
        &self,
        owner: Owner,
        program: &Path,
        arguments: &str,
        folder: Option<&LocalPath>,
    ) -> bex_core::Result<()> {
        bex_platform::start_program(owner, program, arguments, folder)
    }
}

/// The name of the program and what follows it, as it was typed: programs read their quotes themselves.
fn command_line(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let (name, arguments) = match text.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => text.split_once(' ').unwrap_or((text, "")),
    };
    let name = name.trim();
    (!name.is_empty()).then(|| (name.into(), arguments.trim().into()))
}

/// The sentence for a program that is there but does not start.
fn did_not_start(name: &str, error: &Error) -> SharedString {
    let start = format!("Windows can't start \u{201C}{name}\u{201D}.");
    let why = error.text().map(str::trim).filter(|text| !text.is_empty());
    let code = error.code().map(|code| format!(" ({code})"));
    match (why, code) {
        (Some(why), code) => format!("{start} {why}{}", code.unwrap_or_default()),
        (None, Some(code)) => format!("{start}{code}"),
        (None, None) => start,
    }
    .into()
}

// Suggestions

/// Text that is being typed, taken apart: the folder that is already there and the start of the next name.
#[derive(Clone, Debug, PartialEq)]
struct Typed {
    folder: Location,
    /// The text for `folder` as the person wrote it, with the separator. A suggestion puts a name after it.
    before: String,
    /// The start of the next name, in lower case.
    name: String,
}

impl Typed {
    /// `None` when the text isn't in a folder.
    fn new(text: &str, base: Option<&Location>, known: &Known) -> Option<Self> {
        let text = text.trim_start().trim_start_matches('"');
        let is_s3 = text
            .get(..5)
            .is_some_and(|start| start.eq_ignore_ascii_case("s3://"));
        let split = match text.rfind(['\\', '/']) {
            Some(at) => at + 1,
            None => 0,
        };
        let (before, name) = text.split_at(split);
        // `\\server` is still being typed, and looking for it takes a while.
        if before.chars().all(|c| c == '\\' || c == '/') && before.len() >= 2 {
            return None;
        }
        let folder = if before.is_empty() {
            base.filter(|base| base.scheme() != Scheme::Page)?.clone()
        } else {
            let whole = known.expand(before);
            if is_relative(&whole) {
                below(base, &whole)?
            } else {
                with_connection(Location::parse(&whole).ok()?, base, [].iter())
            }
        };
        if is_s3 && matches!(&folder, Location::S3 { conn, .. } if conn.is_unresolved()) {
            return None;
        }
        Some(Self {
            folder,
            before: before.into(),
            name: name.to_lowercase(),
        })
    }
}

/// A folder in a folder.
#[derive(Clone, Debug)]
struct Found {
    name: Name,
    /// For comparing with what is typed.
    lower: Box<str>,
    kind: Kind,
    hidden: bool,
}

fn matching_folders(names: &[Found], typed: &Typed) -> Vec<Suggestion> {
    names
        .iter()
        // Hidden folders are for people who know what they are called.
        .filter(|found| {
            found.lower.starts_with(&typed.name) && !(found.hidden && typed.name.is_empty())
        })
        .take(FOLDERS_SHOWN)
        .map(|found| Suggestion {
            text: format!("{}{}", typed.before, found.name.display()).into(),
            name: found.name.display().into_owned().into(),
            icon: match found.kind {
                Kind::Drive => IconName::Storage.into(),
                Kind::Share => IconName::Network.into(),
                _ => IconName::Folder.into(),
            },
            detail: None,
        })
        .collect()
}

/// Adds places with a name, and those from the history, that are not in the list yet.
fn with_history<'a>(
    mut list: Vec<Suggestion>,
    named: Vec<Suggestion>,
    text: &str,
    recent: impl Iterator<Item = &'a Location>,
) -> Vec<Suggestion> {
    let typed = text
        .trim()
        .trim_start_matches('"')
        .replace('/', "\\")
        .to_lowercase();
    let is_new = |list: &[Suggestion], new: &Suggestion| {
        let path = |s: &Suggestion| s.text.trim_end_matches(['\\', '/']).to_lowercase();
        let own = path(new);
        list.iter().all(|other| path(other) != own)
    };
    let matches = |at: &&Location| {
        let whole = at.to_string().to_lowercase();
        // The place that is typed in full needs no suggestion.
        (whole.replace('/', "\\").starts_with(&typed) && whole.len() > typed.len())
            || at.title().to_lowercase().starts_with(&typed)
    };
    let history = recent
        .filter(matches)
        .take(HISTORY_SHOWN)
        .map(suggest_place);
    for suggestion in named.into_iter().chain(history) {
        if is_new(&list, &suggestion) {
            list.push(suggestion);
        }
    }
    list
}

/// A place as a line of a list: its name, and where it is.
pub(crate) fn suggest_place(at: &Location) -> Suggestion {
    let detail = at
        .parent()
        .filter(|parent| parent.scheme() != Scheme::Page)
        .map(|parent| parent.to_string().into());
    Suggestion {
        text: at.to_string().into(),
        name: at.title().into(),
        icon: place_icon(at),
        detail,
    }
}

/// The icon of a kind of place, when nothing more is known about it.
pub(crate) fn place_icon(at: &Location) -> IconSource {
    match at {
        Location::Home => IconName::Home,
        Location::ThisPc => IconName::Pc,
        Location::S3 { .. } => IconName::Cloud,
        Location::Archive { .. } => IconName::Extract,
        Location::Local(path) if path.is_server() => IconName::Network,
        Location::Local(path) if path.is_root() && path.is_unc() => IconName::Network,
        Location::Local(path) if path.is_root() => IconName::Storage,
        Location::Local(_) => IconName::Folder,
    }
    .into()
}

/// Reads folders for suggestions and keeps the last few.
struct Listing {
    backends: Backends,
    lanes: Lanes,
    state: Mutex<ListingState>,
}

type Names = Arc<[Found]>;

#[derive(Default)]
struct ListingState {
    /// By [`Location::to_key`], the latest last.
    kept: Vec<(String, Instant, Names)>,
    /// Folders that are being read or wait for it.
    asked: HashMap<String, Reading>,
    /// How many reads there have been, to tell them apart.
    reads: u64,
}

struct Reading {
    number: u64,
    /// Set when a question for another folder came. Then this read gives no answer.
    cancel: Cancel,
    /// Who wants to know.
    waiting: Vec<oneshot::Sender<Names>>,
}

impl Listing {
    /// A folder that the suggestions have just read, written as the disk writes its last name.
    fn just_seen(&self, at: &Location) -> Option<Location> {
        let Location::Local(path) = at else {
            return None;
        };
        let name = self.spelling_of(path)?;
        path.parent()?.join(&name).map(Location::Local)
    }

    /// How the disk writes the last name of a folder, if the suggestions have just read the one it is in.
    fn spelling_of(&self, path: &LocalPath) -> Option<Name> {
        let typed = path.file_name()?;
        let name = typed.display().to_lowercase();
        let folder = Location::Local(path.parent()?).folder_key();
        let state = self.state.lock();
        // The key of a folder on a disk goes by how it was typed, and that can differ from letter to letter.
        let same = |key: &str| Location::from_key(key).is_some_and(|at| at.folder_key() == folder);
        let mut kept = state.kept.iter().rev();
        let (_, _, names) = kept.find(|(key, read, _)| read.elapsed() < FRESH && same(key))?;
        let mut found = names.iter().filter(|found| *found.lower == *name);
        let first = found.next()?;
        // Linux and some folders of Windows tell `Docs` from `docs`: which one is meant, only the disk can say.
        found.next().is_none().then(|| first.name.clone())
    }

    /// The folders in a folder. The answer never comes when the server hangs, and is empty after an error.
    fn ask(self: &Arc<Self>, folder: &Location) -> oneshot::Receiver<Names> {
        let (answer, receiver) = oneshot::channel();
        let key = folder.to_key();
        let cancel = Cancel::new();
        let number = {
            let mut state = self.state.lock();
            let kept = state
                .kept
                .iter()
                .find(|(k, read, _)| *k == key && read.elapsed() < FRESH);
            if let Some((_, _, names)) = kept {
                answer.send(names.clone()).ok();
                return receiver;
            }
            let mut waiting = match state.asked.get_mut(&key) {
                Some(reading) if !reading.cancel.is_cancelled() => {
                    reading.waiting.push(answer);
                    return receiver;
                }
                // The person has been elsewhere and is back. The folder is read again, for everybody who waits.
                Some(reading) => std::mem::take(&mut reading.waiting),
                None => Vec::new(),
            };
            waiting.push(answer);
            state.reads += 1;
            let number = state.reads;
            let reading = Reading {
                number,
                cancel: cancel.clone(),
                waiting,
            };
            state.asked.insert(key.clone(), reading);
            number
        };
        let (this, at) = (self.clone(), folder.clone());
        let end = EndOfRead {
            listing: self.clone(),
            key,
            number,
        };
        self.lanes.run(folder, cancel.clone(), move || {
            // Also when it is replaced by a later question before its turn, or panics.
            let end = end;
            let names = this.read(&at, &cancel);
            if cancel.is_cancelled() {
                return;
            }
            for answer in end.keep(&names) {
                answer.send(names.clone()).ok();
            }
        });
        receiver
    }

    fn read(&self, at: &Location, cancel: &Cancel) -> Names {
        let mut found = Vec::new();
        let mut take = |entries: Vec<Entry>| {
            let folders = entries
                .into_iter()
                .filter(|entry| entry.kind.is_container());
            found.extend(folders.map(|entry| Found {
                lower: entry.name.display().to_lowercase().into(),
                kind: entry.kind,
                hidden: entry.attrs.intersects(Attrs::HIDDEN | Attrs::SYSTEM),
                name: entry.name,
            }));
            if found.len() < KEPT_NAMES {
                std::ops::ControlFlow::Continue(())
            } else {
                std::ops::ControlFlow::Break(())
            }
        };
        let backend = self.backends.for_location(at);
        let result = backend.and_then(|backend| backend.list(at, cancel, &mut take));
        if let Err(error) = result {
            // Suggestions are a help. What is wrong is said when the person goes there.
            log::debug!("no suggestions for {at}: {error}");
        }
        found.sort_by_cached_key(|found| {
            let mut key = Vec::new();
            NaturalKeyer.push_key(found.name.as_ref(), &mut key);
            key
        });
        found.into()
    }
}

/// One read of a folder. When it ends without names, those who wait for it are let go.
struct EndOfRead {
    listing: Arc<Listing>,
    key: String,
    number: u64,
}

impl EndOfRead {
    /// Keeps the names for the next letters. Gives those who wait for them.
    fn keep(&self, names: &Names) -> Vec<oneshot::Sender<Names>> {
        let mut state = self.listing.state.lock();
        state.kept.retain(|(key, _, _)| *key != self.key);
        if state.kept.len() >= KEPT_FOLDERS {
            state.kept.remove(0);
        }
        state
            .kept
            .push((self.key.clone(), Instant::now(), names.clone()));
        self.take(&mut state)
    }

    /// The ones who wait for this read. A later one of the same folder has its own.
    fn take(&self, state: &mut ListingState) -> Vec<oneshot::Sender<Names>> {
        match state.asked.get(&self.key) {
            Some(reading) if reading.number == self.number => state
                .asked
                .remove(&self.key)
                .map_or_else(Vec::new, |reading| reading.waiting),
            _ => Vec::new(),
        }
    }
}

impl Drop for EndOfRead {
    fn drop(&mut self) {
        let waiting = self.take(&mut self.listing.state.lock());
        // It wakes them, which is nothing to do under the lock.
        drop(waiting);
    }
}

/// A thread for each drive, share and server that is asked something.
struct Lanes {
    name: &'static str,
    lanes: Mutex<HashMap<String, Arc<Lane>>>,
}

struct Lane {
    worker: Worker,
    /// For [`Lanes::run`].
    latest: Mutex<Latest>,
}

#[derive(Default)]
struct Latest {
    /// What to do next. Only the latest question counts: the ones before were for text that is gone.
    next: Option<(Cancel, Job)>,
    /// Stops what is running.
    running: Cancel,
}

type Job = Box<dyn FnOnce() + Send>;

impl Lanes {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            lanes: Mutex::default(),
        }
    }

    /// The thread of the drive or server that `at` is on. `None` when too many of them hang.
    fn lane(&self, at: &Location) -> Option<Arc<Lane>> {
        let key = root_of(at);
        let mut lanes = self.lanes.lock();
        if !lanes.contains_key(&key) {
            lanes.retain(|_, lane| lane.worker.is_running());
            if lanes.len() >= LANES {
                log::warn!("too many drives and servers do not answer");
                return None;
            }
        }
        let new = || {
            Arc::new(Lane {
                worker: Worker::new(self.name),
                latest: Mutex::default(),
            })
        };
        Some(lanes.entry(key).or_insert_with(new).clone())
    }

    /// Runs a job after the others for the same drive or server.
    fn queue(&self, at: &Location, job: impl FnOnce() + Send + 'static) {
        if let Some(lane) = self.lane(at) {
            lane.worker.post(job);
        }
    }

    /// Runs a job instead of the others for the same drive or server: `cancel` of the one that runs is set, and one that
    /// waits is dropped without having run.
    fn run(&self, at: &Location, cancel: Cancel, job: impl FnOnce() + Send + 'static) {
        let Some(lane) = self.lane(at) else {
            return;
        };
        let replaced = {
            let mut latest = lane.latest.lock();
            latest.running.cancel();
            latest.next.replace((cancel, Box::new(job)))
        };
        // Dropped now, after the lock is gone: a job tells others when it goes. The post for it takes the new one.
        if replaced.is_some() {
            return;
        }
        let worker = lane.worker.clone();
        worker.post(move || {
            let next = {
                let mut latest = lane.latest.lock();
                let next = latest.next.take();
                if let Some((cancel, _)) = &next {
                    latest.running = cancel.clone();
                }
                next
            };
            if let Some((_, job)) = next {
                job();
            }
        });
    }
}

/// What hangs together: a drive, a share, a server, a bucket.
fn root_of(at: &Location) -> String {
    match at {
        Location::Local(path) => Location::Local(path.root()).folder_key(),
        Location::Archive { file, .. } => root_of(file),
        Location::S3 { conn, bucket, .. } => format!("s3:{}/{bucket}", conn.as_str()),
        Location::Home | Location::ThisPc => String::new(),
    }
}

#[cfg(test)]
mod tests;
