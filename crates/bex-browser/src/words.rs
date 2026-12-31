//! What Bex says about operations (ux-spec.md, section 13).

use bex_core::{Entry, Error, Location, entry::Kind};
use bex_ops::{About, Direction, JobKind, Outcome, Phase, Problem, ProblemKind, Status};
use bex_platform::Format;
use gpui::SharedString;

use crate::objects::{Counted, Objects};

/// "1 item", "12 items".
pub(crate) fn items(count: u64) -> String {
    match count {
        1 => "1 item".into(),
        count => format!("{} items", bex_core_grouped(count)),
    }
}

/// "1 object", "1,204 objects".
pub(crate) fn objects(count: u64, format: &dyn Format) -> String {
    match count {
        1 => "1 object".into(),
        count => format!("{} objects", format.number(count)),
    }
}

/// 1914 as "1,914".
fn bex_core_grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Of a file or folder, in the quotes that names have in sentences.
fn quoted(at: &Location) -> String {
    format!("“{}”", at.title())
}

/// What a job did, for the status bar. `None` for what shows by itself: a new name, a new folder.
pub(crate) fn done(about: &About, outcome: &Outcome) -> Option<SharedString> {
    let how_many = items(outcome.items.max(1));
    if about.direction != Direction::Forward {
        if outcome.items == 0 {
            return None;
        }
        let what = verb(about.kind);
        return Some(match about.direction {
            Direction::Undo => format!("Undid the {what}").into(),
            _ => format!("Redid the {what}").into(),
        });
    }
    if outcome.cancelled {
        return Some(match outcome.items {
            0 => "Cancelled".into(),
            done => format!("Stopped after {}", items(done)).into(),
        });
    }
    if outcome.items == 0 {
        return None;
    }
    let did = match about.kind {
        JobKind::Copy => "Copied",
        JobKind::Move => "Moved",
        // One word for both: the question before the second kind has said the rest.
        JobKind::Recycle | JobKind::Delete => "Deleted",
        JobKind::Extract => "Extracted",
        JobKind::Compress => "Compressed",
        JobKind::Rename | JobKind::NewFolder | JobKind::NewFile => return None,
    };
    if outcome.problem_count > 0 {
        let all = outcome.items + outcome.problem_count as u64;
        let did = did.to_lowercase();
        return Some(format!("{} of {} {did}", outcome.items, items(all)).into());
    }
    Some(format!("{did} {how_many}").into())
}

/// The word for what a job does: "Undo move".
pub(crate) fn verb(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Copy => "copy",
        JobKind::Move => "move",
        JobKind::Recycle | JobKind::Delete => "delete",
        JobKind::Rename => "rename",
        JobKind::NewFolder => "new folder",
        JobKind::NewFile => "new file",
        JobKind::Extract => "extract",
        JobKind::Compress => "compress",
    }
}

/// What a job is doing, for the status bar.
pub(crate) fn running(about: &About, status: &Status) -> SharedString {
    match &status.phase {
        Phase::NeedsAnswer => return "Waiting for your choice".into(),
        Phase::Waiting { at, .. } => {
            return format!("Waiting for another operation on {}", at.title()).into();
        }
        Phase::Stopping => return "Stopping…".into(),
        _ => {}
    }
    let doing = match about.kind {
        JobKind::Copy => "Copying",
        JobKind::Move => "Moving",
        JobKind::Recycle | JobKind::Delete => "Deleting",
        JobKind::Rename => "Renaming",
        JobKind::NewFolder | JobKind::NewFile => "Creating",
        JobKind::Extract => "Extracting",
        JobKind::Compress => "Compressing",
    };
    let doing = match about.direction {
        Direction::Forward => doing,
        Direction::Undo => "Undoing",
        Direction::Redo => "Redoing",
    };
    let what = match (&about.first, about.items) {
        (Some(first), 1) => first.title(),
        (_, 0) => items(status.progress.items_total),
        (_, count) => items(count as u64),
    };
    let percent = status
        .fraction
        .map(|fraction| format!(", {}%", (fraction * 100.) as u32))
        .unwrap_or_default();
    format!("{doing} {what}{percent}").into()
}

/// Why something can't go to the Recycle Bin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoBin {
    /// On a share or a network drive.
    Network,
    /// On a stick, for example.
    Drive,
    S3,
}

