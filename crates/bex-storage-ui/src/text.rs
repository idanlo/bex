//! The words of the tab: ux-spec.md, section 17. Numbers and dates come from [`Format`], so they follow the settings of
//! Windows.

use std::time::Duration;

use bex_core::{Error, ErrorKind, entry::Time};
use bex_platform::Format;
use bex_scan::{Phase, SizeBy, Status};

use crate::board::Hidden;

const DAY: i64 = 86_400;

/// "412,000 files", "1 file".
pub fn files(count: u32, format: &dyn Format) -> String {
    counted(count.into(), "file", "files", format)
}

/// "82 folders", "1 folder".
pub fn folders(count: usize, format: &dyn Format) -> String {
    counted(count as u64, "folder", "folders", format)
}

fn counted(count: u64, one: &str, many: &str, format: &dyn Format) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", format.number(count))
    }
}

/// "88 smaller items": the tile for everything that is too small for one of its own.
pub fn smaller_items(count: u32, format: &dyn Format) -> String {
    counted(count.into(), "smaller item", "smaller items", format)
}

/// "6.2 seconds", "42 seconds", "3 minutes".
pub fn took(time: Duration) -> String {
    let seconds = time.as_secs_f64();
    if seconds >= 90.0 {
        return format!("{:.0} minutes", seconds / 60.0);
    }
    if seconds >= 9.95 {
        return format!("{seconds:.0} seconds");
    }
    let text = format!("{:.1}", seconds.max(0.1));
    match text.strip_suffix(".0") {
        Some("1") => "1 second".into(),
        Some(whole) => format!("{whole} seconds"),
        None => format!("{text} seconds"),
    }
}

/// "at 9:51 AM", "yesterday at 4:12 PM", "on 12/20/2026 at 4:12 PM".
pub fn when(then: Time, now: Time, format: &dyn Format) -> String {
    let time = format.time(then);
    let day = |time: Time| format.date(time);
    if day(then) == day(now) {
        return format!("at {time}");
    }
    let a_day_before = now
        .unix_seconds()
        .map(|seconds| Time::from_unix(seconds - DAY, 0));
    if a_day_before.is_some_and(|before| day(before) == day(then)) {
        format!("yesterday at {time}")
    } else {
        format!("on {} at {time}", day(then))
    }
}

/// "11.9%", "<0.1%".
pub fn share(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "0%".into();
    }
    let percent = part as f64 * 100.0 / whole as f64;
    if part > 0 && percent < 0.05 {
        "<0.1%".into()
    } else if percent > 99.95 {
        "100%".into()
    } else {
        format!("{percent:.1}%")
    }
}

/// Whether two sizes of one item are worth telling apart. Every file takes a little more room than it has bytes, so
/// that alone is not.
pub fn sizes_differ(size: u64, on_disk: u64) -> bool {
    size.abs_diff(on_disk) > (size.max(on_disk) / 10).max(1 << 20)
}

/// The line beside the headline: how far the scan is, or when it was. `is_update` when there was a complete scan before.
pub fn facts(
    status: &Status,
    by: SizeBy,
    is_update: bool,
    now: Time,
    format: &dyn Format,
) -> String {
    let count = files(status.found.files, format);
    let size = || format.size(by.of(status.found));
    match &status.phase {
        Phase::Scanning => format!("{count}, {} so far", size()),
        Phase::Updating => {
            let when = when(status.started, now, format);
            format!("Scanned {when}. Updating\u{2026}")
        }
        Phase::Done => {
            let when = when(status.started, now, format);
            format!("Scanned {count} in {} {when}.", took(status.took))
        }
        // All of the place is on the map, so "Stopped after" all of its files would puzzle people.
        Phase::Stopped if is_update => {
            let when = when(status.started, now, format);
            format!("Scanned {when}. The update was stopped.")
        }
        Phase::Stopped => format!("Stopped after {count}."),
        Phase::Failed(_) => String::new(),
    }
}

