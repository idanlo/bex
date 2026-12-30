//! A terminal with a running shell, for the UI: every call here returns at once.
//!
//! Three threads belong to a session. `bex-term` starts the shell, waits for it and ends it. `bex-term-read` reads
//! what it shows. `bex-term-write` types, and exists only while there is something to type.

use std::{
    hash::{BuildHasher as _, Hasher as _, RandomState},
    io::{self, Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{error::Error, path::LocalPath, worker::Worker};
use memchr::memchr_iter;
use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::{
    emulator::{At, Effects, Emulator, Scroll, Select, Size},
    find::{Direction, Found, Query},
    links::Link,
    osc::{self, Mark},
    palette::Palette,
    pty::{self, Alarm, Woken},
    screen::{Modes, Screen},
    share::{self, LentDrive},
    shells::{Launch, Shell, ShellKind},
};

/// How a terminal behaves, whatever runs in it.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Lines kept above the screen. Each needs 24 bytes for every column, but only once there is output for it: a full
    /// history of 10,000 lines takes 24 MB at 100 columns, and 58 MB in a maximized window with 240.
    pub history: usize,
    /// Colours.
    pub palette: Palette,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            history: 10_000, // ux-spec.md, section 16
            palette: Palette::DARK,
        }
    }
}

/// How the shell is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// It is being started.
    #[default]
    Starting,
    /// It runs.
    Running,
    /// It ended by itself with this code, and all it had to say is on the screen. [`Session::restart`] starts it again.
    Exited(i32),
    /// It couldn't be started. The name for the message is [`Shell::program_name`].
    Failed(Error),
}

/// What the shell is doing, as far as it tells. PowerShell, Command Prompt and Git Bash do, with what Bex adds to their prompts.
///
/// Command Prompt doesn't say when a command starts, so that is taken from Enter. If the person has given it another
/// prompt with `prompt`, it doesn't say either when one has ended. [`Session::running_programs`] finds that out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    /// It hasn't said, or nothing of it can be seen to run.
    #[default]
    Unknown,
    /// It waits for a command.
    Prompt,
    /// A command runs.
    Running,
}

/// What happened since the last [`Session::take_news`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// The screen changed: draw it if it is in view.
    pub screen: bool,
    /// [`Session::title`] changed.
    pub title: bool,
    /// [`Session::folder`] changed.
    pub folder: bool,
    /// [`Session::activity`] changed, or changed and changed back: a command has run.
    pub activity: bool,
    /// [`Session::status`] changed.
    pub status: bool,
    /// The bell rang.
    pub bell: bool,
    /// A program put this on the clipboard.
    pub copy: Option<String>,
    /// The search has a result.
    pub found: Option<Found>,
}

/// A terminal and the shell in it. Dropping it ends the shell and everything that runs in its console.
///
/// All methods may be called on the main thread, except where they say that they block. They wait for a lock at most as
/// long as it takes to read 16 KB of output, a fraction of a millisecond.
///
/// After a call that changes the screen (scrolling, selecting, another size) draw it again. `wake` is only for what
/// happens by itself.
pub struct Session {
    shared: Arc<Shared>,
    finder: Worker,
    searches: Arc<AtomicU64>,
}

struct Shared {
    /// Never locked together with `state`.
    emulator: Mutex<Emulator>,
    state: Mutex<State>,
    launch: Launch,
    /// The shell that runs now. Threads of an earlier one have their own and stop when it says so.
    run: Mutex<Arc<Run>>,
    wake: Box<dyn Fn() + Send + Sync>,
    /// Somebody was told that there is something new to draw, and hasn't come for it yet.
    screen_due: AtomicBool,
    news_due: AtomicBool,
}

#[derive(Default)]
struct State {
    status: Status,
    activity: Activity,
    exit_code: Option<i32>,
    /// How many commands were typed.
    commands: u64,
    /// The next folder comes from a prompt of Bex.
    own_prompt: bool,
    title: Option<String>,
    folder: Option<LocalPath>,
    news: News,
    /// Until when a new prompt means that the shell has emptied the screen, and what that pushed into the history can
    /// go.
    clearing: Option<Instant>,
}

