//! The log file, behind the `log` crate.
//!
//! `logs/bex.log` in the data folder, moved to `bex.1.log` when it reaches 1 MB. Lines are written on a thread of their
//! own. `BEX_LOG` sets what is logged: `debug`, or `info,bex_platform=trace,gpui=info`. Without it, our crates log from
//! `info` up and others from `warn` up.

use std::{
    env,
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::Write,
    panic,
    path::PathBuf,
    sync::OnceLock,
    thread,
};

use bex_core::{
    entry::{Time, civil_from_days},
    worker::Worker,
};
use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;

use crate::DataFolder;

const FULL: u64 = 1024 * 1024;

/// Lines that wait for a disk that doesn't answer. More are dropped.
const MOST_WAITING: usize = 10_000;

/// Marks of [`perf`](crate::perf) are logged whatever the level is.
pub(crate) const PERF: &str = "perf";

/// Crates that log every byte they send at `trace`: keys, session tokens and passwords of proxies. At `debug` they
/// leave those out. `BEX_LOG` can't ask for more.
const TELL_SECRETS: [&str; 2] = ["ureq", "ureq_proto"];

static LOGGER: OnceLock<Logger> = OnceLock::new();

struct Logger {
    levels: Levels,
    waiting: Mutex<Waiting>,
    file: Mutex<LogFile>,
    writer: Worker,
}

#[derive(Default)]
struct Waiting {
    lines: Vec<String>,
    /// The writer has been told, and will take them.
    planned: bool,
}

/// Starts logging, and logs panics too. Only the first call counts. Touches no disk.
pub fn init(folder: &DataFolder) {
    let levels = Levels::parse(&env::var("BEX_LOG").unwrap_or_default());
    let most = levels.most();
    let logger = Logger {
        levels,
        waiting: Mutex::default(),
        file: Mutex::new(LogFile {
            folder: folder.logs(),
            open: None,
        }),
        writer: Worker::new("bex-log"),
    };
    if LOGGER.set(logger).is_err() {
        return;
    }
    let Some(logger) = LOGGER.get() else { return };
    if log::set_logger(logger).is_err() {
        return; // the program has its own
    }
    log::set_max_level(most.max(LevelFilter::Info)); // `perf` uses `Info`
    let default = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        log::error!("{info}\n{}", std::backtrace::Backtrace::force_capture());
        flush();
        default(info);
    }));
}

/// Writes all lines that are still waiting, and waits for that. Call it when Bex ends.
pub fn flush() {
    if let Some(logger) = LOGGER.get() {
        logger.write();
    }
}

impl Log for Logger {
    fn enabled(&self, about: &Metadata) -> bool {
        about.target() == PERF || about.level() <= self.levels.of(about.target())
    }

    fn log(&self, record: &Record) {
        if crate::perf::is_on() && record.target().starts_with("gpui_renderer_d3d11") {
            crate::perf::mark_graphics(record.args());
        }
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = line(record, Time::now(), thread::current().name());
        if self.keep(line) && !self.writer.post(flush) {
            // No thread to write it now. The next line tries again.
            self.waiting.lock().planned = false;
        }
    }

    fn flush(&self) {
        self.write();
    }
}

impl Logger {
    /// Adds a line to the waiting ones. Whether the writer has to be told.
    ///
    /// Nothing may be locked when it is: a worker that can't start its thread logs that, and comes back here.
    fn keep(&self, line: String) -> bool {
        let mut waiting = self.waiting.lock();
        if waiting.lines.len() >= MOST_WAITING {
            return false;
        }
        waiting.lines.push(line);
        !std::mem::replace(&mut waiting.planned, true)
    }

    fn write(&self) {
        let mut file = self.file.lock(); // first, so that lines stay in order
        let lines = std::mem::take(&mut *self.waiting.lock()).lines;
        if !lines.is_empty() {
            file.write(&lines.concat());
        }
    }
}

