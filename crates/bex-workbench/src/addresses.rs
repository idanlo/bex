//! What text in the address bar means on a real computer: paths, `..\releases`, `%TEMP%`, `~`, `shell:downloads`,
//! `notepad notes.txt`. ux-spec.md section 5 has the table.
//!
//! Every question to a disk or a server is asked on a thread that belongs to that drive or share. A server that does not
//! answer therefore holds up its own thread and nothing else, and one more question waits behind it at the most.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    process::Command,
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
use bex_platform::{KnownFolder, Places};
use bex_ui::{IconName, IconSource};
use futures::{FutureExt as _, channel::oneshot};
use gpui::{App, AppContext as _, AsyncApp, Global, SharedString, Task};
use parking_lot::Mutex;
use serde_json::json;

use crate::{
    AddressResolver, AppState, Destination, Suggestion, TabRequest, not_found,
    register_address_resolver, registry::Registry,
};

/// How long Enter waits to hear whether a place exists. After that the tab goes there, and says itself that it is waiting.
const PATIENCE: Duration = Duration::from_secs(1);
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
    backends: Backends,
    /// The folder that suggestions did not wait for, and the text it was for.
    late: Rc<RefCell<Option<(String, Typed)>>>,
}

impl Addresses {
    fn new(backends: Backends, known: Known) -> Self {
        Self {
            known: Arc::new(known),
            listing: Arc::new(Listing {
                backends: backends.clone(),
                lanes: Lanes::new("bex-complete"),
                state: Mutex::default(),
            }),
            lookups: Arc::new(Lanes::new("bex-address")),
            backends,
            late: Rc::default(),
        }
    }

