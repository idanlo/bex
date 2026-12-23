//! `open` and `props`: what can show a window.

use std::{io::Write, time::Duration};

use bex_platform::{NewContent, OpenAs, Owner};

use super::{
    icon::{answer, local},
    ms,
};
use crate::{Args, Command, Context, Failure};

pub const OPEN: Command = Command {
    name: "open",
    usage: "<file> [--admin | --choose | --with NAME | --reveal | --target]  [--wait SECONDS]",
    about: "Opens a file as a double click does, as administrator, with a program that is chosen in a dialog or named here,\n\
            or shows it in Explorer. --target only prints where a shortcut leads.",
    run: open,
};

pub const PROPS: Command = Command {
    name: "props",
    usage: "<item>... [--wait SECONDS]",
    about: "Shows Windows' Properties window for items of one folder. It closes when this command ends, after 20 seconds or\n\
            as long as --wait says.",
    run: props,
};

pub const NEW_ITEMS: Command = Command {
    name: "newitems",
    usage: "",
    about: "Prints what the \"New\" menu offers.",
    run: new_items,
};

pub const EVENTS: Command = Command {
    name: "events",
    usage: "[--wait SECONDS]",
    about: "Prints when file types or drives change, for 20 seconds or as long as --wait says.",
    run: events,
};

fn open(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let wait = args.option::<u64>("--wait")?;
    let (admin, choose) = (args.flag("--admin"), args.flag("--choose"));
    let (reveal, target) = (args.flag("--reveal"), args.flag("--target"));
    let with = args.option::<String>("--with")?;
    let path = local(&args.place()?)?;
    args.done()?;
    let (shell, out) = (&context.services.shell, &mut context.out);
    if target {
        let (target, took) = answer(|reply| shell.shortcut_target(path, reply));
        writeln!(out, "{}  ({:.2} ms)", target?.display(), ms(took))?;
        return Ok(());
    }
    let how = if admin {
        OpenAs::Administrator
    } else if choose {
        OpenAs::Choose
    } else if let Some(name) = with {
        let extension = path.file_name().map_or(String::new(), |n| {
            String::from_utf8_lossy(n.extension()).to_lowercase()
        });
        let apps = answer(|reply| shell.apps_for(extension.into(), reply)).0?;
        let names: Vec<_> = apps.iter().map(|app| app.name.clone()).collect();
        let app = apps.into_iter().find(|app| app.name == name);
        OpenAs::With(app.ok_or_else(|| Failure::Usage(format!("--with is one of {names:?}")))?)
    } else {
        OpenAs::Default
    };
    let (result, took) = if reveal {
        answer(|reply| shell.reveal_in_explorer(path, reply))
    } else {
        answer(|reply| shell.open(Owner::NONE, path, how, reply))
    };
    writeln!(out, "{result:?} after {:.0} ms", ms(took))?;
    out.flush()?;
    std::thread::sleep(Duration::from_secs(wait.unwrap_or(0)));
    Ok(result?)
}

fn props(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let wait = args.option::<u64>("--wait")?.unwrap_or(20);
    let mut paths = Vec::new();
    while let Some(place) = args.next_place()? {
        paths.push(local(&place)?);
    }
    args.done()?;
    let shell = &context.services.shell;
    let (result, took) = answer(|reply| shell.properties(Owner::NONE, paths, reply));
    writeln!(context.out, "{result:?} after {:.0} ms", ms(took))?;
    context.out.flush()?;
    result?;
    std::thread::sleep(Duration::from_secs(wait));
    Ok(())
}

fn new_items(context: &mut Context, args: Args) -> Result<(), Failure> {
    args.done()?;
    let shell = &context.services.shell;
    let (items, first) = answer(|reply| shell.new_items(reply));
    let (_, again) = answer(|reply| shell.new_items(reply));
    let out = &mut context.out;
    for item in items? {
        let content = match item.content {
            NewContent::Empty => "empty".into(),
            NewContent::Bytes(bytes) => format!("{} bytes", bytes.len()),
            NewContent::CopyOf(path) => format!("a copy of {}", path.display()),
        };
        writeln!(
            out,
            ".{:10} {:32} {:36} {content}",
            item.extension, item.type_name, item.file_name
        )?;
    }
    writeln!(
        out,
        "read in {:.1} ms, again {:.3} ms",
        ms(first),
        ms(again)
    )?;
    Ok(())
}

fn events(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let wait = args.option::<u64>("--wait")?.unwrap_or(20);
    args.done()?;
    let start = std::time::Instant::now();
    let say = move |what: &'static str| -> bex_platform::Changed {
        std::sync::Arc::new(move || println!("{:8.0} ms  {what}", ms(start.elapsed())))
    };
    let _types = context.services.shell.on_types_changed(say("types"))?;
    let _drives = context.services.places.on_drives_changed(say("drives"))?;
    std::thread::sleep(Duration::from_secs(wait));
    Ok(())
}