/// `2026-10-01 15:04:05.123Z WARN  bex-list-1 bex_platform::disk: text`. The time is UTC.
fn line(record: &Record, now: Time, thread: Option<&str>) -> String {
    let ticks = now.filetime();
    let seconds = now.unix_seconds().unwrap_or(0);
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    let mut line = String::with_capacity(120);
    let _ = writeln!(
        line,
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03}Z {:5} {} {}: {}",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60,
        ticks % 10_000_000 / 10_000,
        record.level(),
        thread.unwrap_or("-"),
        record.target(),
        record.args(),
    );
    line
}

struct LogFile {
    folder: PathBuf,
    open: Option<(File, u64)>,
}

impl LogFile {
    /// Errors are ignored: there is nowhere to report them, and Bex works without a log.
    fn write(&mut self, text: &str) {
        let path = self.folder.join("bex.log");
        if self.open.is_none() {
            let _ = fs::create_dir_all(&self.folder);
            let file = OpenOptions::new().append(true).create(true).open(&path);
            self.open = file.ok().map(|file| {
                let size = file.metadata().map_or(0, |about| about.len());
                (file, size)
            });
        }
        let Some((file, size)) = &mut self.open else {
            return;
        };
        if file.write_all(text.as_bytes()).is_err() {
            self.open = None;
            return;
        }
        *size += text.len() as u64;
        if *size >= FULL {
            self.open = None; // the next line starts a new file
            let _ = fs::rename(&path, self.folder.join("bex.1.log"));
        }
    }
}

/// What `BEX_LOG` says.
#[derive(Debug, PartialEq)]
struct Levels {
    ours: LevelFilter,
    others: LevelFilter,
    /// By start of the target.
    special: Vec<(String, LevelFilter)>,
}

impl Levels {
    fn parse(text: &str) -> Self {
        let mut levels = Self {
            ours: LevelFilter::Info,
            others: LevelFilter::Warn,
            special: Vec::new(),
        };
        for part in text.split(',').map(str::trim) {
            match part.split_once('=') {
                Some((target, level)) => {
                    let level = level.trim().parse();
                    levels.special.extend(
                        level
                            .ok()
                            .map(|level| (target.trim().replace('-', "_"), level)),
                    );
                }
                None => levels.ours = part.parse().unwrap_or(levels.ours),
            }
        }
        // Asking for less applies to everyone.
        levels.others = levels.others.min(levels.ours);
        levels
    }

    fn of(&self, target: &str) -> LevelFilter {
        let fits = |start: &str| {
            target
                .strip_prefix(start)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        };
        let most = match TELL_SECRETS.iter().any(|start| fits(start)) {
            true => LevelFilter::Debug,
            false => LevelFilter::Trace,
        };
        let special = self
            .special
            .iter()
            .filter(|(start, _)| fits(start))
            .max_by_key(|(start, _)| start.len());
        let level = special.map_or(
            if target.starts_with("bex") {
                self.ours
            } else {
                self.others
            },
            |(_, level)| *level,
        );
        level.min(most)
    }

    fn most(&self) -> LevelFilter {
        self.special
            .iter()
            .map(|(_, level)| *level)
            .chain([self.ours, self.others])
            .max()
            .unwrap_or(LevelFilter::Off)
    }
}

