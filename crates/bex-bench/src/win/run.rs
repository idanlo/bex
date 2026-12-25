//! A run: makes the data, measures the parts in turn, writes the results, cleans up.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use windows::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::{VK_DOWN, VK_HOME, VK_MENU, VK_RETURN, VK_UP},
        WindowsAndMessaging::WINDOWPLACEMENT,
    },
};

use super::{
    console,
    desktop::{self, Sheet, Window},
    engines,
    explorer::{self, Column, List},
    facts, input,
    process::{self, Program, Start, Starting},
    screen::{self, Area, Seen, Until, ms},
};
use crate::{
    Fail, Options,
    data::{self, Amounts, Home, SEED},
    html,
    report::{
        Fact, LISTENER, Line, Private, Report, Row, Scenario, Turn, Unit, engine_fact, engine_note,
    },
    stop,
};

const EXPLORER: &str = "File Explorer";
const BEX: &str = "Bex";
/// The folders that are opened. The letters keep them in this order in every program.
const FOLDERS: [&str; 3] = ["a 1000 files", "b 10000 files", "c 100000 files"];
/// So long without a change means that a list is settled.
const QUIET: Duration = Duration::from_millis(1000);
const PATIENCE: Duration = Duration::from_secs(30);
/// How much later the kit looks once more, whether a settled list really was one.
const LATER: Duration = Duration::from_secs(2);
/// Two pictures of the same list: up to this part of the pixels may differ (a frame around a row, a new icon). A list in
/// another order differs in more.
const SAME_LIST: f64 = 0.01;
/// If one engine takes longer than this for a single run, all of them get four counted runs instead of eight.
const SLOW: f64 = 20_000.0;
const TOO_LONG: &str = "it did not finish in four minutes";
/// Windows keeps the list of a folder on a server for ten seconds unless somebody has changed that.
const SHARE_FORGETS: Duration = Duration::from_secs(12);
const OURS: &str = "Bex's engine (in this kit)";
const THEIRS: &str = "Explorer's engine (IFileOperation)";
/// The commit this kit was built from. `tools/bench-kit` sets it.
const COMMIT: &str = match option_env!("BEX_BENCH_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
/// The SHA-256 of the bex.exe that `tools/bench-kit` packed this kit with, after it had compared the engine's source.
const PACKED_WITH: Option<&str> = option_env!("BEX_BENCH_BEX");

/// The numbers of File Explorer's memory. "The kit's first window", because the person has had one before it: the one of
/// the kit's folder.
const ADDED: &str = "added by the kit's first window";
const BEFORE: &str = "before the kit opened a window of it";
const WITH: &str = "all of it, with the kit's first window";

pub fn main(options: Options) -> ExitCode {
    // Before the first line is printed: from then on a click could stop it.
    let steady = console::Steady::new();
    // SAFETY: the first calls of the process: how it sees pixels, and COM for this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    facts::listen_for_stop();
    let mut has_tables = false;
    let result = run(&options, &mut has_tables);
    // The time in it stands still from now on.
    console::title("Bex benchmark");
    let code = match result {
        Ok(()) => 0,
        Err(fail) if fail.stopped => {
            eprintln!("\nStopped. Nothing was left behind.");
            if !has_tables {
                eprintln!(
                    "There are no results: it was stopped before the first table was finished."
                );
            }
            3
        }
        Err(fail) => {
            eprintln!("\nThe benchmark could not run to its end: {}.", fail.why);
            1
        }
    };
    drop(steady);
    stop::cleaned();
    if facts::owns_console() {
        println!("\nPress Enter to close this window.");
        let _ = io::stdin().read_line(&mut String::new());
    }
    ExitCode::from(code)
}

/// `has_tables` says whether any table was finished, also if the run did not reach its end.
fn run(options: &Options, has_tables: &mut bool) -> Result<(), Fail> {
    if !facts::is_alone() {
        return Err(Fail::new("another benchmark is running on this PC"));
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let folder = match (&options.data, &local) {
        (Some(folder), _) => folder.join("BexBench"),
        (None, Some(local)) => local.join("BexBench"),
        (None, None) => {
            return Err(Fail::new(
                "%LOCALAPPDATA% is not set. Give a folder with --data",
            ));
        }
    };
    let share = options.share.as_ref().map(|folder| folder.join("BexBench"));
    let keep = ["results"];
    let _parents = Parents::of([Some(&folder), share.as_ref()]);
    if options.clean {
        for folder in [Some(&folder), share.as_ref()]
            .into_iter()
            .flatten()
            .filter(|folder| folder.exists())
        {
            Home::at(folder)?.remove(&keep)?;
        }
        println!("Clean.");
        return Ok(());
    }

    let home = Home::at(&folder)?;
    // An earlier run that was killed may have left something.
    home.remove(&keep)?;
    let home = Home::at(home.path())?;
    // Beside the program, where the person sees them. Tried now and not after a quarter of an hour.
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("results")));
    let can_be_written = |folder: &Path| {
        let probe = folder.join("probe.tmp");
        let made = fs::create_dir_all(folder).and_then(|()| fs::write(&probe, ""));
        let _ = fs::remove_file(&probe);
        made.is_ok()
    };
    let results = match (&options.results, beside) {
        (Some(folder), _) if can_be_written(folder) => folder.clone(),
        (Some(_), _) => {
            let _ = home.remove(&keep);
            return Err(Fail::new("the folder for the results can't be written"));
        }
        (None, Some(folder)) if can_be_written(&folder) => folder,
        _ => home.join("results"),
    };
    let share = share.map(|folder| {
        // Here too an earlier run may have left something.
        Home::at(&folder)?.remove(&[])?;
        Home::at(&folder)
    });
    let share = match share.transpose() {
        Ok(share) => share,
        Err(e) => {
            let _ = home.remove(&keep);
            return Err(e);
        }
    };
    let finished = Bench::new(options, home.clone(), share.clone()).and_then(|mut bench| {
        let measured = bench.measure();
        stop::cleaning();
        bench.put_explorer_back();
        bench.close_what_is_left();
        // Also half a run is worth keeping, and says that it is one.
        let written = bench.write(&results, measured.as_ref().err());
        *has_tables = !bench.report.scenarios.is_empty();
        measured.and(written)
    });
    stop::cleaning();
    println!("\nRemoving the test data ...");
    let removed = home.remove(&keep);
    let share_removed = share.map_or(Ok(()), |share| share.remove(&[]));
    finished?;
    removed.and(share_removed)?;
    println!("Done.");
    Ok(())
}

/// Folders that were not there yet when the kit was given a place in them. Dropping this removes them again, if nothing
/// is in them.
struct Parents(Vec<PathBuf>);

impl Parents {
    fn of<const N: usize>(folders: [Option<&PathBuf>; N]) -> Self {
        let above = folders.into_iter().flatten().flat_map(|folder| {
            let above = folder.ancestors().skip(1);
            above.take_while(|folder| fs::symlink_metadata(folder).is_err())
        });
        Self(above.map(PathBuf::from).collect())
    }
}

impl Drop for Parents {
    fn drop(&mut self) {
        for folder in &self.0 {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Who is measured.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bex,
    Explorer,
    /// Something this kit knows nothing about.
    Other,
}

#[derive(Clone)]
struct Contender {
    name: String,
    kind: Kind,
    exe: PathBuf,
}

/// A window of a program that is measured. Dropping it closes the window and, except for Explorer, ends the program.
struct Open {
    window: Window,
    program: Option<Program>,
}

impl Open {
    /// The processes to count: the whole program, and for Explorer the process its window lives in, which is the one
    /// with the taskbar and the desktop.
    fn processes(&self) -> Vec<u32> {
        self.program
            .as_ref()
            .map_or_else(|| vec![self.window.process()], Program::processes)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let most = if self.program.is_some() { 2500 } else { 5000 };
        self.window.close_and_wait(Duration::from_millis(most));
        if let Some(program) = &self.program {
            stop::anyway(|| program.wait(Duration::from_millis(2500))).ok();
        }
    }
}

struct Bench<'a> {
    options: &'a Options,
    home: Home,
    share: Option<Home>,
    amounts: Amounts,
    /// With the warm-up.
    rounds: usize,
    contenders: Vec<Contender>,
    sheet: Sheet,
    /// Where every window goes.
    place: Area,
    /// The rectangle in the middle of the list that is watched.
    list: Area,
    /// Explorer's windows that are the person's: they were there before the kit did anything.
    theirs: Vec<Window>,
    /// Where Explorer's windows were before this.
    explorer_was: Arc<Mutex<Option<WINDOWPLACEMENT>>>,
    report: Report,
    /// Name, width and pixels.
    pictures: Vec<(String, usize, Vec<u32>)>,
    began: Instant,
    /// The parts of this run in their order, in words, and how many of them have begun.
    plan: Vec<String>,
    begun: usize,
    /// What the line at the lower right says, and when it said it last.
    said: RefCell<(String, Instant)>,
    /// What is measured now.
    title: String,
    /// Explorer opens its windows somewhere else than where its last one was closed.
    strays: bool,
    /// The rectangle that is watched in Explorer: as large and as high as `list`, at the left edge of its own list.
    explorer_list: Area,
    /// Why nothing can be measured in Explorer's windows.
    no_explorer: Option<String>,
    /// Memory of the programs with the largest folder open.
    memory: Option<Scenario>,
    /// Processor time of Explorer's process before the kit had opened a window, in ms a second.
    alone: Option<f64>,
    /// How fresh the process of File Explorer was before the run.
    fresh: Fresh,
    /// The bex.exe that is measured, if this kit was packed with it: then both have the same engine.
    packed_with: Option<String>,
    /// How busy the PC was before the run, in percent.
    busy: f64,
    /// Whether somebody listened to accessibility events, and whether there was a screen reader, before the run.
    listeners: (bool, bool),
    /// How far Bex's window reaches beyond what its settings say, on each side: they leave out the invisible frame that
    /// Windows puts around every window. Known after its first start.
    bex_frame: Cell<[i32; 4]>,
    /// How the list of a program looks at rest, by program and folder, as it was after the second look.
    at_rest: HashMap<String, Vec<u32>>,
}

impl<'a> Bench<'a> {
    fn new(options: &'a Options, home: Home, share: Option<Home>) -> Result<Self, Fail> {
        let mut report = Report::default();
        let mut amounts = if options.quick {
            Amounts::QUICK
        } else if options.small {
            Amounts::SMALL
        } else {
            Amounts::NORMAL
        };
        let free = facts::free_room(home.path()).unwrap_or(0);
        if free < amounts.room() {
            if options.quick || free < Amounts::SMALL.room() {
                let gb = |bytes: u64| bytes as f64 / f64::from(1 << 30);
                return Err(Fail::new(format!(
                    "there is not enough free disk: {:.1} GB, and this needs {:.1} GB at least",
                    gb(free),
                    gb(amounts.room().min(Amounts::SMALL.room()))
                )));
            }
            amounts = Amounts::SMALL;
            report.warnings.push(
                "The disk had too little room for the normal files, so the small ones were used."
                    .into(),
            );
        }
        let bex = find_bex(options)?;
        // Bex gets the variables of this process: a data folder of the kit's own, and the log.
        // SAFETY: Windows guards its variables itself, and no other thread of this process reads them now.
        unsafe {
            std::env::set_var("BEX_DATA_DIR", home.join("bex-data"));
            std::env::set_var("BEX_PERF", "1");
            // Nobody is there to press OK if it can't open its window.
            std::env::set_var("BEX_NO_BOX", "1");
        }
        wait_for_closed_explorer()?;

        let (work, scale) = (desktop::work_area(), desktop::scale());
        let pixels = |size: f64| (size * scale).round() as i32;
        // 1240 x 820 as at 100%, or what fits.
        let (w, h) = (
            pixels(1240.0).min(work.w - pixels(24.0)),
            pixels(820.0).min(work.h - pixels(24.0)),
        );
        let place = Area {
            x: work.x + pixels(12.0),
            y: work.y + pixels(12.0),
            w,
            h,
        };
        // To the right of the widest navigation pane and below the third row, down to the status bar.
        let (left, top) = (pixels(270.0), pixels(290.0));
        let list = Area {
            x: place.x + left,
            y: place.y + top,
            w: pixels(440.0).min(w - left - pixels(40.0)),
            h: pixels(320.0).min(h - top - pixels(50.0)),
        };
        if list.w < pixels(200.0) || list.h < pixels(100.0) {
            return Err(Fail::new(
                "the screen is too small: there is no room for a window with a list in it",
            ));
        }

        let system = process::system_folder();
        let explorer = system.parent().unwrap_or(&system).join("explorer.exe");
        let contender = |name: &str, kind, exe| Contender {
            name: name.into(),
            kind,
            exe,
        };
        let mut contenders = vec![
            contender(BEX, Kind::Bex, bex),
            contender(EXPLORER, Kind::Explorer, explorer),
        ];
        for (name, exe) in &options.also {
            contenders.push(contender(name, Kind::Other, exe.clone()));
        }
        facts::stay_awake();
        let sheet = Sheet::new()?;
        Ok(Self {
            options,
            home,
            share,
            amounts,
            rounds: if options.quick { 5 } else { 9 },
            contenders,
            sheet,
            place,
            list,
            theirs: desktop::of_explorer(),
            explorer_was: Arc::default(),
            report,
            pictures: Vec::new(),
            began: Instant::now(),
            plan: Vec::new(),
            begun: 0,
            said: RefCell::new((String::new(), Instant::now())),
            title: String::new(),
            strays: false,
            explorer_list: list,
            no_explorer: None,
            memory: None,
            alone: None,
            fresh: Fresh::now(),
            packed_with: None,
            busy: 0.0,
            listeners: facts::listeners(),
            bex_frame: Cell::default(),
            at_rest: HashMap::new(),
        })
    }

