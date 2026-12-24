//! Every sentence about file operations, in the words of `docs/design/ux-spec.md` section 13.
//!
//! Nothing here looks at a window or asks the system anything, so all of it is tested as plain functions.

use std::{collections::HashMap, sync::Arc, time::Duration};

use bex_core::{ErrorKind, Location, NameRef, Progress, Time, sort::natural_key};
use bex_ops::{
    About, Age, Conflict, Direction, JobKind, Outcome, Phase, Problem, ProblemKind, Status,
};
use bex_platform::Format;

/// From this length on a folder is called by its name alone, so that the title of an operation still fits on its line.
const LONG_PATH: usize = 32;

/// How this computer writes numbers, and what its disks are called.
pub(crate) struct Words {
    format: Arc<dyn Format>,
    /// "Projects (P:)", by what [`disk_of`] says.
    disks: HashMap<String, String>,
}

impl Words {
    pub fn new(format: Arc<dyn Format>) -> Self {
        Self {
            format,
            disks: HashMap::new(),
        }
    }

    pub fn number(&self, number: u64) -> String {
        self.format.number(number)
    }

    pub fn size(&self, bytes: u64) -> String {
        self.format.size(bytes)
    }

    pub fn date_time(&self, time: Time) -> String {
        self.format.date_time(time)
    }

    /// Whether the name of the disk of this place has been looked up.
    pub fn knows_disk(&self, at: &Location) -> bool {
        self.disks.contains_key(&disk_of(at))
    }

    /// Remembers what a disk is called.
    pub fn name_disk(&mut self, at: &Location, name: String) {
        self.disks.insert(disk_of(at), name);
    }

    /// "Projects (P:)", or `P:` while the name isn't known.
    pub fn disk(&self, at: &Location) -> String {
        let root = disk_of(at);
        self.disks.get(&root).cloned().unwrap_or(root)
    }
}

/// "1 item", "1,914 items".
pub(crate) fn items(count: u64, words: &Words) -> String {
    counted(count, "item", "items", words)
}

/// "1 file", "3 files".
pub(crate) fn counted(count: u64, one: &str, many: &str, words: &Words) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{} {many}", words.number(count)),
    }
}

/// `“report.pdf”`.
pub(crate) fn quoted(at: &Location) -> String {
    format!("“{}”", name(at))
}

/// The last part of a place.
pub(crate) fn name(at: &Location) -> String {
    at.file_name()
        .map_or_else(|| at.title(), |name| name.display().into_owned())
}

/// Sorts places as a list of files does: folder by folder, and "Invoice 2" before "Invoice 10".
pub(crate) fn order(at: &Location) -> (Option<String>, Vec<u8>) {
    let mut key = Vec::new();
    natural_key(NameRef::new(&name(at)), &mut key);
    (at.parent().map(|folder| folder.folder_key()), key)
}

/// Where things go: `P:\releases`, or only the folder's name when the path is long.
pub(crate) fn place(at: &Location) -> String {
    let full = at.to_string();
    if full.chars().count() < LONG_PATH {
        full
    } else {
        at.title()
    }
}

/// What a job works on: "report.pdf" or "12 items".
pub(crate) fn what(about: &About, words: &Words) -> String {
    match (&about.first, about.items) {
        (Some(first), 0 | 1) => name(first),
        (_, count) => items(count as u64, words),
    }
}

struct Verb {
    /// "Copying".
    doing: &'static str,
    /// "Copied".
    done: &'static str,
    /// "copy", as in "Undo copy" and "Couldn't copy".
    plain: &'static str,
    /// "copied", as in "211 of 214 items copied".
    participle: &'static str,
}

fn verb(kind: JobKind) -> Verb {
    let (doing, done, plain, participle) = match kind {
        JobKind::Copy => ("Copying", "Copied", "copy", "copied"),
        JobKind::Move => ("Moving", "Moved", "move", "moved"),
        JobKind::Recycle | JobKind::Delete => ("Deleting", "Deleted", "delete", "deleted"),
        JobKind::Rename => ("Renaming", "Renamed", "rename", "renamed"),
        JobKind::NewFolder | JobKind::NewFile => ("Creating", "Created", "create", "created"),
        JobKind::Extract => ("Extracting", "Extracted", "extract", "extracted"),
        JobKind::Compress => ("Compressing", "Compressed", "compress", "compressed"),
    };
    Verb {
        doing,
        done,
        plain,
        participle,
    }
}

