//! `copy`, `move`, `delete`, `rename`, `mkdir`, `newfile`, `undo` and `redo`: the operations engine.

use std::{
    io::{self, BufRead, IsTerminal, Write},
    thread,
    time::{Duration, Instant},
};

use bex_core::location::Location;
use bex_ops::{
    Age, Answer, Ask, Direction, Engine, Job, JobKind, Lanes, OnConflict, OnError, Phase,
    ProblemKind, Question, Request, Setup, Source, Undoable,
};
use bex_platform::Owner;

use super::ms;
use crate::{Args, Command, Context, Failure};

const OPTIONS: &str = "[--on-conflict ask|replace|older|keep-both|skip|fail] [--on-error ask|skip] \
[--cancel-after MS] [--pause-after MS [--pause-for MS]] [--lanes SMALL+LARGE] [--quiet]";

pub const COPY: Command = Command {
    name: "copy",
    usage: "<item>... --to <folder> [options]",
    about: "Copies items into a folder.\n\
[--on-conflict ask|replace|older|keep-both|skip|fail]  when a name is taken. Asks, unless told otherwise\n\
[--on-error ask|skip]  when something can't be done\n\
[--pause-after MS [--pause-for MS]] [--cancel-after MS]  to try these\n\
[--lanes SMALL+LARGE]  threads for small and large files\n\
[--quiet]  no progress",
    run: |context, args| transfer(context, args, Request::copy),
};

pub const MOVE: Command = Command {
    name: "move",
    usage: "<item>... --to <folder> [options]",
    about: "Moves items into a folder. Options as for copy.",
    run: |context, args| transfer(context, args, Request::move_to),
};

pub const DELETE: Command = Command {
    name: "delete",
    usage: "<item>... [--permanently] [options]",
    about: "Moves items to the Recycle Bin, or deletes them for good. Where there is no bin it asks.",
    run: delete,
};

pub const RENAME: Command = Command {
    name: "rename",
    usage: "<item> <new name> [options]",
    about: "Gives an item another name.",
    run: rename,
};

pub const MKDIR: Command = Command {
    name: "mkdir",
    usage: "<folder> <name>",
    about: "Makes a folder in a folder. If the name is taken it gets a number.",
    run: |context, args| make(context, args, Request::new_folder),
};

pub const NEWFILE: Command = Command {
    name: "newfile",
    usage: "<folder> <name>",
    about: "Makes an empty file in a folder. If the name is taken it gets a number.",
    run: |context, args| make(context, args, Request::new_file),
};

pub const UNDO: Command = Command {
    name: "undo",
    usage: "[options]",
    about: "Undoes the last of these commands that was not undone yet, up to fifty.",
    run: |context, args| take_back(context, args, Engine::undo),
};

pub const REDO: Command = Command {
    name: "redo",
    usage: "[options]",
    about: "Does again what was undone last.",
    run: |context, args| take_back(context, args, Engine::redo),
};

/// What all of these commands understand.
struct Options {
    on_conflict: Option<OnConflict>,
    on_error: OnError,
    pause_after: Option<u64>,
    pause_for: u64,
    cancel_after: Option<u64>,
    lanes: Option<Lanes>,
    quiet: bool,
}

impl Options {
    fn take(args: &mut Args) -> Result<Self, Failure> {
        let usage = |what: &str| Failure::Usage(format!("{what}\n{OPTIONS}"));
        let on_conflict = match args.option::<String>("--on-conflict")?.as_deref() {
            None => None,
            Some("ask") => Some(OnConflict::Ask),
            Some("replace") => Some(OnConflict::Replace),
            Some("older") => Some(OnConflict::ReplaceOlder),
            Some("keep-both") => Some(OnConflict::KeepBoth),
            Some("skip") => Some(OnConflict::Skip),
            Some("fail") => Some(OnConflict::Fail),
            Some(other) => return Err(usage(&format!("--on-conflict can't be {other}"))),
        };
        let on_error = match args.option::<String>("--on-error")?.as_deref() {
            None | Some("ask") => OnError::Ask,
            Some("skip") => OnError::Skip,
            Some(other) => return Err(usage(&format!("--on-error can't be {other}"))),
        };
        let lanes = match args.option::<String>("--lanes")? {
            None => None,
            Some(text) => {
                let numbers = text.split_once('+');
                let lanes = numbers.and_then(|(small, large)| {
                    let (small, large) = (small.parse().ok()?, large.parse().ok()?);
                    Some(Lanes { small, large })
                });
                Some(lanes.ok_or_else(|| usage("--lanes is two numbers, like 8+2"))?)
            }
        };
        Ok(Self {
            on_conflict,
            on_error,
            pause_after: args.option("--pause-after")?,
            pause_for: args.option("--pause-for")?.unwrap_or(1000),
            cancel_after: args.option("--cancel-after")?,
            lanes,
            quiet: args.flag("--quiet"),
        })
    }

    fn apply(&self, mut request: Request) -> Request {
        if let Some(rule) = self.on_conflict {
            request = request.on_conflict(rule);
        }
        request.on_error(self.on_error)
    }
}