    fn measure(&mut self) -> Result<(), Fail> {
        self.look_at_the_screen()?;
        println!("Looking at the PC ...");
        self.busy = facts::busy(Duration::from_secs(5))?;
        if self.options.first_start {
            return self.first_start();
        }
        self.describe()?;
        let wants = |part| self.options.wants(part);
        let share = self.share.is_some();
        let [few, _, many] = self.amounts.folders.map(thousands);
        let plan = [
            ("start", MEMORY.to_owned()),
            ("start", format!("starting in a folder of {few} files")),
            ("start", format!("starting in a folder of {many} files")),
            ("open", "opening a folder".into()),
            ("sort", "sorting".into()),
            ("idle", "doing nothing".into()),
            ("copy", "copying and deleting small files".into()),
            ("copy", "copying one large file".into()),
            ("zip", "a zip of small files".into()),
            ("zip", "a zip of one large file".into()),
            ("share", "the test folders on the network share".into()),
            ("share", "opening a folder on the network share".into()),
            ("share", "copying small files on the network share".into()),
            (
                "share",
                "copying one large file on the network share".into(),
            ),
        ];
        let plan = plan.into_iter();
        self.plan = std::iter::once("the test data".to_owned())
            .chain(
                plan.filter(|(part, _)| wants(part) && (share || *part != "share"))
                    .map(|(_, what)| what),
            )
            .collect();
        self.say_what_is_missing();
        self.make_data()?;
        let looks = ["start", "open", "sort", "idle"].into_iter().any(wants);
        if self.options.wants("start") {
            // Before anything else touches Explorer: its process grows with every window that it ever had.
            self.part(Self::explorer_alone)?;
        }
        if looks {
            self.prepare_explorer(&self.home.clone())?;
        }
        if self.options.wants("start") {
            self.part(|run| run.start(0))?;
            self.part(|run| run.start(2))?;
        }
        if self.options.wants("open") {
            let folders: &[usize] = if self.options.quick {
                &[0, 2]
            } else {
                &[0, 1, 2]
            };
            let title = "Opening a folder in an open window";
            let root = self.home.join("open");
            self.part(|run| run.open(title, root, folders, false))?;
        }
        if self.options.wants("sort") {
            self.part(Self::sort)?;
        }
        if self.options.wants("idle") {
            self.part(Self::idle)?;
        }
        if self.options.wants("copy") {
            self.part(|run| run.copy(false))?;
            self.part(|run| run.copy(true))?;
        }
        if self.options.wants("zip") {
            self.part(|run| run.zip(false))?;
            self.part(|run| run.zip(true))?;
        }
        if self.options.wants("share")
            && let Some(share) = self.share.clone()
            && self.part(Self::fill_the_share)?
        {
            let title = "Opening a folder on the network share";
            self.part(|run| run.open(title, share.join("open"), &[0, 1], true))?;
            for large in [false, true] {
                self.part(|run| run.copy_to(&share, large, "on the network share"))?;
            }
        }
        Ok(())
    }

    /// What somebody could look for in the results and why it is not there.
    fn say_what_is_missing(&mut self) {
        let mut add = |what: &str| self.report.not_measured.push(what.into());
        add(
            "Deleting one large file: it is almost no work, so the number would only say how long the engine's own \
             process takes to start.",
        );
        add(
            "Graphics memory: Windows counts what a program keeps there apart from the memory in the table, and on many \
             PCs it is ordinary memory too. Bex draws everything through Direct3D, so its true use is higher than its \
             number here. What Windows' window manager keeps for either program is missing as well.",
        );
        add(
            "Scrolling, finding a name, the size of a folder tree, previews, and \"Compress to\" in the menu of Windows \
             11 24H2.",
        );
        if self.options.quick {
            add("A folder of 10,000 files: only in a normal run.");
        }
        if self.share.is_none() {
            add("A network share: none was named (--share).");
        }
        if self.options.also.is_empty() {
            add("Other file explorers: none was named (--also).");
        }
        if !self.options.only.is_empty() {
            let only = self.options.only.join(", ");
            add(&format!(
                "Everything but these parts, which the person asked for: {only}."
            ));
        }
    }

    /// One part of the run. If it can't be done at all, that is a result too, and the others still have their turn.
    /// Says whether it could be done.
    fn part(&mut self, measure: impl FnOnce(&mut Self) -> Result<(), Fail>) -> Result<bool, Fail> {
        match measure(self) {
            Err(e) if !e.stopped => {
                let mut scenario = Scenario {
                    title: self.title.clone(),
                    done_means: "this part could not be measured at all.".into(),
                    ..Scenario::default()
                };
                scenario.row("All programs", "everything").fail(&e.why);
                self.report.scenarios.push(scenario);
                self.report.warnings.push(format!(
                    "One part could not be measured at all: {}.",
                    self.title
                ));
                Ok(false)
            }
            result => result.map(|()| true),
        }
    }

    /// Whether pixels can be read at all. A locked PC or a minimized Remote Desktop window has none.
    fn look_at_the_screen(&self) -> Result<(), Fail> {
        self.sheet.window().front()?;
        input::point_at(self.place.x + 4, self.place.y + self.place.h - 4)?;
        screen::settle(
            self.list,
            Duration::from_millis(300),
            Duration::from_secs(5),
        )?;
        let (picture, _) = screen::look(self.list)?;
        if picture
            .iter()
            .all(|pixel| pixel & 0x00ff_ffff == desktop::SHEET)
        {
            return Ok(());
        }
        Err(Fail::new(
            "the kit can't see its own window on the screen. Is the PC locked, the Remote Desktop window minimized, or \
             does another window stay in front of everything",
        ))
    }

    /// The time so far, at the lower right of the screen and in the title of the black window, so that something moves
    /// while a part takes minutes. Only between two measurements, with a rest after it.
    fn alive(&self) {
        let mut said = self.said.borrow_mut();
        if said.1.elapsed() < Duration::from_millis(900) {
            return;
        }
        said.1 = Instant::now();
        let seconds = self.began.elapsed().as_secs();
        let time = format!("{}:{:02}", seconds / 60, seconds % 60);
        self.sheet.say(&format!(
            "Bex benchmark, {time}, {}. Please do not touch the mouse or the keyboard. Ctrl+C stops it",
            said.0
        ));
        console::title(&format!("Bex benchmark, {time}, {}", said.0));
    }

    fn begin(&mut self, title: &str) {
        self.begun += 1;
        let mut letters = title.chars();
        self.title = letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect())
            .unwrap_or_default();
        let minutes = self.began.elapsed().as_secs_f64() / 60.0;
        let text = format!("part {} of {}: {title}", self.begun, self.plan.len());
        println!("[{minutes:4.1} min]  P{}", &text[1..]);
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        self.said.replace((text, long_ago));
        self.alive();
    }

    fn describe(&mut self) -> Result<(), Fail> {
        let busy = self.busy;
        self.report.computer = facts::computer(self.home.path());
        let bex = &self.contenders[0].exe;
        let version = |file: &Path| facts::version(file).unwrap_or_else(|| "unknown".into());
        let kit = std::env::current_exe().map_err(|e| Fail::new(e.to_string()))?;
        let bex_version = version(bex);
        // With the build, as Properties, Details of bex.exe says it.
        let bex_build = facts::product(bex).unwrap_or_else(|| bex_version.clone());
        let bex_sha = sha256(bex)?;
        // In one piece in the program, where `tools/bench-kit` looks for it: a plain comparison is taken apart.
        if std::hint::black_box(PACKED_WITH) == Some(bex_sha.as_str()) {
            self.packed_with = Some(bex_build.clone());
        }
        let mut facts = vec![
            Fact::new("Bex", format!("{bex_build}, SHA-256 {bex_sha}")),
            Fact::new(
                "File Explorer",
                facts::explorer_version(&self.contenders[1].exe),
            ),
            Fact::new(
                "Windows' tar.exe",
                format!(
                    "{}. It makes the zips that all programs extract",
                    version(&process::system_folder().join("tar.exe"))
                ),
            ),
            Fact::new(
                "This kit",
                format!(
                    "BexBench {}, built from commit {COMMIT}, SHA-256 {}. {}",
                    env!("CARGO_PKG_VERSION"),
                    sha256(&kit)?,
                    engine_fact(COMMIT, self.packed_with.as_deref())
                ),
            ),
        ];
        for other in &self.contenders[2..] {
            facts.push(Fact::new(
                &other.name,
                format!("{}, SHA-256 {}", version(&other.exe), sha256(&other.exe)?),
            ));
        }
        let Area {
            w: list_w,
            h: list_h,
            ..
        } = self.list;
        facts.extend([
            Fact::new(
                "Processors in use just before the run",
                format!("{busy:.0}% (5 seconds)"),
            ),
            Fact::new(
                "Watched part of the screen",
                format!(
                    "{list_w} x {list_h} pixels of the list, copied from the screen without a pause"
                ),
            ),
            Fact::new(
                "Test data",
                format!("made by this kit from the seed {SEED}; the same seed gives the same files on every PC"),
            ),
            Fact::new(
                "Settings",
                "Bex with its default settings but the preview pane closed, a data folder of its own, tabs of last \
                 time not opened again, and its timing log on (BEX_PERF=1). File Explorer as this person has it, with the \
                 test folders in the view that is named here",
            ),
        ]);
        self.report.conditions = facts;
        self.report.mode = if self.options.quick {
            "quick"
        } else if self.amounts.large_mb == Amounts::SMALL.large_mb {
            "normal, with smaller files"
        } else {
            "normal"
        }
        .into();
        let warnings = &mut self.report.warnings;
        if !super::pretended().is_empty() {
            warnings.push(format!(
                "This run was a test of the kit itself (BEX_BENCH_PRETEND={}). Its numbers and its failures are not real.",
                super::pretended()
            ));
        }
        if self.options.quick {
            warnings.push(
                "A quick run: four runs for each number instead of eight, smaller files, and no folder of 10,000 files. \
                 Not for publishing."
                    .into(),
            );
        }
        let three = |version: &str| version.split('.').take(3).collect::<Vec<_>>().join(".");
        if three(&bex_version) != three(env!("CARGO_PKG_VERSION")) {
            warnings.push(format!(
                "Two versions of Bex: bex.exe is {bex_build}, and this kit was built from {}, commit {COMMIT}. Copying, \
                 deleting and zips are measured with the kit's own engine, so those numbers belong to another version \
                 than the rest. Use the bex.exe that came with this kit, or the kit that came with your bex.exe.",
                env!("CARGO_PKG_VERSION")
            ));
        }
        if self.options.first_start {
            if self.fresh.used {
                warnings.push(
                    "This is no first start: this kit has already opened windows of File Explorer since the PC started. \
                     Restart the PC and run it again."
                        .into(),
                );
            }
        } else if self.options.wants("start") {
            warnings.extend(self.fresh.warning());
        }
        if facts::is_remote() {
            warnings.push(
                "This run was inside a Remote Desktop session. Windows draws and sends the screen differently there, for \
                 every program: the times from input to pixels say little about the same PC with its own display."
                    .into(),
            );
        }
        if facts::is_translated() {
            warnings.push(
                "This kit is built for Intel and AMD processors and ran on an ARM64 PC, where Windows translates it. \
                 These times mean nothing."
                    .into(),
            );
        }
        if facts::on_battery() {
            warnings.push("The PC ran on battery. Windows slows processors down then.".into());
        }
        if busy > 15.0 {
            warnings.push(format!("The PC was busy with something else: {busy:.0}% of its processors just before the run."));
        }
        Ok(())
    }

    /// What is only known at the end.
    fn describe_the_end(&mut self) {
        let after = facts::listeners();
        let say = |(events, reader): (bool, bool)| match (events, reader) {
            (false, false) => "none seen",
            (true, false) => "a program listens to other programs' windows",
            (_, true) => "a screen reader is on",
        };
        let before = self.listeners;
        let listeners = format!("before the run: {}; after it: {}", say(before), say(after));
        if before != (false, false) || after != (false, false) {
            self.report.warnings.push(format!(
                "A program on this PC asks others for the elements of their windows (a screen reader, a testing or \
                 automation tool). That slows programs down, each one differently, above all while they do nothing. \
                 {LISTENER}"
            ));
        }
        let Area { w, h, .. } = self.place;
        let view = if self.options.first_start {
            "the kit put each window there as soon as it was on the screen"
        } else if self.strays {
            "Explorer opens its windows elsewhere on this PC, so the kit moved each one there"
        } else {
            "each program opened its window there by itself"
        };
        let theirs = desktop::open_in_explorer();
        self.report.conditions.extend([
            Fact::new(
                "Windows of the programs",
                format!("{w} x {h} pixels, all in the same place; {view}"),
            ),
            Fact::new(
                "View",
                "Details, sorted by name, not grouped. Explorer was asked for it after every run, and a run with another \
                 view counts as failed. Bex starts with this view",
            ),
            Fact::new("Accessibility programs", listeners),
            Fact::new("File Explorer's process before the run", self.fresh.says()),
            Fact::new(
                "Windows of File Explorer that were open",
                format!("none before the run, {theirs} after it"),
            ),
        ]);
        if theirs > 0 {
            self.report.warnings.push(
                "At the end a window of File Explorer was open that the kit did not open.".into(),
            );
        }
    }