/// "copy": what the button that stops it says after "Cancel".
pub(crate) fn plain_verb(kind: JobKind) -> &'static str {
    verb(kind).plain
}

/// "move", "new folder": what stands after "Undo" and "Redo".
pub(crate) fn noun(kind: JobKind) -> &'static str {
    match kind {
        JobKind::NewFolder => "new folder",
        JobKind::NewFile => "new file",
        kind => verb(kind).plain,
    }
}

/// "Undo move": the name of the command, which says what it would do.
pub(crate) fn undo_command(kind: Option<JobKind>) -> String {
    kind.map_or_else(|| "Undo".into(), |kind| format!("Undo {}", noun(kind)))
}

/// "Redo move".
pub(crate) fn redo_command(kind: Option<JobKind>) -> String {
    kind.map_or_else(|| "Redo".into(), |kind| format!("Redo {}", noun(kind)))
}

/// What an operation is called: "Copying 214 items to P:\releases", and after it "Copied 214 items to P:\releases".
///
/// `what` is [`what`] of the job, or of the job that is taken back.
pub(crate) fn title(about: &About, what: &str, phase: &Phase, outcome: Option<&Outcome>) -> String {
    let verb = verb(about.kind);
    let failed = outcome.is_some_and(|outcome| outcome.problem_count > 0 && !outcome.cancelled);
    let finished = *phase == Phase::Finished;
    match about.direction {
        Direction::Forward => {}
        direction => {
            let (doing, done, plain) = match direction {
                Direction::Redo => ("Redoing", "Redid", "redo"),
                _ => ("Undoing", "Undid", "undo"),
            };
            let noun = noun(about.kind);
            return match (failed, finished) {
                (true, _) => format!("Couldn't {plain} the {noun}"),
                (_, true) => format!("{done} {noun} of {what}"),
                (_, false) => format!("{doing} {noun} of {what}"),
            };
        }
    }
    let to = match (about.kind, &about.to) {
        (JobKind::Copy | JobKind::Move | JobKind::Compress, Some(to)) => {
            format!(" to {}", place(to))
        }
        _ => String::new(),
    };
    let how = if about.kind == JobKind::Delete {
        " permanently"
    } else {
        ""
    };
    if failed {
        let what = match about.items {
            0 | 1 => what,
            _ => "everything",
        };
        return format!("Couldn't {} {what}{to}", verb.plain);
    }
    if finished && outcome.is_some_and(nothing_done) {
        return format!("Skipped {what}");
    }
    let word = if finished { verb.done } else { verb.doing };
    format!("{word} {what}{how}{to}")
}

/// Whether every item was skipped: then nothing was copied, and nothing may say so.
pub(crate) fn nothing_done(outcome: &Outcome) -> bool {
    outcome.items == 0 && outcome.skipped > 0
}

/// What an operation did in the end, when that is less than it was asked to: of 15 chosen items 12 were moved.
pub(crate) fn what_was_done(about: &About, outcome: &Outcome, words: &Words) -> Option<String> {
    (about.items > 1 && outcome.items > 0 && outcome.skipped > 0)
        .then(|| items(outcome.items, words))
}

/// What the status bar says when an operation is over: "Moved 12 items". `None` for one that was stopped before it did
/// anything.
pub(crate) fn notice(
    about: &About,
    what: &str,
    outcome: &Outcome,
    words: &Words,
) -> Option<String> {
    if outcome.problem_count > 0 && about.direction != Direction::Forward {
        return Some(cannot_undo(
            about,
            outcome.problems.first(),
            outcome.items,
            words,
        ));
    }
    if outcome.problem_count > 0 {
        return Some(match outcome.problem_count {
            1 => outcome.problems.first().map_or_else(
                || format!("Couldn't {} 1 item", verb(about.kind).plain),
                |only| problem(only, about.kind, Progress::default(), words),
            ),
            count => format!(
                "Couldn't {} {}",
                verb(about.kind).plain,
                items(count as u64, words)
            ),
        });
    }
    if outcome.cancelled {
        return (outcome.items > 0).then(|| {
            format!(
                "Stopped {} after {}",
                verb(about.kind).doing.to_lowercase(),
                items(outcome.items, words)
            )
        });
    }
    if about.direction == Direction::Forward && nothing_done(outcome) {
        return Some(format!("Skipped {}", items(outcome.skipped, words)));
    }
    let to_nowhere = About {
        to: None,
        ..about.clone()
    };
    let done = title(&to_nowhere, what, &Phase::Finished, None);
    Some(match outcome.skipped {
        0 => done,
        skipped => format!("{done}, skipped {}", words.number(skipped)),
    })
}

