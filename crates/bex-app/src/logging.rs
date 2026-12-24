//! A small file logger, until `bex-settings` brings the real one.
//!
//! Lines go through a channel to a thread that writes them, so logging never makes the main thread wait for the
//! disk. The file is `logs\bex.log` in the data folder; one of more than 1 MB is moved aside at the start.

use std::{
    backtrace::Backtrace,
    env, fs,
    io::Write as _,
    panic,
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// Rotation size, from docs/architecture.md section 8.
const MAX_SIZE: u64 = 1024 * 1024;

enum Message {
    Line(String),
    /// Write everything that came before, then answer. The panic hook uses it.
    Flush(SyncSender<()>),
}

struct FileLogger {
    sender: mpsc::Sender<Message>,
    level: LevelFilter,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        // GPUI and its dependencies are chatty below warnings, and it is Bex that `BEX_LOG` is about.
        let ours = metadata.target().starts_with("bex");
        metadata.level()
            <= if ours {
                self.level
            } else {
                Level::Warn.to_level_filter()
            }
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let line = format!(
                "{} {:5} {}: {}\n",
                utc_now(),
                record.level(),
                record.target(),
                record.args()
            );
            // The thread only ends with the process.
            let _ = self.sender.send(Message::Line(line));
        }
    }

    fn flush(&self) {
        let (sender, done) = mpsc::sync_channel(1);
        if self.sender.send(Message::Flush(sender)).is_ok() {
            let _ = done.recv_timeout(Duration::from_secs(2));
        }
    }
}

/// The data folder: `BEX_DATA_DIR`, or `%LOCALAPPDATA%\Bex`.
pub fn data_dir() -> PathBuf {
    if let Some(folder) = env::var_os("BEX_DATA_DIR").filter(|folder| !folder.is_empty()) {
        return folder.into();
    }
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("Bex")
}

/// Starts logging and makes panics end up in the log too. Call it once, first.
pub fn init() {
    let level = env::var("BEX_LOG")
        .ok()
        .and_then(|level| level.parse().ok())
        .unwrap_or(LevelFilter::Info);
    let (sender, receiver) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("bex-log".into())
        .spawn(move || write_lines(&receiver));
    if spawned.is_err() || log::set_boxed_logger(Box::new(FileLogger { sender, level })).is_err() {
        // Bex works without a log. There is no console to complain on.
        return;
    }
    log::set_max_level(level.max(LevelFilter::Warn));

    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        log::error!("{info}\n{}", Backtrace::force_capture());
        log::logger().flush();
        default_hook(info);
    }));
}

fn write_lines(receiver: &Receiver<Message>) {
    let folder = data_dir().join("logs");
    let path = folder.join("bex.log");
    let _ = fs::create_dir_all(&folder);
    if fs::metadata(&path).is_ok_and(|metadata| metadata.len() > MAX_SIZE) {
        let _ = fs::rename(&path, folder.join("bex.old.log"));
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok();
    while let Ok(message) = receiver.recv() {
        match message {
            Message::Line(line) => {
                if let Some(file) = &mut file {
                    let _ = file.write_all(line.as_bytes());
                }
            }
            Message::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// The time as `2026-12-23 08:55:01.123Z`. UTC, because the local time zone needs a system call.
fn utc_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = now.as_secs();
    let (year, month, day) = civil_date(seconds / 86_400);
    let time = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03}Z",
        time / 3600,
        time / 60 % 60,
        time % 60,
        now.subsec_millis()
    )
}

/// Year, month and day of a number of days since 1970, by counting in 400-year cycles that start in March.
fn civil_date(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let cycle = days / 146_097;
    let day_of_cycle = days % 146_097;
    let year_of_cycle = (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524
        - day_of_cycle / 146_096)
        / 365;
    let day_of_year =
        day_of_cycle - (365 * year_of_cycle + year_of_cycle / 4 - year_of_cycle / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    (
        cycle * 400 + year_of_cycle + u64::from(month <= 2),
        month,
        day,
    )
}

#[cfg(test)]
mod tests {
    use super::civil_date;

    #[test]
    fn dates_are_right_around_leap_days() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
        assert_eq!(civil_date(11_017), (2000, 3, 1));
        assert_eq!(civil_date(19_782), (2024, 2, 29));
        assert_eq!(civil_date(20_810), (2026, 12, 23));
    }
}