/// One run of a shell.
struct Run {
    /// What only the prompts know that Bex gave this shell.
    secret: String,
    /// The session doesn't want to know more from it.
    closing: AtomicBool,
    requests: Mutex<Requests>,
    typed: Mutex<Typed>,
    writer: Worker,
    /// 0 while there is none.
    process: AtomicU32,
    /// The folder on a share that the shell gets a drive letter for.
    lends_drive: OnceLock<LocalPath>,
    /// That letter, known from the first prompt on.
    drive: OnceLock<Option<LentDrive>>,
    /// Everything of it is gone.
    over: Flag,
}

#[derive(Default)]
struct Requests {
    size: Option<Size>,
    /// When a synchronized update has to be shown, finished or not.
    release: Option<Instant>,
    alarm: Option<Arc<dyn Alarm>>,
}

/// Keys on their way to the shell.
#[derive(Default)]
struct Typed {
    /// In pieces, because putting it all together would copy a long paste again and again while the caller waits.
    waiting: Vec<Vec<u8>>,
    /// Not there before the shell has started, after it has ended, and while it is in use.
    to: Option<Input>,
}

/// The way to the console, which reads a certain number of bytes at a time and doesn't care what they are. It takes a
/// sequence that arrives in two for something else: a program that is told of a paste would never hear that it ended.
struct Input {
    to: Box<dyn Write + Send>,
    /// At most so much hasn't been read yet.
    unread: usize,
}

/// The console reads at least this much at once: 4096 bytes in Windows 11 24H2. Less than there is only costs time.
const READ_AT_ONCE: usize = 256;
/// No sequence that is sent is longer.
const LONGEST_SEQUENCE: usize = 64;