/// "Can't undo the move. “report.pdf” has changed since."
fn cannot_undo(about: &About, why: Option<&Problem>, done: u64, words: &Words) -> String {
    let noun = noun(about.kind);
    let plain = match about.direction {
        Direction::Redo => "redo",
        _ => "undo",
    };
    let start = match done {
        0 => format!("Can't {plain} the {noun}."),
        _ => format!("Couldn't {plain} all of the {noun}."),
    };
    match why {
        Some(why) if why.kind == ProblemKind::Changed => {
            format!("{start} {} has changed since.", quoted(&why.at))
        }
        Some(why) => format!(
            "{start} {}",
            problem(why, about.kind, Progress::default(), words)
        ),
        None => start,
    }
}

/// The grey line under an operation's meter.
pub(crate) fn second_line(
    about: &About,
    status: &Status,
    outcome: Option<&Outcome>,
    words: &Words,
) -> String {
    let progress = status.progress;
    match &status.phase {
        Phase::Waiting { at, .. } => {
            format!("Waiting for another operation on {}", words.disk(at))
        }
        Phase::Paused => match status.fraction {
            Some(fraction) => format!("Paused at {}%", percent(fraction)),
            None => "Paused".into(),
        },
        Phase::NeedsAnswer => format!(
            "Waiting for your choice on {}",
            counted(status.questions as u64, "file", "files", words)
        ),
        Phase::Stopping => "Stopping…".into(),
        Phase::Running if !progress.total_is_final => match progress.items_total {
            0 => "Counting items…".into(),
            count => format!("Counting items… {}", words.number(count)),
        },
        Phase::Running if progress.bytes_total > 0 => {
            let amount = format!(
                "{} of {}",
                words.size(progress.bytes_done),
                words.size(progress.bytes_total)
            );
            match status.speed {
                0 => amount,
                speed => format!("{amount}, {}/s", words.size(speed)),
            }
        }
        Phase::Running => format!(
            "{} of {}",
            words.number(progress.items_done),
            items(progress.items_total, words)
        ),
        Phase::Cancelled => format!(
            "Stopped after {} of {}",
            words.number(outcome.map_or(progress.items_done, |outcome| outcome.items)),
            items(progress.items_total, words)
        ),
        Phase::Finished => finished(about, progress, outcome, words),
    }
}

fn finished(about: &About, progress: Progress, outcome: Option<&Outcome>, words: &Words) -> String {
    let Some(outcome) = outcome else {
        return items(progress.items_done, words);
    };
    if outcome.problem_count > 0 {
        // A single one is the whole story. Several are behind the button.
        if let (1, Some(only)) = (outcome.problem_count, outcome.problems.first()) {
            return problem(only, about.kind, progress, words);
        }
        let all = progress
            .items_total
            .max(outcome.items + outcome.problem_count as u64);
        return format!(
            "{} of {} {}",
            words.number(outcome.items),
            items(all, words),
            verb(about.kind).participle
        );
    }
    let amount = match outcome.bytes {
        0 => items(outcome.items, words),
        bytes => words.size(bytes),
    };
    let skipped = match outcome.skipped {
        0 => String::new(),
        skipped => format!(", {} skipped", words.number(skipped)),
    };
    format!("{amount} in {}{skipped}", took(outcome.took))
}