    /// The place that a path means, waiting this long at the most for a disk or a server. `None` if there is none.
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
        self.first_of(guessing.await, patience, cx).await
    }

    /// The first guess that exists, or that nobody can say doesn't.
    async fn first_of(
        &self,
        guesses: Vec<Guess>,
        patience: Duration,
        cx: &mut AsyncApp,
    ) -> Option<Destination> {
        for Guess { at, sure } in guesses {
            // Pages always exist. For S3 the tab asks: it has the sign-in, and it can say what is wrong.
            if matches!(at.scheme(), Scheme::Page | Scheme::S3) {
                return Some(Destination::Place {
                    location: at,
                    select: None,
                });
            }
            let answer = {
                let mut timer = cx.background_executor().timer(patience).fuse();
                let mut entry = self.look(&at).fuse();
                futures::select_biased! {
                    entry = entry => entry.ok(),
                    _ = timer => None,
                }
            };
            match answer {
                Some(Ok(entry)) => return Some(found(at, entry)),
                // `backup.zip\` can be a folder with that name, and the next guess says so.
                Some(Err(error))
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Unsupported)
                        || error_is_about_the_name(&error) => {}
                // Not allowed, or no answer yet. The tab shows which, and can wait and try again.
                _ if sure => {
                    return Some(Destination::Place {
                        location: at,
                        select: None,
                    });
                }
                _ => {}
            }
        }
        None
    }

    /// Asks what is at a place.
    fn look(&self, at: &Location) -> oneshot::Receiver<bex_core::Result<Entry>> {
        let (answer, receiver) = oneshot::channel();
        let (backends, place) = (self.backends.clone(), at.clone());
        self.lookups.run(at, move |_| {
            let entry = backends.for_location(&place).and_then(|b| b.stat(&place));
            answer.send(entry).ok();
        });
        receiver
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
        if is_web(&text) {
            cx.open_url(&text);
            return Task::ready(Ok(Destination::Elsewhere));
        }
        let base = base.cloned();
        if text.contains("://")
            && let Some(answer) = ask_words(&text, base.as_ref(), cx)
        {
            return answer;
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
            let found = this.first_of(guessing.await, PATIENCE, cx).await;
            if let Some(place) = found {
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
            let started = cx.background_spawn({
                let (known, text) = (this.known.clone(), text.clone());
                async move { run_program(&text, base.as_ref(), &known) }
            });
            match started.await {
                true => Ok(Destination::Elsewhere),
                false => Err(not_found(&text)),
            }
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

/// Where an item that exists is shown: a folder itself, a file in its folder.
fn found(at: Location, entry: Entry) -> Destination {
    let true_spelling = |kind| {
        // `c:\users` becomes `C:\Users`. The name that Windows gives is only that of the last part.
        let parent = at.parent().filter(|_| at.file_name().is_some())?;
        parent.child(&entry.name, kind)
    };
    if entry.kind.is_container() {
        let location = match at.scheme() {
            Scheme::Local => true_spelling(entry.kind).unwrap_or(at),
            _ => at,
        };
        return Destination::Place {
            location,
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
    let expanded = known.expand(text);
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

/// Starts `notepad notes.txt` in the folder of the tab. Returns whether there is such a program. Blocks.
///
/// Only the folders of `PATH` are searched, never the folder of the tab: a download called `code.exe` must not run
/// because somebody typed `code`.
fn run_program(text: &str, base: Option<&Location>, known: &Known) -> bool {
    let mut words = split_words(text).into_iter();
    let Some(name) = words.next() else {
        return false;
    };
    if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return false;
    }
    let Some(program) = find_program(&name, known) else {
        return false;
    };
    let folder = base
        .and_then(Location::local)
        .cloned()
        .or_else(|| known.folder(KnownFolder::Profile));
    let mut command = Command::new(&program);
    command.args(words);
    if let Some(folder) = folder {
        command.current_dir(folder.to_path_buf());
    }
    match command.spawn() {
        Ok(_) => true,
        Err(error) => {
            log::warn!("could not start {}: {error}", program.display());
            false
        }
    }
}

fn find_program(name: &str, known: &Known) -> Option<PathBuf> {
    let endings = (known.variable)("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
    let lower = name.to_lowercase();
    let has_ending = endings
        .split(';')
        .any(|ending| !ending.is_empty() && lower.ends_with(&ending.to_lowercase()));
    let names: Vec<String> = if has_ending || cfg!(not(windows)) {
        vec![name.into()]
    } else {
        let endings = endings.split(';').filter(|ending| ending.starts_with('.'));
        endings.map(|ending| format!("{name}{ending}")).collect()
    };
    let path = (known.variable)("PATH")?;
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| {
            names
                .iter()
                .map(move |name| folder.join(name))
                .collect::<Vec<_>>()
        })
        // Programs from the Store are links that can't be followed, only started.
        .find(|file| file.symlink_metadata().is_ok_and(|about| !about.is_dir()))
}

/// Splits at spaces that are not in quotes.
fn split_words(text: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    for letter in text.trim().chars() {
        match letter {
            '"' => (quoted, started) = (!quoted, true),
            ' ' if !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            letter => {
                word.push(letter);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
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
    /// Folders that are being read or wait for it, and who wants to know.
    asked: HashMap<String, Vec<oneshot::Sender<Names>>>,
}

impl Listing {
    /// The folders in a folder. The answer never comes when the server hangs, and is empty after an error.
    fn ask(self: &Arc<Self>, folder: &Location) -> oneshot::Receiver<Names> {
        let (answer, receiver) = oneshot::channel();
        let key = folder.to_key();
        {
            let mut state = self.state.lock();
            let kept = state
                .kept
                .iter()
                .find(|(k, read, _)| *k == key && read.elapsed() < FRESH);
            if let Some((_, _, names)) = kept {
                answer.send(names.clone()).ok();
                return receiver;
            }
            let waiting = state.asked.entry(key.clone()).or_default();
            waiting.push(answer);
            if waiting.len() > 1 {
                return receiver;
            }
        }
        let (this, at) = (self.clone(), folder.clone());
        let forget = Forget {
            listing: self.clone(),
            key: key.clone(),
        };
        self.lanes.run(folder, move |cancel| {
            // Also when it is replaced by a later question before its turn, or panics.
            let forget = forget;
            let names = this.read(&at, cancel);
            if cancel.is_cancelled() {
                return;
            }
            let waiting = {
                let mut state = this.state.lock();
                state.kept.retain(|(k, _, _)| *k != forget.key);
                if state.kept.len() >= KEPT_FOLDERS {
                    state.kept.remove(0);
                }
                state
                    .kept
                    .push((forget.key.clone(), Instant::now(), names.clone()));
                state.asked.remove(&forget.key)
            };
            for answer in waiting.into_iter().flatten() {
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

/// Lets those who wait for a folder go when nobody will read it.
struct Forget {
    listing: Arc<Listing>,
    key: String,
}

impl Drop for Forget {
    fn drop(&mut self) {
        self.listing.state.lock().asked.remove(&self.key);
    }
}

/// A thread for each drive, share and server that is asked something.
struct Lanes {
    name: &'static str,
    lanes: Mutex<HashMap<String, Arc<Lane>>>,
}

struct Lane {
    worker: Worker,
    /// What to do next. Only the latest question counts: the ones before were for text that is gone.
    next: Mutex<Option<Job>>,
    /// Stops what is running.
    running: Mutex<Cancel>,
}

type Job = Box<dyn FnOnce(&Cancel) + Send>;

impl Lanes {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            lanes: Mutex::default(),
        }
    }

    /// Runs a job on the thread of the drive or server that `at` is on. It is dropped without having run when another one
    /// for the same drive comes before its turn, or when too many servers hang.
    fn run(&self, at: &Location, job: impl FnOnce(&Cancel) + Send + 'static) {
        let key = root_of(at);
        let lane = {
            let mut lanes = self.lanes.lock();
            if !lanes.contains_key(&key) {
                lanes.retain(|_, lane| lane.worker.is_running());
                if lanes.len() >= LANES {
                    log::warn!("too many drives and servers do not answer");
                    return;
                }
            }
            let new = || {
                Arc::new(Lane {
                    worker: Worker::new(self.name),
                    next: Mutex::default(),
                    running: Mutex::default(),
                })
            };
            lanes.entry(key).or_insert_with(new).clone()
        };
        lane.running.lock().cancel();
        // Dropped after the lock is gone: a job tells others when it goes.
        let replaced = lane.next.lock().replace(Box::new(job));
        if replaced.is_some() {
            return;
        }
        let worker = lane.worker.clone();
        worker.post(move || {
            let cancel = Cancel::new();
            *lane.running.lock() = cancel.clone();
            let job = lane.next.lock().take();
            if let Some(job) = job {
                job(&cancel);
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
