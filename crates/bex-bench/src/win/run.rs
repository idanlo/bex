//! A run: makes the data, measures the parts in turn, writes the results, cleans up.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitCode,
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
    desktop::{self, Sheet, Window},
    engines,
    explorer::{self, Column, List},
    facts, input,
    process::{self, Program, Start},
    screen::{self, Area, Seen, Until, ms},
};
use crate::{
    Fail, Options,
    data::{self, Amounts, Home, SEED},
    report::{Fact, Private, Report, Row, Scenario, Unit},
    stop,
};

const EXPLORER: &str = "File Explorer";
const BEX: &str = "Bex";
/// The folders that are opened. The letters keep them in this order in every program.
const FOLDERS: [&str; 3] = ["a 1000 files", "b 10000 files", "c 100000 files"];
/// So long without a change means that a list is settled.
const QUIET: Duration = Duration::from_millis(1000);
const PATIENCE: Duration = Duration::from_secs(30);
/// One program that takes longer than this for a single run gets three runs instead of seven.
const SLOW: f64 = 20_000.0;

pub fn main(options: Options) -> ExitCode {
    // SAFETY: the first calls of the process: how it sees pixels, and COM for this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    facts::listen_for_stop();
    let code = match run(&options) {
        Ok(()) => 0,
        Err(fail) if fail.stopped => {
            eprintln!("\nStopped. Nothing was left behind.");
            3
        }
        Err(fail) => {
            eprintln!("\nThe benchmark could not run to its end: {}.", fail.why);
            1
        }
    };
    stop::cleaned();
    ExitCode::from(code)
}