fn engine(context: &Context, options: &Options) -> Engine {
    // A folder of its own: the app removes its journals, because its undo ends when it closes.
    let journal = bex_settings::DataFolder::open().journal().join("cli");
    let mut setup = Setup::new(context.backends.clone(), &context.services, Some(journal));
    setup.keep_history = true;
    setup.lanes = options.lanes;
    let engine = Engine::new(setup);
    engine.load_history();
    engine
}

fn places(args: &mut Args) -> Result<Vec<Source>, Failure> {
    let mut places = vec![args.place()?.into()];
    while let Some(place) = args.next_place()? {
        places.push(place.into());
    }
    Ok(places)
}

fn transfer(
    context: &mut Context,
    mut args: Args,
    make: fn(Vec<Source>, Location) -> Request,
) -> Result<(), Failure> {
    let options = Options::take(&mut args)?;
    let to = args
        .option_place("--to")?
        .ok_or_else(|| Failure::Usage("--to is missing".into()))?;
    let request = options.apply(make(places(&mut args)?, to));
    args.done()?;
    let job = engine(context, &options).start(request);
    follow(context, &job, &options)
}

fn delete(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let options = Options::take(&mut args)?;
    let for_good = args.flag("--permanently");
    let items = places(&mut args)?;
    args.done()?;
    let request = if for_good {
        Request::delete(items)
    } else {
        Request::recycle(items)
    };
    let job = engine(context, &options).start(options.apply(request));
    follow(context, &job, &options)
}

fn rename(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let options = Options::take(&mut args)?;
    let item = args.place()?;
    let name = args.word("a new name")?;
    args.done()?;
    let request = options.apply(Request::rename(item, name.as_str().into()));
    let job = engine(context, &options).start(request);
    follow(context, &job, &options)
}

fn make(
    context: &mut Context,
    mut args: Args,
    make: fn(Location, bex_core::name::Name) -> Request,
) -> Result<(), Failure> {
    let options = Options::take(&mut args)?;
    let folder = args.place()?;
    let name = args.word("a name")?;
    args.done()?;
    let request = options.apply(make(folder, name.as_str().into()));
    let job = engine(context, &options).start(request);
    follow(context, &job, &options)
}

fn take_back(
    context: &mut Context,
    mut args: Args,
    which: fn(&Engine) -> Option<Job>,
) -> Result<(), Failure> {
    let options = Options::take(&mut args)?;
    args.done()?;
    let Some(job) = which(&engine(context, &options)) else {
        return Err(bex_core::Error::other("there is nothing left to take back").into());
    };
    follow(context, &job, &options)
}

/// Shows what a job does until it is over, and asks what it asks.
fn follow(context: &mut Context, job: &Job, options: &Options) -> Result<(), Failure> {
    let start = Instant::now();
    let shows = !options.quiet && io::stderr().is_terminal();
    let (mut pause, mut cancel) = (options.pause_after, options.cancel_after);
    let due =
        |time: &Option<u64>| time.is_some_and(|ms| start.elapsed() >= Duration::from_millis(ms));
    loop {
        let until = [pause, cancel].into_iter().flatten().min();
        let wait = until.map_or(100, |ms| {
            let passed = start.elapsed().as_millis() as u64;
            ms.saturating_sub(passed).clamp(1, 100)
        });
        let phase = job.wait_for(Duration::from_millis(wait));
        if shows {
            progress(context, job);
        }
        if phase.is_over() {
            break;
        }
        if due(&pause) {
            pause = None;
            job.pause();
            thread::sleep(Duration::from_millis(100)); // for what was already on its way to the disk
            let before = job.status();
            thread::sleep(Duration::from_millis(options.pause_for));
            let after = job.status();
            eprintln!(
                "paused at {} bytes for {} ms, during which {} more were copied",
                before.progress.bytes_done,
                options.pause_for,
                after.progress.bytes_done - before.progress.bytes_done
            );
            job.resume();
        }
        if due(&cancel) {
            cancel = None;
            let asked = Instant::now();
            job.cancel();
            job.wait();
            eprintln!("cancelled, and over {:.1} ms later", ms(asked.elapsed()));
        }
        if phase == Phase::NeedsAnswer {
            if shows {
                eprintln!();
            }
            for question in job.questions() {
                ask(context, job, &question);
            }
        }
    }
    if shows {
        eprintln!();
    }
    report(context, job)
}

fn progress(context: &Context, job: &Job) {
    let status = job.status();
    let format = &context.services.format;
    let done = match status.fraction {
        Some(fraction) => format!("{:3.0}%", fraction * 100.0),
        None => "    ".into(),
    };
    let left = status
        .remaining
        .map(|left| format!(", {:.0} s left", left.as_secs_f64()));
    eprint!(
        "\r{done} {} of {} items, {} of {}, {}/s{}      ",
        status.progress.items_done,
        status.progress.items_total,
        format.size(status.progress.bytes_done),
        format.size(status.progress.bytes_total),
        format.size(status.speed),
        left.unwrap_or_default()
    );
}