    fn make_data(&mut self) -> Result<(), Fail> {
        self.begin("making the test data");
        let (home, amounts) = (&self.home, self.amounts);
        let wants = |parts: &[&str]| parts.iter().any(|part| self.options.wants(part));
        if wants(&["start", "open", "sort", "idle"]) {
            for (name, files) in FOLDERS.iter().zip(amounts.folders) {
                data::make_listed(&home.join("open").join(name), files)?;
                self.alive();
            }
        }
        if wants(&["copy", "share"]) {
            data::make_small(
                &home.join("copy").join("small"),
                2,
                amounts.small_files,
                false,
            )?;
            self.alive();
            data::make_large(&home.join("copy").join("large"), 3, amounts.large_mb, false)?;
            fs::create_dir_all(home.join("copy").join("empty"))
                .map_err(|e| Fail::new(e.to_string()))?;
        }
        if wants(&["zip"]) {
            data::make_small(&home.join("zip").join("small"), 4, amounts.zip_files, true)?;
            data::make_large(&home.join("zip").join("large"), 5, amounts.zip_mb, true)?;
        }
        fs::create_dir_all(home.join("out")).map_err(|e| Fail::new(e.to_string()))?;
        // What was just written goes to the disk now, and not into the first measurement.
        input::pause(3000);
        Ok(())
    }

    // Windows.

    /// What is watched when this program is measured.
    fn watched(&self, who: &Contender) -> Area {
        if who.kind == Kind::Explorer {
            self.explorer_list
        } else {
            self.list
        }
    }

    /// Starts a program in a folder and watches until its list is settled. The clock starts right before Windows is asked
    /// for it, in the same way for all.
    fn launch(&self, who: &Contender, folder: &Path) -> Result<(Open, Seen), Fail> {
        if let (Kind::Explorer, Some(why)) = (who.kind, &self.no_explorer) {
            return Err(Fail::new(why.clone()));
        }
        self.alive();
        let watched = self.watched(who);
        self.sheet.window().front()?;
        input::point_at(self.place.x + 4, self.place.y + self.place.h - 4)?;
        screen::settle(watched, Duration::from_millis(150), Duration::from_secs(5))?;
        if !self.sheet.window().covers(watched) {
            return Err(Fail::new(COVERED));
        }
        let old = desktop::all();
        let data = self.home.join("bex-data");
        if who.kind == Kind::Bex {
            self.write_bex_settings(&data)
                .map_err(|e| Fail::new(format!("Bex's data folder: {e}")))?;
        }
        let mut starting: Option<Starting> = None;
        let begin = Instant::now();
        let mut act = || {
            if who.kind == Kind::Explorer {
                explorer::open_folder(folder);
                if self.strays {
                    bring_into_place(old.clone(), self.place, self.explorer_was.clone());
                }
            } else {
                starting = Some(Program::open(&who.exe, folder));
            }
            Ok(())
        };
        let until = until_settled();
        // Nobody knows where a program that the kit does not know opens its window.
        let mut seen = if who.kind == Kind::Other {
            act()?;
            None
        } else {
            Some(screen::watch(watched, until, act)?)
        };
        let program = starting.map(|starting| starting.program()).transpose()?;
        let is_new = |window: &Window| !old.contains(window);
        let window = match &program {
            None => desktop::wait_for(PATIENCE, |window| {
                is_new(window) && window.class() == "CabinetWClass"
            })?,
            Some(program) => desktop::wait_for(PATIENCE, |window| {
                is_new(window) && program.processes().contains(&window.process())
            })?,
        };
        let Some(window) = window else {
            return Err(Fail::new("no window came"));
        };
        let open = Open { window, program };
        if seen.is_none() {
            let at = window.area();
            let part = |from: i32, size: i32, of: i32| (from + size * of / 5, size * 2 / 5);
            let ((x, w), (y, h)) = (part(at.x, at.w, 2), part(at.y, at.h, 2));
            seen = Some(screen::watch_since(Area { x, y, w, h }, until, begin)?);
        }
        let seen = seen.unwrap_or_else(|| unreachable!("set above"));
        if who.kind == Kind::Bex && self.bex_frame.get() == [0; 4] {
            let (at, to) = (window.area(), self.place);
            let frame = [to.x - at.x, to.y - at.y, at.w - to.w, at.h - to.h];
            self.bex_frame.set(frame);
        }
        if !seen.changes.iter().any(|change| change.filled) {
            return Err(Fail::new(
                "no rows showed up in the watched part of the window in 30 seconds",
            ));
        }
        if !seen.is_settled {
            return Err(Fail::new(RESTLESS));
        }
        if !seen.is_only_of(&[window, self.sheet.window()]) || !window.covers(watched) {
            return Err(Fail::new(COVERED));
        }
        if who.kind == Kind::Explorer {
            self.check_explorer(window)?;
        }
        if who.kind == Kind::Bex && !data.join("logs").is_dir() {
            return Err(Fail::new("Bex did not use the data folder of the kit"));
        }
        Ok((open, seen))
    }

    /// After a run: whether Explorer showed what was to be compared, where it was looked for.
    fn check_explorer(&self, window: Window) -> Result<(), Fail> {
        List::of(window)?.is_details_by_name()?;
        let list = List::area(window).ok_or_else(|| Fail::new("Explorer's list was not found"))?;
        if self.explorer_list.is_inside(&list) {
            Ok(())
        } else {
            Err(Fail::new(PANE))
        }
    }

    /// Whether the end that the kit saw was the end. A program can show a list and put it in order later, and if that takes
    /// longer than the quiet after which the kit stops looking, the time is too low, in favour of that program. In the
    /// first two rounds the kit looks again two seconds later. After that every run has to end with the same picture.
    ///
    /// `known` names what is always the same list. Without it, for sorting, there is only the second look.
    fn look_again(
        &mut self,
        who: &Contender,
        window: Window,
        seen: &Seen,
        round: usize,
        known: Option<&str>,
    ) -> Result<(), Fail> {
        // Where the list of a program is that the kit does not know, only the one who looked knew.
        let Some(last) = seen.changes.last().filter(|_| who.kind != Kind::Other) else {
            return Ok(());
        };
        let known = known.map(|list| format!("{list} - {}", who.name));
        if round < 2 {
            rest(LATER)?;
            let watched = self.watched(who);
            let (now, _) = screen::look(watched)?;
            if !window.covers(watched) {
                return Err(Fail::new(COVERED));
            }
            let is_same = screen::difference(&last.picture, &now) <= SAME_LIST;
            if !is_same {
                self.keep_doubt(known.as_deref().unwrap_or("sort"), last, &now, watched);
            }
            if let Some(known) = known {
                self.at_rest.insert(known, now);
            }
            return if is_same {
                Ok(())
            } else {
                Err(Fail::new(CAME_LATER))
            };
        }
        let Some(known) = known else {
            return Ok(());
        };
        match self.at_rest.get(&known).cloned() {
            Some(at_rest) if screen::difference(&at_rest, &last.picture) > SAME_LIST => {
                self.keep_doubt(&known, last, &at_rest, self.watched(who));
                Err(Fail::new(NOT_AT_REST))
            }
            _ => Ok(()),
        }
    }

    /// The two pictures that should have been the same, once for each list, so that somebody can see what it was.
    fn keep_doubt(&mut self, list: &str, end: &screen::Change, rest: &[u32], area: Area) {
        let (end_name, rest_name) = (
            format!("doubt, {list} - at the end.png"),
            format!("doubt, {list} - at rest.png"),
        );
        if self.pictures.iter().all(|(name, ..)| *name != end_name) {
            let width = area.w as usize;
            let end = (end_name, width, end.picture.clone());
            self.pictures
                .extend([end, (rest_name, width, rest.to_vec())]);
        }
    }

    /// Waits until nothing moves in the list of this program. An input that is sent earlier would measure what was still
    /// going on.
    fn quiet(&self, who: &Contender) -> Result<(), Fail> {
        let (still, most) = (Duration::from_millis(300), Duration::from_secs(10));
        if screen::settle(self.watched(who), still, most)? {
            Ok(())
        } else {
            Err(Fail::new(
                "the list did not come to rest in ten seconds, so nothing was sent to it",
            ))
        }
    }

    /// A window that is ready to be used, in its place and quiet.
    fn open_window(&self, who: &Contender, folder: &Path) -> Result<Open, Fail> {
        let (open, _) = self.launch(who, folder)?;
        // Not in `launch`: a window that is moved there looks different at the second look.
        if open.window.area() != self.place {
            open.window.place(self.place);
        }
        open.window.front()?;
        screen::settle(
            self.watched(who),
            Duration::from_millis(500),
            Duration::from_secs(10),
        )?;
        Ok(open)
    }

    /// Where the window opens, no tabs from last time, and the preview pane closed, as in every run before 0.1.4 and as in
    /// File Explorer. Bex ships with it open. The mark beside it keeps Bex from taking this for the file of an older one,
    /// for which it would open the pane. Everything else is as Bex ships.
    fn write_bex_settings(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let scale = desktop::scale();
        let part = |pixels: i32| f64::from(pixels) / scale;
        let Area { x, y, w, h } = self.place;
        let [left, top, wider, higher] = self.bex_frame.get();
        let window = serde_json::json!({
            "x": part(x + left), "y": part(y + top), "width": part(w - wider), "height": part(h - higher),
            "maximized": false, "tabs": [], "active": 0,
        });
        let settings = serde_json::json!({
            "reopen_tabs": false, "preview_pane": false, "preview_pane_opened_once": true,
            // The card of the first start takes three rows of the list, and nobody answers it here.
            "win_e_offer": "answered",
        });
        fs::write(folder.join("settings.json"), settings.to_string())?;
        fs::write(
            folder.join("state.json"),
            serde_json::json!({ "windows": [window] }).to_string(),
        )?;
        let _ = fs::remove_file(folder.join("logs").join("bex.log"));
        Ok(())
    }

    /// Explorer's memory and what its process does by itself. The first thing after the data, once in a run: the process
    /// also is the desktop, and it keeps some of the memory of every window that it ever had, so a later look or a
    /// second one would measure this kit.
    fn explorer_alone(&mut self) -> Result<(), Fail> {
        self.begin("the memory of File Explorer before and with its first window");
        let files = thousands(self.amounts.folders[2]);
        let mut memory = Scenario {
            title: format!("Memory with a folder of {files} files open"),
            done_means: format!(
                "read from Windows about 3 seconds after the list was settled. Private: what is in memory and belongs to \
                 the program alone, the number in Task Manager. Working set: with what it shares with other programs. \
                 Committed: what Windows has promised it, in memory or not. {EXPLORER} was read before the kit had opened \
                 a window of it, and again with the first one that the kit opened."
            ),
            unit: Unit::Megabytes,
            ..Scenario::default()
        };
        memory.notes.push(format!(
            "{EXPLORER} has its windows in the process that also is the desktop and the taskbar, and that process keeps \
             growing with every window. So there is one reading in a run of the kit, and not eight: a second one would \
             count what the kit did before. The memory of one window alone can't be told; \"{ADDED}\" is the \
             nearest to it. Compare several runs of the kit, each after a restart."
        ));
        memory.notes.push(format!(
            "\"{BEFORE}\" does not mean that {EXPLORER} had never had one: whoever starts the kit has opened its folder \
             in a window and closed it again. What {EXPLORER} loads for its very first window may be in that number then, \
             and not in what was added."
        ));
        memory
            .notes
            .push(format!(
            "{BEX} is a new program in every run, so its number is always the whole program with its window. In the short \
             table it stands beside both numbers of {EXPLORER}. \"About the same\" there means less than a fifth apart."
        ));
        let line = |kind: &str, what: &str| {
            let is_whole = what == WITH;
            let remark = is_whole && !self.fresh.is_fresh();
            let task = if is_whole {
                format!(
                    "Memory of the whole program with that window open (for {EXPLORER}: with the desktop and the taskbar)"
                )
            } else {
                format!(
                    "Memory that one open window with {files} files adds (for {BEX}: the whole program)"
                )
            };
            Line {
                task: format!("{task}, {kind}"),
                bex: (BEX.into(), kind.into()),
                explorer: (EXPLORER.into(), format!("{kind}, {what}")),
                remark: remark.then(|| {
                    "but don't quote it: File Explorer was not fresh, see the notes there".into()
                }),
            }
        };
        // First the one that stayed the same in a second run without a restart, when the other one doubled.
        memory.summary = vec![line("private", ADDED), line("private", WITH)];
        if let Some(warning) = self.fresh.warning() {
            memory.notes.insert(0, warning);
        }

        self.sheet.window().front()?;
        let Some(shell) = shell_process() else {
            return Err(Fail::new("the process of the desktop was not found"));
        };
        let read = |id| process::memory(&[id]).ok_or_else(|| Fail::new(NO_MEMORY));
        // A Windows that does not know the private part says zero, and zero never moves.
        let moves = |memory: &process::Memory| memory.private.unwrap_or(memory.committed);
        // Making the data may have woken it.
        let (mut before, start) = (read(shell)?, Instant::now());
        if before.private.is_none() {
            // The number that every Windows says stands in the short table as well then.
            let lines = [line("committed", ADDED), line("committed", WITH)];
            memory.summary.extend(lines);
            memory.notes.insert(0, NO_PRIVATE_NOTE.into());
        }
        let mut steady = 0;
        while steady < 4 && start.elapsed() < Duration::from_secs(30) {
            rest(Duration::from_millis(700))?;
            let now = read(shell)?;
            steady = if moves(&now).abs_diff(moves(&before)) < 1 << 19 {
                steady + 1
            } else {
                0
            };
            before = now;
        }
        let slice = Duration::from_secs(if self.options.quick { 4 } else { 8 });
        let (cycles, start) = (process::cycles(&[shell]), Instant::now());
        rest(slice)?;
        let used = (process::cycles(&[shell]) - cycles) as f64 / process::cycles_per_ms();
        self.alone = Some(used / start.elapsed().as_secs_f64());
        before = read(shell)?;

        let folder = self.home.join("open").join(FOLDERS[2]);
        let window = self.plain_explorer_window(&folder)?;
        remember(&self.explorer_was, window);
        window.place(self.place);
        let process = window.process();
        let now = self.wait_for_rows().and_then(|()| {
            rest(Duration::from_millis(2000))?;
            read(process)
        });
        window.close_and_wait(Duration::from_secs(5));
        let now = match now {
            Ok(now) => now,
            Err(e) if e.stopped => return Err(e),
            Err(e) => {
                // Bex's memory is still worth reading.
                for what in [ADDED, WITH] {
                    memory
                        .row(EXPLORER, &format!("private, {what}"))
                        .fail(&e.why);
                }
                self.memory = Some(memory);
                return Ok(());
            }
        };

        let mb = |bytes: u64| bytes as f64 / f64::from(1 << 20);
        let turn = Turn {
            warm_up: false,
            place: 1,
        };
        let is_fresh = self.fresh.is_fresh();
        let mut add = |kind: &str, what: &str, value: Option<f64>| {
            let row = memory.row(EXPLORER, &format!("{kind}, {what}"));
            // What was there before is not in the growth.
            if !is_fresh && what != ADDED {
                row.caution = Some("not fresh, see the notes".into());
            }
            match value {
                Some(value) => row.add(turn, value),
                None => row.is_missing(NO_PRIVATE),
            }
        };
        let is_one = process == shell;
        let private = |of: process::Memory| of.private.map(mb);
        if is_one {
            let more = now.private.zip(before.private);
            let more = more.map(|(now, before)| mb(now) - mb(before));
            add("private", ADDED, more);
            add("private", BEFORE, private(before));
        }
        add("private", WITH, private(now));
        add("working set", WITH, Some(mb(now.working_set)));
        add("committed", WITH, Some(mb(now.committed)));
        if is_one {
            let more = mb(now.committed) - mb(before.committed);
            add("committed", ADDED, Some(more));
        } else {
            for kind in ["private", "committed"] {
                memory
                    .row(EXPLORER, &format!("{kind}, {ADDED}"))
                    .is_missing(NOT_ONE);
            }
            memory.notes.push(format!(
                "On this PC {EXPLORER} has its folder windows in a process of their own, apart from the desktop (\"Launch \
                 folder windows in a separate process\" in its options). That process is new with its window, so \
                 there is nothing it was before, and its number is not the one that a PC with the usual setting gives."
            ));
        }
        self.memory = Some(memory);
        Ok(())
    }