/// Whether debug messages of our crates are logged, for work that is only done to log it.
pub fn is_debug() -> bool {
    LOGGER
        .get()
        .is_some_and(|logger| logger.levels.of("bex") >= Level::Debug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        let levels = |text: &str| Levels::parse(text);
        assert_eq!(levels("").of("bex_core::dir"), LevelFilter::Info);
        assert_eq!(levels("").of("gpui"), LevelFilter::Warn);
        assert_eq!(levels("debug").of("bex_core"), LevelFilter::Debug);
        assert_eq!(levels("debug").of("gpui"), LevelFilter::Warn);
        assert_eq!(levels("error").of("gpui"), LevelFilter::Error);
        assert_eq!(levels("nonsense").of("bex"), LevelFilter::Info);
        let mixed = levels("info, bex-platform=trace,gpui=debug,bex_platform::win=off");
        assert_eq!(mixed.of("bex_platform::listing"), LevelFilter::Trace);
        assert_eq!(mixed.of("bex_platform::win::disk"), LevelFilter::Off);
        assert_eq!(mixed.of("bex_platform_x"), LevelFilter::Info);
        assert_eq!(mixed.of("gpui"), LevelFilter::Debug);
        assert_eq!(mixed.most(), LevelFilter::Trace);
    }

    #[test]
    fn secrets_stay_out_whatever_is_asked_for() {
        let levels =
            Levels::parse("trace,ureq=trace,ureq_proto=trace,ureq_proto::util=trace,gpui=trace");
        assert_eq!(levels.of("ureq_proto::util"), LevelFilter::Debug);
        assert_eq!(levels.of("ureq::run"), LevelFilter::Debug);
        assert_eq!(levels.of("bex_s3::client"), LevelFilter::Trace);
        assert_eq!(levels.of("gpui"), LevelFilter::Trace);
        assert_eq!(Levels::parse("ureq=off").of("ureq::run"), LevelFilter::Off);
    }

    #[test]
    fn lines() {
        let record = Record::builder()
            .level(Level::Warn)
            .target("bex_x")
            .args(format_args!("hi"))
            .build();
        let now = Time::from_unix(1_790_867_045, 123_000_000);
        assert_eq!(
            line(&record, now, Some("main")),
            "2026-10-01 15:04:05.123Z WARN  main bex_x: hi\n"
        );
    }

    #[test]
    fn the_writer_is_told_once_and_again_after_it_wrote() {
        let temp = tempfile::tempdir().unwrap();
        let logger = Logger {
            levels: Levels::parse(""),
            waiting: Mutex::default(),
            file: Mutex::new(LogFile {
                folder: temp.path().into(),
                open: None,
            }),
            writer: Worker::new("bex-test-log"),
        };
        assert!(logger.keep("a".into()));
        assert!(!logger.keep("b".into()), "it is on its way");
        assert!(
            logger.waiting.try_lock().is_some(),
            "free again before anyone is told"
        );
        logger.write();
        assert!(logger.keep("c".into()));
        (1..MOST_WAITING).for_each(|_| assert!(!logger.keep("x".into())));
        assert!(!logger.keep("too much".into()));
        logger.write();
        let text = fs::read_to_string(temp.path().join("bex.log")).unwrap();
        assert!(text.starts_with("abcx") && text.ends_with("xx"));
    }

    #[test]
    fn a_full_file_makes_room_for_a_new_one() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("logs");
        let mut file = LogFile {
            folder: folder.clone(),
            open: None,
        };
        let size = |name: &str| fs::metadata(folder.join(name)).map(|m| m.len()).ok();
        let kb = "x".repeat(1024);
        (0..1023).for_each(|_| file.write(&kb));
        assert_eq!(
            (size("bex.log"), size("bex.1.log")),
            (Some(1023 * 1024), None)
        );
        file.write(&kb);
        assert_eq!((size("bex.log"), size("bex.1.log")), (None, Some(FULL)));
        file.write("new");
        assert_eq!((size("bex.log"), size("bex.1.log")), (Some(3), Some(FULL)));

        // A new process goes on where the last one stopped.
        LogFile {
            folder: folder.clone(),
            open: None,
        }
        .write("er");
        assert_eq!(fs::read_to_string(folder.join("bex.log")).unwrap(), "newer");
    }

    /// The only test that installs the logger, since a process has one.
    #[test]
    fn end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        init(&DataFolder::at(temp.path()));
        log::info!(target: "bex_test", "first");
        log::info!(target: "somebody_else", "not this");
        log::info!(target: PERF, "but this");
        let _ = thread::Builder::new()
            .name("bex-test".into())
            .spawn(|| panic!("on purpose"))
            .unwrap()
            .join();
        let text = fs::read_to_string(temp.path().join("logs/bex.log")).unwrap(); // the panic has flushed it
        assert!(
            text.contains("bex_test: first\n") && text.contains("perf: but this\n"),
            "{text}"
        );
        assert!(
            text.contains("ERROR bex-test") && text.contains("on purpose"),
            "{text}"
        );
        assert!(!text.contains("not this"));
    }
}