/// Why a drive has more in use than the map shows.
///
/// Folders that can't be read are one reason. The other is what the file system needs for itself, which on a small
/// drive is much more. Saying that only the folders are to blame would be wrong.
pub fn not_on_the_map(unreadable: usize, is_filtered: bool) -> &'static str {
    match (unreadable, is_filtered) {
        (0, false) => "Windows itself uses this.",
        (_, false) => "Windows itself uses this, or it is in folders that couldn't be read.",
        (0, true) => "The filter hides this, or Windows itself uses it.",
        (_, true) => {
            "The filter hides this, Windows itself uses it, or it is in folders that couldn't be read."
        }
    }
}

/// "82 folders couldn't be read."
pub fn unreadable(count: usize, format: &dyn Format) -> Option<String> {
    (count > 0).then(|| format!("{} couldn't be read.", folders(count, format)))
}

/// The question before a folder is deleted of which the filter hides a part.
pub fn delete_all_of(folder: &str, hidden: Hidden, format: &dyn Format) -> (String, String) {
    let all = format.number(hidden.of.into());
    let title = format!("Delete all of \u{201C}{folder}\u{201D}?");
    let message = format!(
        "The filter hides {} of the {all} files in this folder, {}. All {all} will be deleted.",
        format.number(hidden.files.into()),
        format.size(hidden.size),
    );
    (title, message)
}

/// The question before an item is deleted that has neither a tile nor a row on the screen.
pub fn delete_unseen(name: &str, folder: &str) -> (String, String) {
    let title = format!("Delete \u{201C}{name}\u{201D}?");
    let message = format!("It has no tile of its own on the map. It's in {folder}.");
    (title, message)
}

/// Why a place couldn't be scanned, as a sentence and what to do about it: ux-spec.md, section 20.
pub fn failure(name: &str, error: &Error) -> String {
    match error.kind() {
        ErrorKind::NotFound => {
            format!(
                "\u{201C}{name}\u{201D} isn't here any more. It may have been moved, renamed or deleted."
            )
        }
        ErrorKind::AccessDenied => "You don't have permission to open this folder.".into(),
        ErrorKind::Offline => format!("Can't reach {name}. Check the network or VPN."),
        ErrorKind::Auth => format!("{name} needs a user name and password."),
        _ => match (error.text(), error.code()) {
            (Some(text), Some(code)) => {
                format!("Something went wrong opening this folder. {text} ({code})")
            }
            (Some(text), None) => format!("Something went wrong opening this folder. {text}"),
            (None, Some(code)) => format!("Something went wrong opening this folder. ({code})"),
            (None, None) => "Something went wrong opening this folder.".into(),
        },
    }
}

/// Why a folder couldn't be read, in a few words for a list.
pub fn why(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::NotFound => "It isn't here any more",
        ErrorKind::AccessDenied | ErrorKind::Auth => "No permission",
        ErrorKind::Offline => "It can't be reached",
        ErrorKind::InUse => "Another program uses it",
        ErrorKind::TooLong => "Its path is too long",
        _ => "Windows can't read it",
    }
}

/// "No files over 1 GB.": what is shown when the filter hides everything.
pub fn nothing_left(filter: &str) -> String {
    let mut letters = filter.chars();
    let first = letters.next().map(char::to_lowercase).into_iter().flatten();
    format!("No files {}.", first.chain(letters).collect::<String>())
}

#[cfg(test)]
mod tests {
    use bex_platform::Services;
    use bex_scan::Usage;

    use super::*;

    #[test]
    fn questions_say_what_would_go() {
        let format = &*Services::fallback().format;
        let hidden = Hidden {
            files: 1204,
            of: 1206,
            size: 3 << 30,
        };
        let (title, message) = delete_all_of("Projects", hidden, format);
        assert_eq!(title, "Delete all of \u{201C}Projects\u{201D}?");
        assert_eq!(
            message,
            "The filter hides 1,204 of the 1,206 files in this folder, 3.00 GB. All 1,206 will be deleted."
        );
        let (title, message) = delete_unseen("notes.txt", r"C:\Work");
        assert_eq!(title, "Delete \u{201C}notes.txt\u{201D}?");
        assert_eq!(
            message,
            r"It has no tile of its own on the map. It's in C:\Work."
        );
    }

