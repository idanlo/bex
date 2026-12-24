//! The subcommands, one file each.

mod clip;
mod drag;
mod events;
mod extract;
mod files;
mod find;
mod format;
mod icon;
mod list;
mod ls;
mod menu;
mod open;
mod places;
mod preview;
mod preview_doc;
mod preview_hold;
mod preview_pptx;
mod read;
mod s3;
mod scan;
mod secret;
mod sortcheck;
mod stat;
mod sys;
mod term;
mod thumb;
mod tidy;
mod typename;
mod watch;
mod zip;

use crate::Command;

/// All commands, in the order of the help.
pub const COMMANDS: &[Command] = &[
    list::COMMAND,
    stat::COMMAND,
    places::COMMAND,
    scan::COMMAND,
    scan::TREEMAP,
    find::COMMAND,
    sortcheck::COMMAND,
    format::COMMAND,
    sys::COMMAND,
    tidy::COMMAND,
    icon::COMMAND,
    thumb::COMMAND,
    typename::COMMAND,
    menu::COMMAND,
    open::OPEN,
    open::PROPS,
    open::NEW_ITEMS,
    watch::COMMAND,
    events::COMMAND,
    clip::COMMAND,
    drag::COMMAND,
    secret::COMMAND,
    files::COPY,
    files::MOVE,
    files::DELETE,
    files::RENAME,
    files::MKDIR,
    files::NEWFILE,
    files::UNDO,
    files::REDO,
    ls::COMMAND,
    read::COMMAND,
    extract::COMMAND,
    zip::COMMAND,
    s3::COMMAND,
    preview::COMMAND,
    preview_hold::COMMAND,
    preview_doc::COMMAND,
    preview_pptx::COMMAND,
    term::COMMAND,
];

/// Milliseconds with one decimal more than anyone needs.
fn ms(time: std::time::Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// What this process uses now, and the most it ever used.
fn memory() -> String {
    bex_platform::process::memory().map_or("-".into(), |m| {
        let mb = |bytes: u64| bytes as f64 / f64::from(1 << 20);
        format!(
            "working set {:.1} MB, peak {:.1} MB",
            mb(m.working_set),
            mb(m.peak_working_set)
        )
    })
}