/// "0.4 seconds", "12 seconds", "3 minutes".
pub(crate) fn took(time: Duration) -> String {
    let seconds = time.as_secs_f64();
    if seconds < 9.95 {
        let tenths = (seconds * 10.).round().max(1.);
        return if tenths == 10. {
            "1 second".into()
        } else if tenths % 10. == 0. {
            format!("{} seconds", tenths / 10.)
        } else {
            format!("{:.1} seconds", tenths / 10.)
        };
    }
    let seconds = seconds.round() as u64;
    match (seconds / 60, seconds % 60) {
        (0, seconds) => format!("{seconds} seconds"),
        (1, 0) => "1 minute".into(),
        (1, seconds) => format!("1 minute {seconds} seconds"),
        (minutes, _) if minutes < 60 => format!("{minutes} minutes"),
        (minutes, _) => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// "57": never 100 before the end.
pub(crate) fn percent(fraction: f32) -> u32 {
    ((fraction * 100.).round() as u32).min(99)
}

/// The time left as it is shown. It appears after two seconds of work and doesn't jump up and down.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TimeLeft {
    seconds: Option<u64>,
}

/// Time is shown after this much work: before that it is a guess.
const TIME_AFTER: Duration = Duration::from_secs(2);

impl TimeLeft {
    /// Takes in what the engine expects now.
    pub fn update(&mut self, active: Duration, remaining: Option<Duration>) {
        let Some(remaining) = remaining.filter(|_| active >= TIME_AFTER) else {
            return;
        };
        let raw = remaining.as_secs_f64();
        let next = round_time(raw);
        self.seconds = Some(match self.seconds {
            // Going up again needs more than a slow moment: otherwise the line flickers between two values.
            Some(shown) if next > shown && raw < shown as f64 * 1.5 + 5. => shown,
            _ => next,
        });
    }

    /// Forgets it, for a job that is paused or waits.
    pub fn clear(&mut self) {
        self.seconds = None;
    }

    /// "About 2 minutes left".
    pub fn text(&self) -> Option<String> {
        let seconds = self.seconds?;
        Some(match seconds {
            0 | 1 => "About 1 second left".into(),
            2..60 => format!("About {seconds} seconds left"),
            60..120 => "About 1 minute left".into(),
            120..5400 => format!("About {} minutes left", seconds / 60),
            _ => format!("About {} hours left", (seconds + 1800) / 3600),
        })
    }
}

/// Seconds under five, then steps of five seconds, then whole minutes.
fn round_time(seconds: f64) -> u64 {
    let up = seconds.ceil().max(1.) as u64;
    match up {
        0..5 => up,
        5..56 => up.div_ceil(5) * 5,
        _ => (seconds / 60.).round().max(1.) as u64 * 60,
    }
}

/// `C:` or `\\server\share`: what to call a disk whose name is not known.
pub(crate) fn disk_of(at: &Location) -> String {
    let mut top = at.clone();
    while let Some(parent) = top.parent().filter(|parent| parent.local().is_some()) {
        top = parent;
    }
    top.title()
}

/// What went wrong with one item, and what helps.
///
/// `progress` is that of the whole job, for a connection that was lost.
pub(crate) fn problem(
    problem: &Problem,
    kind: JobKind,
    progress: Progress,
    words: &Words,
) -> String {
    let at = quoted(&problem.at);
    let on = problem.to.as_ref().unwrap_or(&problem.at);
    match problem.kind {
        ProblemKind::InUse => match problem.used_by.as_slice() {
            [] => format!("{at} is open in another program. Close it and try again."),
            [one] => format!("{at} is open in {one}. Close it and try again."),
            [first, second] => {
                format!("{at} is open in {first} and {second}. Close it and try again.")
            }
            [first, rest @ ..] => format!(
                "{at} is open in {first} and {} other programs. Close it and try again.",
                rest.len()
            ),
        },
        ProblemKind::NoPermission if problem.can_elevate => {
            let what = quoted(problem.error.location().unwrap_or(&problem.at));
            format!("You need administrator permission to change {what}.")
        }
        ProblemKind::NoPermission => format!("You don't have permission to change {at}."),
        ProblemKind::ReadOnly => format!("{at} is read-only."),
        ProblemKind::DiskFull => match problem.needs {
            0 => format!("{} is full.", words.disk(on)),
            needs => format!(
                "{} is full. This {} needs {} more.",
                words.disk(on),
                noun(kind),
                words.size(needs)
            ),
        },
        ProblemKind::ConnectionLost => format!(
            "Lost the connection to {}. {} of {} were {}.",
            server_of(on, words),
            words.number(progress.items_done),
            items(progress.items_total, words),
            verb(kind).participle
        ),
        ProblemKind::SignIn => format!("{} wants you to sign in.", server_of(on, words)),
        ProblemKind::TooLarge => format!(
            "{at} is too large for {}. Files on FAT32 drives can be up to 4 GB.",
            words.disk(on)
        ),
        ProblemKind::SourceGone => format!("{at} was moved or deleted."),
        ProblemKind::BadName => {
            let wanted = problem.to.as_ref().unwrap_or(&problem.at);
            format!("{} isn't a name Windows allows.", quoted(wanted))
        }
        ProblemKind::NameTaken => {
            let wanted = problem.to.as_ref().unwrap_or(&problem.at);
            format!("There's already a file named {} here.", quoted(wanted))
        }
        ProblemKind::FolderAndFile => {
            let wanted = problem.to.as_ref().unwrap_or(&problem.at);
            format!(
                "There's already something else named {} there: one is a folder, the other a file.",
                quoted(wanted)
            )
        }
        ProblemKind::IntoItself => format!("{at} can't go into itself."),
        ProblemKind::NoRecycleBin => {
            format!("{at} is on a drive that has no Recycle Bin.")
        }
        ProblemKind::Link => format!("{at} is a link, and this drive can't hold links."),
        ProblemKind::Changed => format!("{at} has changed since."),
        ProblemKind::Other => {
            let start = format!("Couldn't {} {at}.", verb(kind).plain);
            let text = problem
                .error
                .text()
                .map(str::to_owned)
                .or_else(|| windows_says(problem.error.code()?))
                .map(|text| text.trim().trim_end_matches('.').to_owned());
            let code = problem.error.code().map(|code| match code {
                // The short number of an error is not what people find when they search for it.
                0..=0xFFFF => code | 0x8007_0000,
                _ => code,
            });
            match (text, code) {
                (Some(text), Some(code)) => {
                    format!("{start} Windows says: {text} (0x{code:08X}).")
                }
                (Some(text), None) => format!("{start} {text}."),
                (None, Some(code)) => format!("{start} Windows gives the error 0x{code:08X}."),
                (None, None) => match problem.error.kind() {
                    ErrorKind::NotFound => {
                        let missing = problem.error.location().unwrap_or(&problem.at);
                        format!("{start} Bex can't find {}.", quoted(missing))
                    }
                    ErrorKind::Unsupported => format!("{start} This location can't do that."),
                    _ => start,
                },
            }
        }
    }
}

/// The sentence that Windows has for an error, in the language of the system.
fn windows_says(code: u32) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let text = std::io::Error::from_raw_os_error(code as i32).to_string();
    // The standard library puts the number behind it, which is said in its own way here.
    let text = text
        .rsplit_once(" (os error")
        .map_or(&*text, |(text, _)| text);
    (!text.trim().is_empty() && !text.starts_with("OS Error")).then(|| text.to_owned())
}

