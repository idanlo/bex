//! `read`: a file, or a part of it, wherever it is.

use std::io::Write;

use bex_core::location::Location;

use super::extract;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "read",
    usage: "<file> [--from N] [--length N] [--password TEXT]",
    about: "Writes a file to the output through its backend, also one inside an archive.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let from = args.option("--from")?.unwrap_or(0u64);
    let length = args.option("--length")?.unwrap_or(u64::MAX);
    let password = extract::password(&mut args)?;
    let place = args.place()?;
    args.done()?;
    if let Location::Archive { file, .. } = &place
        && password.is_some()
    {
        let archives = &context.archives;
        archives.set_password(&context.backends, file, password)?;
    }
    let range = from..from.saturating_add(length);
    let range = (range != (0..u64::MAX)).then_some(range);
    let backend = context.backends.for_location(&place)?;
    let mut content = backend.open_read(&place, range)?;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match content.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => context.out.write_all(&buffer[..n])?,
            Err(e) => return Err(Failure::Error(e.into())),
        }
    }
}