/// Asks on the terminal. Without one there is no answer, and the item is left out.
fn ask(context: &Context, job: &Job, question: &Question) {
    let format = &context.services.format;
    let (text, answers): (String, Vec<(&str, Answer)>) = match &question.ask {
        Ask::Conflict(conflict) => {
            let age = match conflict.age() {
                Age::Newer => "older than",
                Age::Older => "newer than",
                Age::Identical => "identical to",
                Age::SameDate => "as old as",
            };
            let text = format!(
                "{} is there already{}: {}, {}, {age} the one that is being copied ({}, {})",
                conflict.to,
                if conflict.from_this_job {
                    " from this job"
                } else {
                    ""
                },
                format.size(conflict.old.size),
                format.date_time(conflict.old.modified),
                format.size(conflict.new.size),
                format.date_time(conflict.new.modified),
            );
            let answers = vec![
                ("replace", Answer::Replace),
                ("keep-both", Answer::KeepBoth),
            ];
            (text, answers)
        }
        Ask::Problem(problem) => {
            let mut answers = vec![("again", Answer::TryAgain)];
            match problem.kind {
                ProblemKind::ReadOnly => answers.push(("change", Answer::ChangeAnyway)),
                ProblemKind::LosesData => answers = vec![("go-on", Answer::GoOn)],
                ProblemKind::FolderAndFile | ProblemKind::MayNotReplace => {
                    answers.push(("keep-both", Answer::KeepBoth))
                }
                ProblemKind::NoRecycleBin => answers = vec![("delete", Answer::DeletePermanently)],
                _ => {}
            }
            if problem.can_elevate {
                answers.push(("admin", Answer::AsAdministrator(Owner::NONE)));
            }
            (describe(problem), answers)
        }
        // Only work of another engine asks these, which none of these commands starts.
        Ask::Password { at, .. } => (format!("{at} has a password"), Vec::new()),
        Ask::Large { at, unpacked, .. } => {
            let text = format!("{at} unpacks to {}", format.size(*unpacked));
            (text, vec![("go-on", Answer::GoOn)])
        }
    };
    let names: Vec<_> = answers.iter().map(|(name, _)| *name).collect();
    eprint!("{text}\n  {}, skip, stop? ", names.join(", "));
    let _ = io::stderr().flush();
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line).unwrap_or(0);
    let word = line.trim();
    if read == 0 {
        eprintln!("skip");
    } else if !io::stdin().is_terminal() {
        eprintln!("{word}");
    }
    if word == "stop" {
        return job.cancel();
    }
    let answer = answers.into_iter().find(|(name, _)| *name == word);
    job.answer(
        question.id,
        answer.map_or(Answer::Skip, |(_, answer)| answer),
    );
}

fn describe(problem: &bex_ops::Problem) -> String {
    let mut text = format!("{:?}: {}", problem.kind, problem.at);
    if let Some(to) = &problem.to {
        text += &format!(" -> {to}");
    }
    if !problem.used_by.is_empty() {
        text += &format!(", used by {}", problem.programs().join(" and "));
    }
    if problem.kind == ProblemKind::DiskFull {
        text += &format!(", {} bytes are still to come", problem.needs);
    }
    text + &format!(" ({})", problem.error)
}

fn report(context: &mut Context, job: &Job) -> Result<(), Failure> {
    let (about, outcome) = (job.about(), job.wait());
    let did = match (about.direction, about.kind) {
        (Direction::Undo, _) => "undid",
        (Direction::Redo, _) => "redid",
        (_, JobKind::Copy) => "copied",
        (_, JobKind::Move) => "moved",
        (_, JobKind::Recycle) => "recycled",
        (_, JobKind::Delete) => "deleted",
        (_, JobKind::Rename) => "renamed",
        _ => "made",
    };
    let seconds = outcome.took.as_secs_f64();
    let out = &mut context.out;
    write!(
        out,
        "{did} {} items, {} bytes in {:.1} ms",
        outcome.items,
        outcome.bytes,
        ms(outcome.took)
    )?;
    if outcome.bytes > 0 && seconds > 0.0 {
        write!(out, ", {:.0} MB/s", outcome.bytes as f64 / 1e6 / seconds)?;
    }
    if outcome.skipped > 0 {
        write!(out, ", left out {}", outcome.skipped)?;
    }
    if !outcome.going.is_empty() {
        write!(out, ", {} will go when closed", outcome.going.len())?;
    }
    if outcome.cancelled {
        write!(out, ", stopped early")?;
    }
    writeln!(
        out,
        "{}",
        match outcome.undo {
            Undoable::Yes => ", can be undone",
            Undoable::Partly => ", can be undone in part",
            Undoable::No => "",
        }
    )?;
    if let Some(why) = outcome.no_undo {
        writeln!(out, "  it can't be undone: {why:?}")?;
    }
    for result in outcome.results.iter().take(20) {
        writeln!(out, "  {result}")?;
    }
    for problem in outcome.problems.iter().take(50) {
        writeln!(out, "  {}", describe(problem))?;
    }
    out.flush()?;
    if outcome.problem_count > 0 {
        let text = format!("{} items had a problem", outcome.problem_count);
        return Err(bex_core::Error::other(text).into());
    }
    Ok(())
}