/// What several problems have in common that all want an administrator for the same folder: as one problem. `None` when
/// they are about several places.
pub(crate) fn one_lock<'a>(problems: impl Iterator<Item = &'a Problem>) -> Option<Problem> {
    let problems: Vec<_> = problems.collect();
    let (first, others) = problems.split_first()?;
    let place = |problem: &Problem| problem.error.location().unwrap_or(&problem.at).clone();
    let is_same = |place_of: &dyn Fn(&Problem) -> Option<Location>| {
        let place = place_of(first)?;
        let same = |other: &&Problem| place_of(other).is_some_and(|other| other.is_same(&place));
        others.iter().all(same).then_some(place)
    };
    // Items that can't be changed themselves are locked with the folder they are in.
    let place = is_same(&|problem| Some(place(problem)))
        .or_else(|| is_same(&|problem| place(problem).parent()))?;
    let mut one = Problem::clone(first);
    one.error = one.error.at(&place);
    Some(one)
}

/// `\\files01`.
fn server_of(at: &Location, words: &Words) -> String {
    at.local().and_then(|path| path.server()).map_or_else(
        || words.disk(at),
        |server| format!(r"\\{}", server.display()),
    )
}

/// "3 files in **P:\releases** have the same names as files you're copying.", in three parts: before, the place, after.
pub(crate) fn conflicts(count: usize, to: &Location, kind: JobKind, words: &Words) -> [String; 3] {
    let doing = verb(kind).doing.to_lowercase();
    let files = counted(count as u64, "file", "files", words);
    let end = if count == 1 {
        format!(" has the same name as a file you're {doing}.")
    } else {
        format!(" have the same names as files you're {doing}.")
    };
    [format!("{files} in "), to.to_string(), end]
}