impl Input {
    /// Writes so that each sequence is read in one piece. Blocks until there is room for everything.
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let torn = |at: &usize| {
                let end = bytes.len().min(at + LONGEST_SEQUENCE);
                self.unread + end > READ_AT_ONCE
            };
            let end = memchr_iter(0x1b, bytes).find(torn).unwrap_or(bytes.len());
            self.to.write_all(&bytes[..end])?;
            self.unread += end;
            bytes = &bytes[end..];
            if !bytes.is_empty() {
                self.to.flush()?;
                self.unread = 0;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Flag(Mutex<bool>, Condvar);

impl Flag {
    fn raise(&self) {
        *self.0.lock() = true;
        self.1.notify_all();
    }

    fn wait(&self, longest: Duration) -> bool {
        let until = Instant::now() + longest;
        let mut raised = self.0.lock();
        while !*raised && !self.1.wait_until(&mut raised, until).timed_out() {}
        *raised
    }
}

/// Keys that wait are put together up to this much. A longer text, a paste, stays by itself.
const PIECE: usize = 4096;

/// How much is read at once. The pipe holds as much.
const BUFFER: usize = 64 << 10;
/// How much of it is read under one lock. The UI may be waiting for it.
const SLICE: usize = 16 << 10;
/// A program that asks questions and never reads the answers doesn't get more of them than this.
const MAX_REPLIES: usize = 1 << 20;
/// How long the last output may take to arrive once the shell has ended.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// How long a shell may take to empty its screen.
const CLEARING: Duration = Duration::from_secs(1);

impl Session {
    /// Starts a shell. Returns at once: whether it worked is in [`status`](Self::status).
    ///
    /// `wake` is called on some thread when there is something new, and then not again before the UI has come for it
    /// with [`take_news`](Self::take_news) or [`update`](Self::update). However much a program prints, that is once
    /// per frame, and never for a terminal that isn't in view and doesn't get new titles.
    pub fn start(
        launch: Launch,
        size: Size,
        options: Options,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let session = Self::new(launch, size, options, Box::new(wake));
        session
            .shared
            .clone()
            .run(session.shared.run.lock().clone());
        session
    }

    /// A terminal without a shell, which shows what it is [`fed`](Self::feed). For tests and examples of the UI.
    pub fn detached(size: Size, options: Options) -> Self {
        let nothing = Shell::new("", "", ShellKind::Other, String::new());
        let launch = Launch::new(nothing, None);
        let session = Self::new(launch, size, options, Box::new(|| {}));
        session.shared.state.lock().status = Status::Running;
        session.shared.run.lock().over.raise();
        session
    }

    fn new(
        launch: Launch,
        size: Size,
        options: Options,
        wake: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        let state = State {
            folder: launch.folder.clone(),
            ..State::default()
        };
        let shared = Shared {
            emulator: Mutex::new(Emulator::new(size, options.history, options.palette)),
            state: Mutex::new(state),
            launch,
            run: Mutex::new(Run::new()),
            wake,
            screen_due: AtomicBool::new(false),
            news_due: AtomicBool::new(false),
        };
        Self {
            shared: Arc::new(shared),
            finder: Worker::new("bex-term-find"),
            searches: Arc::default(),
        }
    }

    /// Shows output as if a shell had written it.
    pub fn feed(&self, bytes: &[u8]) {
        let run = self.shared.run.lock().clone();
        self.shared.show(&run, bytes);
    }

    /// Starts the shell again after it has ended, in the folder where it was. What it had shown moves into the
    /// history.
    pub fn restart(&self) {
        let new = Run::new();
        let old = std::mem::replace(&mut *self.shared.run.lock(), new.clone());
        old.close();
        self.shared.emulator.lock().start_over();
        {
            let mut state = self.shared.state.lock();
            state.exit_code = None;
            state.clearing = None;
        }
        self.shared.tell(|state| {
            state.news.status = true;
            state.status = Status::Starting;
            state.news.activity |= state.activity != Activity::Unknown;
            state.activity = Activity::Unknown;
        });
        self.shared.changed();
        self.shared.clone().run(new);
    }

    /// Ends the shell and all programs in its console, as closing a console window does. Dropping the session does the
    /// same. Nothing is reported after this.
    pub fn close(&self) {
        self.shared.run.lock().close();
    }

    /// Blocks until the shell and its console are gone after [`close`](Self::close), or a time has passed. For tools
    /// and tests. Returns whether they are.
    pub fn wait_closed(&self, longest: Duration) -> bool {
        let run = self.shared.run.lock().clone();
        run.over.wait(longest)
    }

    // --- drawing ---------------------------------------------------------------------------------------------------

    /// Brings a screen up to date, copying only the rows that changed. Returns whether it looks different.
    ///
    /// Call it before drawing a frame, and only then: `wake` comes again for changes after this.
    pub fn update(&self, screen: &mut Screen) -> bool {
        // First, so that output arriving during the copy counts as new.
        self.shared.screen_due.store(false, Ordering::SeqCst);
        self.shared.emulator.lock().update(screen)
    }

    /// Takes what happened since the last time.
    pub fn take_news(&self) -> News {
        self.shared.news_due.store(false, Ordering::SeqCst);
        let news = std::mem::take(&mut self.shared.state.lock().news);
        News {
            // Looked at last, so that nobody hears of a prompt and not of the screen that has it.
            screen: self.shared.screen_due.load(Ordering::SeqCst),
            ..news
        }
    }

    /// Another number of columns and rows. Lines that don't fit are wrapped again.
    pub fn resize(&self, size: Size) {
        if self.shared.emulator.lock().resize(size) {
            let run = self.shared.run.lock().clone();
            run.request(|requests| requests.size = Some(size));
        }
    }

    /// Its size.
    pub fn size(&self) -> Size {
        self.shared.emulator.lock().size()
    }

    /// Other colours, for a change between light and dark.
    pub fn set_palette(&self, palette: Palette) {
        self.shared.emulator.lock().set_palette(palette);
    }

    // --- typing ----------------------------------------------------------------------------------------------------

    /// Types: what [`keys::action`](crate::keys::action) says to send, or a pasted text. Shows the end of the output
    /// and drops the selection, as people expect when they type.
    pub fn input(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        {
            let mut emulator = self.shared.emulator.lock();
            emulator.scroll(Scroll::Bottom);
            emulator.clear_selection();
        }
        if bytes.contains(&b'\r') {
            self.shared.tell(|state| {
                // The next prompt may be the one after this command, and what it printed has to stay.
                state.clearing = None;
                state.commands += 1;
                // Command Prompt doesn't say when a command starts, but it can only be after Enter.
                let silent = self.shared.launch.shell.kind == ShellKind::Cmd;
                if silent && state.activity != Activity::Running {
                    state.activity = Activity::Running;
                    state.news.activity = true;
                }
            });
        }
        self.send(bytes);
    }

    /// Sends bytes that aren't typing, such as the mouse in [`mouse::encode`](crate::mouse::encode): the view and the
    /// selection stay.
    pub fn report(&self, bytes: impl Into<Vec<u8>>) {
        self.send(bytes.into());
    }

    /// The terminal got or lost the keyboard. Some programs want to know.
    pub fn set_focus(&self, focused: bool) {
        let wanted = self.modes().contains(Modes::FOCUS);
        if wanted {
            self.send(if focused { "\x1b[I" } else { "\x1b[O" }.into());
        }
    }

    fn send(&self, bytes: Vec<u8>) {
        let run = self.shared.run.lock().clone();
        run.send(bytes);
    }

    /// What the program wants of keys and the mouse, now. The same as [`Screen::modes`] but never a frame old.
    pub fn modes(&self) -> Modes {
        self.shared.emulator.lock().modes()
    }

    // --- history ---------------------------------------------------------------------------------------------------

    /// Moves through the history.
    pub fn scroll(&self, scroll: Scroll) {
        self.shared.emulator.lock().scroll(scroll);
    }

    /// "Clear": empties the history and the screen, and keeps the prompt. While a command runs only the history goes,
    /// because emptying the screen is up to the shell.
    pub fn clear(&self) {
        let modes = {
            let mut emulator = self.shared.emulator.lock();
            emulator.clear_history();
            emulator.modes()
        };
        let keys = self.shared.launch.shell.clear_keys(modes);
        let mut state = self.shared.state.lock();
        if let Some(keys) = keys
            && state.activity == Activity::Prompt
            && !modes.contains(Modes::FULL_SCREEN)
        {
            state.clearing = Some(Instant::now() + CLEARING);
            drop(state);
            self.send(keys);
        }
    }

    // --- selection -------------------------------------------------------------------------------------------------

    /// Starts a selection where the mouse was pressed.
    pub fn select(&self, what: Select, at: At) {
        self.shared.emulator.lock().select(what, at);
    }

    /// Moves the end of the selection to the mouse. Also for Shift+click.
    pub fn extend_selection(&self, at: At) {
        self.shared.emulator.lock().extend_selection(at);
    }

    /// Selects everything, with the history.
    pub fn select_all(&self) {
        self.shared.emulator.lock().select_all();
    }

    /// Selects nothing. Returns whether something was.
    pub fn clear_selection(&self) -> bool {
        self.shared.emulator.lock().clear_selection()
    }

    /// The selected text for the clipboard. Lines that the terminal wrapped are whole again. `None` for nothing.
    pub fn selected_text(&self) -> Option<String> {
        let text = self.shared.emulator.lock().selected_text()?;
        Some(if cfg!(windows) {
            text.replace('\n', "\r\n")
        } else {
            text
        })
    }

    // --- finding ---------------------------------------------------------------------------------------------------

    /// Looks for a text in the history and on the screen while the person types it: marks all matches, selects the
    /// nearest one going up and brings it into view. The result comes as [`News::found`]. An empty text ends it.
    pub fn find(&self, text: &str, match_case: bool) {
        let query = Query::new(text, match_case);
        if query.is_none() {
            self.end_find();
            self.clear_selection();
            return;
        }
        self.search(Some(query), Direction::Up, true);
    }

    /// The next match. Goes round at the ends.
    pub fn find_next(&self, direction: Direction) {
        self.search(None, direction, false);
    }

    /// Counts the matches again, for when there is new output: only [`Screen::matches`] knows of that by itself. Neither
    /// the view nor the selection changes. The result comes as [`News::found`].
    pub fn count_matches(&self) {
        let number = self.searches.load(Ordering::SeqCst);
        let (shared, searches) = (self.shared.clone(), self.searches.clone());
        self.finder.post(move || {
            if searches.load(Ordering::SeqCst) == number {
                let found = shared.emulator.lock().count_matches();
                shared.tell(|state| state.news.found = Some(found));
            }
        });
    }

    /// Marks no more matches. The current one stays selected.
    pub fn end_find(&self) {
        self.searches.fetch_add(1, Ordering::SeqCst);
        self.shared.emulator.lock().highlight(None);
    }

    fn search(&self, query: Option<Option<Query>>, direction: Direction, stay: bool) {
        // With a new text, searches for an older one are of no use any more. A jump to the next match always counts.
        let number = match query {
            Some(_) => self.searches.fetch_add(1, Ordering::SeqCst) + 1,
            None => self.searches.load(Ordering::SeqCst),
        };
        let (shared, searches) = (self.shared.clone(), self.searches.clone());
        self.finder.post(move || {
            if searches.load(Ordering::SeqCst) != number {
                return;
            }
            let found = {
                let mut emulator = shared.emulator.lock();
                if let Some(query) = query {
                    emulator.highlight(query);
                }
                emulator.find(direction, stay)
            };
            shared.changed();
            shared.tell(|state| state.news.found = Some(found));
        });
    }

    // --- links -----------------------------------------------------------------------------------------------------

    /// The link or path under a cell of the view, for Ctrl+hover and Ctrl+click. Whether a path exists is for the
    /// caller to find out, off the main thread.
    pub fn link_at(&self, row: usize, column: usize) -> Option<Link> {
        self.shared.emulator.lock().link(row, column)
    }

    // --- what the shell says ---------------------------------------------------------------------------------------

    /// The shell.
    pub fn shell(&self) -> &Shell {
        &self.shared.launch.shell
    }

    /// How it is doing.
    pub fn status(&self) -> Status {
        self.shared.state.lock().status.clone()
    }

    /// Whether it waits for a command.
    pub fn activity(&self) -> Activity {
        self.shared.state.lock().activity
    }

    /// The exit code of the last command, from shells that tell it. Command Prompt doesn't.
    pub fn last_exit_code(&self) -> Option<i32> {
        self.shared.state.lock().exit_code
    }

    /// The title a program gave the window. `None` if there is none or it only names the shell.
    pub fn title(&self) -> Option<String> {
        self.shared.state.lock().title.clone()
    }

    /// The folder the shell is in: where it was started until it says something else. `None` is the person's home
    /// folder.
    ///
    /// Any program and any file that is shown can say so, until the next prompt. But a folder on another server than
    /// the one where the terminal was opened is only taken from Bex's own prompts: to look at `\\\\server\\share` sends the
    /// person's name and a proof of their password there.
    pub fn folder(&self) -> Option<LocalPath> {
        self.shared.state.lock().folder.clone()
    }

    /// Names of the programs that would end with this terminal, such as `robocopy`. For the question before closing.
    ///
    /// Blocks: asks Windows for all processes. Empty if only the shell runs.
    ///
    /// If that is Command Prompt, [`activity`](Self::activity) says that a command runs, and the shell doesn't do
    /// anything, then the person has given it a prompt that says nothing. The activity is unknown after that.
    pub fn running_programs(&self) -> Vec<String> {
        #[cfg(windows)]
        if let Some(shell) = self.process() {
            use crate::win::programs;
            let runs = |state: &State| state.activity == Activity::Running;
            let (commands, seems_to_run) = {
                let state = self.shared.state.lock();
                (state.commands, runs(&state))
            };
            let programs = programs::started_by(shell);
            let guessed = self.shell().kind == ShellKind::Cmd && seems_to_run;
            if guessed && programs.is_empty() && programs::is_idle(shell) {
                self.shared.tell(|state| {
                    if state.commands == commands && runs(state) {
                        state.activity = Activity::Unknown;
                        state.news.activity = true;
                    }
                });
            }
            return programs;
        }
        Vec::new()
    }

    /// The shell's process, while there is one.
    pub fn process(&self) -> Option<u32> {
        let id = self.shared.run.lock().process.load(Ordering::SeqCst);
        (id != 0).then_some(id)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
        // A full history is ten thousand pieces of memory. Freeing them would take a good part of a frame.
        let shared = self.shared.clone();
        self.finder.post(move || {
            let nothing = Emulator::new(Size::new(2, 1), 0, Palette::DARK);
            let old = std::mem::replace(&mut *shared.emulator.lock(), nothing);
            drop(old);
            #[cfg(windows)]
            crate::win::give_memory_back();
        });
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("shell", &self.shell().id)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Run {
    fn new() -> Arc<Self> {
        // Nobody who writes a file that is shown in a terminal can guess it: the standard library asks the system for
        // these numbers.
        let number = || RandomState::new().build_hasher().finish();
        Arc::new(Self {
            secret: format!("{:016x}{:016x}", number(), number()),
            closing: AtomicBool::new(false),
            requests: Mutex::default(),
            typed: Mutex::default(),
            writer: Worker::new("bex-term-write"),
            process: AtomicU32::new(0),
            lends_drive: OnceLock::new(),
            drive: OnceLock::new(),
            over: Flag::default(),
        })
    }

    /// The folder that a shell means, which may call a share by a letter it has only there.
    fn meant(&self, folder: LocalPath) -> LocalPath {
        let Some(share) = self.lends_drive.get() else {
            return folder;
        };
        let drive = self.drive.get_or_init(|| LentDrive::find(share, &folder));
        let meant = drive.as_ref().and_then(|drive| drive.on_share(&folder));
        meant.unwrap_or(folder)
    }

    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
        self.request(|_| {});
    }

    fn request(&self, change: impl FnOnce(&mut Requests)) {
        let mut requests = self.requests.lock();
        change(&mut requests);
        // Without an alarm the shell is only being started, and the requests are looked at after that.
        if let Some(alarm) = &requests.alarm {
            alarm.ring();
        }
    }

    fn send(self: &Arc<Self>, bytes: Vec<u8>) {
        let mut typed = self.typed.lock();
        match typed.waiting.last_mut() {
            Some(last) if last.len() + bytes.len() <= PIECE => last.extend(bytes),
            _ => typed.waiting.push(bytes),
        }
        self.write(typed);
    }

    fn reply(self: &Arc<Self>, bytes: Vec<u8>) {
        let waiting: usize = self.typed.lock().waiting.iter().map(Vec::len).sum();
        if waiting < MAX_REPLIES {
            self.send(bytes);
        }
    }

    fn write(self: &Arc<Self>, mut typed: MutexGuard<'_, Typed>) {
        if typed.waiting.is_empty() {
            return;
        }
        let Some(mut to) = typed.to.take() else {
            return; // the thread that has it will find this too
        };
        drop(typed);
        let run = self.clone();
        self.writer.post(move || {
            loop {
                let pieces = {
                    let mut typed = run.typed.lock();
                    if typed.waiting.is_empty() {
                        typed.to = Some(to);
                        return;
                    }
                    std::mem::take(&mut typed.waiting)
                };
                for bytes in pieces {
                    if let Err(e) = to.write(&bytes) {
                        log::debug!("the terminal takes no more input: {e}");
                        return;
                    }
                    if bytes.len() > PIECE {
                        // For when lines of a long paste are missed: from here on they are up to the console.
                        log::debug!("all {} bytes of a paste went to the console", bytes.len());
                    }
                }
            }
        });
    }
}

impl Shared {
    /// Tells the UI that there is something to draw.
    fn changed(&self) {
        if !self.screen_due.swap(true, Ordering::SeqCst) {
            (self.wake)();
        }
    }

    /// Changes the state, and wakes the UI if that is news.
    fn tell(&self, change: impl FnOnce(&mut State)) {
        let news = {
            let mut state = self.state.lock();
            change(&mut state);
            state.news != News::default()
        };
        if news && !self.news_due.swap(true, Ordering::SeqCst) {
            (self.wake)();
        }
    }

    fn end(&self, run: &Run, status: Status) {
        if !run.is_closing() {
            self.tell(|state| {
                state.status = status;
                state.news.status = true;
            });
        }
    }

    fn run(self: Arc<Self>, run: Arc<Run>) {
        let failed = {
            let (shared, run) = (self.clone(), run.clone());
            thread::Builder::new()
                .name("bex-term".into())
                .spawn(move || {
                    let status = shared.watch(&run);
                    run.process.store(0, Ordering::SeqCst);
                    *run.typed.lock() = Typed::default();
                    shared.end(&run, status);
                    run.over.raise();
                })
                .err()
        };
        if let Some(e) = failed {
            self.end(&run, Status::Failed(e.into()));
            run.over.raise();
        }
    }

    /// Starts the shell and stays with it until it has ended. This is the `bex-term` thread.
    fn watch(self: &Arc<Self>, run: &Arc<Run>) -> Status {
        let mut size = self.emulator.lock().size();
        let mut start = self.launch.start(&run.secret);
        if let Some(folder) = self.state.lock().folder.clone()
            && self.launch.folder.as_ref() != Some(&folder)
        {
            let launch = Launch {
                folder: Some(folder),
                ..self.launch.clone()
            };
            start = launch.start(&run.secret);
        }
        let mut letters = 0;
        if let Some(folder) = start.lends_drive.take() {
            letters = share::drive_letters();
            let _ = run.lends_drive.set(folder);
        }
        let pty = match pty::start(&start, size) {
            Ok(pty) => pty,
            Err(e) => return Status::Failed(e),
        };
        run.process.store(pty.process, Ordering::SeqCst);
        #[cfg(windows)]
        self.emulator.lock().begin_console();
        run.requests.lock().alarm = Some(pty.alarm);

        let read = Arc::new(Flag::default());
        let reader = {
            let (shared, run, read, output) = (self.clone(), run.clone(), read.clone(), pty.output);
            thread::Builder::new()
                .name("bex-term-read".into())
                .spawn(move || {
                    shared.read(&run, output);
                    read.raise();
                })
        };
        if let Err(e) = reader {
            pty.console.close();
            return Status::Failed(e.into());
        }
        if !run.is_closing() {
            self.tell(|state| {
                state.status = Status::Running;
                state.news.status = true;
            });
        }
        {
            let mut typed = run.typed.lock();
            typed.to = Some(Input {
                to: pty.input,
                unread: 0,
            });
            run.write(typed);
        }

        let mut release = None;
        let code = loop {
            if run.is_closing() {
                break None;
            }
            let wanted = {
                let mut requests = run.requests.lock();
                release = requests.release.take().or(release);
                requests.size.take()
            };
            if let Some(wanted) = wanted.map(Size::clamped)
                && (wanted.columns, wanted.rows) != (size.columns, size.rows)
            {
                size = wanted;
                if let Err(e) = pty.console.resize(size) {
                    log::warn!("the terminal can't change its size: {e}");
                }
            }
            match pty.console.wait(release) {
                Woken::Exited(code) => break Some(code),
                Woken::TimeUp => release = self.release(run),
                Woken::Rung => {}
            }
        };
        // Ends what else runs in the console. The output stays open until all of it was read, by the other thread.
        run.requests.lock().alarm = None;
        pty.console.close();
        if !read.wait(LAST_WORDS) {
            log::warn!("the output of a terminal hasn't ended with it");
        }
        match (run.lends_drive.get(), run.drive.get()) {
            (_, Some(Some(drive))) => drive.take_back(),
            // Closed before the first prompt, so nobody knows which letter it is, or whether there is one.
            (Some(folder), None) => share::take_back_new(folder, letters),
            _ => {}
        }
        // Without a code the session doesn't listen any more.
        Status::Exited(code.unwrap_or_default())
    }

    /// Shows an update that a program began and hasn't ended in time. Returns when to look again.
    fn release(self: &Arc<Self>, run: &Arc<Run>) -> Option<Instant> {
        let mut emulator = self.emulator.lock();
        let until = emulator.held_until()?;
        if until > Instant::now() {
            return Some(until);
        }
        let effects = emulator.release();
        drop(emulator);
        self.react(run, effects);
        None
    }

    /// Reads everything the console shows. This is the `bex-term-read` thread.
    fn read(self: &Arc<Self>, run: &Arc<Run>, mut output: Box<dyn Read + Send>) {
        let mut buffer = vec![0; BUFFER];
        loop {
            let length = match output.read(&mut buffer) {
                Ok(0) | Err(_) => return, // the console is gone
                Ok(length) => length,
            };
            for slice in buffer[..length].chunks(SLICE) {
                // While closing it still has to be read: the console waits for that before it ends.
                if run.is_closing() {
                    break;
                }
                let shown = catch_unwind(AssertUnwindSafe(|| self.show(run, slice)));
                if shown.is_err() {
                    // The panic hook has logged where. What the program wrote is lost, but not the shell.
                    let mut emulator = self.emulator.lock();
                    emulator.recover();
                }
            }
        }
    }

    fn show(self: &Arc<Self>, run: &Arc<Run>, bytes: &[u8]) {
        let mut emulator = self.emulator.lock();
        // Again, now that nobody can start the next shell in between.
        if run.is_closing() {
            return;
        }
        let effects = emulator.feed(bytes);
        let held = emulator.held_until();
        // Hands the lock to the UI if it waits. A normal unlock would let this thread take it again and again.
        MutexGuard::unlock_fair(emulator);
        if held.is_some() {
            let mut requests = run.requests.lock();
            if requests.release.is_none() {
                requests.release = held;
                if let Some(alarm) = &requests.alarm {
                    alarm.ring();
                }
            }
        }
        self.react(run, effects);
    }

    fn react(self: &Arc<Self>, run: &Arc<Run>, mut effects: Effects) {
        if !effects.replies.is_empty() {
            run.reply(std::mem::take(&mut effects.replies));
        }
        // Before the news: see `take_news`.
        if effects.drawn {
            self.changed();
        }
        let mut cleared = false;
        if effects.has_news() {
            // Reading the text takes long enough to do it without a lock.
            let copy = effects.marks.iter().rev().find_map(|mark| match mark {
                Mark::Copy(command) => osc::copied_text(command),
                _ => None,
            });
            self.tell(|state| {
                // What an earlier shell had to say must not get into the state of the next.
                if !run.is_closing() {
                    cleared = self.take_in(run, state, &effects);
                    state.news.copy = copy.or(state.news.copy.take());
                }
            });
        }
        if cleared {
            self.emulator.lock().clear_history();
            self.changed();
        }
    }

    /// Whether a folder can be taken from anybody who says that the shell is there. See [`Session::folder`].
    fn is_near(&self, folder: &LocalPath) -> bool {
        let Some(server) = folder.server() else {
            return true;
        };
        // `Shell::folder` makes this one of a folder in Linux.
        let linux = matches!(self.launch.shell.kind, ShellKind::Wsl(_))
            && server.eq_ignore_case("wsl.localhost".into());
        let opened = self.launch.folder.as_ref();
        let opened = opened.and_then(|folder| folder.server());
        linux || opened.is_some_and(|opened| server.eq_ignore_case(opened))
    }

    /// Returns whether the shell has just emptied its screen for [`Session::clear`].
    fn take_in(&self, run: &Run, state: &mut State, effects: &Effects) -> bool {
        let shell = &self.launch.shell;
        let mut cleared = false;
        for mark in &effects.marks {
            let activity = state.activity;
            match mark {
                Mark::Folder(reported) => {
                    let ours = std::mem::take(&mut state.own_prompt);
                    let folder = shell.folder(reported).map(|folder| run.meant(folder));
                    let folder = folder.filter(|folder| ours || self.is_near(folder));
                    if folder.is_some() && state.folder != folder {
                        state.folder = folder;
                        state.news.folder = true;
                    }
                }
                Mark::Prompt(from) => {
                    state.own_prompt = from.as_ref() == Some(&run.secret);
                    state.activity = Activity::Prompt;
                    let clearing = state.clearing.take();
                    cleared |= clearing.is_some_and(|until| Instant::now() <= until);
                }
                Mark::Running => state.activity = Activity::Running,
                Mark::Done(code) => state.exit_code = *code,
                Mark::Copy(_) | Mark::Win32Input(_) => {}
            }
            // Also when a command was so quick that it has ended by now.
            state.news.activity |= state.activity != activity;
        }
        if let Some(title) = &effects.title {
            let said = title.as_deref();
            let folder = said.and_then(|title| shell.folder_in_title(title));
            let folder = folder.filter(|folder| self.is_near(folder));
            if folder.is_some() && state.folder != folder {
                state.folder = folder;
                state.news.folder = true;
            }
            let title = title.as_deref().and_then(|title| shown_title(title, shell));
            if state.title != title {
                state.title = title;
                state.news.title = true;
            }
        }
        state.news.bell |= effects.bell;
        cleared
    }
}

/// What of a window title is worth showing on a tab. The console begins with the path of the shell
/// (`C:\WINDOWS\system32\cmd.exe - ping  127.0.0.1`), and that alone says nothing.
fn shown_title(title: &str, shell: &Shell) -> Option<String> {
    let title = title.trim();
    let title = title.strip_prefix("Administrator: ").unwrap_or(title);
    let (first, rest) = title.split_once(" - ").unwrap_or((title, ""));
    let file = first.rsplit(['\\', '/']).next().unwrap_or(first).trim();
    let names_the_shell = [shell.program_name(), &shell.name, &shell.id]
        .iter()
        .any(|name| file.eq_ignore_ascii_case(name));
    let title = if names_the_shell { rest } else { title };
    let words: Vec<&str> = title.split_whitespace().collect();
    (!words.is_empty()).then(|| words.join(" "))
}

#[cfg(test)]
mod tests;
