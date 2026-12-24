//! `typename`: what Windows calls types of files, and which programs open them.

use std::{io::Write, sync::Arc};

use bex_core::location::Location;

use super::{
    icon::{answer, entries},
    ms,
};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "typename",
    usage: "--ext pdf,docx | --in <folder>  [--apps]",
    about: "Prints what Windows calls files with these extensions, or with all extensions in a folder. --apps adds the\n\
            program that opens them and the others that are recommended.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let apps = args.flag("--apps");
    let mut extensions: Vec<Arc<str>> = Vec::new();
    if let Some(list) = args.option::<String>("--ext")? {
        extensions.extend(list.split(',').map(Arc::from));
    }
    if let Some(folder) = args.option::<String>("--in")? {
        let folder = Location::parse(&folder)
            .map_err(|_| Failure::Usage(format!("{folder:?} is not a folder")))?;
        let files = entries(context, &folder)?;
        let files = files.iter().filter(|entry| !entry.kind.is_container());
        let extension = |name: &bex_core::Name| -> Arc<str> {
            let extension = String::from_utf8_lossy(name.as_ref().extension());
            extension.to_lowercase().into()
        };
        extensions.extend(files.map(|entry| extension(&entry.name)));
    }
    args.done()?;
    extensions.sort();
    extensions.dedup();
    let (shell, out) = (&context.services.shell, &mut context.out);
    let count = extensions.len();
    let (names, first) = answer(|reply| shell.type_names(extensions.clone(), reply));
    let (_, again) = answer(|reply| shell.type_names(extensions, reply));
    for (extension, name) in names? {
        write!(out, "{extension:12}  {name}")?;
        if apps {
            let (default, quick) = answer(|reply| shell.default_app(extension.clone(), reply));
            let (all, slow) = answer(|reply| shell.apps_for(extension, reply));
            let all: Vec<String> = all
                .unwrap_or_default()
                .into_iter()
                .map(|a| a.name)
                .collect();
            let default = default?.unwrap_or("-".into());
            write!(
                out,
                "  opens with {default} ({:.2} ms), recommended {all:?} ({:.2} ms)",
                ms(quick),
                ms(slow)
            )?;
        }
        writeln!(out)?;
    }
    writeln!(
        out,
        "{count} types: {:.2} ms, again {:.3} ms",
        ms(first),
        ms(again)
    )?;
    Ok(())
}
