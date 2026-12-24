//! `sys`: how the system looks, and this process.

use std::{io::Write, time::Instant};

use bex_platform::{Rgb, process};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "sys",
    usage: "",
    about: "Prints accent colour, light or dark, contrast theme, reduced motion, energy saver, and data folder.",
    run,
};

fn run(context: &mut Context, args: Args) -> Result<(), Failure> {
    args.done()?;
    let (out, system) = (&mut context.out, &context.services.system);
    let age = process::age();
    let start = Instant::now();
    let look = system.look();
    let (first, start) = (start.elapsed(), Instant::now());
    system.look();
    let second = start.elapsed();
    let hex = |Rgb(r, g, b): Rgb| format!("#{r:02X}{g:02X}{b:02X}");
    let a = look.accent;
    writeln!(
        out,
        "theme         {}",
        if look.dark { "dark" } else { "light" }
    )?;
    writeln!(out, "accent        {}", hex(a.base))?;
    writeln!(
        out,
        "  darker      {} {} {}",
        hex(a.dark1),
        hex(a.dark2),
        hex(a.dark3)
    )?;
    writeln!(
        out,
        "  lighter     {} {} {}",
        hex(a.light1),
        hex(a.light2),
        hex(a.light3)
    )?;
    match look.contrast {
        Some(c) => writeln!(
            out,
            "contrast      on: text {} on {}, selection {}",
            hex(c.text),
            hex(c.window),
            hex(c.selection)
        )?,
        None => writeln!(out, "contrast      off")?,
    }
    writeln!(out, "animations    {}", look.animations)?;
    writeln!(out, "transparency  {}", look.transparency)?;
    writeln!(out, "Mica          {}", look.no_mica.unwrap_or("drawn"))?;
    writeln!(out, "text scale    {}", look.text_scale)?;
    writeln!(out, "caret blink   {:?}", look.caret_blink)?;
    writeln!(out, "energy saver  {}", system.battery_saver())?;
    writeln!(
        out,
        "asking took   {:.3} ms, then {:.3} ms",
        ms(first),
        ms(second)
    )?;
    let age = age.map_or("-".into(), |age| format!("{:.1} ms", ms(age)));
    writeln!(
        out,
        "process       {age} old when this command began, {}",
        memory()
    )?;
    writeln!(
        out,
        "data folder   {}",
        bex_settings::DataFolder::open().path().display()
    )?;
    Ok(())
}