    /// Waits until a folder is there and at rest, where nothing is measured but something is read right after.
    fn wait_for_rows(&self) -> Result<(), Fail> {
        let start = Instant::now();
        while !screen::look(self.list)?.1 {
            if start.elapsed() > PATIENCE {
                return Err(Fail::new("no rows showed up in the window in 30 seconds"));
            }
            rest(Duration::from_millis(50))?;
        }
        if screen::settle(self.list, QUIET, PATIENCE)? {
            Ok(())
        } else {
            Err(Fail::new(RESTLESS))
        }
    }

    /// Details view, sorted by name, for the test folders only, and the window where Bex's is. Explorer remembers both.
    /// Whether it worked is asked again after every run.
    fn prepare_explorer(&mut self, home: &Home) -> Result<(), Fail> {
        println!("Setting the view of the test folders in File Explorer ...");
        let root = home.join("open");
        let mut folders: Vec<PathBuf> = FOLDERS
            .iter()
            .map(|name| root.join(name))
            .filter(|folder| folder.is_dir())
            .collect();
        folders.push(root.clone());
        for folder in &folders {
            match self.set_view(folder) {
                Err(e) if e.stopped => return Err(e),
                Err(e) => self.report.warnings.push(format!(
                    "File Explorer could not be told how to show a test folder: {}. Runs that show another view are \
                     written as failed.",
                    e.why
                )),
                Ok(()) => {}
            }
        }
        // It usually opens a window where its last one was closed, but not on every PC.
        let window = self.plain_explorer_window(&root)?;
        let (at, to) = (window.area(), self.place);
        let far = [at.x - to.x, at.y - to.y, at.w - to.w, at.h - to.h];
        self.strays = far.iter().any(|by| by.abs() > 2);
        if self.strays {
            window.place(self.place);
            input::pause(300);
        }
        // The same columns as in Bex: icons and names, which begin at the left edge of the list.
        self.no_explorer = match List::area(window) {
            Some(list) => {
                self.explorer_list = Area {
                    x: list.x + (4.0 * desktop::scale()) as i32,
                    ..self.list
                };
                (!self.explorer_list.is_inside(&list)).then(|| PANE.into())
            }
            None => Some("Explorer's list was not found in its window".into()),
        };
        window.close_and_wait(Duration::from_secs(5));
        if let Some(why) = &self.no_explorer {
            self.report.warnings.push(format!(
                "Nothing was measured in File Explorer's windows: {why}."
            ));
        }
        Ok(())
    }

    fn set_view(&self, folder: &Path) -> Result<(), Fail> {
        let window = self.plain_explorer_window(folder)?;
        remember(&self.explorer_was, window);
        window.place(self.place);
        let set = List::of(window).and_then(|list| {
            list.details_by_name()?;
            screen::settle(
                self.list,
                Duration::from_millis(500),
                Duration::from_secs(20),
            )?;
            list.is_details_by_name()
        });
        window.close_and_wait(Duration::from_secs(5));
        set
    }

    /// An Explorer window with nothing measured.
    fn plain_explorer_window(&self, folder: &Path) -> Result<Window, Fail> {
        self.sheet.window().front()?;
        let old = desktop::all();
        explorer::open_folder(folder);
        let new = |window: &Window| !old.contains(window) && window.class() == "CabinetWClass";
        let window = desktop::wait_for(PATIENCE, new)?
            .ok_or_else(|| Fail::new("Explorer opened no window"))?;
        input::pause(400);
        Ok(window)
    }

    /// The next Explorer window opens where the person had it before.
    fn put_explorer_back(&mut self) {
        let was = self.explorer_was.lock().map_or(None, |was| *was);
        let Some(placement) = was else {
            return;
        };
        if let Ok(window) = self.plain_explorer_window(self.home.path()) {
            window.set_placement(&placement);
            input::pause(200);
            window.close_and_wait(Duration::from_secs(5));
        }
    }

