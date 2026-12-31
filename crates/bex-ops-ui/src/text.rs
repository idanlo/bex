//! Every sentence about file operations, in the words of `docs/design/ux-spec.md` section 13.
//!
//! Nothing here looks at a window or asks the system anything, so all of it is tested as plain functions.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use bex_core::{ErrorKind, Location, NameRef, Progress, Reason, Scheme, Time, sort::natural_key};
use bex_ops::{
    About, Age, Conflict, Direction, JobKind, NoUndo, Outcome, Phase, Problem, ProblemKind, Status,
    Undoable,
};
use bex_platform::Format;

/// From this length on a folder is called by its name alone, so that the title of an operation still fits on its line.
const LONG_PATH: usize = 32;

/// How this computer writes numbers, and what its disks are called.
pub(crate) struct Words {
    format: Arc<dyn Format>,
    /// "Projects (P:)", by what [`disk_of`] says.
    disks: HashMap<String, String>,
    /// Those that are a share with a letter.
    networks: HashSet<String>,
    /// Goes up whenever a sentence that was made with these words can have changed.
    pub version: usize,
}

impl Words {
    pub fn new(format: Arc<dyn Format>) -> Self {
        Self {
            format,
            disks: HashMap::new(),
            networks: HashSet::new(),
            version: 0,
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

    /// Remembers what a disk is called, and whether it is somewhere else in the network.
    pub fn name_disk(&mut self, at: &Location, name: String, is_network: bool) {
        let root = disk_of(at);
        if is_network {
            self.networks.insert(root.clone());
        }
        self.disks.insert(root, name);
        self.version += 1;
    }

    fn is_network(&self, at: &Location) -> bool {
        at.local().is_some_and(|path| path.is_unc()) || self.networks.contains(&disk_of(at))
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

/// "Undoing", "Undid" and "undo", or the same for a redo.
fn taking_back(direction: Direction) -> (&'static str, &'static str, &'static str) {
    match direction {
        Direction::Redo => ("Redoing", "Redid", "redo"),
        _ => ("Undoing", "Undid", "undo"),
    }
}

/// "Cancel copy", "Cancel undo".
pub(crate) fn cancel(about: &About) -> String {
    match about.direction {
        Direction::Forward => format!("Cancel {}", plain_verb(about.kind)),
        direction => format!("Cancel {}", taking_back(direction).2),
    }
}

/// "Couldn't copy 3 items", "Couldn't undo the copy".
pub(crate) fn could_not(about: &About, what: &str) -> String {
    match about.direction {
        Direction::Forward => format!("Couldn't {} {what}", verb(about.kind).plain),
        direction => format!(
            "Couldn't {} the {}",
            taking_back(direction).2,
            noun(about.kind)
        ),
    }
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
            let (doing, done, plain) = taking_back(direction);
            let noun = noun(about.kind);
            let nothing = finished
                && outcome
                    .is_some_and(|outcome| nothing_done(outcome) || outcome.no_undo.is_some());
            return match (failed || nothing, finished) {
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
    let for_good = finished && outcome.is_some_and(|outcome| is_all_gone(about, outcome));
    let how = if about.kind == JobKind::Delete || for_good {
        " permanently"
    } else {
        ""
    };
    // Of an archive that is damaged in one place everything else has come out.
    let some = about.kind == JobKind::Extract && outcome.is_some_and(|outcome| outcome.items > 0);
    if failed && !some {
        let what = match about.items {
            0 | 1 => what,
            _ => "everything",
        };
        return format!("Couldn't {} {what}{to}", verb.plain);
    }
    if finished && let Some(outcome) = outcome.filter(|outcome| only_going(outcome)) {
        return match outcome.going.as_slice() {
            [only] => will_go(only),
            _ => format!("{what} will be deleted when they are closed"),
        };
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

/// Whether all that was to be deleted waits for the programs that have it open.
pub(crate) fn only_going(outcome: &Outcome) -> bool {
    outcome.items == 0 && outcome.skipped == 0 && !outcome.going.is_empty()
}

fn will_go(item: &Location) -> String {
    format!("{} will be deleted when it is closed", quoted(item))
}

/// The same behind what was done.
fn and_will_go(outcome: &Outcome, words: &Words) -> String {
    match outcome.going.as_slice() {
        [] => String::new(),
        [only] => format!(". {}.", will_go(only)),
        all => format!(
            ". {} will be deleted when they are closed.",
            items(all.len() as u64, words)
        ),
    }
}

/// Whether the Recycle Bin took nothing of a delete, and the person has said that it may go for good.
fn is_all_gone(about: &About, outcome: &Outcome) -> bool {
    let deletes = (about.kind, about.direction) == (JobKind::Recycle, Direction::Forward);
    deletes && outcome.undo == Undoable::No && outcome.not_undoable > 0
}

/// What an operation did in the end, when that is less than it was asked to: of 15 chosen items 12 were moved.
///
/// A single folder that is moved with a part left out is still there under its name. One that is deleted with a part left
/// out isn't gone: only what was in it is, or some of that.
pub(crate) fn what_was_done(about: &About, outcome: &Outcome, words: &Words) -> Option<String> {
    let deletes = matches!(about.kind, JobKind::Delete | JobKind::Recycle)
        && about.direction == Direction::Forward;
    (about.items > usize::from(!deletes)
        && outcome.items > 0
        && (outcome.skipped > 0 || !outcome.going.is_empty()))
    .then(|| items(outcome.items, words))
}

/// What an undo takes back of an operation that was stopped: of 5 chosen items 1 was copied. The title of the operation
/// itself goes on naming what was chosen.
pub(crate) fn what_was_stopped(about: &About, outcome: &Outcome, words: &Words) -> Option<String> {
    (about.items > 1 && outcome.items > 0 && outcome.cancelled).then(|| items(outcome.items, words))
}

/// How many files an undo of this leaves as they are or can't bring back, when it can undo the rest.
pub(crate) fn stays(outcome: &Outcome) -> u64 {
    match outcome.undo {
        Undoable::Partly => outcome.not_undoable,
        _ => 0,
    }
}

/// "Undo won't bring back the 3 files it replaced.", behind what was done. Said before anybody relies on it, and also
/// when nothing at all can be undone: "It replaced 3 files, which can't be brought back."
fn gone_for_good(about: &About, outcome: &Outcome, words: &Words) -> String {
    let what = match (about.kind, stays(outcome)) {
        // The title says that a delete was permanent.
        (JobKind::Recycle | JobKind::Delete, 0) => return String::new(),
        (_, 0) if outcome.undo == Undoable::No && outcome.not_undoable > 0 => {
            let files = counted(outcome.not_undoable, "file", "files", words);
            let in_s3 = about
                .to
                .as_ref()
                .is_some_and(|to| to.scheme() == Scheme::S3);
            return match in_s3 {
                // A bucket can keep the earlier version, so it isn't said to be gone.
                true => format!(". It replaced {files}. Nothing in S3 can be undone."),
                false => format!(". It replaced {files}, which can't be brought back."),
            };
        }
        (_, 0) => return String::new(),
        (JobKind::Recycle, 1) => "the one that was deleted permanently".into(),
        (JobKind::Recycle, stays) => {
            format!("the {} that were deleted permanently", words.number(stays))
        }
        (_, 1) => "the file it replaced".into(),
        (_, stays) => format!("the {} files it replaced", words.number(stays)),
    };
    format!(". Undo won't bring back {what}.")
}

/// Puts a further sentence, which begins with a full stop, behind something that may end with one.
fn and_then(text: String, more: &str) -> String {
    match more.strip_prefix('.') {
        Some(more) if text.ends_with('.') => text + more,
        _ => text + more,
    }
}

/// Why a step can't be taken back, now or later.
fn why_never(why: NoUndo, direction: Direction, words: &Words) -> String {
    match why {
        NoUndo::Replaced(1) => "The file it replaced is gone.".into(),
        NoUndo::Replaced(count) => {
            format!("The {} files it replaced are gone.", words.number(count))
        }
        NoUndo::Deleted if direction == Direction::Redo => {
            "What it made was deleted permanently.".into()
        }
        NoUndo::Deleted => "It was permanent.".into(),
        NoUndo::InS3 => "Nothing in S3 can be undone.".into(),
        NoUndo::NotWrittenDown => "Bex couldn't write down what it did.".into(),
        NoUndo::NotFinished => "It isn't finished yet.".into(),
    }
}

/// ", except 3 that replaced other files", behind what was undone. What was moved goes back in any case, and only what it
/// replaced is missing.
fn undone_except(kind: JobKind, stays: u64, words: &Words) -> String {
    let number = words.number(stays);
    match (kind, stays) {
        (_, 0) => String::new(),
        (JobKind::Move | JobKind::Rename, 1) => {
            ". The file it replaced can't be brought back.".into()
        }
        (JobKind::Move | JobKind::Rename, _) => {
            format!(". The {number} files it replaced can't be brought back.")
        }
        (JobKind::Recycle, 1) => ", except 1 that was deleted permanently".into(),
        (JobKind::Recycle, _) => format!(", except {number} that were deleted permanently"),
        (_, 1) => ", except 1 that replaced another file".into(),
        (_, _) => format!(", except {number} that replaced other files"),
    }
}

/// What the status bar says when an operation is over: "Moved 12 items". `None` for one that was stopped before it did
/// anything. `stays` is, for an undo, what [`stays`] said of the job it takes back.
pub(crate) fn notice(
    about: &About,
    what: &str,
    stays: u64,
    outcome: &Outcome,
    words: &Words,
) -> Option<String> {
    let forward = about.direction == Direction::Forward;
    if let Some(why) = outcome.no_undo {
        let (_, _, plain) = taking_back(about.direction);
        let why = why_never(why, about.direction, words);
        return Some(format!("Can't {plain} the {}. {why}", noun(about.kind)));
    }
    if outcome.problem_count > 0 && !forward {
        return Some(cannot_undo(
            about,
            outcome.problems.first(),
            outcome.items,
            words,
        ));
    }
    let limits = match about.direction {
        Direction::Forward => gone_for_good(about, outcome, words),
        Direction::Undo => undone_except(about.kind, stays, words),
        Direction::Redo => String::new(),
    };
    let limits = match (only_going(outcome), and_will_go(outcome, words)) {
        (false, more) if !more.is_empty() => and_then(limits, &more),
        _ => limits,
    };
    if let Some(text) = damaged(about, outcome, words) {
        return Some(and_then(text, &limits));
    }
    if outcome.problem_count > 0 {
        let text = match outcome.problem_count {
            1 => outcome.problems.first().map_or_else(
                || format!("Couldn't {} 1 item", verb(about.kind).plain),
                |only| problem(only, about, Progress::default(), words),
            ),
            count => format!(
                "Couldn't {} {}",
                verb(about.kind).plain,
                items(count as u64, words)
            ),
        };
        return Some(and_then(text, &limits));
    }
    if outcome.cancelled {
        return (outcome.items > 0).then(|| {
            let doing = match about.direction {
                Direction::Forward => verb(about.kind).doing.to_lowercase(),
                direction => {
                    format!("{} the {}", taking_back(direction).0, noun(about.kind)).to_lowercase()
                }
            };
            let limits = if forward { &*limits } else { "" };
            format!(
                "Stopped {doing} after {}{limits}",
                items(outcome.items, words)
            )
        });
    }
    if nothing_done(outcome) {
        let skipped = items(outcome.skipped, words);
        return Some(match about.direction {
            Direction::Forward => format!("Skipped {skipped}{limits}"),
            Direction::Undo => format!("Nothing was undone, skipped {skipped}"),
            Direction::Redo => format!("Nothing was redone, skipped {skipped}"),
        });
    }
    let to_nowhere = About {
        to: None,
        ..about.clone()
    };
    let done = title(&to_nowhere, what, &Phase::Finished, Some(outcome));
    Some(match outcome.skipped {
        0 => format!("{done}{limits}"),
        skipped => format!("{done}, skipped {}{limits}", words.number(skipped)),
    })
}

/// "“logs.zip” is damaged. 212 of 230 files could be extracted." `None` if anything else was wrong.
fn damaged(about: &About, outcome: &Outcome, words: &Words) -> Option<String> {
    /// What `bex-archive` says of an archive, or a file in one, that doesn't hold what it should: Windows' own number.
    const FILE_CORRUPT: u32 = 1392;
    let all = !outcome.problems.is_empty()
        && (outcome.problems.iter()).all(|problem| problem.error.code() == Some(FILE_CORRUPT));
    if (about.kind, about.direction) != (JobKind::Extract, Direction::Forward) || !all {
        return None;
    }
    let archive = quoted(about.first.as_ref()?);
    let files = outcome.items + outcome.problem_count as u64;
    Some(match outcome.items {
        0 => format!("{archive} is damaged. Nothing could be extracted."),
        done => format!(
            "{archive} is damaged. {} of {} could be extracted.",
            words.number(done),
            counted(files, "file", "files", words)
        ),
    })
}

/// "Can't undo the move. “report.pdf” has changed since."
fn cannot_undo(about: &About, why: Option<&Problem>, done: u64, words: &Words) -> String {
    let noun = noun(about.kind);
    let (_, _, plain) = taking_back(about.direction);
    let start = match done {
        0 => format!("Can't {plain} the {noun}."),
        _ => format!("Couldn't {plain} all of the {noun}."),
    };
    let why = why.and_then(|why| match why.kind {
        // What the sentence would start with has been said.
        ProblemKind::Other => what_the_system_says(why),
        ProblemKind::ConnectionLost => Some(format!(
            "Bex can't reach {}.",
            server_of(far_side(why), words)
        )),
        _ => Some(problem(why, about, Progress::default(), words)),
    });
    match why {
        Some(why) => format!("{start} {why}"),
        None => start,
    }
}

/// The grey line under an operation's meter.
pub(crate) fn second_line(
    about: &About,
    stays: u64,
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
        Phase::Running if let Some(lost) = &status.lost => {
            let server = server_of(lost, words);
            if status.untrusted {
                return format!("The certificate of {server} isn't trusted. Still trying…");
            }
            match progress.bytes_done + progress.items_done {
                0 => format!("Can't reach {server}. Still trying…"),
                _ => format!("Lost the connection to {server}. Still trying…"),
            }
        }
        Phase::Running if let Some(taken) = status.comparing => {
            let taken = comparing(taken, words);
            match progress.total_is_final {
                true => format!("{taken} of {}", words.number(progress.items_total)),
                false => taken,
            }
        }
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
        Phase::Finished => finished(about, stays, progress, outcome, words),
    }
}

fn finished(
    about: &About,
    stays: u64,
    progress: Progress,
    outcome: Option<&Outcome>,
    words: &Words,
) -> String {
    let Some(outcome) = outcome else {
        return items(progress.items_done, words);
    };
    if let Some(why) = outcome.no_undo {
        return why_never(why, about.direction, words);
    }
    if outcome.problem_count > 0 {
        // A single one is the whole story. Several are behind the button.
        if let (1, Some(only)) = (outcome.problem_count, outcome.problems.first()) {
            return problem(only, about, progress, words);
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
    let going = match outcome.going.len() as u64 {
        0 => String::new(),
        going => format!(", {} still open", words.number(going)),
    };
    let limits = match (about.direction, self::stays(outcome)) {
        // What was moved goes back, and only what it replaced is gone.
        (Direction::Forward, stays @ 1..)
            if matches!(about.kind, JobKind::Move | JobKind::Rename) =>
        {
            format!(", {} replaced can't be brought back", words.number(stays))
        }
        (Direction::Forward, 0)
            if outcome.undo == Undoable::No
                && outcome.not_undoable > 0
                && !matches!(about.kind, JobKind::Recycle | JobKind::Delete) =>
        {
            let count = words.number(outcome.not_undoable);
            format!(", {count} replaced can't be brought back")
        }
        (Direction::Forward, 1..) => {
            format!(", {} can't be undone", words.number(self::stays(outcome)))
        }
        (Direction::Undo, _)
            if stays > 0 && matches!(about.kind, JobKind::Move | JobKind::Rename) =>
        {
            format!(", {} replaced can't be brought back", words.number(stays))
        }
        (Direction::Undo, _) if stays == 1 => ", 1 stays as it is".into(),
        (Direction::Undo, _) if stays > 1 => {
            format!(", {} stay as they are", words.number(stays))
        }
        _ => String::new(),
    };
    format!("{amount} in {}{skipped}{going}{limits}", took(outcome.took))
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
    /// Since when, in time worked, it has been clearly more than what is shown.
    more_since: Option<Duration>,
}

/// Time is shown after this much work: before that it is a guess.
const TIME_AFTER: Duration = Duration::from_secs(2);

/// A time that has been too short for so long wasn't only a slow moment.
const TOO_SHORT_FOR: Duration = Duration::from_secs(3);

impl TimeLeft {
    /// Takes in what the engine expects now.
    pub fn update(&mut self, active: Duration, remaining: Option<Duration>) {
        let Some(remaining) = remaining.filter(|_| active >= TIME_AFTER) else {
            // Nobody knows, for example because nothing arrives any more. What was said before isn't true then.
            return self.clear();
        };
        let raw = remaining.as_secs_f64();
        let next = round_time(raw);
        let is_more = |shown| next > shown && raw >= shown as f64 * 1.2 + 1.;
        let since = self.more_since.unwrap_or(active);
        self.more_since = self.seconds.is_some_and(is_more).then_some(since);
        let lasts = |since| active.saturating_sub(since) >= TOO_SHORT_FOR;
        self.seconds = Some(match self.seconds {
            // Going up again needs more than a slow moment: otherwise the line flickers between two values.
            Some(shown)
                if next > shown
                    && raw < shown as f64 * 1.5 + 5.
                    && !self.more_since.is_some_and(lasts) =>
            {
                shown
            }
            _ => next,
        });
    }

    /// Forgets it, for a job that is paused or waits, or has lost its server.
    pub fn clear(&mut self) {
        *self = Self::default();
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

/// `C:`, `\\server\share` or the name of the bucket: what to call the place that is full, or whose name is not known.
pub(crate) fn disk_of(at: &Location) -> String {
    match at {
        Location::Local(path) => match path.root() {
            root if root.is_unc() => root.display().to_string(),
            root => root.name_or_root().display().into_owned(),
        },
        Location::S3 { bucket, .. } if !bucket.is_empty() => bucket.to_string(),
        Location::Archive { file, .. } => disk_of(file),
        _ => at.title(),
    }
}

/// What went wrong with one item, and what helps.
///
/// `progress` is that of the whole job, for a connection that was lost.
pub(crate) fn problem(
    problem: &Problem,
    about: &About,
    progress: Progress,
    words: &Words,
) -> String {
    let kind = about.kind;
    let at = quoted(&problem.at);
    let on = problem.to.as_ref().unwrap_or(&problem.at);
    if problem.closing
        && let Some(programs) = problem.programs_text()
    {
        let they = if problem.programs().len() > 1 {
            "They"
        } else {
            "It"
        };
        return format!("Waiting for {programs} to close. {they} may be asking you something.");
    }
    if problem.emptied {
        let why = match problem.kind {
            ProblemKind::InUse => match problem.programs_text() {
                None => "it's open in another program".into(),
                Some(programs) => format!("it's open in {programs}"),
            },
            // It is deleted, and waits for whoever has it open.
            ProblemKind::BeingDeleted => "it's open in another program".into(),
            ProblemKind::NoPermission => "you don't have permission to delete it".into(),
            _ => "Windows couldn't delete it".into(),
        };
        return format!(
            "Everything in {at} was deleted. The empty folder itself is still there, because {why}."
        );
    }
    match problem.kind {
        ProblemKind::WholeDrive => match &problem.at {
            Location::Local(path) if path.is_server() => {
                format!("{at} is a server. Bex never deletes, moves or renames one.")
            }
            Location::Local(path) if path.is_unc() => format!(
                "{at} is a whole shared folder. Bex never deletes, moves or renames one. Open it to change what's in it."
            ),
            Location::S3 { .. } => format!(
                "{at} is a whole bucket. Bex never deletes, moves or renames one. Open it to change what's in it."
            ),
            _ => format!(
                "{at} is a whole drive. Bex never deletes, moves or renames one. Open it to change what's in it."
            ),
        },
        ProblemKind::InUse => {
            let programs = problem.programs_text();
            let programs = programs.as_deref().unwrap_or("another program");
            let them = if problem.programs().len() > 1 {
                "them"
            } else {
                "it"
            };
            format!("{at} is open in {programs}. Close {them} and try again.")
        }
        ProblemKind::BeingDeleted => {
            let what = quoted(problem.error.location().unwrap_or(&problem.at));
            format!("{what} is being deleted and can't be used any more.")
        }
        ProblemKind::NoPermission if problem.can_elevate => {
            let what = quoted(problem.error.location().unwrap_or(&problem.at));
            format!("You need administrator permission to change {what}.")
        }
        ProblemKind::NoPermission if problem.on_server => {
            let place = problem.error.location().unwrap_or(&problem.at);
            // The source of a copy only has to be read.
            let verb = match kind {
                JobKind::Copy | JobKind::Compress if place.is_same(&problem.at) => "open",
                _ => "change",
            };
            let place = quoted(place);
            format!("You don't have permission to {verb} {place} on this server.")
        }
        ProblemKind::NoPermission => format!("You don't have permission to change {at}."),
        ProblemKind::MayNotReplace => {
            let place = problem.error.location().or(problem.to.as_ref());
            let place = place.unwrap_or(&problem.at);
            // One sentence for several names the folder they are in.
            let is_file = problem.to.as_ref().is_none_or(|to| to.is_same(place));
            let files = if is_file { "" } else { "files in " };
            let place = quoted(place);
            format!("You don't have permission to replace {files}{place} on this server.")
        }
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
        ProblemKind::ConnectionLost => {
            let server = server_of(far_side(problem), words);
            let start = match problem.error.reason() {
                Some(Reason::BadCertificate) => format!(
                    "The certificate of {server} isn't trusted. Open it in a tab to look at the certificate."
                ),
                _ => format!("Lost the connection to {server}."),
            };
            if about.direction != Direction::Forward || progress.items_total == 0 {
                return start;
            }
            format!(
                "{start} {} of {} were {}.",
                words.number(progress.items_done),
                items(progress.items_total, words),
                verb(kind).participle
            )
        }
        ProblemKind::SignIn => {
            format!(
                "{} wants you to sign in.",
                server_of(far_side(problem), words)
            )
        }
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
        // The place it was to go is where it is: one folder under two names, such as a letter and its share.
        ProblemKind::IntoItself if problem.error.kind() == ErrorKind::AlreadyExists => {
            format!("{at} is in that folder already.")
        }
        ProblemKind::IntoItself => format!("{at} can't go into itself."),
        ProblemKind::NoRecycleBin => match why_no_bin(problem, words) {
            NoBin::Network => format!("{at} is on a network drive, which has no Recycle Bin."),
            NoBin::TooLarge => format!("{at} is too large for the Recycle Bin."),
            NoBin::S3 => format!("{at} is in S3, which has no Recycle Bin."),
            NoBin::Drive | NoBin::Several => {
                format!("{at} is on a drive that has no Recycle Bin.")
            }
        },
        ProblemKind::Link => format!("{at} is a link, and this drive can't hold links."),
        ProblemKind::Changed
            if (about.kind, about.direction) == (JobKind::Recycle, Direction::Undo)
                && problem.error.kind() == ErrorKind::NotFound =>
        {
            format!("{at} isn't in the Recycle Bin any more.")
        }
        ProblemKind::LosesData => format!(
            "{at} has additional data that {} can't hold. If you move it there, that data is lost.",
            words.disk(on)
        ),
        ProblemKind::Changed => format!("{at} has changed since."),
        ProblemKind::Other => {
            let start = match about.direction {
                Direction::Forward => format!("{}.", could_not(about, &at)),
                _ => format!("{} of {at}.", could_not(about, "")),
            };
            match what_the_system_says(problem) {
                Some(why) => format!("{start} {why}"),
                None => start,
            }
        }
    }
}

/// A longer name makes the three buttons of the question too narrow, and the sentence above them says it anyway.
const LONGEST_PROGRAM: usize = 22;

/// "Close PowerPoint": the button that asks the programs to close. `None` when that can't help.
pub(crate) fn close_programs(problem: &Problem) -> Option<String> {
    if !problem.can_close() {
        return None;
    }
    Some(match problem.programs().as_slice() {
        [one] if one.chars().count() <= LONGEST_PROGRAM => format!("Close {one}"),
        [_] => "Close it".into(),
        _ => "Close them".into(),
    })
}

/// "Windows says: The file or directory is corrupted and unreadable (0x80070570)."
fn what_the_system_says(problem: &Problem) -> Option<String> {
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
    Some(match (text, code) {
        (Some(text), Some(code)) => format!("Windows says: {text} (0x{code:08X})."),
        (Some(text), None) => format!("{text}."),
        (None, Some(code)) => format!("Windows gives the error 0x{code:08X}."),
        (None, None) => match problem.error.kind() {
            ErrorKind::NotFound => {
                let missing = problem.error.location().unwrap_or(&problem.at);
                format!("Bex can't find {}.", quoted(missing))
            }
            ErrorKind::Unsupported => "This location can't do that.".into(),
            _ => return None,
        },
    })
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

/// The end of a copy that can't be reached. The engine says which of the two it is.
fn far_side(problem: &Problem) -> &Location {
    let known = problem.error.location().or(problem.to.as_ref());
    known.unwrap_or(&problem.at)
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

/// What is said of a file that is there already and looks the same. Nobody has compared what is in them.
const LOOKS_THE_SAME: &str = "same size and date";

/// "2 KB, older": the second line about one of two files. The size of two equal ones is there once.
pub(crate) fn size_and_age(size: String, age: Option<&str>) -> String {
    match age {
        None => size,
        Some(LOOKS_THE_SAME) => LOOKS_THE_SAME.into(),
        Some(age) => format!("{size}, {age}"),
    }
}

/// "newer", "older" or "same size and date" for the file that is being copied and for the one that is there.
pub(crate) fn ages(conflict: &Conflict) -> (Option<&'static str>, Option<&'static str>) {
    match conflict.age() {
        Age::Newer => (Some("newer"), Some("older")),
        Age::Older => (Some("older"), Some("newer")),
        Age::Identical => (None, Some(LOOKS_THE_SAME)),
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

/// Why the Recycle Bin didn't take this one.
pub(crate) fn why_no_bin(problem: &Problem, words: &Words) -> NoBin {
    if problem.error.reason() == Some(Reason::TooLarge) {
        NoBin::TooLarge
    } else if problem.at.scheme() == Scheme::S3 {
        NoBin::S3
    } else if words.is_network(&problem.at) {
        NoBin::Network
    } else {
        NoBin::Drive
    }
}

/// The question about everything the Recycle Bin didn't take, title and text. An undo also comes here: what was copied
/// to a network drive can only be deleted for good.
pub(crate) fn no_bin_question<'a>(
    about: &About,
    problems: impl Iterator<Item = &'a Problem>,
    words: &Words,
) -> (String, String) {
    let mut chosen = Vec::new();
    let mut why = None;
    for problem in problems {
        chosen.push(problem.at.clone());
        let this = why_no_bin(problem, words);
        why = Some(match why {
            Some(before) if before != this => NoBin::Several,
            _ => this,
        });
    }
    let (title, message) = delete_question(&chosen, None, why, words);
    if about.direction != Direction::Undo {
        return (title, message);
    }
    let them = if chosen.len() == 1 { "it" } else { "them" };
    let noun = noun(about.kind);
    (
        title,
        format!("Undoing the {noun} removes {them}. {message}"),
    )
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

/// "Comparing names… 1,914": how many of the names are taken where things go, while that is found out.
pub(crate) fn comparing(taken: u64, words: &Words) -> String {
    format!("Comparing names… {}", words.number(taken))
}

/// "2 operations".
pub(crate) fn operations(count: usize) -> String {
    match count {
        1 => "1 operation".into(),
        count => format!("{count} operations"),
    }
}

/// "1 operation needs an answer".
pub(crate) fn asking(count: usize) -> String {
    let needs = if count == 1 { "needs" } else { "need" };
    format!("{} {needs} an answer", operations(count))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bex_core::{Entry, Error, LocalPath, Time};
    use bex_ops::Undoable;
    use bex_platform::{Program, Services};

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
            closing: false,
            needs: 0,
            can_elevate: false,
            on_server: false,
            emptied: false,
            goes_later: false,
        }
    }

    fn program(name: &str, id: u32, can_close: bool) -> Program {
        Program {
            name: name.into(),
            id,
            can_close,
            holds: LocalPath::parse(r"C:\files\plan.docx").unwrap(),
        }
    }

    #[test]
    fn who_holds_a_file_is_named_and_can_be_closed() {
        let words = words();
        let delete = about(JobKind::Delete, 1, None);
        let say = |held: &Problem| problem(held, &delete, Progress::default(), &words);
        let mut held = wrong(ProblemKind::InUse);
        assert_eq!(close_programs(&held), None, "nobody knows who it is");
        // Two processes of one program are one program.
        held.used_by = vec![program("Excel", 1, true), program("Excel", 2, true)];
        assert_eq!(
            say(&held),
            "“plan.docx” is open in Excel. Close it and try again."
        );
        assert_eq!(close_programs(&held).as_deref(), Some("Close Excel"));
        held.used_by.push(program("Word", 3, true));
        assert_eq!(
            say(&held),
            "“plan.docx” is open in Excel and Word. Close them and try again."
        );
        assert_eq!(close_programs(&held).as_deref(), Some("Close them"));
        held.closing = true;
        assert_eq!(
            say(&held),
            "Waiting for Excel and Word to close. They may be asking you something."
        );
        held.closing = false;
        held.used_by.push(program("Backup", 4, false));
        assert!(say(&held).contains("open in Excel, Word and Backup."));
        assert_eq!(close_programs(&held), None, "it would stay in use");
        held.used_by.push(program("Paint", 5, true));
        assert!(say(&held).contains("open in Excel, Word and 2 more."));
        held.used_by = vec![program("A viewer with a very long name", 1, true)];
        assert_eq!(close_programs(&held).as_deref(), Some("Close it"));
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
        let notice = |about: &About, outcome: &Outcome| {
            notice(about, &what(about, &words), 0, outcome, &words)
        };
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
        assert_eq!(
            notice(&undo, &skipped).as_deref(),
            Some("Nothing was undone, skipped 3 items")
        );
        assert_eq!(
            title(&undo, "3 items", &Phase::Finished, Some(&skipped)),
            "Couldn't undo the move"
        );
    }

    #[test]
    fn a_damaged_archive_says_how_much_came_out() {
        let words = words();
        let extract = About {
            first: Some(at(r"C:\in\logs.zip")),
            ..about(JobKind::Extract, 1, Some(r"C:\in"))
        };
        let damaged = |good: u64, bad: usize| {
            let mut file = wrong(ProblemKind::Other);
            file.error = Error::other("the checksum is wrong").with_code(1392);
            Outcome {
                problems: vec![file; bad],
                problem_count: bad,
                skipped: bad as u64,
                ..done(good, 0)
            }
        };
        let says = |outcome: &Outcome| {
            (
                super::title(&extract, "logs.zip", &Phase::Finished, Some(outcome)),
                notice(&extract, "logs.zip", 0, outcome, &words).expect("something"),
            )
        };
        let expected = |title: &str, notice: &str| (title.to_owned(), notice.to_owned());
        assert_eq!(
            says(&damaged(212, 18)),
            expected(
                "Extracted logs.zip",
                "“logs.zip” is damaged. 212 of 230 files could be extracted."
            )
        );
        assert_eq!(
            says(&damaged(1, 1)).1,
            "“logs.zip” is damaged. 1 of 2 files could be extracted."
        );
        assert_eq!(
            says(&damaged(0, 26)),
            expected(
                "Couldn't extract logs.zip",
                "“logs.zip” is damaged. Nothing could be extracted."
            )
        );
        let progress = Progress {
            items_done: 212,
            items_total: 230,
            ..Progress::default()
        };
        let outcome = damaged(212, 18);
        assert_eq!(
            finished(&extract, 0, progress, Some(&outcome), &words),
            "212 of 230 items extracted"
        );
    }

    #[test]
    fn problems_use_the_words_of_the_spec() {
        let mut words = words();
        words.name_disk(&at(r"P:\x"), "Projects (P:)".into(), true);
        let progress = Progress {
            items_done: 812,
            items_total: 1914,
            ..Progress::default()
        };
        let copy = about(JobKind::Copy, 3, Some(r"P:\releases"));
        let say = |wrong: &Problem| problem(wrong, &copy, progress, &words);

        let mut going = wrong(ProblemKind::BeingDeleted);
        assert_eq!(
            say(&going),
            "“plan.docx” is being deleted and can't be used any more."
        );
        assert!(!going.target_is_going());
        going.error = going.error.at(&at(r"P:\releases\old.docx"));
        assert_eq!(
            say(&going),
            "“old.docx” is being deleted and can't be used any more."
        );
        assert!(going.target_is_going());

        let mut open = wrong(ProblemKind::InUse);
        assert_eq!(
            say(&open),
            "“plan.docx” is open in another program. Close it and try again."
        );
        open.used_by = vec![program("Word", 1, true)];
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
    fn a_whole_drive_is_refused_in_words() {
        let words = words();
        let delete = about(JobKind::Delete, 1, None);
        let says = |place: &str| {
            let mut whole = wrong(ProblemKind::WholeDrive);
            whole.at = at(place);
            problem(&whole, &delete, Progress::default(), &words)
        };
        let share = says(r"\\files01\projects");
        assert!(
            share.contains("is a whole shared folder. Bex never deletes"),
            "{share}"
        );
        let server = says(r"\\files01");
        assert!(
            server.contains("is a server. Bex never deletes"),
            "{server}"
        );
        let drive = says(r"P:\");
        assert!(
            drive.contains("is a whole drive. Bex never deletes"),
            "{drive}"
        );
    }

    #[test]
    fn an_emptied_folder_says_what_was_deleted() {
        let words = words();
        let delete = about(JobKind::Delete, 1, None);
        let mut held = wrong(ProblemKind::InUse);
        held.at = at(r"P:\held");
        held.emptied = true;
        let say = |held: &Problem| problem(held, &delete, Progress::default(), &words);
        assert_eq!(
            say(&held),
            "Everything in “held” was deleted. The empty folder itself is still there, because it's open in \
             another program."
        );
        held.used_by = vec![program("PowerPoint", 1, true)];
        assert!(say(&held).ends_with("because it's open in PowerPoint."));
        held.kind = ProblemKind::NoPermission;
        assert!(say(&held).ends_with("because you don't have permission to delete it."));
    }

    #[test]
    fn a_full_disk_is_named_after_the_disk() {
        let words = words();
        let copy = about(JobKind::Copy, 3, None);
        let mut full = wrong(ProblemKind::DiskFull);
        for (to, says) in [
            (r"P:\releases\plan.docx", "P: is full."),
            (
                r"\\files01\releases\a\plan.docx",
                r"\\files01\releases is full.",
            ),
            (
                "s3://backups-prod/nightly/plan.docx",
                "backups-prod is full.",
            ),
        ] {
            full.to = Some(at(to));
            let said = problem(&full, &copy, Progress::default(), &words);
            assert_eq!(said, says);
        }
        let mut lost = wrong(ProblemKind::ConnectionLost);
        lost.at = at("s3://backups-prod/nightly/plan.docx");
        let progress = Progress {
            items_done: 1,
            items_total: 3,
            ..Progress::default()
        };
        assert_eq!(
            problem(&lost, &copy, progress, &words),
            "Lost the connection to backups-prod. 1 of 3 items were copied."
        );
        // Nothing is wrong with the connection, and waiting won't help.
        lost.error = Error::because(Reason::BadCertificate);
        assert_eq!(
            problem(&lost, &copy, progress, &words),
            "The certificate of backups-prod isn't trusted. Open it in a tab to look at the certificate. 1 of 3 items were copied."
        );
        // Downloaded to this PC, which isn't what was lost.
        lost.to = Some(at(r"C:\Users\dana\Downloads\plan.docx"));
        lost.error = Error::new(ErrorKind::Offline).at(&at("s3://backups-prod/nightly/plan.docx"));
        assert_eq!(
            problem(&lost, &copy, progress, &words),
            "Lost the connection to backups-prod. 1 of 3 items were copied."
        );
    }

    #[test]
    fn a_job_that_waits_for_its_server_says_so() {
        let words = words();
        let copy = about(JobKind::Copy, 1, Some(r"C:\Users\dana\Downloads"));
        let mut status = Status {
            phase: Phase::Running,
            progress: Progress {
                bytes_total: 300 << 20,
                items_total: 1,
                total_is_final: true,
                ..Progress::default()
            },
            skipped: 0,
            fraction: Some(0.),
            speed: 0,
            remaining: None,
            lost: Some(at("s3://backups-prod/nightly/plan.iso")),
            untrusted: false,
            comparing: None,
            active: Duration::from_secs(5),
            questions: 0,
            problems: 0,
        };
        let say = |status: &Status| second_line(&copy, 0, status, None, &words);
        assert_eq!(say(&status), "Can't reach backups-prod. Still trying…");
        status.progress.bytes_done = 250 << 20;
        let lost = "Lost the connection to backups-prod. Still trying…";
        assert_eq!(say(&status), lost);
        status.lost = Some(at(r"\\files01\releases\plan.iso"));
        let lost = r"Lost the connection to \\files01. Still trying…";
        assert_eq!(say(&status), lost);
        status.lost = Some(at("s3://backups-prod/nightly/plan.iso"));
        status.untrusted = true;
        let refused = "The certificate of backups-prod isn't trusted. Still trying…";
        assert_eq!(say(&status), refused);
        status.lost = None;
        assert_eq!(say(&status), "250 MB of 300 MB");
        status.progress.items_total = 15_000;
        status.comparing = Some(914);
        assert_eq!(say(&status), "Comparing names… 914 of 15,000");
        // The items are still being counted.
        status.progress.total_is_final = false;
        assert_eq!(say(&status), "Comparing names… 914");
    }

    #[test]
    fn what_was_done_is_counted_and_not_what_was_chosen() {
        let words = words();
        let copy = about(JobKind::Copy, 5, Some(r"P:\releases"));
        let stopped = Outcome {
            cancelled: true,
            ..done(1, 10)
        };
        let one = Some("1 item".to_owned());
        assert_eq!(what_was_stopped(&copy, &stopped, &words), one);
        assert_eq!(what_was_done(&copy, &stopped, &words), None, "its title");
        assert_eq!(what_was_stopped(&copy, &done(5, 10), &words), None);

        // Everything in the one chosen folder is gone, and the folder is not.
        let delete = about(JobKind::Delete, 1, None);
        let left = Outcome {
            skipped: 1,
            undo: Undoable::No,
            not_undoable: 1,
            ..done(2, 0)
        };
        let what = what_was_done(&delete, &left, &words).expect("less than was chosen");
        assert_eq!(
            notice(&delete, &what, 0, &left, &words).as_deref(),
            Some("Deleted 2 items permanently, skipped 1")
        );
        assert_eq!(what_was_done(&delete, &done(3, 0), &words), None);
    }

    /// A program holds it in a way that Bex can't see beforehand. It is deleted, so nothing may say that it was skipped.
    #[test]
    fn what_goes_when_it_is_closed_was_not_skipped() {
        let words = words();
        let say = |chosen: usize, outcome: &Outcome| {
            let delete = about(JobKind::Delete, chosen, None);
            let what =
                what_was_done(&delete, outcome, &words).unwrap_or_else(|| what(&delete, &words));
            (
                notice(&delete, &what, 0, outcome, &words).unwrap(),
                title(&delete, &what, &Phase::Finished, Some(outcome)),
                finished(&delete, 0, Progress::default(), Some(outcome), &words),
            )
        };
        let outcome = |items: u64, skipped: u64, going: &[&str]| Outcome {
            skipped,
            going: going
                .iter()
                .map(|name| at(&format!(r"S:\hold\{name}")))
                .collect(),
            undo: Undoable::No,
            ..done(items, 0)
        };
        let one = "“a.txt” will be deleted when it is closed";
        let (notice, title, line) = say(1, &outcome(0, 0, &["a.txt"]));
        assert_eq!((&*notice, &*title), (one, one));
        assert_eq!(line, "0 items in 0.4 seconds, 1 still open");
        let (notice, title, _) = say(2, &outcome(0, 0, &["a.txt", "b.txt"]));
        let two = "2 items will be deleted when they are closed";
        assert_eq!((&*notice, &*title), (two, two));
        let (notice, title, line) = say(10, &outcome(8, 1, &["a.txt"]));
        assert_eq!(
            notice,
            format!("Deleted 8 items permanently, skipped 1. {one}.")
        );
        assert_eq!(title, "Deleted 8 items permanently");
        assert_eq!(line, "8 items in 0.4 seconds, 1 skipped, 1 still open");
        // The folder it is in stays, and that is skipped.
        let (notice, ..) = say(1, &outcome(0, 1, &["a.txt"]));
        assert_eq!(notice, format!("Skipped 1 item. {one}."));
    }

    #[test]
    fn an_undo_that_cannot_undo_everything_says_so_before_and_after() {
        let words = words();
        let moved = about(JobKind::Move, 5, Some(r"P:\releases"));
        let copied = about(JobKind::Copy, 5, Some(r"P:\releases"));
        let recycled = about(JobKind::Recycle, 5, None);
        let say = |about: &About, direction: Direction, stays: u64| {
            let (outcome, about) = (
                Outcome {
                    undo: if stays > 0 {
                        Undoable::Partly
                    } else {
                        Undoable::Yes
                    },
                    not_undoable: stays,
                    ..done(5, 0)
                },
                About {
                    direction,
                    ..about.clone()
                },
            );
            notice(&about, "5 items", stays, &outcome, &words).expect("a sentence")
        };
        use Direction::{Forward, Redo, Undo};
        for (about, direction, stays, says) in [
            (&moved, Forward, 0, "Moved 5 items"),
            (
                &moved,
                Forward,
                1,
                "Moved 5 items. Undo won't bring back the file it replaced.",
            ),
            (
                &moved,
                Forward,
                3,
                "Moved 5 items. Undo won't bring back the 3 files it replaced.",
            ),
            (
                &moved,
                Undo,
                3,
                "Undid move of 5 items. The 3 files it replaced can't be brought back.",
            ),
            (
                &copied,
                Undo,
                3,
                "Undid copy of 5 items, except 3 that replaced other files",
            ),
            (&moved, Redo, 3, "Redid move of 5 items"),
            (
                &recycled,
                Forward,
                1,
                "Deleted 5 items. Undo won't bring back the one that was deleted permanently.",
            ),
            (
                &recycled,
                Undo,
                2,
                "Undid delete of 5 items, except 2 that were deleted permanently",
            ),
        ] {
            assert_eq!(say(about, direction, stays), says);
        }
    }

    #[test]
    fn what_was_replaced_is_said_also_when_nothing_can_be_undone() {
        let words = words();
        let gone = |not_undoable| Outcome {
            undo: Undoable::No,
            not_undoable,
            ..done(3, 0)
        };
        let copied = about(JobKind::Copy, 3, Some(r"P:\releases"));
        let mut uploaded = copied.clone();
        uploaded.to = Some(at("s3://bucket/in/"));
        let extracted = about(JobKind::Extract, 1, Some(r"P:\releases"));
        let recycled = about(JobKind::Recycle, 3, None);
        for (about, count, says) in [
            (
                &copied,
                1,
                "Copied 3 items. It replaced 1 file, which can't be brought back.",
            ),
            (
                &copied,
                3,
                "Copied 3 items. It replaced 3 files, which can't be brought back.",
            ),
            (&uploaded, 0, "Copied 3 items"),
            (
                &uploaded,
                2,
                "Copied 3 items. It replaced 2 files. Nothing in S3 can be undone.",
            ),
            (
                &extracted,
                3,
                "Extracted 3 items. It replaced 3 files, which can't be brought back.",
            ),
            (&recycled, 3, "Deleted 3 items permanently"),
        ] {
            let said = notice(about, "3 items", 0, &gone(count), &words);
            assert_eq!(said.as_deref(), Some(says));
        }

        // Also when it was stopped, or something else went wrong.
        let stopped = Outcome {
            cancelled: true,
            ..gone(2)
        };
        assert_eq!(
            notice(&copied, "3 items", 0, &stopped, &words).as_deref(),
            Some(
                "Stopped copying after 3 items. It replaced 2 files, which can't be brought back."
            )
        );
        let failed = Outcome {
            problems: vec![wrong(ProblemKind::InUse)],
            problem_count: 1,
            ..gone(2)
        };
        assert_eq!(
            notice(&copied, "3 items", 0, &failed, &words).as_deref(),
            Some(
                "“plan.docx” is open in another program. Close it and try again. It replaced 2 \
                 files, which can't be brought back."
            )
        );
        let line = finished(&copied, 0, Progress::default(), Some(&gone(2)), &words);
        assert_eq!(
            line,
            "3 items in 0.4 seconds, 2 replaced can't be brought back"
        );
    }

    #[test]
    fn a_step_that_can_never_be_undone_says_why() {
        let words = words();
        let says = |kind, direction, why| {
            let about = About {
                direction,
                ..about(kind, 0, None)
            };
            let outcome = Outcome {
                no_undo: Some(why),
                ..Outcome::default()
            };
            let title = title(&about, "3 items", &Phase::Finished, Some(&outcome));
            assert!(title.starts_with("Couldn't "), "{title}");
            notice(&about, "3 items", 0, &outcome, &words).expect("a sentence")
        };
        use Direction::{Redo, Undo};
        for (kind, direction, why, sentence) in [
            (
                JobKind::Copy,
                Undo,
                NoUndo::Replaced(1),
                "Can't undo the copy. The file it replaced is gone.",
            ),
            (
                JobKind::Extract,
                Undo,
                NoUndo::Replaced(12),
                "Can't undo the extract. The 12 files it replaced are gone.",
            ),
            (
                JobKind::Delete,
                Undo,
                NoUndo::Deleted,
                "Can't undo the delete. It was permanent.",
            ),
            (
                JobKind::Copy,
                Redo,
                NoUndo::Deleted,
                "Can't redo the copy. What it made was deleted permanently.",
            ),
            (
                JobKind::Rename,
                Undo,
                NoUndo::InS3,
                "Can't undo the rename. Nothing in S3 can be undone.",
            ),
            (
                JobKind::Move,
                Undo,
                NoUndo::NotFinished,
                "Can't undo the move. It isn't finished yet.",
            ),
        ] {
            assert_eq!(says(kind, direction, why), sentence);
        }
    }

    #[test]
    fn an_undo_that_does_not_work_says_why() {
        let words = words();
        let undo = |kind: JobKind| About {
            direction: Direction::Undo,
            ..about(kind, 1, None)
        };
        let say = |about: &About, problem: Problem| {
            let outcome = Outcome {
                problems: vec![problem],
                problem_count: 1,
                ..Outcome::default()
            };
            notice(about, "plan.docx", 0, &outcome, &words).expect("a sentence")
        };
        let mut away = wrong(ProblemKind::ConnectionLost);
        away.at = at(r"\\files01\releases\plan.docx");
        assert_eq!(
            say(&undo(JobKind::Move), away),
            r"Can't undo the move. Bex can't reach \\files01."
        );
        let mut emptied = wrong(ProblemKind::Changed);
        emptied.error = ErrorKind::NotFound.into();
        assert_eq!(
            say(&undo(JobKind::Recycle), emptied),
            "Can't undo the delete. “plan.docx” isn't in the Recycle Bin any more."
        );
        assert_eq!(
            say(&undo(JobKind::Copy), wrong(ProblemKind::Other)),
            "Can't undo the copy. Windows gives the error 0x80070570."
        );
        assert_eq!(
            problem(
                &wrong(ProblemKind::Other),
                &undo(JobKind::Copy),
                Progress::default(),
                &words
            ),
            "Couldn't undo the copy of “plan.docx”. Windows gives the error 0x80070570."
        );
    }

    #[test]
    fn what_has_no_recycle_bin_says_why() {
        let mut words = words();
        words.name_disk(&at(r"P:\"), "projects (P:)".into(), true);
        let gone = about(JobKind::Recycle, 2, None);
        let no_bin = |path: &str, too_large: bool| {
            let mut problem = wrong(ProblemKind::NoRecycleBin);
            problem.at = at(path);
            problem.error = Error::unsupported();
            if too_large {
                problem.error = Error::because(Reason::TooLarge);
            }
            problem
        };
        let ask =
            |about: &About, problems: &[Problem]| no_bin_question(about, problems.iter(), &words);
        assert_eq!(
            ask(
                &gone,
                &[no_bin(r"P:\a.txt", false), no_bin(r"\\nas\x\b.txt", false)]
            ),
            (
                "Delete 2 items permanently?".into(),
                "They're on a network drive, which has no Recycle Bin. You can't undo this.".into()
            )
        );
        assert_eq!(
            ask(&gone, &[no_bin(r"C:\a.iso", true)]),
            (
                "Delete “a.iso” permanently?".into(),
                "It's too large for the Recycle Bin. You can't undo this.".into()
            )
        );
        assert_eq!(
            ask(&gone, &[no_bin(r"C:\a", true), no_bin(r"E:\b", false)]).1,
            "The Recycle Bin can't take them. You can't undo this."
        );
        let undo = About {
            direction: Direction::Undo,
            ..about(JobKind::Copy, 1, None)
        };
        assert_eq!(
            ask(&undo, &[no_bin(r"P:\a.txt", false)]).1,
            "Undoing the copy removes it. It's on a network drive, which has no Recycle Bin. You can't undo this."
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
    fn a_first_guess_that_was_too_low_does_not_stay() {
        let mut left = TimeLeft::default();
        let mut said = |active: f64, seconds: f64| {
            let [active, seconds] = [active, seconds].map(Duration::from_secs_f64);
            left.update(active, Some(seconds));
            left.seconds
        };
        assert_eq!(said(2., 10.), Some(10));
        assert_eq!(said(3., 18.), Some(10), "it may be a slow moment");
        assert_eq!(said(4., 9.), Some(10), "it was one");
        assert_eq!(said(5., 18.), Some(10));
        assert_eq!(said(7.9, 16.), Some(10));
        assert_eq!(said(8.1, 16.), Some(20));
        // Nearly the same isn't worth a change.
        assert_eq!(said(9., 20.5), Some(20));
        assert_eq!(said(20., 20.5), Some(20));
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
        left.update(Duration::from_secs(9), None);
        assert_eq!(left.text(), None, "nothing arrives any more");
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
            from_this_job: false,
        };
        assert_eq!(
            ages(&conflict(entry(9, 1), entry(1, 1))),
            (Some("newer"), Some("older"))
        );
        assert_eq!(
            ages(&conflict(entry(1, 1), entry(1, 1))),
            (None, Some(LOOKS_THE_SAME))
        );
        let [before, place, after] = conflicts(3, &at(r"P:\releases"), JobKind::Copy, &words());
        assert_eq!(
            format!("{before}{place}{after}"),
            r"3 files in P:\releases have the same names as files you're copying."
        );
    }

    #[test]
    fn what_a_server_refuses() {
        let refused = |kind, item: &str, place: &str| Problem {
            at: at(item),
            to: Some(at(r"X:\handin\a.txt")),
            error: Error::new(ErrorKind::AccessDenied).at(&at(place)),
            on_server: true,
            ..wrong(kind)
        };
        let says = |problem_: &Problem| {
            problem(
                problem_,
                &about(JobKind::Copy, 2, None),
                Progress::default(),
                &words(),
            )
        };
        let kind = ProblemKind::NoPermission;
        assert_eq!(
            says(&refused(kind, r"C:\in\a.txt", r"X:\handin")),
            "You don't have permission to change “handin” on this server."
        );
        assert_eq!(
            says(&refused(kind, r"X:\a.txt", r"X:\a.txt")),
            "You don't have permission to open “a.txt” on this server."
        );
        let kind = ProblemKind::MayNotReplace;
        let one = refused(kind, r"C:\in\a.txt", r"X:\handin\a.txt");
        assert_eq!(
            says(&one),
            "You don't have permission to replace “a.txt” on this server."
        );
        let two = refused(kind, r"C:\in\b.txt", r"X:\handin\b.txt");
        assert_eq!(
            says(&one_lock([&one, &two].into_iter()).unwrap()),
            "You don't have permission to replace files in “handin” on this server."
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
        let place = |problems: &[Problem]| {
            let one = one_lock(problems.iter())?;
            one.error.location().map(Location::title)
        };
        let copies = [
            locked(r"C:\in\a.txt", r"C:\tools"),
            locked(r"D:\b.txt", r"C:\Tools"),
        ];
        let (one, two) = (locked(r"C:\etc\hosts", r"C:\etc\hosts"), r"C:\etc\networks");
        for (problems, says) in [
            (&copies[..], "tools"),
            (std::slice::from_ref(&one), "hosts"),
            (&[one.clone(), locked(two, two)], "etc"),
        ] {
            assert_eq!(place(problems).as_deref(), Some(says));
        }
        assert_eq!(place(&[one, copies[0].clone()]), None);
    }
}
