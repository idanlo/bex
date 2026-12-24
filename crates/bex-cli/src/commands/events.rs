//! `events`: what Windows announces, as it comes.

use std::{
    io::Write,
    sync::{Arc, mpsc::channel},
    time::{Duration, Instant},
};

use bex_platform::{Changed, Rgb, process};

use super::memory;
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "events",
    usage: "[--seconds N]",
    about: "Prints changes of the clipboard, drives, network, file types and look of Windows while they happen.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let seconds = args.option("--seconds")?.unwrap_or(30.0);
    args.done()?;
    let (out, services) = (&mut context.out, &context.services);
    let (tx, rx) = channel();
    let tell = |what: &'static str| -> Changed {
        let tx = tx.clone();
        Arc::new(move || _ = tx.send(what))
    };
    let start = Instant::now();
    let registrations = (
        services.clipboard.on_change(tell("clipboard"))?,
        services.places.on_drives_changed(tell("drives"))?,
        services.places.on_network_changed(tell("network"))?,
        services.system.on_change(tell("look"))?,
        services.shell.on_types_changed(tell("types"))?,
    );
    let took = start.elapsed();
    writeln!(out, "listening ({:.3} ms to register)", super::ms(took))?;
    out.flush()?;
    let end = start + Duration::from_secs_f64(seconds);
    let before = process::cpu_time();
    let mut seen = 0;
    while let Ok(what) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        seen += 1;
        write!(out, "{:7.3} s  {what}", start.elapsed().as_secs_f64())?;
        match what {
            "clipboard" => write!(
                out,
                ": has files {}, has text {}",
                services.clipboard.has_files(),
                services.clipboard.has_text()
            )?,
            "drives" => {
                for drive in services.places.drives() {
                    write!(out, " {}", drive.root)?;
                }
            }
            "look" => {
                let look = services.system.look();
                let Rgb(r, g, b) = look.accent.base;
                write!(
                    out,
                    ": dark {}, accent #{r:02X}{g:02X}{b:02X}, contrast {}, animations {}, transparency {}, \
                     Mica: {}, \
                     text {}, energy saver {}",
                    look.dark,
                    look.contrast.is_some(),
                    look.animations,
                    look.transparency,
                    look.no_mica.unwrap_or("drawn"),
                    look.text_scale,
                    services.system.battery_saver()
                )?;
            }
            _ => {}
        }
        writeln!(out)?;
        out.flush()?;
    }
    let start = Instant::now();
    drop(registrations);
    let cpu = process::cpu_time()
        .zip(before)
        .map(|(now, then)| now - then);
    writeln!(
        out,
        "{seen} changes, {:.1} ms of CPU, {}, {:.3} ms to stop",
        super::ms(cpu.unwrap_or_default()),
        memory(),
        super::ms(start.elapsed())
    )?;
    Ok(())
}