    /// Closes a window of Explorer that was asked for and came after somebody had stopped the run. Only windows that
    /// were not there at the start and that show a folder of the kit.
    fn close_what_is_left(&self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            for window in desktop::of_explorer() {
                let title = window.title();
                let is_ours = FOLDERS
                    .iter()
                    .chain(&["BexBench"])
                    .any(|name| title.contains(name))
                    || title == "open"
                    || title.starts_with("open - ");
                if is_ours && !self.theirs.contains(&window) {
                    window.close_and_wait(Duration::from_secs(3));
                }
            }
            input::pause(50);
        }
    }

    /// Who has its turn when in a round. Everybody is in every place equally often in the eight counted rounds (with three
    /// in a round: two or three times), and neighbours change sides.
    fn order(&self, round: usize, count: usize) -> Vec<usize> {
        let step = round.saturating_sub(1);
        let mut order: Vec<usize> = (0..count).map(|i| (i + step) % count).collect();
        if step / count % 2 == 1 {
            order.reverse();
        }
        order
    }

    /// Keeps a picture of what counted as done, as evidence.
    fn keep_pictures(&mut self, name: &str, who: &Contender, seen: &Seen) {
        let first = seen.changes.iter().find(|change| change.filled);
        for (moment, change) in [("first", first), ("settled", seen.changes.last())] {
            if let Some(change) = change {
                let file = format!("{name} - {} - {moment}, {:.0} ms.png", who.name, change.at);
                let width = self.watched(who).w as usize;
                self.pictures.push((file, width, change.picture.clone()));
            }
        }
    }

    // What is measured.

    fn start(&mut self, folder: usize) -> Result<(), Fail> {
        let files = thousands(self.amounts.folders[folder]);
        let title = format!("Starting in a folder of {files} files");
        self.begin(&title);
        let mut scenario = Scenario {
            title,
            done_means: started_means(),
            file_cache: "warm: the programs and the folder were read before, in the first run at the latest.".into(),
            ..Scenario::default()
        };
        scenario.notes.push(already_running());
        if self.strays {
            scenario.notes.push(format!(
                "{EXPLORER} opens its windows on this PC at a place of its own. So the kit moved each new window to the \
                 common place as soon as it was on the screen. That is in {EXPLORER}'s number, and without it the number \
                 could be a little lower."
            ));
        }
        scenario.notes.push(
            "A new window fades in: that is an animation of Windows, and the last change is mostly its end, not the end of \
             the program's work. If a program puts its list in order meanwhile, the fade hides it."
                .into(),
        );
        for what in [CLEAR, "first rows"] {
            scenario.summary.push(Line {
                task: format!("Start with {files} files: {what}"),
                bex: (BEX.into(), what.into()),
                explorer: (EXPLORER.into(), what.into()),
                remark: None,
            });
        }
        let path = self.home.join("open").join(FOLDERS[folder]);
        let contenders = self.contenders.clone();
        let mut memory = if folder == 2 {
            self.memory.take()
        } else {
            None
        };
        for round in 0..self.rounds {
            for (place, index) in self.order(round, contenders.len()).into_iter().enumerate() {
                let (who, turn) = (&contenders[index], turn(round, place));
                let list = format!("start in {files}");
                let launched = self.launch(who, &path).and_then(|(open, seen)| {
                    self.look_again(who, open.window, &seen, round, Some(&list))?;
                    Ok((open, seen))
                });
                match launched {
                    Ok((open, seen)) => {
                        add_start(&mut scenario, &who.name, turn, &seen);
                        if who.kind == Kind::Bex {
                            input::pause(200);
                            for (mark, what) in [
                                ("first rows drawn", "first rows"),
                                ("complete folder drawn", "complete"),
                            ] {
                                if let Some(at) = self.bex_mark(None, mark) {
                                    scenario.row(&own_log(), what).add(turn, at);
                                }
                            }
                        }
                        if round == 1 && folder == 2 {
                            self.keep_pictures("start", who, &seen);
                        }
                        if let (Some(memory), true) = (&mut memory, who.kind != Kind::Explorer) {
                            if round >= 2 {
                                rest(LATER)?; // before that the second look took as long
                            }
                            let mb = |bytes: u64| bytes as f64 / f64::from(1 << 20);
                            if let Some(now) = process::memory(&open.processes()) {
                                let row = memory.row(&who.name, "private");
                                match now.private {
                                    Some(private) => row.add(turn, mb(private)),
                                    None => row.is_missing(NO_PRIVATE),
                                }
                                for (what, bytes) in [
                                    ("working set", now.working_set),
                                    ("committed", now.committed),
                                ] {
                                    memory.row(&who.name, what).add(turn, mb(bytes));
                                }
                            } else {
                                memory.row(&who.name, "private").fail(NO_MEMORY);
                            }
                        }
                    }
                    Err(e) if e.stopped => return Err(e),
                    Err(e) => {
                        scenario.row(&who.name, CLEAR).fail(&e.why);
                        // The same run: said once, but in every row that has no number because of it.
                        let also = |row: &mut Row| row.failed.push(e.why.clone());
                        also(scenario.row(&who.name, "first rows"));
                        if let (Some(memory), true) = (&mut memory, who.kind != Kind::Explorer) {
                            also(memory.row(&who.name, "private"));
                            also(memory.row(&who.name, "committed"));
                        }
                    }
                }
            }
        }
        scenario.notes.push(own_log_note());
        if contenders.len() > 2 {
            scenario.notes.push(
                "For the other programs the middle of their window is watched, wherever they open it, and only from the \
                 moment that it is there. Any text or line in it counts as rows: this kit does not know where their list is."
                    .into(),
            );
        }
        self.report.scenarios.push(scenario);
        if let Some(mut memory) = memory {
            memory.rows.sort_by_key(|row| row.program != BEX);
            self.report.scenarios.push(memory);
        }
        Ok(())
    }

    /// Enter on a folder that is selected in its parent folder.
    fn open(
        &mut self,
        title: &str,
        root: PathBuf,
        folders: &[usize],
        on_share: bool,
    ) -> Result<(), Fail> {
        self.begin(title);
        let mut scenario = Scenario {
            title: title.into(),
            done_means: format!(
                "the clock starts right before Enter is sent, with the folder selected in its parent folder. First \
                 rows: the first picture with rows in the watched part of the list, which was empty before. Settled: \
                 the last change there, after which nothing changed for {} ms (these are not in the number). Settled is \
                 the moment from which the list can be used; first rows are rows with real names, but not yet the right \
                 ones: of a large folder a program can show what the disk gives first, and put it in order when it has \
                 everything. The pictures beside these results show both moments.",
                QUIET.as_millis()
            ),
            file_cache: if on_share {
                format!(
                    "not known: Windows keeps the list of a folder on a server for ten seconds by default, and the server \
                     has a memory of its own. The kit lets {} seconds pass before the same folder is opened again, so that \
                     no program gets the list that another one has just fetched.",
                    SHARE_FORGETS.as_secs()
                )
            } else {
                "warm: the kit has just made the files, and the first run has read the folder."
                    .into()
            },
            ..Scenario::default()
        };
        let contenders = self.contenders.clone();
        let mut windows: Vec<Option<Open>> = Vec::new();
        for who in &contenders {
            // It starts in the first folder, because the parent has nothing in the watched part to wait for.
            let opened = self
                .open_window(who, &root.join(FOLDERS[folders[0]]))
                .and_then(|open| {
                    self.back(who, &open)?;
                    Ok(open)
                });
            match opened {
                Ok(open) => windows.push(Some(open)),
                Err(e) if e.stopped => return Err(e),
                Err(e) => {
                    for folder in folders {
                        let files = thousands(self.amounts.folders[*folder]);
                        let row = scenario.row(&who.name, &format!("{files} files: settled"));
                        row.fail(&e.why);
                    }
                    windows.push(None);
                }
            }
        }
        let mut last_open = vec![Instant::now(); FOLDERS.len()];
        for round in 0..self.rounds {
            for &folder in folders {
                for (place, index) in self.order(round, contenders.len()).into_iter().enumerate() {
                    let (who, Some(open)) = (&contenders[index], &windows[index]) else {
                        continue;
                    };
                    if on_share {
                        rest(SHARE_FORGETS.saturating_sub(last_open[folder].elapsed()))?;
                    }
                    let turn = turn(round, place);
                    let files = thousands(self.amounts.folders[folder]);
                    let failed = format!("{files} files: settled");
                    let list = format!("{title}, {files}");
                    let opened = self.open_once(who, open, folder).and_then(|seen| {
                        self.look_again(who, open.window, &seen, round, Some(&list))?;
                        Ok(seen)
                    });
                    match opened {
                        Ok(seen) => {
                            let [first, settled] = first_and_settled(&seen);
                            for (what, at) in [("settled", settled), ("first rows", first)] {
                                let row =
                                    scenario.row(&who.name, &format!("{files} files: {what}"));
                                row.add(turn, at);
                                row.looked(seen.every, seen.longest);
                            }
                            if who.kind == Kind::Bex {
                                for (mark, what) in [
                                    ("complete folder drawn", "complete"),
                                    ("first rows drawn", "first rows"),
                                ] {
                                    if let Some(at) = self.bex_mark(Some("open folder"), mark) {
                                        let what = format!("{files} files: {what}");
                                        scenario.row(&own_log(), &what).add(turn, at);
                                    }
                                }
                            }
                            if round == 1 {
                                self.keep_pictures(&format!("{title}, {files} files"), who, &seen);
                            }
                            if let Err(e) = self.back(who, open) {
                                if e.stopped {
                                    return Err(e);
                                }
                                scenario.row(&who.name, &failed).fail(&e.why);
                            }
                        }
                        Err(e) if e.stopped => return Err(e),
                        Err(e) => {
                            scenario.row(&who.name, &failed).fail(&e.why);
                            // Wherever it is now, the next run needs the parent.
                            let _ = self.back(who, open);
                        }
                    }
                    last_open[folder] = Instant::now();
                }
            }
        }
        for folder in folders {
            let files = thousands(self.amounts.folders[*folder]);
            let what = format!("{files} files: settled");
            let on = if on_share {
                " on the network share"
            } else {
                ""
            };
            scenario.summary.push(Line {
                task: format!("Open a folder of {files} files{on}: settled"),
                bex: (BEX.into(), what.clone()),
                explorer: (EXPLORER.into(), what),
                remark: None,
            });
        }
        scenario.notes.push(own_log_note());
        scenario.rows.sort_by_key(|row| folders_first(&row.what));
        self.report.scenarios.push(scenario);
        Ok(())
    }

    fn open_once(&self, who: &Contender, open: &Open, folder: usize) -> Result<Seen, Fail> {
        self.alive();
        let (window, watched) = (open.window, self.watched(who));
        window.front()?;
        input::press(window, &[VK_HOME])?;
        for _ in 0..folder {
            input::pause(30);
            input::press(window, &[VK_DOWN])?;
        }
        input::pause(250);
        self.quiet(who)?;
        if screen::look(watched)?.1 {
            return Err(Fail::new(
                "the parent folder was not on the screen before Enter",
            ));
        }
        if !window.covers(watched) {
            return Err(Fail::new(COVERED));
        }
        let enter = || input::press(window, &[VK_RETURN]);
        let seen = screen::watch(watched, until_settled(), enter)?;
        if !seen.is_only_of(&[window]) || !window.covers(watched) {
            return Err(Fail::new(COVERED));
        }
        if !seen.changes.iter().any(|change| change.filled) {
            return Err(Fail::new("no rows showed up in 30 seconds after Enter"));
        }
        if !seen.is_settled {
            return Err(Fail::new(RESTLESS));
        }
        let title = window.title();
        if !title.contains(FOLDERS[folder]) {
            return Err(Fail::new(
                "another folder than the one that was asked for opened",
            ));
        }
        if who.kind == Kind::Explorer {
            self.check_explorer(window)?;
        }
        Ok(seen)
    }

    /// Back to the parent folder, where the folder it came from is selected.
    fn back(&self, who: &Contender, open: &Open) -> Result<(), Fail> {
        let watched = self.watched(who);
        open.window.front()?;
        input::press(open.window, &[VK_MENU, VK_UP])?;
        let start = Instant::now();
        while screen::look(watched)?.1 {
            if start.elapsed() > Duration::from_secs(10) {
                return Err(Fail::new("Alt+Up did not show the parent folder"));
            }
            stop::check()?;
            input::pause(20);
        }
        self.quiet(who)
    }

    /// Clicks on the column headers of the largest folder.
    fn sort(&mut self) -> Result<(), Fail> {
        let title = format!(
            "Sorting a folder of {} files",
            thousands(self.amounts.folders[2])
        );
        self.begin(&title);
        let mut scenario = Scenario {
            title,
            done_means: format!(
                "the clock starts right before a click on the column header is sent. First change: the first picture \
                 that differs in the watched part of the list (the headers are not in it). Settled: the last change \
                 there, after which nothing changed for {} ms (these are not in the number).",
                QUIET.as_millis()
            ),
            file_cache: "the folder is open; both programs have its list in memory.".into(),
            ..Scenario::default()
        };
        let contenders: Vec<_> = self
            .contenders
            .iter()
            .filter(|who| who.kind != Kind::Other)
            .cloned()
            .collect();
        if contenders.len() < self.contenders.len() {
            scenario.notes.push(
                "Not tried with the other programs: the kit does not know where their headers are."
                    .into(),
            );
        }
        let folder = self.home.join("open").join(FOLDERS[2]);
        let columns = [Column::Size, Column::Date, Column::Name];
        scenario.notes.push(
            "How the kit knows that the right column was sorted: it asks Explorer after every click. Bex is not asked \
             anything. There the three lists have to look different from each other, and each one the same in every run; \
             the pictures \"with headers\" show which column has the arrow."
                .into(),
        );
        for name in ["by size", "by date", "by name"] {
            let what = format!("{name}: settled");
            scenario.summary.push(Line {
                task: format!("Sort {} files {name}", thousands(self.amounts.folders[2])),
                bex: (BEX.into(), what.clone()),
                explorer: (EXPLORER.into(), what),
                remark: None,
            });
        }
        // How the list of each program looks after a click on each column.
        let mut known: Vec<[Option<Vec<u32>>; 3]> = vec![Default::default(); contenders.len()];
        let mut windows = Vec::new();
        for who in &contenders {
            let opened = self.open_window(who, &folder).and_then(|open| {
                let headers = self.headers(who, &open)?;
                Ok((open, headers))
            });
            match opened {
                Ok(open) => windows.push(Some(open)),
                Err(e) if e.stopped => return Err(e),
                Err(e) => {
                    for name in ["by size", "by date", "by name"] {
                        let row = scenario.row(&who.name, &format!("{name}: settled"));
                        row.fail(&e.why);
                    }
                    windows.push(None);
                }
            }
        }
        for round in 0..self.rounds {
            for (at, column) in columns.into_iter().enumerate() {
                for (place, index) in self.order(round, contenders.len()).into_iter().enumerate() {
                    let (who, Some((open, headers))) = (&contenders[index], &windows[index]) else {
                        continue;
                    };
                    let name = match column {
                        Column::Size => "by size",
                        Column::Date => "by date",
                        Column::Name => "by name",
                    };
                    let looks = &mut known[index];
                    let sorted = self
                        .sort_once(who, open, column, headers[at], looks, at)
                        .and_then(|seen| {
                            self.look_again(who, open.window, &seen, round, None)?;
                            Ok(seen)
                        });
                    match sorted {
                        Ok(seen) => {
                            let last = seen.changes.last().map_or(0.0, |change| change.at);
                            for (what, at) in
                                [("settled", last), ("first change", seen.changes[0].at)]
                            {
                                let row = scenario.row(&who.name, &format!("{name}: {what}"));
                                row.add(turn(round, place), at);
                                row.looked(seen.every, seen.longest);
                            }
                            if round == 1 {
                                self.keep_pictures(&format!("sort {name}"), who, &seen);
                                self.keep_headers(&format!("sort {name}"), who, open)?;
                            }
                        }
                        Err(e) if e.stopped => return Err(e),
                        Err(e) => scenario
                            .row(&who.name, &format!("{name}: settled"))
                            .fail(&e.why),
                    }
                }
            }
        }
        scenario.rows.sort_by_key(|row| {
            ["by size", "by date"]
                .iter()
                .position(|name| row.what.starts_with(name))
                .unwrap_or(2)
        });
        self.report.scenarios.push(scenario);
        Ok(())
    }

    fn sort_once(
        &self,
        who: &Contender,
        open: &Open,
        column: Column,
        at: (i32, i32),
        known: &mut [Option<Vec<u32>>; 3],
        number: usize,
    ) -> Result<Seen, Fail> {
        self.alive();
        let (window, watched) = (open.window, self.watched(who));
        window.front()?;
        input::point_at(at.0, at.1)?;
        input::pause(300);
        self.quiet(who)?;
        if !window.covers(watched) {
            return Err(Fail::new(COVERED));
        }
        let seen = screen::watch(watched, until_settled(), || input::click(window))?;
        if !seen.is_only_of(&[window]) || !window.covers(watched) {
            return Err(Fail::new(COVERED));
        }
        let Some(last) = seen.changes.last() else {
            return Err(Fail::new(
                "a click on the header changed nothing in 30 seconds",
            ));
        };
        if !seen.is_settled {
            return Err(Fail::new(RESTLESS));
        }
        if who.kind == Kind::Explorer {
            if List::of(window)?.sorted_by()?.0 != Some(column) {
                return Err(Fail::new("the click did not hit the right header"));
            }
            return Ok(seen);
        }
        let same = |a: &Option<Vec<u32>>| {
            a.as_ref()
                .map(|a| screen::difference(a, &last.picture) < 0.002)
        };
        let others = (0..3).filter(|other| *other != number);
        if others
            .map(|other| same(&known[other]))
            .any(|same| same == Some(true))
        {
            return Err(Fail::new(
                "the list looked as after a click on another column, so the click did not hit the right header",
            ));
        }
        if same(&known[number]) == Some(false) {
            return Err(Fail::new(
                "the list looked different from the first time this column was clicked",
            ));
        }
        known[number].get_or_insert_with(|| last.picture.clone());
        Ok(seen)
    }

    /// A picture of the headers and the first rows, as evidence of which column was sorted. Nothing but the test files
    /// is in it.
    fn keep_headers(&mut self, name: &str, who: &Contender, open: &Open) -> Result<(), Fail> {
        let scale = desktop::scale();
        let pixels = |size: f64| (size * scale) as i32;
        let (window, right) = (open.window, self.place.x + self.place.w - pixels(24.0));
        let (x, y) = if who.kind == Kind::Explorer {
            let Some(list) = List::area(window) else {
                return Ok(());
            };
            (list.x, list.y)
        } else {
            (self.list.x, self.place.y + pixels(126.0))
        };
        let area = Area {
            x,
            y,
            w: right - x,
            h: pixels(200.0),
        };
        if window.is_front() && window.covers(area) {
            let (picture, _) = screen::look(area)?;
            let file = format!("{name} - {} - with headers.png", who.name);
            self.pictures.push((file, area.w as usize, picture));
        }
        Ok(())
    }

    /// Where the headers of size, date and name are.
    fn headers(&self, who: &Contender, open: &Open) -> Result<[(i32, i32); 3], Fail> {
        if who.kind == Kind::Explorer {
            let list = List::of(open.window)?;
            return Ok([
                list.header(Column::Size)?,
                list.header(Column::Date)?,
                list.header(Column::Name)?,
            ]);
        }
        // Bex as it ships, at 100%: the last columns keep their place from the right edge, the first from the left.
        let scale = desktop::scale();
        let at = open.window.area();
        let y = at.y + (140.0 * scale) as i32;
        let from_left = |x: f64| (at.x + (x * scale) as i32, y);
        let from_right = |x: f64| (at.x + at.w - (x * scale) as i32, y);
        Ok([from_right(60.0), from_right(370.0), from_left(300.0)])
    }

    /// A minute of nothing for each program, in pieces that take turns like everything else.
    fn idle(&mut self) -> Result<(), Fail> {
        self.begin("doing nothing");
        let slice = Duration::from_millis(if self.options.quick { 4000 } else { 7500 });
        let seconds = slice.as_secs_f64();
        const OPEN: &str = "with its window in front";
        const BEHIND: &str = "with its window behind Bex's, at the same time as Bex";
        let mut scenario = Scenario {
            title: "Processor time while nothing is done".into(),
            done_means: format!(
                "every program has a window with the folder of {} files open, all in the same place. The program whose turn \
                 it is comes to the front; two seconds later the counting starts, and nobody touches anything. The number is \
                 the processor time that the program used in {seconds} seconds, counted in processor cycles.",
                thousands(self.amounts.folders[2]),
            ),
            ..Scenario::default()
        };
        scenario.summary.push(Line {
            task: format!("Processor time in {seconds} seconds of doing nothing"),
            bex: (BEX.into(), OPEN.into()),
            explorer: (EXPLORER.into(), OPEN.into()),
            remark: None,
        });
        let folder = self.home.join("open").join(FOLDERS[2]);
        let per_ms = process::cycles_per_ms();
        let shell = shell_process();
        let contenders = self.contenders.clone();
        let mut windows = Vec::new();
        for who in &contenders {
            match self.open_window(who, &folder) {
                Ok(open) => windows.push(Some(open)),
                Err(e) if e.stopped => return Err(e),
                Err(e) => {
                    scenario.row(&who.name, OPEN).fail(&e.why);
                    windows.push(None);
                }
            }
        }
        rest(Duration::from_secs(3))?;
        // The process with Explorer's window: nearly always the one of the desktop too.
        let explorer = contenders.iter().zip(&windows);
        let explorer = explorer
            .filter(|(who, _)| who.kind == Kind::Explorer)
            .find_map(|(_, open)| Some(open.as_ref()?.window.process()));
        let is_one = explorer.is_none_or(|process| Some(process) == shell);
        for round in 0..self.rounds {
            for (place, index) in self.order(round, contenders.len()).into_iter().enumerate() {
                let (who, Some(open)) = (&contenders[index], &windows[index]) else {
                    continue;
                };
                self.alive();
                let read = || {
                    let behind = explorer
                        .filter(|_| who.kind == Kind::Bex)
                        .map_or(0, |id| process::cycles(&[id]));
                    (process::cycles(&open.processes()), behind)
                };
                let counted = open.window.front().and_then(|()| {
                    rest(Duration::from_secs(2))?;
                    let before = read();
                    rest(slice)?;
                    let after = read();
                    if !open.window.is_front() {
                        return Err(Fail::new("another window came to the front"));
                    }
                    let used = |now: u64, last: u64| now.saturating_sub(last) as f64 / per_ms;
                    Ok((used(after.0, before.0), used(after.1, before.1)))
                });
                match counted {
                    Ok((own, behind)) => {
                        let turn = turn(round, place);
                        scenario.row(&who.name, OPEN).add(turn, own);
                        if who.kind == Kind::Bex && explorer.is_some() {
                            scenario.row(EXPLORER, BEHIND).add(turn, behind);
                        }
                    }
                    Err(e) if e.stopped => return Err(e),
                    Err(e) => scenario.row(&who.name, OPEN).fail(&e.why),
                }
            }
        }
        scenario.notes.push(if is_one {
            format!(
                "{EXPLORER} is counted as the whole process its windows live in, which is also the desktop and the taskbar."
            )
        } else {
            format!(
                "On this PC {EXPLORER} has its folder windows in a process of their own. That one is counted, without the \
                 desktop and the taskbar."
            )
        });
        if let Some(alone) = self.alone {
            scenario.notes.push(format!(
                "The process of the desktop and the taskbar, before the kit had opened any window of {EXPLORER}: {:.1} ms in {seconds} seconds (counted \
                 once, at the start of the run).",
                alone * seconds
            ));
        }
        for row in &scenario.rows {
            if !row.runs.is_empty() {
                let all = row.runs.iter().sum::<f64>();
                let time = row.runs.len() as f64 * seconds;
                scenario.notes.push(format!(
                    "{}, {}: {:.1} ms in a minute, from all {} counted pieces ({time:.0} seconds).",
                    row.program,
                    row.what,
                    all / time * 60.0,
                    row.runs.len(),
                ));
            }
        }
        if self.listeners.0 || facts::listeners().0 {
            scenario.notes.push(
                "A program on this PC listened to other programs' windows. It asks the window in front for its elements \
                 now and then, and that work is in these numbers. Leave these rows out when you publish."
                    .into(),
            );
        }
        scenario.rows.sort_by_key(|row| engine_order(&row.program));
        self.report.scenarios.push(scenario);
        Ok(())
    }

    /// Copying and deleting for good, by engine.
    fn copy(&mut self, large: bool) -> Result<(), Fail> {
        let home = self.home.clone();
        self.copy_to(&home, large, "on the local disk")
    }

    fn copy_to(&mut self, target: &Home, large: bool, place: &str) -> Result<(), Fail> {
        let what = if large {
            format!(
                "one file of {} MB",
                thousands(self.amounts.large_mb as usize)
            )
        } else {
            format!("{} small files", thousands(self.amounts.small_files))
        };
        let on_share = target.path() != self.home.path();
        let doing = if large {
            "copying"
        } else {
            "copying and deleting"
        };
        self.begin(&format!("{doing} {what} {place}"));
        let from = self
            .home
            .join("copy")
            .join(if large { "large" } else { "small" });
        let empty = self.home.join("copy").join("empty");
        let whole = data::count(&from);
        const DONE: &str = "the engine has ended";
        const ON_DISK: &str = "the data is on the disk";
        const NOTHING: &str = "an empty folder";
        let mut copying = Scenario {
            title: format!("Copying {what} {place}"),
            done_means: format!(
                "from the creation of the engine's process to its end. Afterwards the kit counts files and bytes: \
                 {} files, {} bytes.",
                thousands(whole.0 as usize),
                thousands(whole.1 as usize)
            ),
            file_cache: "the files that are read are in memory.".into(),
            ..Scenario::default()
        };
        if large {
            copying.done_means += " Then the kit opens the copy and tells Windows to write what is still in memory to the \
                                   disk (FlushFileBuffers). \"The data is on the disk\" is the time to the end of the \
                                   engine and that time together, and it is the fair number: an engine that ends while \
                                   the file is still in memory has not finished the work.";
            copying.file_cache = if on_share {
                "the file is in memory when it is read. On the way to a server Bex's engine lets Windows compress the \
                 traffic if the server can."
                    .into()
            } else {
                "it is not the same for all engines. Bex's engine goes around the file cache for files from 256 MB on: it \
                 reads from the disk and writes to it. So does robocopy with /J. robocopy without it reads from and \
                 writes to memory. What Explorer's engine does was not looked into."
                    .into()
            };
        } else {
            copying.file_cache += " The copies may still be on their way to the disk when an engine ends, for all of them.";
        }
        let mut deleting = Scenario {
            title: format!("Deleting {what} for good {place}"),
            done_means: "from the creation of the engine's process to its end, not through the recycle bin. Each one \
                         deletes what it copied itself. Afterwards the kit looks whether the folder is gone."
                .into(),
            file_cache: "warm.".into(),
            ..Scenario::default()
        };
        let out = target.join("out");
        fs::create_dir_all(&out).map_err(|e| Fail::new(format!("the target folder: {e}")))?;
        let copy = out.join(from.file_name().unwrap_or_default());
        let kit = std::env::current_exe().map_err(|e| Fail::new(e.to_string()))?;
        let system = process::system_folder();
        let journal = self.home.join("bex-journal");
        let timer = Timer {
            why: self.home.join("why.txt"),
            folder: self.home.path().to_owned(),
        };
        let path = |p: &Path| p.as_os_str().to_owned();
        let engine = |work: &str, paths: &[&Path]| {
            let words = [engines::FLAG, work].map(OsString::from);
            words
                .into_iter()
                .chain(paths.iter().map(|p| path(p)))
                .collect::<Vec<_>>()
        };
        let robocopy = |from: &Path, more: &[&str]| {
            let mut words = vec![
                path(from),
                path(&out.join(from.file_name().unwrap_or_default())),
            ];
            words.extend(more.iter().map(OsString::from));
            words.extend(["/E", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"].map(OsString::from));
            timer.run(&system.join("robocopy.exe"), &words, None, 7)
        };
        let copy_with = |index: usize, from: &Path| match index {
            0 => timer.run(&kit, &engine("bex-copy", &[from, &out, &journal]), None, 0),
            1 => timer.run(&kit, &engine("explorer-copy", &[from, &out]), None, 0),
            2 => robocopy(from, &["/MT:8"]),
            _ => robocopy(from, &["/J"]),
        };
        // Name, how it copies, how it deletes.
        let mut names = vec![
            (OURS, OURS),
            (THEIRS, THEIRS),
            ("robocopy /E /MT:8", "rd /s /q"),
        ];
        if large {
            names.push(("robocopy /E /J", ""));
        }
        let mut pace = Pace::new(self.rounds, names.len());
        let mut round = 0;
        while round < pace.rounds {
            for (place, index) in self.order(round, names.len()).into_iter().enumerate() {
                let (turn, name) = (turn(round, place), names[index].0);
                if pace.has_given_up(index) {
                    copying.row(name, DONE).fail(GAVE_UP);
                    continue;
                }
                let copied = copy_with(index, &from);
                // Before anything is counted: that would give the disk time to catch up.
                let flushed = (large && copied.is_ok()).then(|| flush(&copy));
                let copied = copied.and_then(|time| match data::count(&copy) {
                    there if there == whole => Ok(time),
                    there => Err(Fail::new(format!(
                        "only {} of {} files arrived whole",
                        there.0, whole.0
                    ))),
                });
                note(&mut copying, name, DONE, turn, &copied)?;
                if let (Some(flushed), Ok(time)) = (flushed, &copied) {
                    let all = flushed.map(|more| time + more);
                    note(&mut copying, name, ON_DISK, turn, &all)?;
                }
                pace.see(index, round, &copied);
                rest(PAUSE)?;

                if copied.is_ok() && !large {
                    let deleted = match index {
                        0 => timer.run(&kit, &engine("bex-delete", &[&copy, &journal]), None, 0),
                        1 => timer.run(&kit, &engine("explorer-delete", &[&copy]), None, 0),
                        _ => {
                            let raw = format!("/d /c rd /s /q \"{}\"", copy.display());
                            timer.run(&system.join("cmd.exe"), &[], Some(&raw), 0)
                        }
                    };
                    let deleted = deleted.and_then(|time| match copy.exists() {
                        false => Ok(time),
                        true => Err(Fail::new("something was left")),
                    });
                    note(&mut deleting, names[index].1, "delete", turn, &deleted)?;
                }
                if copy.exists() {
                    target.delete(&copy)?;
                }
                if !large && !on_share {
                    let nothing = copy_with(index, &empty);
                    note(&mut copying, name, NOTHING, turn, &nothing)?;
                    target.delete(&out.join("empty"))?;
                }
                self.alive();
                rest(PAUSE)?;
            }
            round += 1;
        }
        let (title, on) = (&copying.title, if large { ON_DISK } else { DONE });
        copying.summary.push(Line {
            task: format!("{title}: {on}"),
            bex: (OURS.into(), on.into()),
            explorer: (THEIRS.into(), on.into()),
            remark: None,
        });
        if large {
            copying.summary.push(Line {
                task: format!("{title}: {DONE}"),
                bex: (OURS.into(), DONE.into()),
                explorer: (THEIRS.into(), DONE.into()),
                remark: None,
            });
        }
        deleting.summary.push(Line {
            task: deleting.title.clone(),
            bex: (OURS.into(), "delete".into()),
            explorer: (THEIRS.into(), "delete".into()),
            remark: None,
        });
        for scenario in [&mut copying, &mut deleting] {
            scenario.rows.sort_by_key(|row| engine_order(&row.program));
            scenario
                .notes
                .push(engine_note(COMMIT, self.packed_with.as_deref()));
            scenario.notes.extend(pace.note());
        }
        copying.notes.push(
            "The progress window of Explorer's engine was off. robocopy and rd are the reference: they come with Windows."
                .into(),
        );
        if !large && !on_share {
            copying.notes.push(
                "\"An empty folder\" is the same process with next to nothing to do: how long it takes to start, to get \
                 ready and to end. Explorer itself has done most of that when a person copies something in it, and so has \
                 Bex. So the smaller a time in the tables of copying, deleting and zips is, the more of it is this."
                    .into(),
            );
        }
        self.report.scenarios.push(copying);
        if !large {
            self.report.scenarios.push(deleting);
        }
        Ok(())
    }

    /// Unpacking and packing, by engine.
    fn zip(&mut self, large: bool) -> Result<(), Fail> {
        let what = if large {
            format!("one file of {} MB", thousands(self.amounts.zip_mb as usize))
        } else {
            format!("{} small files", thousands(self.amounts.zip_files))
        };
        self.begin(&format!("a zip of {what}"));
        let kit = std::env::current_exe().map_err(|e| Fail::new(e.to_string()))?;
        let tar = process::system_folder().join("tar.exe");
        let name = if large { "large" } else { "small" };
        let source = self.home.join("zip").join(name);
        let zip = self.home.join("zip").join(format!("{name}.zip"));
        let path = |p: &Path| p.as_os_str().to_owned();
        let root = self.home.path().to_owned();
        let inside = |p: &'_ Path| p.strip_prefix(&root).unwrap_or(p).to_owned();
        let words = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        let pack = |to: &Path| {
            let mut line = words(&["-a", "-cf"]);
            line.extend([path(&inside(to)), "-C".into(), "zip".into(), name.into()]);
            line
        };
        let timer = Timer {
            why: self.home.join("why.txt"),
            folder: self.home.path().to_owned(),
        };
        timer.run(&tar, &pack(&zip), None, 0)?;
        let whole = data::count(&source);
        let packed = fs::metadata(&zip).map_or(0, |there| there.len());
        let done_means = "from the creation of the engine's process to its end.";
        let mut unpacking = Scenario {
            title: format!("Extracting a zip of {what}"),
            done_means: format!(
                "{done_means} Afterwards the kit counts files and bytes: {} files, {} bytes, from a zip of {} bytes that \
                 Windows' tar.exe made.",
                thousands(whole.0 as usize),
                thousands(whole.1 as usize),
                thousands(packed as usize)
            ),
            file_cache: "the zip is in memory. What is written may still be on its way to the disk at the end.".into(),
            ..Scenario::default()
        };
        let mut packing = Scenario {
            title: format!("Making a zip of {what}"),
            done_means: format!(
                "{done_means} Afterwards the kit looks whether the zip has all files. The size of the zips is in the notes."
            ),
            file_cache: "the files are in memory.".into(),
            ..Scenario::default()
        };
        let names = [OURS, "Explorer's zip folder", "Windows' tar.exe"];
        let out = self.home.join("out");
        let mut sizes = [0; 3];
        let mut paces = [(); 2].map(|()| Pace::new(self.rounds, names.len()));
        let mut round = 0;
        while round < paces[0].rounds.max(paces[1].rounds) {
            for (place, index) in self.order(round, names.len()).into_iter().enumerate() {
                let turn = turn(round, place);
                let engine = |work: &str, a: &Path, b: &Path| {
                    let words = [engines::FLAG, work].map(OsString::from);
                    words
                        .into_iter()
                        .chain([path(a), path(b)])
                        .collect::<Vec<_>>()
                };
                if paces[0].has_given_up(index) {
                    unpacking.row(names[index], "extract").fail(GAVE_UP);
                } else if round < paces[0].rounds {
                    let to = out.join("unpacked");
                    fs::create_dir_all(&to).map_err(|e| Fail::new(e.to_string()))?;
                    let result = match index {
                        0 => timer.run(&kit, &engine("bex-unzip", &zip, &to), None, 0),
                        1 => timer.run(&kit, &engine("explorer-unzip", &zip, &to), None, 0),
                        _ => timer.run(
                            &tar,
                            &[
                                words(&["-xf"]),
                                vec![path(&inside(&zip)), "-C".into(), path(&inside(&to))],
                            ]
                            .concat(),
                            None,
                            0,
                        ),
                    };
                    let result = result.and_then(|time| match data::count(&to) {
                        there if there == whole => Ok(time),
                        there => Err(Fail::new(format!(
                            "only {} of {} files came out whole",
                            there.0, whole.0
                        ))),
                    });
                    note(&mut unpacking, names[index], "extract", turn, &result)?;
                    paces[0].see(index, round, &result);
                    self.home.delete(&to)?;
                    self.alive();
                    rest(PAUSE)?;
                }
                if paces[1].has_given_up(index) {
                    packing.row(names[index], "make").fail(GAVE_UP);
                } else if round < paces[1].rounds {
                    let to = out.join("packed.zip");
                    let result = match index {
                        0 => timer.run(&kit, &engine("bex-zip", &source, &to), None, 0),
                        1 => {
                            // Before the clock starts: a person drops files on a zip that is there.
                            fs::write(&to, engines::EMPTY_ZIP)
                                .map_err(|e| Fail::new(e.to_string()))?;
                            let mut words = engine("explorer-zip", &source, &to);
                            words.push(whole.0.to_string().into());
                            timer.run(&kit, &words, None, 0)
                        }
                        _ => timer.run(&tar, &pack(&to), None, 0),
                    };
                    let result = result.and_then(|time| match engines::entries(&to) {
                        Some(entries) if entries >= whole.0 => Ok(time),
                        entries => Err(Fail::new(format!(
                            "{} of {} files are in the zip",
                            entries.unwrap_or(0),
                            whole.0
                        ))),
                    });
                    sizes[index] = fs::metadata(&to).map_or(sizes[index], |there| there.len());
                    note(&mut packing, names[index], "make", turn, &result)?;
                    paces[1].see(index, round, &result);
                    self.home.delete(&to)?;
                    self.alive();
                    rest(PAUSE)?;
                }
            }
            round += 1;
        }
        for (name, size) in names.iter().zip(sizes) {
            packing
                .notes
                .push(format!("{name}: {} bytes.", thousands(size as usize)));
        }
        packing.notes.push(
            "Explorer's zip folder works on its own time after it has been given the files, says nothing at the end, and shows a small progress window that can't be turned off. Its number ends when the kit sees the zip whole with all entries. It looks every 5 ms and wants the same twice, so up to about 10 ms of this number are the kit's."
                .into(),
        );
        unpacking.notes.push(
            "Explorer's zip folder is what dragging the files out of a zip in Explorer uses, without its progress window."
                .into(),
        );
        for (scenario, pace, what) in [
            (&mut unpacking, &paces[0], "extract"),
            (&mut packing, &paces[1], "make"),
        ] {
            scenario.rows.sort_by_key(|row| engine_order(&row.program));
            scenario
                .notes
                .push(engine_note(COMMIT, self.packed_with.as_deref()));
            scenario.notes.extend(pace.note());
            scenario.summary.push(Line {
                task: scenario.title.clone(),
                bex: (OURS.into(), what.into()),
                explorer: ("Explorer's zip folder".into(), what.into()),
                remark: None,
            });
        }
        self.report.scenarios.extend([unpacking, packing]);
        Ok(())
    }

    /// The folders on the share, and their view in Explorer.
    fn fill_the_share(&mut self) -> Result<(), Fail> {
        self.begin("making test folders on the network share");
        let Some(share) = self.share.clone() else {
            return Ok(());
        };
        let room = (self.amounts.large_mb + 300) << 20;
        if facts::free_room(share.path()).is_some_and(|free| free < room) {
            return Err(Fail::new("there is too little room on the network share"));
        }
        for (name, files) in FOLDERS.iter().zip(self.amounts.folders).take(2) {
            data::make_listed(&share.join("open").join(name), files)?;
        }
        self.prepare_explorer(&share)
    }

    /// Right after a restart: each program once, and nothing before it that could warm it up.
    fn first_start(&mut self) -> Result<(), Fail> {
        self.plan = vec!["the first start of each program after a restart".into()];
        self.begin("the first start of each program after a restart");
        let folder = self.home.join("open").join(FOLDERS[0]);
        data::make_listed(&folder, self.amounts.folders[0])?;
        rest(Duration::from_secs(2))?;
        let files = thousands(self.amounts.folders[0]);
        // Who goes first is left to chance: the second one finds a disk and a Windows that are awake.
        let mut contenders = self.contenders.clone();
        let chance = facts::now()[4] as usize % contenders.len();
        contenders.rotate_left(chance);
        let order: Vec<_> = contenders.iter().map(|who| who.name.clone()).collect();
        let mut scenario = Scenario {
            title: "First start after a restart".into(),
            done_means: format!(
                "one start each, with a folder of {files} files. {}",
                started_means()
            ),
            file_cache: format!(
                "cold for {BEX}, if the person restarted the PC and started this run first. Not for {EXPLORER}: its \
                 process has been running since the person signed in, as the desktop and the taskbar. The folder was made \
                 just before, so its list is warm."
            ),
            ..Scenario::default()
        };
        // Nothing has put Explorer's window in place before, because that would warm it up.
        self.strays = true;
        for (place, who) in contenders.iter().enumerate() {
            let launched = self.launch(who, &folder).and_then(|(open, seen)| {
                self.look_again(who, open.window, &seen, 0, None)?;
                Ok(seen)
            });
            match launched {
                Ok(seen) => add_start(&mut scenario, &who.name, turn(1, place), &seen),
                Err(e) if e.stopped => return Err(e),
                Err(e) => scenario.row(&who.name, CLEAR).fail(&e.why),
            }
        }
        scenario.notes.push(format!(
            "The order this time, by chance: {}.",
            order.join(", then ")
        ));
        scenario.notes.push(
            "One run each: there is only one first start. Repeat it after at least five restarts and publish all of them."
                .into(),
        );
        scenario.notes.push(format!(
            "{EXPLORER} opened its window where the person last had it, and the kit moved it to the common place as soon as \
             it was on the screen. That is in its number."
        ));
        scenario.rows.sort_by_key(|row| engine_order(&row.program));
        scenario.summary.push(Line {
            task: format!("First start after a restart, {files} files: {CLEAR}"),
            bex: (BEX.into(), CLEAR.into()),
            explorer: (EXPLORER.into(), CLEAR.into()),
            remark: None,
        });
        self.report.scenarios.push(scenario);
        self.describe()?;
        self.report.mode = "first start after a restart".into();
        self.report.not_measured =
            vec!["Everything but the first start: that is what a normal run is for.".into()];
        Ok(())
    }

    /// Milliseconds from one mark to a later one in Bex's own log, the last pair of them. Without a first mark: since
    /// its process was created.
    fn bex_mark(&self, from: Option<&str>, to: &str) -> Option<f64> {
        let log =
            fs::read_to_string(self.home.join("bex-data").join("logs").join("bex.log")).ok()?;
        let marks: Vec<(f64, &str)> = log
            .lines()
            .filter_map(|line| {
                let (time, name) = line
                    .split_once("perf: ")?
                    .1
                    .trim_start()
                    .split_once(" ms ")?;
                Some((time.parse().ok()?, name.trim()))
            })
            .collect();
        let start = match from {
            None => 0,
            Some(from) => marks.iter().rposition(|(_, name)| *name == from)?,
        };
        let begin = from.map_or(0.0, |_| marks[start].0);
        marks[start..]
            .iter()
            .find(|(_, name)| *name == to)
            .map(|(at, _)| at - begin)
    }

    fn write(&mut self, folder: &Path, stopped: Option<&Fail>) -> Result<(), Fail> {
        if self.report.scenarios.is_empty() {
            return Ok(());
        }
        if let Some(fail) = stopped {
            let why = if fail.stopped {
                "somebody stopped it"
            } else {
                &fail.why
            };
            self.report
                .warnings
                .insert(0, format!("This run did not reach its end: {why}."));
            // What it never came to is not measured either. The part that it was in has no table.
            let mut missing = self
                .plan
                .get(self.begun.max(1) - 1..)
                .unwrap_or_default()
                .to_vec();
            if self.plan.iter().any(|part| part == MEMORY) && self.begun < 5 {
                // Its table waits for Bex's memory, which is read with the largest folder.
                missing.retain(|part| part != MEMORY);
                missing.insert(0, MEMORY.into());
            }
            if !missing.is_empty() {
                let missing = format!("What the run did not come to: {}.", missing.join(", "));
                self.report.not_measured.insert(0, missing);
            }
        }
        self.describe_the_end();
        let [year, month, day, hour, minute] = facts::now();
        self.report.kit = format!(
            "Made by BexBench {} ({} mode)",
            env!("CARGO_PKG_VERSION"),
            self.report.mode
        );
        self.report.made = format!(
            "On {year}-{month:02}-{day:02}, {:.0} minutes",
            (self.began.elapsed().as_secs_f64() / 60.0).max(1.0)
        );
        self.report.clean(&private(self.options));
        let failed = |e: io::Error| Fail::new(format!("the results can't be written: {e}"));
        let folder = folder.join(format!("{year}-{month:02}-{day:02} {hour:02}.{minute:02}"));
        fs::create_dir_all(folder.join("pictures")).map_err(failed)?;
        fs::write(folder.join("results.html"), self.report.to_html()).map_err(failed)?;
        fs::write(folder.join("results.md"), self.report.to_markdown()).map_err(failed)?;
        fs::write(folder.join("Method.html"), html::method()).map_err(failed)?;
        fs::write(folder.join("results.json"), self.report.to_json()).map_err(failed)?;
        for (name, width, picture) in &self.pictures {
            let name: String = name
                .chars()
                .map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
                .collect();
            save(&folder.join("pictures").join(name), picture, *width).map_err(failed)?;
        }
        println!(
            "\nThe results are in this folder. Open results.html with a double click:\n  {}",
            folder.display()
        );
        Ok(())
    }
}

/// A part of the plan that has no table of its own if the run ends before the part with the largest folder.
const MEMORY: &str = "the memory of File Explorer";
const COVERED: &str = "another window lay over the watched part of the screen, or came up there";
const PANE: &str = "another pane of File Explorer covers a part of the watched rectangle. Close its preview or details pane \
                    (Alt+P, Alt+Shift+P), make its navigation pane narrower, and run again";
const RESTLESS: &str =
    "the list was still changing after 30 seconds, so there is no end to measure";
const CAME_LATER: &str = "the list changed once more after it had been quiet for a second, so the time that was seen is too low";
const NOT_AT_REST: &str =
    "the list was not the same at the end as in the first runs, so it may not have been finished";
const NO_MEMORY: &str = "Windows did not say how much memory the program uses";
const NO_PRIVATE: &str = "not available on this Windows";
const NO_PRIVATE_NOTE: &str = "This Windows does not say how much of a program's memory belongs to it alone: Windows 10 \
                               does so in 22H2 from the update of September 2023 on, 1809 (LTSC 2019) never. So there is \
                               no private memory in this table, for no program. \"Committed\" is known on every Windows and \
                               can be compared; the number in Task Manager is another one.";
const NOT_ONE: &str = "can't be compared: its windows are in a process of their own";
const GAVE_UP: &str = "not tried again after two runs that did not finish in time";
/// What a start is measured to, above all.
const CLEAR: &str = "rows fully visible";
/// Between two engines.
const PAUSE: Duration = Duration::from_millis(300);

/// What the process of File Explorer went through before this run. It keeps memory of every window that it ever had, and
/// its number was two to three times as high in a second run without a restart, while Bex is a new program every time.
struct Fresh {
    /// This kit has opened windows of it before.
    used: bool,
    age: Option<Duration>,
}

impl Fresh {
    fn now() -> Self {
        Self {
            used: desktop::has_mark(),
            age: shell_process().and_then(process::age),
        }
    }

    /// Not used by this kit, and started so shortly ago that a person did little else with it.
    fn is_fresh(&self) -> bool {
        !self.used && self.age.is_none_or(|age| age < Duration::from_secs(3600))
    }

    fn time(&self) -> String {
        self.age.map_or("an unknown time".into(), |age| {
            let minutes = age.as_secs() / 60;
            format!("{} h {} min", minutes / 60, minutes % 60)
        })
    }

    fn says(&self) -> String {
        let used = if self.used {
            "this kit had already run in that time"
        } else {
            "this kit had not run in that time"
        };
        format!("had been running for {}; {used}", self.time())
    }

    fn warning(&self) -> Option<String> {
        let why = if self.used {
            "this kit has already run since then".to_owned()
        } else if self.is_fresh() {
            return None;
        } else {
            format!("it had been running for {}", self.time())
        };
        Some(format!(
            "File Explorer was not freshly started: {why}. Its process keeps memory of every window that it ever had, so \
             its whole memory is higher than after a restart (in tests a second run without a restart showed two to three \
             times as much as the first), and Bex, which is a \
             new program every time, looks better than it should. Don't quote File Explorer's whole memory from this run, \
             only the memory that one open window adds. Restart the PC and run again."
        ))
    }
}

/// Asks the person to close all windows of File Explorer, and waits until that is done. The one from which this kit was
/// started is one of them. An open window is in Explorer's memory and in its processor time.
fn wait_for_closed_explorer() -> Result<(), Fail> {
    let start = Instant::now();
    let mut said = usize::MAX;
    loop {
        let open = desktop::open_in_explorer();
        if open == 0 {
            if said != usize::MAX {
                println!("Thank you. It goes on by itself now.");
                rest(Duration::from_secs(2))?;
            }
            return Ok(());
        }
        if open != said {
            println!(
                "\n>>> Please close all windows of File Explorer, also this folder's and minimized ones ({open} open).\n\
                 >>> The benchmark goes on by itself when the last one is closed.\n"
            );
            said = open;
        }
        if start.elapsed() > Duration::from_secs(600) {
            return Err(Fail::new(
                "windows of File Explorer are still open, and they would be in its numbers",
            ));
        }
        rest(Duration::from_millis(300))?;
    }
}

fn until_settled() -> Until {
    let is_hasty = super::pretends("slow list");
    Until {
        quiet: if is_hasty {
            Duration::from_millis(30)
        } else {
            QUIET
        },
        most: PATIENCE,
        filled: true,
    }
}

fn turn(round: usize, place: usize) -> Turn {
    Turn {
        warm_up: round == 0,
        place: place + 1,
    }
}

/// How many runs a scenario gets. If one engine is slow, all of them get fewer, so that every median comes from as many
/// runs as the one beside it.
struct Pace {
    rounds: usize,
    is_short: bool,
    ran_out: Vec<usize>,
}

impl Pace {
    fn new(rounds: usize, engines: usize) -> Self {
        Self {
            rounds,
            is_short: false,
            ran_out: vec![0; engines],
        }
    }

    fn see(&mut self, index: usize, round: usize, result: &Result<f64, Fail>) {
        let ran_out = result.as_ref().is_err_and(|e| e.why == TOO_LONG);
        self.ran_out[index] += usize::from(ran_out);
        // Later the most of it is done, and all of them finish their eight.
        if round < 5 && self.rounds > 5 && (ran_out || result.as_ref().is_ok_and(|t| *t > SLOW)) {
            self.rounds = 5;
            self.is_short = true;
        }
    }

    fn has_given_up(&self, index: usize) -> bool {
        self.ran_out[index] >= 2
    }

    fn note(&self) -> Option<String> {
        self.is_short.then(|| {
            "One engine needed more than 20 seconds for a run, so all of them have four counted runs here instead of eight."
                .into()
        })
    }
}

/// Has Windows write what it still has of a copy to the disk, and says how long that took, in ms.
fn flush(folder: &Path) -> Result<f64, Fail> {
    let failed =
        |e: io::Error| Fail::new(format!("the copy could not be written to the disk: {e}"));
    let start = Instant::now();
    for item in fs::read_dir(folder).map_err(failed)? {
        let path = item.map_err(failed)?.path();
        let file = File::options().write(true).open(path).map_err(failed)?;
        file.sync_all().map_err(failed)?;
    }
    Ok(ms(start.elapsed()))
}

/// Remembers where Explorer has its windows, the first time only.
fn remember(was: &Mutex<Option<WINDOWPLACEMENT>>, window: Window) {
    if let Ok(mut was) = was.lock()
        && was.is_none()
    {
        *was = window.placement();
    }
}

/// Moves the window that Explorer is about to open, while somebody else watches the screen.
fn bring_into_place(old: Vec<Window>, place: Area, was: Arc<Mutex<Option<WINDOWPLACEMENT>>>) {
    std::thread::spawn(move || {
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            let new = |window: &Window| !old.contains(window) && window.class() == "CabinetWClass";
            if let Some(window) = desktop::all().into_iter().find(new) {
                remember(&was, window);
                window.place(place);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
}

fn started_means() -> String {
    format!(
        "the clock starts right before Windows is asked, in the same way for all (ShellExecuteEx, as a double click on a \
         shortcut does): to start the program with the folder ({BEX}), or to open the folder in a new window ({EXPLORER}). \
         First rows: the first picture with rows in the watched part of the window; they can still be very faint. Rows \
         fully visible: the first picture in which they are as clear as at the end. Last change: after it nothing changed \
         for {} ms (these are not in the number).",
        QUIET.as_millis()
    )
}

fn already_running() -> String {
    format!(
        "{EXPLORER} runs all the time as the desktop and the taskbar: for it this is a new window, for {BEX} it is a whole \
         program."
    )
}

fn own_log_note() -> String {
    "Bex writes a time into its own log when it draws the next picture after the one that the time is about. So the log can \
     be later than the screen, by up to one picture of the display."
        .into()
}

/// The rows of Bex's own times, beside what was seen from outside.
fn own_log() -> String {
    format!("({BEX}'s own log, only to compare)")
}

fn first_and_settled(seen: &Seen) -> [f64; 2] {
    let first = seen
        .changes
        .iter()
        .find(|change| change.filled)
        .map_or(0.0, |change| change.at);
    [first, seen.changes.last().map_or(first, |change| change.at)]
}

/// The three moments of a start.
fn add_start(scenario: &mut Scenario, name: &str, turn: Turn, seen: &Seen) {
    let [first, last] = first_and_settled(seen);
    for (what, at) in [
        (CLEAR, seen.clear().unwrap_or(last)),
        ("first rows", first),
        ("last change", last),
    ] {
        let row = scenario.row(name, what);
        row.add(turn, at);
        row.looked(seen.every, seen.longest);
    }
}

/// Puts the time of a run, or why there is none, into the table.
fn note(
    scenario: &mut Scenario,
    who: &str,
    what: &str,
    turn: Turn,
    result: &Result<f64, Fail>,
) -> Result<(), Fail> {
    let row: &mut Row = scenario.row(who, what);
    match result {
        Ok(time) => row.add(turn, *time),
        Err(e) if e.stopped => return Err(e.clone()),
        Err(e) => row.fail(&e.why),
    }
    Ok(())
}

fn engine_order(name: &str) -> usize {
    ["Bex", "Explorer"]
        .iter()
        .position(|start| name.starts_with(start))
        .unwrap_or(2)
}

fn folders_first(what: &str) -> usize {
    let files: String = what
        .chars()
        .take_while(|c| *c != ' ')
        .filter(char::is_ascii_digit)
        .collect();
    files.parse().unwrap_or(0)
}

/// Times programs that do one thing and end.
struct Timer {
    /// Where one of the kit's own processes says why it failed.
    why: PathBuf,
    /// The folder they run in: the kit's own. Windows' tar.exe can't read names in every alphabet from its arguments, so
    /// it only gets the part of a path that the kit has named.
    folder: PathBuf,
}

impl Timer {
    /// Milliseconds from the creation of a process to its end.
    fn run(
        &self,
        exe: &Path,
        arguments: &[OsString],
        raw: Option<&str>,
        worst_code: u32,
    ) -> Result<f64, Fail> {
        let _ = fs::remove_file(&self.why);
        let variables = [(engines::WHY, self.why.clone().into_os_string())];
        let start = Instant::now();
        let program = Program::start(&Start {
            exe,
            arguments,
            raw,
            variables: &variables,
            folder: Some(&self.folder),
        })?;
        let code = program.wait(Duration::from_secs(240))?;
        let took = ms(start.elapsed());
        match code {
            Some(code) if code <= worst_code => Ok(took),
            Some(code) => {
                let why = fs::read_to_string(&self.why);
                Err(Fail::new(why.unwrap_or_else(|_| {
                    let name = exe.file_name().unwrap_or_default().to_string_lossy();
                    format!("{name} ended with code {code}")
                })))
            }
            None => Err(Fail::new(TOO_LONG)),
        }
    }
}

/// The process with the taskbar and the desktop, which is also the one with Explorer's windows unless somebody has
/// changed that.
fn shell_process() -> Option<u32> {
    // SAFETY: takes nothing.
    let window = unsafe { windows::Win32::UI::WindowsAndMessaging::GetShellWindow() };
    let id = Window(window.0 as isize).process();
    (id != 0).then_some(id)
}

fn rest(time: Duration) -> Result<(), Fail> {
    let start = Instant::now();
    while start.elapsed() < time {
        stop::check()?;
        input::pause((time - start.elapsed().min(time)).as_millis().min(100) as u64 + 1);
    }
    Ok(())
}

fn find_bex(options: &Options) -> Result<PathBuf, Fail> {
    if let Some(bex) = &options.bex {
        return if bex.is_file() {
            Ok(bex.clone())
        } else {
            Err(Fail::new("there is no bex.exe where --bex says"))
        };
    }
    let kit = std::env::current_exe().map_err(|e| Fail::new(e.to_string()))?;
    let folders = kit.ancestors().skip(1).take(2);
    folders
        .map(|folder| folder.join("bex.exe"))
        .find(|bex| bex.is_file())
        .ok_or_else(|| {
            Fail::new(
                "bex.exe was not found. Copy it into the folder of this kit, beside BexBench.exe",
            )
        })
}

fn sha256(file: &Path) -> Result<String, Fail> {
    let read = || -> io::Result<String> {
        let (mut file, mut hash, mut buffer) = (File::open(file)?, Sha256::new(), vec![0; 1 << 20]);
        loop {
            match file.read(&mut buffer)? {
                0 => break,
                n => hash.update(&buffer[..n]),
            }
        }
        Ok(hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    };
    read().map_err(|e| {
        Fail::new(format!(
            "{} can't be read: {e}",
            file.file_name().unwrap_or_default().display()
        ))
    })
}

/// What must not be in the results.
fn private(options: &Options) -> Private {
    let variable = |name: &str| std::env::var(name).unwrap_or_default();
    let mut folders = vec![
        (variable("LOCALAPPDATA"), "%LOCALAPPDATA%"),
        (variable("USERPROFILE"), "%USERPROFILE%"),
    ];
    let text = |path: &Path| path.to_string_lossy().trim_end_matches('\\').to_owned();
    if let Some(share) = &options.share {
        folders.push((text(share), "<share>"));
        // Also the server and the name of the share alone.
        let server = text(share);
        folders.extend(
            server
                .trim_start_matches('\\')
                .split('\\')
                .take(1)
                .map(|part| (part.to_owned(), "<server>")),
        );
    }
    if let Some(data) = &options.data {
        folders.push((text(data), "<data folder>"));
    }
    for (_, exe) in &options.also {
        folders.extend(exe.parent().map(|folder| (text(folder), "<folder>")));
    }
    let words = vec![
        (variable("USERNAME"), "<user>"),
        (variable("COMPUTERNAME"), "<computer>"),
        (variable("USERDOMAIN"), "<domain>"),
        (variable("USERDNSDOMAIN"), "<domain>"),
    ];
    Private::new(folders, words)
}

fn save(path: &Path, picture: &[u32], width: usize) -> io::Result<()> {
    let mut encoder = png::Encoder::new(
        io::BufWriter::new(File::create(path)?),
        width as u32,
        (picture.len() / width.max(1)) as u32,
    );
    encoder.set_color(png::ColorType::Rgb);
    let pixels: Vec<u8> = picture
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&pixels)?;
    writer.finish().map_err(io::Error::other)
}

fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
