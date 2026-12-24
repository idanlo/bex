//! `tidy`: what Bex does a moment after it has started.

use bex_settings::DataFolder;

use crate::Command;

pub const COMMAND: Command = Command {
    name: "tidy",
    usage: "",
    about: "Deletes the unfinished files of commands that were ended by force, as the next start of Bex does. Only those\n\
            that they had written down, and that nobody has changed since.",
    run: |_, args| {
        args.done()?;
        bex_platform::unfinished::tidy(&DataFolder::open().path().join("unfinished"));
        Ok(())
    },
};
