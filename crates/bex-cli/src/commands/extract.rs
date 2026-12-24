//! `extract`: an archive into a folder, as the window does it.

use std::{
    io::Write,
    sync::{
        Arc,
        mpsc::{RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use bex_archive::{
    Answers, Encoding, ExtractOptions, Layout, Problem, Resolution, Why, ZonePolicy,
};
use bex_core::{job::JobCtl, location::Location};
use bex_platform::Secret;

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "extract",
    usage: "<archive> <folder> [--here] [--only PATH] [--encoding CODEPAGE] [--password TEXT] \
            [--zone none|risky|all] [--conflicts replace|skip|both] [--large] [--threads N] [--time] [--progress] \
            [--pause-at PERCENT] [--cancel-at PERCENT]",
    about: "Extracts into a folder with the archive's name, or with --here straight into the folder. --only takes one\n\
            file or folder. A name that is taken stops it unless --conflicts says what to do; --large allows what\n\
            looks like a zip bomb. --time prints how long it took. --pause-at waits a second there, and --cancel-at\n\
            cancels. The mark of an archive from the internet goes to every file, or with --zone risky not to\n\
            pictures, sound, video and plain text.",
    run,
};

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let only = args.option::<String>("--only")?;
    let options = ExtractOptions {
        layout: if args.flag("--here") {
            Layout::Here
        } else {
            Layout::Folder
        },
        only: only
            .iter()
            .map(|path| path.replace('\\', "/").into())
            .collect(),
        encoding: encoding(&mut args)?,
        password: None,
        zone: match args.option::<String>("--zone")?.as_deref() {
            None => ZonePolicy::default(),
            Some("none") => ZonePolicy::None,
            Some("risky") => ZonePolicy::Risky,
            Some("all") => ZonePolicy::All,
            Some(other) => return Err(Failure::Usage(format!("no such zone policy: {other}"))),
        },
        threads: args.option("--threads")?,
    };
    let answers = Answers {
        password: password(&mut args)?,
        conflicts: match args.option::<String>("--conflicts")?.as_deref() {
            None => None,
            Some("replace") => Some(Resolution::Replace),
            Some("skip") => Some(Resolution::Skip),
            Some("both") => Some(Resolution::KeepBoth),
            Some(other) => return Err(Failure::Usage(format!("can't {other} on conflicts"))),
        },
        large: args.flag("--large"),
    };
    let time = args.flag("--time");
    let watch = Watch {
        progress: args.flag("--progress"),
        pause: args.option("--pause-at")?,
        cancel: args.option("--cancel-at")?,
    };
    let archive = args.place()?;
    let Location::Local(dest) = args.place()? else {
        return Err(Failure::Usage("can only extract to a disk".into()));
    };
    args.done()?;

    let start = Instant::now();
    let done = watch.over(|ctl| {
        let archives = &context.archives;
        archives.extract(&context.backends, &archive, &dest, &options, &answers, ctl)
    });
    let took = start.elapsed();
    let out = &mut context.out;
    if time {
        writeln!(out, "time: {:.0} ms, {}", ms(took), memory())?;
    }
    let done = done?;
    writeln!(
        out,
        "{} of {} files, {} bytes",
        done.files, done.wanted, done.bytes
    )?;
    if let Some(encoding) = done.encoding {
        writeln!(out, "names read as code page {}", encoding.code_page())?;
    }
    for path in &done.created {
        writeln!(out, "new       {path}")?;
    }
    for path in &done.replaced {
        writeln!(out, "replaced  {path}")?;
    }
    problems(out, &done.problems, done.more_problems)?;
    Ok(())
}

/// `--encoding`.
pub fn encoding(args: &mut Args) -> Result<Option<Encoding>, Failure> {
    let Some(number) = args.option("--encoding")? else {
        return Ok(None);
    };
    let known = Encoding::from_code_page(number);
    known
        .map(Some)
        .ok_or_else(|| Failure::Usage(format!("don't know code page {number}")))
}

/// `--password`.
pub fn password(args: &mut Args) -> Result<Option<Secret>, Failure> {
    Ok(args.option::<String>("--password")?.map(Secret::new))
}

/// What is missing.
pub fn problems(out: &mut impl Write, problems: &[Problem], more: u64) -> std::io::Result<()> {
    for problem in problems {
        let path = problem.path.escape_debug();
        match &problem.why {
            Why::Outside => writeln!(out, "left out  {path}: leads out of the archive")?,
            Why::Link => writeln!(out, "left out  {path}: a link")?,
            Why::Failed(e) => writeln!(out, "failed    {path}: {e}")?,
        }
    }
    if more > 0 {
        writeln!(out, "... and {more} more problems")?;
    }
    Ok(())
}

/// Somebody who looks at a job while it runs, and may have had enough.
pub struct Watch {
    pub progress: bool,
    pub pause: Option<f32>,
    pub cancel: Option<f32>,
}

impl Watch {
    /// Runs a job and watches it.
    pub fn over<T>(mut self, work: impl FnOnce(&JobCtl) -> T) -> T {
        let ctl = Arc::new(JobCtl::new());
        if !self.progress && self.pause.is_none() && self.cancel.is_none() {
            return work(&ctl); // a benchmark is not disturbed
        }
        let (done, is_done) = channel::<()>();
        thread::scope(|scope| {
            let watched = ctl.clone();
            scope.spawn(move || {
                let (start, mut said) = (Instant::now(), Instant::now());
                let say = |what: &str| {
                    let p = watched.stats.read();
                    eprintln!(
                        "{:6.0} ms  {what} {:3.0} %  {}/{} files, {}/{} bytes{}",
                        ms(start.elapsed()),
                        p.fraction().unwrap_or(0.0) * 100.0,
                        p.items_done,
                        p.items_total,
                        p.bytes_done,
                        p.bytes_total,
                        if p.total_is_final {
                            ""
                        } else {
                            ", still counting"
                        },
                    );
                };
                while is_done.recv_timeout(Duration::from_millis(1))
                    == Err(RecvTimeoutError::Timeout)
                {
                    let percent = watched.stats.read().fraction().unwrap_or(0.0) * 100.0;
                    if self.pause.is_some_and(|at| percent >= at) {
                        self.pause = None;
                        watched.set_paused(true);
                        say("pausing");
                        thread::sleep(Duration::from_millis(300)); // what was under way ends
                        say("paused ");
                        thread::sleep(Duration::from_millis(1000));
                        say("goes on");
                        watched.set_paused(false);
                    }
                    if self.cancel.is_some_and(|at| percent >= at) {
                        self.cancel = None;
                        say("cancel ");
                        watched.cancel();
                    }
                    if self.progress && said.elapsed() >= Duration::from_millis(200) {
                        said = Instant::now();
                        say("       ");
                    }
                }
                say("ended  ");
            });
            let result = work(&ctl);
            drop(done);
            result
        })
    }
}