/// "newer", "older" or "identical" for the file that is being copied and for the one that is there.
pub(crate) fn ages(conflict: &Conflict) -> (Option<&'static str>, Option<&'static str>) {
    match conflict.age() {
        Age::Newer => (Some("newer"), Some("older")),
        Age::Older => (Some("older"), Some("newer")),
        Age::Identical => (None, Some("identical")),
        Age::SameDate => (None, Some("same date")),
    }
}

/// Why a delete can't go to the Recycle Bin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoBin {
    /// On a share or a network drive.
    Network,
    /// On a stick, or where the bin was turned off.
    Drive,
    /// Larger than the bin.
    TooLarge,
    /// In S3.
    S3,
    /// Not the same for all of them.
    Several,
}

/// The question before something is deleted for good. `size` is left out when it isn't known.
pub(crate) fn delete_question(
    chosen: &[Location],
    size: Option<u64>,
    why: Option<NoBin>,
    words: &Words,
) -> (String, String) {
    let count = chosen.len() as u64;
    let one = chosen.first().filter(|_| count == 1);
    let what = match (one, size) {
        (Some(one), _) => quoted(one),
        (None, Some(size)) => format!("{} ({})", items(count, words), words.size(size)),
        (None, None) => items(count, words),
    };
    let Some(why) = why else {
        return (
            format!("Delete {what} permanently?"),
            "You can't undo this.".into(),
        );
    };
    let they = if one.is_some() { "It's" } else { "They're" };
    let reason = match why {
        NoBin::Network => format!("{they} on a network drive, which has no Recycle Bin."),
        NoBin::Drive => format!("{they} on a drive that has no Recycle Bin."),
        NoBin::TooLarge => format!("{they} too large for the Recycle Bin."),
        NoBin::S3 => format!("{they} in S3, which has no Recycle Bin."),
        NoBin::Several => "The Recycle Bin can't take them.".into(),
    };
    (
        format!("Delete {what} permanently?"),
        format!("{reason} You can't undo this."),
    )
}