fn run(options: &Options) -> Result<(), Fail> {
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
    let results = options
        .results
        .clone()
        .unwrap_or_else(|| home.join("results"));
    let share = match share.map(|folder| Home::at(&folder)).transpose() {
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
    explorer_was: Option<WINDOWPLACEMENT>,
    report: Report,
    pictures: Vec<(String, Vec<u32>)>,
    began: Instant,
    /// How many parts there are, and how many have begun.
    parts: (usize, usize),
    /// What is measured now.
    title: String,
    /// Explorer opens its windows somewhere else than where its last one was closed.
    strays: bool,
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
        if facts::explorer_prefers_tabs() && !desktop::of_explorer().is_empty() {
            return Err(Fail::new(
                "Explorer is set to open folders as tabs of a window that is already there. Close all windows of File \
                 Explorer and start again",
            ));
        }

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
            rounds: if options.quick { 4 } else { 8 },
            contenders,
            sheet,
            place,
            list,
            theirs: desktop::of_explorer(),
            explorer_was: None,
            report,
            pictures: Vec::new(),
            began: Instant::now(),
            parts: (0, 0),
            title: String::new(),
            strays: false,
        })
    }

    fn measure(&mut self) -> Result<(), Fail> {
        self.look_at_the_screen()?;
        if self.options.first_start {
            return self.first_start();
        }
        self.describe()?;
        let wants = |part| self.options.wants(part);
        let parts = [
            ("start", if self.options.quick { 1 } else { 2 }),
            ("open", 1),
            ("sort", 1),
            ("idle", 1),
            ("copy", 2),
            ("zip", 2),
            ("share", if self.share.is_some() { 2 } else { 0 }),
        ];
        self.parts.0 = 1 + parts
            .iter()
            .filter(|(part, _)| wants(part))
            .map(|(_, count)| count)
            .sum::<usize>();
        self.make_data()?;
        let looks = ["start", "open", "sort", "idle"].into_iter().any(wants);
        if looks || (wants("share") && self.share.is_some()) {
            match self.prepare_explorer() {
                Err(e) if !e.stopped => self.report.warnings.push(format!(
                    "The view of the test folders in File Explorer could not be set, so it is the one of this person: {}.",
                    e.why
                )),
                result => result?,
            }
        }
        if self.options.wants("start") {
            if !self.options.quick {
                self.part(|run| run.start(0))?;
            }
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
            self.part(|run| run.open(title, root, folders))?;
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
        if self.options.wants("share") && self.share.is_some() {
            self.part(Self::on_the_share)?;
        }
        Ok(())
    }

    /// One part of the run. If it can't be done at all, that is a result too, and the others still have their turn.
    fn part(&mut self, measure: impl FnOnce(&mut Self) -> Result<(), Fail>) -> Result<(), Fail> {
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
                Ok(())
            }
            result => result,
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

    fn begin(&mut self, title: &str) {
        self.parts.1 += 1;
        let mut letters = title.chars();
        self.title = letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect())
            .unwrap_or_default();
        let minutes = self.began.elapsed().as_secs_f64() / 60.0;
        let text = format!("Part {} of {}: {title}", self.parts.1, self.parts.0);
        println!("[{minutes:4.1} min]  {text}");
        self.sheet.say(&format!(
            "Bex benchmark. {text}. Please do not touch the mouse or the keyboard"
        ));
    }

    fn describe(&mut self) -> Result<(), Fail> {
        println!("Looking at the PC ...");
        let busy = facts::busy(Duration::from_secs(5))?;
        self.report.computer = facts::computer(self.home.path());
        let bex = &self.contenders[0].exe;
        let version = |file: &Path| facts::version(file).unwrap_or_else(|| "unknown".into());
        let kit = std::env::current_exe().map_err(|e| Fail::new(e.to_string()))?;
        let mut facts = vec![
            Fact::new("Bex", format!("{}, SHA-256 {}", version(bex), sha256(bex)?)),
            Fact::new("File Explorer", version(&self.contenders[1].exe)),
            Fact::new(
                "This kit",
                format!(
                    "BexBench {}, SHA-256 {}. Bex's engine for copying and packing is the one built into this kit",
                    env!("CARGO_PKG_VERSION"),
                    sha256(&kit)?
                ),
            ),
        ];
        for other in &self.contenders[2..] {
            facts.push(Fact::new(
                &other.name,
                format!("{}, SHA-256 {}", version(&other.exe), sha256(&other.exe)?),
            ));
        }
        let Area { w, h, .. } = self.place;
        let Area {
            w: list_w,
            h: list_h,
            ..
        } = self.list;
        facts.extend([
            Fact::new("Processors in use just before the run", format!("{busy:.0}% (5 seconds)")),
            Fact::new(
                "Windows of the programs",
                format!("{w} x {h} pixels, all in the same place, Details view, sorted by name"),
            ),
            Fact::new(
                "Watched part of the screen",
                format!("{list_w} x {list_h} pixels in the middle of the list, copied from the screen without a pause"),
            ),
            Fact::new(
                "Test data",
                format!("made by this kit from the seed {SEED}; the same seed gives the same files on every PC"),
            ),
            Fact::new(
                "Settings",
                "Bex as it ships, with a data folder of its own, tabs of last time not opened again, and BEX_PERF=1 for \
                 its log. File Explorer as this person has it",
            ),
        ]);
        self.report.conditions = facts;
        self.report.mode = if self.options.quick {
            "quick"
        } else if self.options.small {
            "normal, with smaller files"
        } else {
            "normal"
        }
        .into();
        let warnings = &mut self.report.warnings;
        if self.options.quick {
            warnings.push(
                "A quick run: three runs for each number instead of seven, smaller files, and no start with 1,000 files \
                 and no folder of 10,000 files. Not for publishing."
                    .into(),
            );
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

    fn make_data(&mut self) -> Result<(), Fail> {
        self.begin("making the test data");
        let (home, amounts) = (&self.home, self.amounts);
        let wants = |parts: &[&str]| parts.iter().any(|part| self.options.wants(part));
        if wants(&["start", "open", "sort", "idle"]) {
            for (name, files) in FOLDERS.iter().zip(amounts.folders) {
                data::make_listed(&home.join("open").join(name), files)?;
            }
        }
        if wants(&["copy", "share"]) {
            data::make_small(
                &home.join("copy").join("small"),
                2,
                amounts.small_files,
                false,
            )?;
            data::make_large(&home.join("copy").join("large"), 3, amounts.large_mb, false)?;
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

    /// Starts a program in a folder and watches until its list is settled. The clock starts before the process exists.
    fn launch(&self, who: &Contender, folder: &Path) -> Result<(Open, Seen), Fail> {
        self.sheet.window().front()?;
        input::point_at(self.place.x + 4, self.place.y + self.place.h - 4)?;
        screen::settle(
            self.list,
            Duration::from_millis(150),
            Duration::from_secs(5),
        )?;
        let old = desktop::all();
        let data = self.home.join("bex-data");
        let is_bex = who.kind == Kind::Bex;
        if is_bex {
            self.write_bex_settings(&data)
                .map_err(|e| Fail::new(format!("Bex's data folder: {e}")))?;
        }
        let variables = [
            ("BEX_DATA_DIR", data.into_os_string()),
            ("BEX_PERF", "1".into()),
        ];
        let arguments = [folder.as_os_str().to_owned()];
        let start = Start {
            exe: &who.exe,
            arguments: &arguments,
            raw: None,
            variables: if is_bex { &variables } else { &[] },
            folder: None,
        };
        let mut program = None;
        let begin = Instant::now();
        let mut act = || {
            match who.kind {
                Kind::Explorer => {
                    explorer::open_folder(folder);
                    if self.strays {
                        bring_into_place(old.clone(), self.place);
                    }
                }
                _ => program = Some(Program::start(&start)?),
            }
            Ok(())
        };
        let until = Until {
            quiet: QUIET,
            most: PATIENCE,
            filled: true,
        };
        // Nobody knows where these open their window: programs the kit does not know, and Explorer before the kit has
        // put its window in place, which would warm it up.
        let anywhere = who.kind == Kind::Other || self.options.first_start && !is_bex;
        let mut seen = if anywhere {
            act()?;
            None
        } else {
            Some(screen::watch(self.list, until, act)?)
        };
        let is_new = |window: &Window| !old.contains(window);
        let window = match (&program, who.kind) {
            (_, Kind::Explorer) => desktop::wait_for(PATIENCE, |window| {
                is_new(window) && window.class() == "CabinetWClass"
            })?,
            (Some(program), _) => desktop::wait_for(PATIENCE, |window| {
                is_new(window) && program.processes().contains(&window.process())
            })?,
            _ => None,
        };
        let Some(window) = window else {
            return Err(Fail::new("no window came"));
        };
        let open = Open { window, program };
        if seen.is_none() {
            let at = window.area();
            let part = |from: i32, size: i32, of: i32| (from + size * of / 5, size * 2 / 5);
            let ((x, w), (y, h)) = (part(at.x, at.w, 2), part(at.y, at.h, 2));
            let mut middle = Area { x, y, w, h };
            if who.kind == Kind::Explorer {
                // Its list is a window inside the window. The first columns of the first rows are in this part.
                while List::area(window).is_none() && begin.elapsed() < PATIENCE {
                    stop::check()?;
                    input::pause(1);
                }
                let list = List::area(window).unwrap_or(at);
                let edge = (40.0 * desktop::scale()) as i32;
                middle = Area {
                    x: list.x + edge,
                    y: list.y + edge,
                    w: (list.w - 2 * edge).clamp(1, self.list.w),
                    h: (list.h - 2 * edge).clamp(1, self.list.h),
                };
            }
            seen = Some(screen::watch_since(middle, until, begin)?);
        }
        let seen = seen.unwrap_or_else(|| unreachable!("set above"));
        if window.area() != self.place && !self.options.first_start {
            window.place(self.place);
        }
        if !seen.changes.iter().any(|change| change.filled) {
            return Err(Fail::new(
                "no rows showed up in the watched part of the window in 30 seconds",
            ));
        }
        Ok((open, seen))
    }

    /// A window that is ready to be used, in its place and quiet.
    fn open_window(&self, who: &Contender, folder: &Path) -> Result<Open, Fail> {
        let (open, _) = self.launch(who, folder)?;
        open.window.front()?;
        screen::settle(
            self.list,
            Duration::from_millis(500),
            Duration::from_secs(10),
        )?;
        Ok(open)
    }

    /// Where the window opens, and no tabs from last time. Everything else is as Bex ships.
    fn write_bex_settings(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let scale = desktop::scale();
        let part = |pixels: i32| f64::from(pixels) / scale;
        let Area { x, y, w, h } = self.place;
        let window = serde_json::json!({
            "x": part(x), "y": part(y), "width": part(w), "height": part(h),
            "maximized": false, "tabs": [], "active": 0,
        });
        fs::write(folder.join("settings.json"), r#"{"reopen_tabs":false}"#)?;
        fs::write(
            folder.join("state.json"),
            serde_json::json!({ "windows": [window] }).to_string(),
        )?;
        let _ = fs::remove_file(folder.join("logs").join("bex.log"));
        Ok(())
    }

    /// Details view, sorted by name, for the test folders only, and the window where Bex's is. Explorer remembers both.
    fn prepare_explorer(&mut self) -> Result<(), Fail> {
        println!("Setting the view of the test folders in File Explorer ...");
        let mut folders = Vec::new();
        for home in [Some(&self.home), self.share.as_ref()]
            .into_iter()
            .flatten()
        {
            let root = home.join("open");
            if root.is_dir() {
                folders.extend(
                    FOLDERS
                        .iter()
                        .map(|name| root.join(name))
                        .filter(|folder| folder.is_dir()),
                );
                folders.push(root);
            }
        }
        let Some(last) = folders.last().cloned() else {
            return Ok(());
        };
        for folder in folders {
            if self.explorer_was.is_none() {
                self.first_explorer_window(&folder)?;
            }
            let window = self.plain_explorer_window(&folder)?;
            window.place(self.place);
            List::of(window)?.details_by_name()?;
            screen::settle(
                self.list,
                Duration::from_millis(700),
                Duration::from_secs(20),
            )?;
            let list = List::area(window).unwrap_or(self.place);
            window.close_and_wait(Duration::from_secs(5));
            if !self.list.is_inside(&list) {
                let note = "In File Explorer another pane covers a part of the watched rectangle. Close the preview or \
                            details pane in Explorer (Alt+P, Alt+Shift+P) and run again.";
                self.report.warnings.push(note.into());
                break;
            }
        }
        // It usually opens a window where its last one was closed, but not on every PC.
        let window = self.plain_explorer_window(&last)?;
        let (at, to) = (window.area(), self.place);
        let far = [at.x - to.x, at.y - to.y, at.w - to.w, at.h - to.h];
        self.strays = far.iter().any(|by| by.abs() > 2);
        window.close_and_wait(Duration::from_secs(5));
        if self.strays {
            self.report.warnings.push(
                "File Explorer opens its windows on this PC at a place of its own. So for the start in a folder the kit \
                 moved each new window to the common place as soon as it was on the screen. That is in Explorer's number, \
                 and without it the number could be a little lower."
                    .into(),
            );
        }
        Ok(())
    }

    /// Remembers where Explorer opens its windows for this person.
    fn first_explorer_window(&mut self, folder: &Path) -> Result<(), Fail> {
        let window = self.plain_explorer_window(folder)?;
        self.explorer_was = window.placement();
        window.place(self.place);
        window.close_and_wait(Duration::from_secs(5));
        Ok(())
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
        let Some(placement) = self.explorer_was.take() else {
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

    fn order(&self, round: usize, count: usize) -> Vec<usize> {
        let mut order: Vec<usize> = (0..count).collect();
        if round % 2 == 1 {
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
                self.pictures.push((file, change.picture.clone()));
            }
        }
    }

    // What is measured.

    fn start(&mut self, folder: usize) -> Result<(), Fail> {
        let files = self.amounts.folders[folder];
        let title = format!("Starting in a folder of {} files", thousands(files));
        self.begin(&title);
        let mut scenario = Scenario {
            title,
            done_means: format!(
                "the clock starts right before Windows is asked to create the process ({BEX}) or to open the folder in a \
                 new window, as a double click on a shortcut to it does ({EXPLORER}). First rows: the first picture with rows in the watched \
                 part of the window. Settled: the last change there, after which nothing changed for {} ms (these are \
                 not in the number).",
                QUIET.as_millis()
            ),
            file_cache: "warm: the programs and the folder were read before, in the first run at the latest.".into(),
            ..Scenario::default()
        };
        scenario.notes.push(format!(
            "{EXPLORER} runs all the time as the desktop and the taskbar: for it this is a new window, for {BEX} it is \
             a whole program."
        ));
        let mut memory = Scenario {
            title: format!("Memory with a folder of {} files open", thousands(files)),
            done_means: "read from Windows 3 seconds after the list was settled, in the same runs as the start. \
                         Private: what is in memory and belongs to the program alone, the number in Task Manager. \
                         Working set: with what it shares with other programs."
                .into(),
            unit: Unit::Megabytes,
            ..Scenario::default()
        };
        let path = self.home.join("open").join(FOLDERS[folder]);
        let contenders = self.contenders.clone();
        for round in 0..self.rounds {
            for index in self.order(round, contenders.len()) {
                let who = &contenders[index];
                let shell = (who.kind == Kind::Explorer).then(shell_process).flatten();
                let before = shell.map(|id| process::memory(&[id]));
                match self.launch(who, &path) {
                    Ok((open, seen)) => {
                        add_seen(&mut scenario, &who.name, round == 0, &seen);
                        if who.kind == Kind::Bex {
                            input::pause(200);
                            for (mark, what) in [
                                ("first rows drawn", "first rows"),
                                ("complete folder drawn", "complete"),
                            ] {
                                if let Some(at) = self.bex_mark(None, mark) {
                                    scenario.row(&own_log(), what).add(round == 0, at);
                                }
                            }
                        }
                        if round == 1 && folder == 2 {
                            self.keep_pictures("start", who, &seen);
                        }
                        if folder == 2 {
                            input::pause(2000);
                            add_memory(&mut memory, who, round == 0, &open, before);
                        }
                    }
                    Err(e) if e.stopped => return Err(e),
                    Err(e) => {
                        scenario.row(&who.name, "first rows").fail(&e.why);
                        if folder == 2 {
                            memory.row(&who.name, "private").fail(&e.why);
                        }
                    }
                }
            }
        }
        scenario.notes.push(own_log_note());
        if contenders.len() > 2 {
            scenario.notes.push(
                "For the other programs the middle of their window is watched, wherever they open it, and any text or \
                 line in it counts as rows: this kit does not know where their list is."
                    .into(),
            );
        }
        self.report.scenarios.push(scenario);
        if folder == 2 {
            memory.notes.push(format!(
                "{EXPLORER} has its windows in the process that also is the desktop and the taskbar. \"Whole process\" \
                 is everything in it, \"more than before the window\" is what the same process grew by since just \
                 before this window was opened."
            ));
            self.report.scenarios.push(memory);
        }
        Ok(())
    }

    /// Enter on a folder that is selected in its parent folder.
    fn open(&mut self, title: &str, root: PathBuf, folders: &[usize]) -> Result<(), Fail> {
        self.begin(title);
        let mut scenario = Scenario {
            title: title.into(),
            done_means: format!(
                "the clock starts right before Enter is sent, with the folder selected in its parent folder. First \
                 rows: the first picture with rows in the watched part of the list, which was empty before. Settled: \
                 the last change there, after which nothing changed for {} ms (these are not in the number).",
                QUIET.as_millis()
            ),
            file_cache:
                "warm: the kit has just made the files, and the first run has read the folder."
                    .into(),
            ..Scenario::default()
        };
        let contenders = self.contenders.clone();
        let mut windows: Vec<Option<Open>> = Vec::new();
        for who in &contenders {
            // It starts in the first folder, because the parent has nothing in the watched part to wait for.
            let opened = self
                .open_window(who, &root.join(FOLDERS[folders[0]]))
                .and_then(|open| {
                    self.back(&open)?;
                    Ok(open)
                });
            match opened {
                Ok(open) => windows.push(Some(open)),
                Err(e) if e.stopped => return Err(e),
                Err(e) => {
                    scenario.row(&who.name, "all folders").fail(&e.why);
                    windows.push(None);
                }
            }
        }
        for round in 0..self.rounds {
            for &folder in folders {
                for index in self.order(round, contenders.len()) {
                    let (who, Some(open)) = (&contenders[index], &windows[index]) else {
                        continue;
                    };
                    let files = thousands(self.amounts.folders[folder]);
                    match self.open_once(open, folder) {
                        Ok(seen) => {
                            let rows = first_and_settled(&seen);
                            for (what, at) in ["first rows", "settled"].into_iter().zip(rows) {
                                let row =
                                    scenario.row(&who.name, &format!("{files} files: {what}"));
                                row.add(round == 0, at);
                                row.looked(seen.every, seen.longest);
                            }
                            if who.kind == Kind::Bex {
                                for (mark, what) in [
                                    ("first rows drawn", "first rows"),
                                    ("complete folder drawn", "complete"),
                                ] {
                                    if let Some(at) = self.bex_mark(Some("open folder"), mark) {
                                        let what = format!("{files} files: {what}");
                                        scenario.row(&own_log(), &what).add(round == 0, at);
                                    }
                                }
                            }
                            if round == 1 {
                                self.keep_pictures(&format!("{title}, {files} files"), who, &seen);
                            }
                            if let Err(e) = self.back(open) {
                                scenario
                                    .row(&who.name, &format!("{files} files: first rows"))
                                    .fail(&e.why);
                            }
                        }
                        Err(e) if e.stopped => return Err(e),
                        Err(e) => scenario
                            .row(&who.name, &format!("{files} files: first rows"))
                            .fail(&e.why),
                    }
                }
            }
        }
        scenario.notes.push(
            "First rows are rows with real names, but not yet the right ones: of a large folder a program can show what the \
             disk gives first, and put it in order when it has everything. Settled is the list in its order. The pictures \
             beside these results show both moments."
                .into(),
        );
        scenario.notes.push(own_log_note());
        scenario.rows.sort_by_key(|row| folders_first(&row.what));
        self.report.scenarios.push(scenario);
        Ok(())
    }

    fn open_once(&self, open: &Open, folder: usize) -> Result<Seen, Fail> {
        open.window.front()?;
        input::press(&[VK_HOME])?;
        for _ in 0..folder {
            input::pause(30);
            input::press(&[VK_DOWN])?;
        }
        input::pause(250);
        screen::settle(
            self.list,
            Duration::from_millis(300),
            Duration::from_secs(10),
        )?;
        if screen::look(self.list)?.1 {
            return Err(Fail::new(
                "the parent folder was not on the screen before Enter",
            ));
        }
        let until = Until {
            quiet: QUIET,
            most: PATIENCE,
            filled: true,
        };
        let seen = screen::watch(self.list, until, || input::press(&[VK_RETURN]))?;
        if !seen.changes.iter().any(|change| change.filled) {
            return Err(Fail::new("no rows showed up in 30 seconds after Enter"));
        }
        let title = open.window.title();
        if !title.contains(FOLDERS[folder]) {
            return Err(Fail::new(
                "another folder than the one that was asked for opened",
            ));
        }
        Ok(seen)
    }

    /// Back to the parent folder, where the folder it came from is selected.
    fn back(&self, open: &Open) -> Result<(), Fail> {
        open.window.front()?;
        input::press(&[VK_MENU, VK_UP])?;
        let start = Instant::now();
        while screen::look(self.list)?.1 {
            if start.elapsed() > Duration::from_secs(10) {
                return Err(Fail::new("Alt+Up did not show the parent folder"));
            }
            stop::check()?;
            input::pause(20);
        }
        screen::settle(
            self.list,
            Duration::from_millis(300),
            Duration::from_secs(10),
        )
        .map(|_| ())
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
                    scenario.row(&who.name, "all columns").fail(&e.why);
                    windows.push(None);
                }
            }
        }
        for round in 0..self.rounds {
            for (at, column) in columns.into_iter().enumerate() {
                for index in self.order(round, contenders.len()) {
                    let (who, Some((open, headers))) = (&contenders[index], &windows[index]) else {
                        continue;
                    };
                    let name = match column {
                        Column::Size => "by size",
                        Column::Date => "by date",
                        Column::Name => "by name",
                    };
                    match self.sort_once(who, open, column, headers[at]) {
                        Ok(seen) => {
                            let last = seen.changes.last().map_or(0.0, |change| change.at);
                            for (what, at) in
                                [("first change", seen.changes[0].at), ("settled", last)]
                            {
                                let row = scenario.row(&who.name, &format!("{name}: {what}"));
                                row.add(round == 0, at);
                                row.looked(seen.every, seen.longest);
                            }
                            if round == 1 {
                                self.keep_pictures(&format!("sort {name}"), who, &seen);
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
    ) -> Result<Seen, Fail> {
        open.window.front()?;
        input::point_at(at.0, at.1)?;
        input::pause(400);
        screen::settle(
            self.list,
            Duration::from_millis(300),
            Duration::from_secs(10),
        )?;
        let until = Until {
            quiet: QUIET,
            most: PATIENCE,
            filled: true,
        };
        let seen = screen::watch(self.list, until, input::click)?;
        if seen.changes.is_empty() {
            return Err(Fail::new(
                "a click on the header changed nothing in 30 seconds",
            ));
        }
        if who.kind == Kind::Explorer && List::of(open.window)?.sorted_by()?.0 != Some(column) {
            return Err(Fail::new("the click did not hit the right header"));
        }
        Ok(seen)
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

    /// A minute of nothing, with a window open and with none.
    fn idle(&mut self) -> Result<(), Fail> {
        self.begin("doing nothing");
        let slice = Duration::from_secs(if self.options.quick { 4 } else { 10 });
        let mut scenario = Scenario {
            title: "Processor time while nothing is done".into(),
            done_means: format!(
                "the window shows the folder of {} files, in front, and nobody touches anything. The number is the \
                 processor time that the program used in {} seconds, counted in processor cycles. The first piece is the \
                 first run. All pieces of one program follow each other without a pause.",
                thousands(self.amounts.folders[2]),
                slice.as_secs()
            ),
            ..Scenario::default()
        };
        let folder = self.home.join("open").join(FOLDERS[2]);
        let per_ms = process::cycles_per_ms();
        let shell = shell_process();
        for who in self.contenders.clone() {
            let open = match self.open_window(&who, &folder) {
                Ok(open) => open,
                Err(e) if e.stopped => return Err(e),
                Err(e) => {
                    scenario.row(&who.name, "with its window open").fail(&e.why);
                    continue;
                }
            };
            rest(Duration::from_secs(5))?;
            let is_bex = who.kind == Kind::Bex;
            let read = |open: &Open| {
                let nobody = shell
                    .filter(|_| is_bex)
                    .map_or(0, |id| process::cycles(&[id]));
                (process::cycles(&open.processes()), nobody)
            };
            let mut last = read(&open);
            for round in 0..self.rounds {
                rest(slice)?;
                let now = read(&open);
                let used = |now: u64, last: u64| now.saturating_sub(last) as f64 / per_ms;
                scenario
                    .row(&who.name, "with its window open")
                    .add(round == 0, used(now.0, last.0));
                if is_bex && shell.is_some() {
                    let row = scenario.row(EXPLORER, "without a window, at the same time as Bex");
                    row.add(round == 0, used(now.1, last.1));
                }
                last = now;
            }
        }
        scenario.notes.push(format!(
            "{EXPLORER} is counted as the whole process its windows live in, which is also the desktop and the taskbar. \
             The row without a window says how much of it that is."
        ));
        let minute = 60.0 / slice.as_secs_f64();
        for row in &mut scenario.rows {
            if !row.runs.is_empty() {
                let mean = row.runs.iter().sum::<f64>() / row.runs.len() as f64;
                let text = format!(
                    "{}, {}: {:.1} ms in a minute, from the mean of all pieces.",
                    row.program,
                    row.what,
                    mean * minute
                );
                scenario.notes.push(text);
            }
        }
        self.report.scenarios.push(scenario);
        Ok(())
    }

    /// Copying and deleting for good, by engine.
    fn copy(&mut self, large: bool) -> Result<(), Fail> {
        let home = self.home.clone();
        let (copying, deleting) = self.copy_to(&home, large, "on the local disk")?;
        self.report.scenarios.extend([copying, deleting]);
        Ok(())
    }

    fn copy_to(
        &mut self,
        target: &Home,
        large: bool,
        place: &str,
    ) -> Result<(Scenario, Scenario), Fail> {
        let what = if large {
            format!(
                "one file of {} MB",
                thousands(self.amounts.large_mb as usize)
            )
        } else {
            format!("{} small files", thousands(self.amounts.small_files))
        };
        self.begin(&format!("copying and deleting {what} {place}"));
        let from = self
            .home
            .join("copy")
            .join(if large { "large" } else { "small" });
        let whole = data::count(&from);
        let mut copying = Scenario {
            title: format!("Copying {what} {place}"),
            done_means: format!(
                "from the creation of the engine's process to its end. Afterwards the kit counts files and bytes: \
                 {} files, {} bytes.",
                thousands(whole.0 as usize),
                thousands(whole.1 as usize)
            ),
            file_cache: "the files that are read are in memory. The copy may still be on its way to the disk when a \
                         program says that it is done; that is so for all of them, and the next one starts after a pause."
                .into(),
            ..Scenario::default()
        };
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
        // Name, how it copies, how it deletes.
        let names = [
            ("Bex's engine", "Bex's engine"),
            (
                "Explorer's engine (IFileOperation)",
                "Explorer's engine (IFileOperation)",
            ),
            ("robocopy /E /MT:8", "rd /s /q"),
        ];
        let mut slow = [false; 3];
        for round in 0..self.rounds {
            for index in self.order(round, names.len()) {
                if slow[index] && round > 3 {
                    continue;
                }
                let (path, kit) = (|p: &Path| p.as_os_str().to_owned(), kit.as_path());
                let engine = |work: &str, paths: &[&Path]| {
                    let words = [engines::FLAG, work].map(OsString::from);
                    words
                        .into_iter()
                        .chain(paths.iter().map(|p| path(p)))
                        .collect::<Vec<_>>()
                };
                let copied = match index {
                    0 => timer.run(kit, &engine("bex-copy", &[&from, &out, &journal]), None, 0),
                    1 => timer.run(kit, &engine("explorer-copy", &[&from, &out]), None, 0),
                    _ => {
                        let mut words = vec![path(&from), path(&copy)];
                        words.extend(
                            ["/E", "/MT:8", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"]
                                .map(OsString::from),
                        );
                        timer.run(&system.join("robocopy.exe"), &words, None, 7)
                    }
                };
                let copied = copied.and_then(|time| match data::count(&copy) {
                    there if there == whole => Ok(time),
                    there => Err(Fail::new(format!(
                        "only {} of {} files arrived whole",
                        there.0, whole.0
                    ))),
                });
                note(&mut copying, names[index].0, "copy", round, &copied)?;
                slow[index] |= copied.as_ref().is_ok_and(|time| *time > SLOW);
                rest(Duration::from_millis(700))?;

                if copied.is_ok() {
                    let deleted = match index {
                        0 => timer.run(kit, &engine("bex-delete", &[&copy, &journal]), None, 0),
                        1 => timer.run(kit, &engine("explorer-delete", &[&copy]), None, 0),
                        _ => {
                            let raw = format!("/d /c rd /s /q \"{}\"", copy.display());
                            timer.run(&system.join("cmd.exe"), &[], Some(&raw), 0)
                        }
                    };
                    let deleted = deleted.and_then(|time| match copy.exists() {
                        false => Ok(time),
                        true => Err(Fail::new("something was left")),
                    });
                    note(&mut deleting, names[index].1, "delete", round, &deleted)?;
                }
                if copy.exists() {
                    target.delete(&copy)?;
                }
                rest(Duration::from_millis(700))?;
            }
        }
        for scenario in [&mut copying, &mut deleting] {
            scenario.rows.sort_by_key(|row| engine_order(&row.program));
            say_slow(scenario, &slow);
        }
        copying.notes.push(
            "Explorer's engine runs without its progress window, which would only cost it time. robocopy and rd are \
             the reference: they come with Windows."
                .into(),
        );
        Ok((copying, deleting))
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
        let names = ["Bex's engine", "Explorer's zip folder", "Windows' tar.exe"];
        let out = self.home.join("out");
        let (mut slow_unzip, mut slow_zip, mut sizes) = ([false; 3], [false; 3], [0; 3]);
        for round in 0..self.rounds {
            for index in self.order(round, names.len()) {
                let engine = |work: &str, a: &Path, b: &Path| {
                    let words = [engines::FLAG, work].map(OsString::from);
                    words
                        .into_iter()
                        .chain([path(a), path(b)])
                        .collect::<Vec<_>>()
                };
                if !slow_unzip[index] || round <= 3 {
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
                    note(&mut unpacking, names[index], "extract", round, &result)?;
                    slow_unzip[index] |= result.as_ref().is_ok_and(|time| *time > SLOW);
                    self.home.delete(&to)?;
                    rest(Duration::from_millis(700))?;
                }
                if !slow_zip[index] || round <= 3 {
                    let to = out.join("packed.zip");
                    let result = match index {
                        0 => timer.run(&kit, &engine("bex-zip", &source, &to), None, 0),
                        1 => timer.run(&kit, &engine("explorer-zip", &source, &to), None, 0),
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
                    note(&mut packing, names[index], "make", round, &result)?;
                    slow_zip[index] |= result.as_ref().is_ok_and(|time| *time > SLOW);
                    self.home.delete(&to)?;
                    rest(Duration::from_millis(700))?;
                }
            }
        }
        for (name, size) in names.iter().zip(sizes) {
            packing
                .notes
                .push(format!("{name}: {} bytes.", thousands(size as usize)));
        }
        packing.notes.push(
            "Explorer's zip folder works on its own time after it has been given the files, and shows a small progress window that can't be turned off. Its number ends when the zip is in its place with all entries, looked at every 5 ms."
                .into(),
        );
        unpacking.notes.push(
            "Explorer's zip folder is what dragging the files out of a zip in Explorer uses, without its progress window."
                .into(),
        );
        for (scenario, slow) in [(&mut unpacking, slow_unzip), (&mut packing, slow_zip)] {
            scenario.rows.sort_by_key(|row| engine_order(&row.program));
            say_slow(scenario, &slow);
        }
        self.report.scenarios.extend([unpacking, packing]);
        Ok(())
    }

    /// Opening folders on the share, and copying to it.
    fn on_the_share(&mut self) -> Result<(), Fail> {
        let Some(share) = self.share.clone() else {
            return Ok(());
        };
        let room = (self.amounts.large_mb + 300) << 20;
        if facts::free_room(share.path()).is_some_and(|free| free < room) {
            self.report.warnings.push(
                "The network share had too little room, so nothing was measured on it.".into(),
            );
            return Ok(());
        }
        println!("Making test folders on the share ...");
        for (name, files) in FOLDERS.iter().zip(self.amounts.folders).take(2) {
            data::make_listed(&share.join("open").join(name), files)?;
        }
        self.prepare_explorer()?;
        self.open(
            "Opening a folder on the network share",
            share.join("open"),
            &[0, 1],
        )?;
        for large in [false, true] {
            self.parts.0 += usize::from(large);
            let (copying, deleting) = self.copy_to(&share, large, "on the network share")?;
            self.report.scenarios.extend([copying, deleting]);
        }
        Ok(())
    }

    /// Right after a restart: each program once, and nothing before it that could warm it up.
    fn first_start(&mut self) -> Result<(), Fail> {
        self.parts.0 = 1;
        self.begin("the first start of each program after a restart");
        let folder = self.home.join("open").join(FOLDERS[0]);
        data::make_listed(&folder, self.amounts.folders[0])?;
        let mut scenario = Scenario {
            title: "First start after a restart".into(),
            done_means: format!(
                "as for a normal start, but only once: the clock starts right before Windows is asked to create the \
                 process, with a folder of {} files. First rows: the first picture with rows in the watched part of the \
                 window. Settled: the last change there before {} quiet ms.",
                thousands(self.amounts.folders[0]),
                QUIET.as_millis()
            ),
            file_cache: "cold for the programs, if the person restarted the PC and started this run first. The folder \
                         was made just before, so its list is warm."
                .into(),
            ..Scenario::default()
        };
        for who in self.contenders.clone() {
            if who.kind == Kind::Explorer {
                // Its window opens where the person had it. The watched part lies in it unless it is very small.
                scenario.notes.push(format!(
                    "{EXPLORER} opened its window at the size and place the person last used."
                ));
            }
            match self.launch(&who, &folder) {
                Ok((_, seen)) => add_seen(&mut scenario, &who.name, false, &seen),
                Err(e) if e.stopped => return Err(e),
                Err(e) => scenario.row(&who.name, "first rows").fail(&e.why),
            }
        }
        scenario.notes.push(
            "One run each: there is only one first start. Repeat it after other restarts.".into(),
        );
        self.report.scenarios.push(scenario);
        self.describe()?;
        self.report.mode = "first start after a restart".into();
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
                .push(format!("This run did not reach its end: {why}."));
        }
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
        fs::write(folder.join("results.md"), self.report.to_markdown()).map_err(failed)?;
        fs::write(folder.join("results.json"), self.report.to_json()).map_err(failed)?;
        for (name, picture) in &self.pictures {
            let name: String = name
                .chars()
                .map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
                .collect();
            save(&folder.join("pictures").join(name), picture, self.list).map_err(failed)?;
        }
        println!("\nThe results are in:\n  {}", folder.display());
        Ok(())
    }
}

/// Moves the window that Explorer is about to open, while somebody else watches the screen.
fn bring_into_place(old: Vec<Window>, place: Area) {
    std::thread::spawn(move || {
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            let new = |window: &Window| !old.contains(window) && window.class() == "CabinetWClass";
            if let Some(window) = desktop::all().into_iter().find(new) {
                window.place(place);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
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

fn add_seen(scenario: &mut Scenario, name: &str, warm_up: bool, seen: &Seen) {
    for (what, at) in ["first rows", "settled"]
        .into_iter()
        .zip(first_and_settled(seen))
    {
        let row = scenario.row(name, what);
        row.add(warm_up, at);
        row.looked(seen.every, seen.longest);
    }
}

fn add_memory(
    scenario: &mut Scenario,
    who: &Contender,
    warm_up: bool,
    open: &Open,
    before: Option<process::Memory>,
) {
    let now = process::memory(&open.processes());
    let mb = |bytes: f64| bytes / f64::from(1 << 20);
    let mut add = |what: &str, bytes: f64| scenario.row(&who.name, what).add(warm_up, mb(bytes));
    if who.kind != Kind::Explorer {
        add("private", now.private as f64);
        add("working set", now.working_set as f64);
        return;
    }
    add("private, whole process", now.private as f64);
    add("working set, whole process", now.working_set as f64);
    if let Some(before) = before {
        add(
            "private, more than before the window",
            now.private as f64 - before.private as f64,
        );
        add(
            "working set, more than before the window",
            now.working_set as f64 - before.working_set as f64,
        );
    }
}

/// Puts the time of a run, or why there is none, into the table.
fn note(
    scenario: &mut Scenario,
    who: &str,
    what: &str,
    round: usize,
    result: &Result<f64, Fail>,
) -> Result<(), Fail> {
    let row: &mut Row = scenario.row(who, what);
    match result {
        Ok(time) => row.add(round == 0, *time),
        Err(e) if e.stopped => return Err(e.clone()),
        Err(e) => row.fail(&e.why),
    }
    Ok(())
}

fn say_slow(scenario: &mut Scenario, slow: &[bool]) {
    if slow.contains(&true) {
        let note = "A program that needed more than 20 seconds for one run got three runs instead of seven. The column \
                    \"runs\" says which.";
        scenario.notes.push(note.into());
    }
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
        let code = program.wait(Duration::from_secs(600))?;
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
            None => Err(Fail::new("it did not finish in ten minutes")),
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

fn save(path: &Path, picture: &[u32], area: Area) -> io::Result<()> {
    let mut encoder = png::Encoder::new(
        io::BufWriter::new(File::create(path)?),
        area.w as u32,
        area.h as u32,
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
