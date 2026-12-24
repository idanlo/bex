//! The subcommands, one file each.

mod find;
mod format;
mod list;
mod places;
mod scan;
mod sortcheck;
mod stat;
mod sys;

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