/// "2 operations".
pub(crate) fn operations(count: usize) -> String {
    match count {
        1 => "1 operation".into(),
        count => format!("{count} operations"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bex_core::{Entry, Error, Time};
    use bex_ops::Undoable;
    use bex_platform::Services;

    use super::*;

    fn words() -> Words {
        Words::new(Services::fallback().format)
    }

    fn at(path: &str) -> Location {
        Location::parse(path).expect("a path")
    }

    fn about(kind: JobKind, items: usize, to: Option<&str>) -> About {
        About {
            kind,
            direction: Direction::Forward,
            items,
            first: Some(at(r"C:\files\report.pdf")),
            to: to.map(at),
        }
    }

    fn wrong(kind: ProblemKind) -> Problem {
        Problem {
            kind,
            at: at(r"C:\files\plan.docx"),
            to: None,
            error: Error::from_windows(0x8007_0570),
            used_by: Vec::new(),
            needs: 0,
            can_elevate: false,
        }
    }

    fn done(items: u64, bytes: u64) -> Outcome {
        Outcome {
            items,
            bytes,
            took: Duration::from_millis(400),
            undo: Undoable::Yes,
            ..Outcome::default()
        }
    }

    #[test]
    fn titles_say_what_goes_where() {
        let words = words();
        let title = |about: &About, phase: Phase, outcome: Option<&Outcome>| {
            title(about, &what(about, &words), &phase, outcome)
        };
        let copy = about(JobKind::Copy, 214, Some(r"P:\releases"));
        assert_eq!(
            title(&copy, Phase::Running, None),
            r"Copying 214 items to P:\releases"
        );
        let outcome = done(214, 10);
        assert_eq!(
            title(&copy, Phase::Finished, Some(&outcome)),
            r"Copied 214 items to P:\releases"
        );
        let one = about(
            JobKind::Move,
            1,
            Some(r"C:\Users\sam\Documents\Finance\invoices-2026"),
        );
        assert_eq!(
            title(&one, Phase::Running, None),
            "Moving report.pdf to invoices-2026",
            "a long path would push everything else away"
        );
        let delete = about(JobKind::Delete, 12, None);
        assert_eq!(
            title(&delete, Phase::Running, None),
            "Deleting 12 items permanently"
        );
        let left_out = Outcome {
            skipped: 1,
            ..done(0, 0)
        };
        assert_eq!(
            title(&one, Phase::Finished, Some(&left_out)),
            "Skipped report.pdf",
            "it was not moved"
        );
        let undo = About {
            direction: Direction::Undo,
            ..one
        };
        assert_eq!(
            title(&undo, Phase::Finished, Some(&done(1, 0))),
            "Undid move of report.pdf"
        );
        let stopped = Outcome {
            cancelled: true,
            ..done(3, 0)
        };
        assert_eq!(
            title(&copy, Phase::Cancelled, Some(&stopped)),
            r"Copying 214 items to P:\releases",
            "it was not copied"
        );
        let failed = Outcome {
            problem_count: 3,
            ..done(211, 0)
        };
        assert_eq!(
            title(&copy, Phase::Finished, Some(&failed)),
            r"Couldn't copy everything to P:\releases"
        );
    }

    #[test]
    fn the_result_is_one_short_line() {
        let words = words();
        let notice =
            |about: &About, outcome: &Outcome| notice(about, &what(about, &words), outcome, &words);
        let moved = about(JobKind::Move, 12, Some(r"P:\releases"));
        assert_eq!(
            notice(&moved, &done(12, 0)).as_deref(),
            Some("Moved 12 items")
        );
        let nothing = Outcome {
            cancelled: true,
            ..Outcome::default()
        };
        assert_eq!(notice(&moved, &nothing), None, "there is nothing to say");
        let undo = About {
            direction: Direction::Undo,
            ..moved.clone()
        };
        let changed = Outcome {
            problems: vec![wrong(ProblemKind::Changed)],
            problem_count: 1,
            ..Outcome::default()
        };
        assert_eq!(
            notice(&undo, &changed).as_deref(),
            Some("Can't undo the move. “plan.docx” has changed since.")
        );
        let skipped = Outcome {
            skipped: 3,
            ..Outcome::default()
        };
        assert_eq!(notice(&moved, &skipped).as_deref(), Some("Skipped 3 items"));
    }

    #[test]
    fn problems_use_the_words_of_the_spec() {
        let mut words = words();
        words.name_disk(&at(r"P:\x"), "Projects (P:)".into());
        let progress = Progress {
            items_done: 812,
            items_total: 1914,
            ..Progress::default()
        };
        let say = |wrong: &Problem| problem(wrong, JobKind::Copy, progress, &words);

        let mut open = wrong(ProblemKind::InUse);
        assert_eq!(
            say(&open),
            "“plan.docx” is open in another program. Close it and try again."
        );
        open.used_by = vec!["Word".into()];
        assert_eq!(
            say(&open),
            "“plan.docx” is open in Word. Close it and try again."
        );
        let mut full = wrong(ProblemKind::DiskFull);
        full.to = Some(at(r"P:\releases\plan.docx"));
        full.needs = 13_340_000_000;
        assert_eq!(
            say(&full),
            "Projects (P:) is full. This copy needs 12.4 GB more."
        );
        let mut lost = wrong(ProblemKind::ConnectionLost);
        lost.at = at(r"\\files01\share\plan.docx");
        assert_eq!(
            say(&lost),
            r"Lost the connection to \\files01. 812 of 1,914 items were copied."
        );
        let mut missing = wrong(ProblemKind::Other);
        missing.error = bex_core::Error::new(ErrorKind::NotFound).at(&at(r"P:\releases"));
        assert_eq!(
            say(&missing),
            "Couldn't copy “plan.docx”. Bex can't find “releases”."
        );
        let mut other = wrong(ProblemKind::Other);
        assert_eq!(
            say(&other),
            "Couldn't copy “plan.docx”. Windows gives the error 0x80070570."
        );
        other.error = other
            .error
            .with_text("The file or directory is corrupted and unreadable. ");
        assert_eq!(
            say(&other),
            "Couldn't copy “plan.docx”. Windows says: The file or directory is corrupted and unreadable \
             (0x80070570)."
        );
    }

    #[test]
    fn deleting_for_good_says_so() {
        let words = words();
        let one = [at(r"C:\files\report.pdf")];
        assert_eq!(
            delete_question(&one, Some(5), None, &words),
            (
                "Delete “report.pdf” permanently?".into(),
                "You can't undo this.".into()
            )
        );
        let many = vec![one[0].clone(); 12];
        assert_eq!(
            delete_question(&many, Some(155_189_248), None, &words).0,
            "Delete 12 items (148 MB) permanently?"
        );
        assert_eq!(
            delete_question(&one, None, Some(NoBin::Network), &words).1,
            "It's on a network drive, which has no Recycle Bin. You can't undo this."
        );
    }

    #[test]
    fn the_time_left_appears_late_and_never_flickers() {
        let mut left = TimeLeft::default();
        left.update(Duration::from_secs(1), Some(Duration::from_secs(20)));
        assert_eq!(left.text(), None, "it is a guess in the first two seconds");
        let mut shown = Vec::new();
        // An engine that is unsure by a fifth in both directions while forty seconds go by.
        for step in 0..400u64 {
            let truth = 40. - step as f64 / 10.;
            let wobble = if step % 2 == 0 { 1.2 } else { 0.8 };
            left.update(
                Duration::from_secs(3),
                Some(Duration::from_secs_f64(truth * wobble)),
            );
            shown.push(left.seconds.expect("a time"));
        }
        assert!(
            shown.windows(2).all(|pair| pair[1] <= pair[0]),
            "it went up: {shown:?}"
        );
        assert!(shown.iter().all(|seconds| *seconds < 5 || seconds % 5 == 0));
        left.clear();
        for (seconds, text) in [
            (1.6, "About 2 seconds left"),
            (22., "About 25 seconds left"),
            (58., "About 1 minute left"),
            (125., "About 2 minutes left"),
        ] {
            left.clear();
            left.update(
                Duration::from_secs(9),
                Some(Duration::from_secs_f64(seconds)),
            );
            assert_eq!(left.text().as_deref(), Some(text));
        }
    }

    #[test]
    fn how_long_it_took() {
        for (millis, text) in [
            (3, "0.1 seconds"),
            (400, "0.4 seconds"),
            (1000, "1 second"),
            (2000, "2 seconds"),
            (12_300, "12 seconds"),
            (72_000, "1 minute 12 seconds"),
            (600_000, "10 minutes"),
        ] {
            assert_eq!(took(Duration::from_millis(millis)), text);
        }
    }

    #[test]
    fn a_conflict_names_the_newer_one() {
        let entry = |minutes: i64, size: u64| {
            let mut entry = Entry::file("report.pdf", size);
            entry.modified = Time::from_unix(1_700_000_000 + minutes * 60, 0);
            entry
        };
        let conflict = |new: Entry, old: Entry| Conflict {
            from: at(r"C:\files\report.pdf"),
            to: at(r"P:\releases\report.pdf"),
            new,
            old,
        };
        assert_eq!(
            ages(&conflict(entry(9, 1), entry(1, 1))),
            (Some("newer"), Some("older"))
        );
        assert_eq!(
            ages(&conflict(entry(1, 1), entry(1, 1))),
            (None, Some("identical"))
        );
        let [before, place, after] = conflicts(3, &at(r"P:\releases"), JobKind::Copy, &words());
        assert_eq!(
            format!("{before}{place}{after}"),
            r"3 files in P:\releases have the same names as files you're copying."
        );
    }

    #[test]
    fn what_wants_an_administrator_is_named_once() {
        let locked = |at_: &str, place: &str| Problem {
            at: at(at_),
            error: Error::new(ErrorKind::AccessDenied).at(&at(place)),
            can_elevate: true,
            ..wrong(ProblemKind::NoPermission)
        };
        let say = |problems: &[Problem]| {
            let one = one_lock(problems.iter())?;
            Some(problem(&one, JobKind::Copy, Progress::default(), &words()))
        };
        let copies = [
            locked(r"C:\in\a.txt", r"C:\tools"),
            locked(r"D:\b.txt", r"C:\Tools"),
        ];
        let (one, two) = (locked(r"C:\etc\hosts", r"C:\etc\hosts"), r"C:\etc\networks");
        for (problems, says) in [
            (&copies[..], "tools"),
            (&[one.clone()], "hosts"),
            (&[one.clone(), locked(two, two)], "etc"),
        ] {
            let says = format!("You need administrator permission to change “{says}”.");
            assert_eq!(say(problems), Some(says));
        }
        assert_eq!(say(&[one, copies[0].clone()]), None);
    }
}
