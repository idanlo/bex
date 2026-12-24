//! `secret`: the Windows Credential Manager, where S3 keys go.

use std::io::{self, Read, Write};

use bex_platform::Secret;

use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "secret",
    usage: "list | get <key> [--show] | set <key> | delete <key>",
    about: "Bex's entries in Windows Credential Manager. set reads the secret from standard input, so that it is in \n\
            no command line.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let (out, secrets) = (&mut context.out, &context.services.secrets);
    let what = args.word("what to do")?;
    if what == "list" {
        args.done()?;
        for key in secrets.list()? {
            writeln!(out, "{key}")?;
        }
        return Ok(());
    }
    let show = args.flag("--show");
    let key = args.word("a key")?;
    args.done()?;
    match &*what {
        "get" => match secrets.get(&key)? {
            Some(secret) if show => writeln!(out, "{}", secret.reveal())?,
            Some(secret) => writeln!(out, "there, {} bytes", secret.reveal().len())?,
            None => writeln!(out, "none")?,
        },
        "set" => {
            let mut text = String::new();
            io::stdin()
                .read_to_string(&mut text)
                .map_err(bex_core::Error::from)?;
            secrets.set(&key, &Secret::new(text.trim_end_matches(['\r', '\n'])))?;
        }
        "delete" => secrets.delete(&key)?,
        other => return Err(Failure::Usage(format!("can't {other}"))),
    }
    Ok(())
}