/// What the question before deleting for good says below its title.
pub(crate) fn cannot_undo_delete(why: Option<NoBin>, count: usize) -> String {
    let they = if count == 1 { "It's" } else { "They're" };
    match why {
        None => "You can't undo this.".into(),
        Some(NoBin::Network) => {
            format!("{they} on a network drive, which has no Recycle Bin. You can't undo this.")
        }
        Some(NoBin::Drive) => {
            format!("{they} on a drive that has no Recycle Bin. You can't undo this.")
        }
        Some(NoBin::S3) => "S3 has no Recycle Bin. You can't undo this.".into(),
    }
}

/// The question before deleting something in S3. `size` is known when no folder is among it.
pub(crate) fn delete_objects_question(
    first: &Entry,
    count: usize,
    size: Option<String>,
    bucket: &str,
    format: &dyn Format,
) -> String {
    let what = match (count, size) {
        (1, _) => format!("“{}”", first.name.display()),
        (count, Some(size)) => format!("{} ({size})", objects(count as u64, format)),
        (count, None) => items(count as u64),
    };
    format!("Delete {what} from {bucket}?")
}

/// How much that is, below the question.
pub(crate) fn deletes_objects(counted: Counted, format: &dyn Format) -> String {
    match counted {
        Counted::All(Objects { count: 0, .. }) => "There are no objects in it.".into(),
        Counted::All(all) => {
            let size = format.size(all.bytes);
            format!("Deletes {} ({size}).", objects(all.count, format))
        }
        _ => "Bex couldn't count what is in it.".into(),
    }
}

/// What it takes to give a folder in S3 another name.
pub(crate) fn renames_objects(counted: Counted, format: &dyn Format) -> String {
    match counted {
        Counted::All(all) => format!(
            "S3 will copy {} ({}) and delete the originals.",
            objects(all.count, format),
            format.size(all.bytes)
        ),
        _ => "S3 will copy everything in it and delete the originals. Bex couldn't count how much \
             that is."
            .into(),
    }
}

/// What the status bar says after something in S3 was opened.
pub(crate) fn opened_copy(name: &str) -> SharedString {
    format!("Opened a read-only copy of “{name}”. Changes to it don't go to S3.").into()
}

/// What the status bar says while files are extracted for a drag.
pub(crate) fn getting_ready(first: &str, count: usize) -> SharedString {
    match count {
        1 => format!("Getting “{first}” ready to drag\u{2026}"),
        count => format!("Getting {} ready to drag\u{2026}", items(count as u64)),
    }
    .into()
}

/// The question before deleting, and its button.
pub(crate) fn delete_question(
    first: &Entry,
    count: usize,
    size: Option<String>,
    permanently: bool,
) -> (String, &'static str) {
    let what = if count == 1 {
        format!("“{}”", first.name.display())
    } else {
        let size = size.map(|size| format!(" ({size})")).unwrap_or_default();
        format!("{}{size}", items(count as u64))
    };
    if permanently {
        (format!("Delete {what} permanently?"), "Delete permanently")
    } else {
        recycle_question(&first.name.display(), count)
    }
}

/// `name` is that of the only one.
pub(crate) fn recycle_question(name: &str, count: usize) -> (String, &'static str) {
    let what = match count {
        1 => format!("“{name}”"),
        count => items(count as u64),
    };
    (
        format!("Move {what} to the Recycle Bin?"),
        "Move to Recycle Bin",
    )
}

