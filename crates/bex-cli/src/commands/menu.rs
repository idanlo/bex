//! `menu`: the native context menu, "Show more options".

use std::{
    io::{self, Write},
    time::Duration,
};

use bex_platform::{MenuItem, MenuTarget};

use super::{
    icon::{answer, local},
    ms,
};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "menu",
    usage: "<item>... | --background <folder>  [--extended] [--show X,Y [--prepare MS]]",
    about: "Prints what the native context menu of these items holds, without doing any of it. --background is for the\n\
            empty space in a folder, --extended for Shift + right click. --show opens the menu at a point of the screen\n\
            and does what is chosen there, except for commands that Bex has itself. --prepare builds it that long before.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let extended = args.flag("--extended");
    let show = args.option::<String>("--show")?;
    let prepare = args.option::<u64>("--prepare")?;
    let background = args.flag("--background");
    let mut paths = Vec::new();
    while let Some(place) = args.next_place()? {
        paths.push(local(&place)?);
    }
    args.done()?;
    let target = match paths.pop() {
        None => return Err(Failure::Usage("no items were given".into())),
        Some(folder) if background => MenuTarget::Background(folder),
        Some(last) => {
            paths.push(last);
            MenuTarget::Items(paths)
        }
    };
    let (shell, out) = (&context.services.shell, &mut context.out);
    if let Some(point) = show {
        let point = point
            .split_once(',')
            .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)));
        let (x, y) = point.ok_or_else(|| Failure::Usage("--show needs X,Y".into()))?;
        bex_platform::process::allow_to_front();
        if let Some(before) = prepare {
            shell.prepare_menu(target.clone());
            std::thread::sleep(Duration::from_millis(before));
        }
        let (choice, took) = answer(|reply| shell.show_menu(target, x, y, extended, reply));
        writeln!(out, "{:?} after {:.0} ms", choice?, ms(took))?;
        return Ok(());
    }
    let ask = || answer(|reply| shell.menu_items(target.clone(), extended, reply));
    let (items, first) = ask();
    let (_, again) = ask();
    print(out, &items?, 0)?;
    writeln!(
        out,
        "built and read in {:.0} ms, again {:.0} ms",
        ms(first),
        ms(again)
    )?;
    Ok(())
}

fn print(out: &mut impl Write, items: &[MenuItem], depth: usize) -> io::Result<()> {
    for item in items {
        let indent = "    ".repeat(depth);
        if item.text.is_empty() && item.items.is_empty() {
            writeln!(out, "{indent}----")?;
            continue;
        }
        let state = if item.enabled { "" } else { " (disabled)" };
        let verb = item
            .verb
            .as_ref()
            .map_or(String::new(), |verb| format!("  [{verb}]"));
        writeln!(
            out,
            "{indent}{}{state}{verb}",
            item.text.replace('\t', "  ")
        )?;
        print(out, &item.items, depth + 1)?;
    }
    Ok(())
}