    #[test]
    fn durations_have_as_many_digits_as_matter() {
        let cases = [
            (0.004, "0.1 seconds"),
            (0.96, "1 second"),
            (1.29, "1.3 seconds"),
            (6.2, "6.2 seconds"),
            (7.0, "7 seconds"),
            (9.96, "10 seconds"),
            (42.4, "42 seconds"),
            (89.0, "89 seconds"),
            (200.0, "3 minutes"),
        ];
        for (seconds, text) in cases {
            assert_eq!(took(Duration::from_secs_f64(seconds)), text);
        }
    }

    #[test]
    fn shares_never_say_nothing_for_something() {
        assert_eq!(share(119, 1000), "11.9%");
        assert_eq!(share(1, 1_000_000), "<0.1%");
        assert_eq!(share(0, 1000), "0.0%");
        assert_eq!(share(1000, 1000), "100%");
        assert_eq!(share(5, 0), "0%");
    }

    #[test]
    fn rounding_up_to_clusters_is_no_difference() {
        assert!(!sizes_differ(1_000, 4_096));
        assert!(!sizes_differ(48_200_000_000, 48_200_001_536));
        assert!(sizes_differ(48_200_000_000, 1_000_000));
    }

    #[test]
    fn every_phase_has_its_line() {
        let services = Services::fallback();
        let format = &*services.format;
        let noon = Time::from_unix(1_798_016_400, 0);
        let mut status = Status {
            phase: Phase::Scanning,
            found: Usage {
                size: 5 << 30,
                on_disk: 4 << 30,
                files: 412_000,
                folders: 3,
            },
            unreadable: 0,
            started: noon,
            took: Duration::from_millis(6_200),
            volume: None,
        };
        let on_disk = SizeBy::OnDisk;
        let line = |status: &Status| facts(status, on_disk, false, noon, format);
        assert!(line(&status).starts_with("412,000 files, "));
        assert!(line(&status).ends_with(" files, 4.00 GB so far"));
        let content = facts(&status, SizeBy::Content, false, noon, format);
        assert!(content.ends_with(" files, 5.00 GB so far"));
        status.phase = Phase::Stopped;
        assert_eq!(line(&status), "Stopped after 412,000 files.");
        status.phase = Phase::Done;
        assert!(line(&status).starts_with("Scanned 412,000 files in 6.2 seconds at "));
        status.phase = Phase::Updating;
        let earlier = Time::from_unix(1_798_016_400 - DAY, 0);
        status.started = earlier;
        assert!(line(&status).starts_with("Scanned yesterday at "));
        status.phase = Phase::Stopped;
        let stopped = facts(&status, on_disk, true, noon, format);
        assert!(stopped.starts_with("Scanned yesterday at "));
        assert!(stopped.ends_with(". The update was stopped."));
        status.phase = Phase::Updating;
        status.started = Time::from_unix(1_798_016_400 - 9 * DAY, 0);
        assert!(line(&status).starts_with("Scanned on "));
        status.phase = Phase::Failed(Error::new(ErrorKind::NotFound));
        assert_eq!(line(&status), "");
    }

    #[test]
    fn a_filter_reads_as_a_sentence() {
        assert_eq!(nothing_left("Over 1 GB"), "No files over 1 GB.");
        assert_eq!(
            nothing_left("Not changed for 3 years"),
            "No files not changed for 3 years."
        );
    }

    #[test]
    fn what_is_missing_is_named_honestly() {
        let services = Services::fallback();
        let format = &*services.format;
        assert!(!not_on_the_map(0, false).contains("folders"));
        assert!(not_on_the_map(82, false).contains("folders that couldn't be read"));
        assert!(not_on_the_map(82, true).starts_with("The filter hides this"));
        assert_eq!(
            unreadable(1, format).as_deref(),
            Some("1 folder couldn't be read.")
        );
        assert_eq!(unreadable(0, format), None);
    }
}