/// What went wrong with one item.
pub(crate) fn problem(about: &About, problem: &Problem) -> String {
    let name = quoted(&problem.at);
    if problem.emptied {
        return format!(
            "Everything in {name} was deleted. The empty folder itself is still there, because Windows couldn't delete it."
        );
    }
    match problem.kind {
        ProblemKind::WholeDrive => format!(
            "{name} is a whole drive or shared folder. Bex never deletes, moves or renames one."
        ),
        ProblemKind::InUse => match problem.used_by.first() {
            Some(program) => format!("{name} is open in {program}. Close it and try again."),
            None => format!("{name} is open in another program. Close it and try again."),
        },
        ProblemKind::BeingDeleted => {
            let what = quoted(problem.error.location().unwrap_or(&problem.at));
            format!("{what} is being deleted and can't be used any more.")
        }
        ProblemKind::NoPermission if problem.can_elevate => {
            format!("You need administrator permission to change {name}.")
        }
        ProblemKind::NoPermission if problem.on_server => {
            let place = quoted(problem.error.location().unwrap_or(&problem.at));
            format!("You don't have permission to change {place} on this server.")
        }
        ProblemKind::NoPermission => format!("You don't have permission to change {name}."),
        ProblemKind::MayNotReplace => {
            let place = quoted(problem.to.as_ref().unwrap_or(&problem.at));
            format!("You don't have permission to replace {place} on this server.")
        }
        ProblemKind::ReadOnly => format!("{name} is read-only."),
        ProblemKind::DiskFull => {
            let place = about.to.as_ref().map(drive_of).unwrap_or_default();
            format!("{place} is full. Free some space and try again.")
        }
        ProblemKind::ConnectionLost => {
            let place = drive_of(&problem.at);
            format!("Lost the connection to {place}.")
        }
        ProblemKind::SignIn => "The server doesn't accept the sign-in.".into(),
        ProblemKind::TooLarge => {
            let place = about.to.as_ref().map(drive_of).unwrap_or_default();
            format!("{name} is too large for {place}. Files on FAT32 drives can be up to 4 GB.")
        }
        ProblemKind::SourceGone => format!("{name} was moved or deleted."),
        ProblemKind::BadName => format!("{name} isn't a name Windows allows."),
        ProblemKind::NameTaken => format!("There's already a file named {name} here."),
        ProblemKind::FolderAndFile => {
            format!(
                "There's a file and a folder with the name {name}. Bex can't replace one with the other."
            )
        }
        ProblemKind::IntoItself => format!("{name} can't be put inside itself."),
        ProblemKind::NoRecycleBin => match problem.at.local() {
            Some(path) if path.is_unc() => format!(
                "{name} is on a network drive, which has no Recycle Bin. Delete it permanently?"
            ),
            _ => format!("{name} can't go to the Recycle Bin. Delete it permanently?"),
        },
        ProblemKind::Link => format!("{name} is a link, which can't be stored there."),
        ProblemKind::LosesData => {
            let place = about.to.as_ref().map(drive_of).unwrap_or_default();
            format!(
                "{name} has additional data that {place} can't hold. If you move it there, that data is lost."
            )
        }
        ProblemKind::Changed => format!("{name} has changed since."),
        ProblemKind::Other => {
            let failed = match about.kind {
                JobKind::Copy => "copy",
                JobKind::Move => "move",
                JobKind::Recycle | JobKind::Delete => "delete",
                JobKind::Rename => "rename",
                JobKind::NewFolder | JobKind::NewFile => "create",
                JobKind::Extract => "extract",
                JobKind::Compress => "compress",
            };
            match system(&problem.error) {
                Some(text) => format!("Couldn't {failed} {name}. Windows says: {text}"),
                None => format!("Couldn't {failed} {name}."),
            }
        }
    }
}

/// What the system says about an error, with its code last: "The parameter is incorrect. (0x80070057)".
pub(crate) fn system(error: &Error) -> Option<String> {
    let text = error.text().map(str::trim).filter(|text| !text.is_empty());
    let code = error.code().map(|code| match code {
        // As Explorer writes them, and as they are found on the web.
        0..=0xFFFF => format!("0x{:08X}", 0x8007_0000 | code),
        code => format!("0x{code:08X}"),
    });
    match (text, code) {
        (Some(text), Some(code)) => Some(format!("{text} ({code})")),
        (Some(text), None) => Some(text.to_owned()),
        (None, Some(code)) => Some(format!("Error {code}")),
        (None, None) => None,
    }
}

fn drive_of(at: &Location) -> String {
    match at.local() {
        Some(path) => path.root().display().trim_end_matches('\\').to_owned(),
        None => at.title(),
    }
}

/// What nobody could be asked about, after a job is over: a title and the details.
pub(crate) fn problems(about: &About, outcome: &Outcome) -> (String, String) {
    let first = outcome.problems.first();
    let text = first.map(|p| problem(about, p)).unwrap_or_default();
    let text = match outcome.problem_count {
        0 | 1 => text,
        count => format!("{text}\nThe same goes for {}.", items(count as u64 - 1)),
    };
    let title = match about.direction {
        Direction::Undo => format!("Can't undo the {}", verb(about.kind)),
        Direction::Redo => format!("Can't redo the {}", verb(about.kind)),
        Direction::Forward => match first {
            Some(first) if about.kind == JobKind::Extract && outcome.items > 0 => {
                _ = first;
                format!(
                    "{} could not be extracted",
                    items(outcome.problem_count as u64)
                )
            }
            _ => format!("Couldn't {} everything", verb(about.kind)),
        },
    };
    (title, text)
}

/// A file or folder that can't have the name that was typed.
pub(crate) fn name_taken(name: &str, kind: Kind) -> SharedString {
    let what = if kind.is_container() {
        "folder"
    } else {
        "file"
    };
    format!("There's already a {what} named “{name}” here.").into()
}
