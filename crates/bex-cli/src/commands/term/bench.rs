//! How a terminal copes with a program that prints as fast as it can.

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

use bex_core::path::LocalPath;
use bex_term::{
    Activity, Launch, Modes, News, Options, Screen, Session, Shell, ShellKind, Size,
    keys::{self, Mods},
};

use super::{LONG, Terminal, ctrl, ourselves};
use crate::{Context, Failure, commands::ms};

/// 60 a second.
const FRAME: Duration = Duration::from_micros(16_667);
const MB: f64 = (1 << 20) as f64;

pub fn run(
    context: &mut Context,
    shell: Shell,
    size: Size,
    megabytes: usize,
) -> Result<(), Failure> {
    let out = &mut context.out;
    let folder = TestFolder::new()?;
    let file = folder.path.join("flood.txt");
    let bytes = write_lines(BufWriter::new(File::create(&file)?), megabytes << 20)?;
    writeln!(
        out,
        "{} at {} x {}, {megabytes} MB, history of {} lines",
        shell.name,
        size.columns,
        size.rows,
        Options::default().history
    )?;
    writeln!(out, "at start           {}", memory())?;
    without_a_shell(out, &file, size)?;
    std::thread::sleep(Duration::from_millis(300)); // it is freed by another thread
    writeln!(out, "and closed         {}", memory())?;

    let start = Instant::now();
    let mut terminal = Terminal::start(Launch::new(shell.clone(), folder.local()), size);
    terminal.until_prompt();
    writeln!(out, "first prompt       {:.0} ms", ms(start.elapsed()))?;
    std::thread::sleep(Duration::from_millis(500)); // PowerShell still loads things
    terminal.look();
    type_letters(out, &mut terminal)?;
    writeln!(out, "waiting at prompt  {}", memory())?;
    out.flush()?;

    let by_line = match shell.kind {
        ShellKind::Cmd => "type flood.txt",
        ShellKind::PowerShell => "cmd /c type flood.txt",
        _ => "cat flood.txt",
    };
    let by_block = ourselves(&shell.kind, &format!("term flood --mb {megabytes}"))?;
    for (what, command) in [("line by line", by_line), ("in 64 KB pieces", &by_block)] {
        let start = Instant::now();
        let flood = watch(&mut terminal, command, None);
        let time = start.elapsed().as_secs_f64();
        let there = terminal
            .everything()
            .contains(&format!("line {} ", last_line(bytes)));
        writeln!(
            out,
            "{:.1} MB {what}: {time:.2} s, {:.2} MB/s, {}",
            bytes as f64 / MB,
            bytes as f64 / MB / time,
            if there {
                "all there"
            } else {
                "THE END IS MISSING"
            },
        )?;
        writeln!(
            out,
            "  {} frames of {:.0}, {} wakes, longest without news {:.0} ms",
            flood.updates.len(),
            time / FRAME.as_secs_f64(),
            flood.wakes,
            ms(flood.silence)
        )?;
        writeln!(out, "  update of a frame  {}", spread(flood.updates))?;
        writeln!(out, "  after it           {}", memory())?;
        out.flush()?;
    }

    let start = Instant::now();
    terminal.session.clear();
    writeln!(
        out,
        "clearing it: the call took {:.2} ms",
        ms(start.elapsed())
    )?;
    terminal.until(Duration::from_secs(1), |_, _| false);
    writeln!(out, "  after it           {}", memory())?;

    // Somebody wants it to stop.
    let wait = Duration::from_secs(1);
    let start = Instant::now();
    let stopped = watch(&mut terminal, by_line, Some(wait));
    writeln!(
        out,
        "Ctrl+C in the middle: prompt after {:.0} ms{}",
        ms(start.elapsed().saturating_sub(wait)),
        if stopped.ended { "" } else { ", NEVER" }
    )?;
    terminal.session.input(format!("{by_line}\r"));
    std::thread::sleep(wait);
    let start = Instant::now();
    terminal.session.close();
    let calling = start.elapsed();
    let closed = terminal.session.wait_closed(LONG);
    writeln!(
        out,
        "closing in the middle: the call took {:.2} ms, all gone after {:.0} ms{}",
        ms(calling),
        ms(start.elapsed()),
        if closed { "" } else { ", NEVER" }
    )?;
    let start = Instant::now();
    drop(terminal);
    writeln!(out, "dropping it: {:.2} ms", ms(start.elapsed()))?;
    std::thread::sleep(Duration::from_millis(300));
    writeln!(out, "closed             {}", memory())?;

    paste(out, Launch::new(shell.clone(), folder.local()), size)?;
    out.flush()?;
    for round in 1..=4 {
        let mut terminal = Terminal::start(Launch::new(shell.clone(), folder.local()), size);
        terminal.until_prompt();
        watch(
            &mut terminal,
            &ourselves(&shell.kind, "term flood --mb 3")?,
            None,
        );
        let full = memory();
        drop(terminal);
        std::thread::sleep(Duration::from_millis(500));
        writeln!(
            out,
            "terminal {round} full    {full}\n           closed  {}",
            memory()
        )?;
    }
    Ok(())
}

/// What reading, copying and finding cost us, whatever the console does.
fn without_a_shell(
    out: &mut impl Write,
    file: &std::path::Path,
    size: Size,
) -> Result<(), Failure> {
    let session = Session::detached(size, Options::default());
    let (text, mut screen) = (std::fs::read(file)?, Screen::new());
    let start = Instant::now();
    let mut slices = Vec::new();
    for chunk in text.chunks(16 << 10) {
        let start = Instant::now();
        session.feed(chunk);
        slices.push(start.elapsed());
    }
    let speed = text.len() as f64 / MB / start.elapsed().as_secs_f64();
    drop(text);
    writeln!(out, "reading alone      {speed:.0} MB/s")?;
    writeln!(
        out,
        "  16 KB, the longest anybody waits: {}",
        spread(slices)
    )?;
    let mut update = |session: &Session| {
        let start = Instant::now();
        session.update(&mut screen);
        ms(start.elapsed())
    };
    let first = update(&session);
    session.feed(b"\r\nx");
    let scrolled = update(&session);
    session.feed(b"x");
    let row = update(&session);
    writeln!(
        out,
        "copying the screen {first:.3} ms, after scrolling {scrolled:.3} ms, one row {row:.3} ms"
    )?;
    for text in ["fox", "nowhere"] {
        let start = Instant::now();
        session.find(text, false);
        let found = loop {
            match session.take_news().found {
                Some(found) => break found,
                None => std::thread::sleep(Duration::from_micros(100)),
            }
        };
        writeln!(
            out,
            "finding {text:10} {:.1} ms for {} matches",
            ms(start.elapsed()),
            found.total
        )?;
    }
    writeln!(out, "full history       {}", memory())?;
    Ok(())
}

/// From a key to its letter on the screen, through the console and the shell.
fn type_letters(out: &mut impl Write, terminal: &mut Terminal) -> Result<(), Failure> {
    let (mut echoes, mut calls) = (Vec::new(), Vec::new());
    for letter in "the quick brown fox jumps over the dog".chars() {
        let before = terminal.screen.text();
        let start = Instant::now();
        terminal.session.input(letter.to_string());
        calls.push(start.elapsed());
        // A space changes nothing but the cursor.
        let cursor = terminal.screen.cursor();
        terminal.until(LONG, |terminal, _| {
            terminal.screen.cursor() != cursor || terminal.screen.text() != before
        });
        echoes.push(start.elapsed());
        std::thread::sleep(Duration::from_millis(30));
        terminal.look();
    }
    terminal.press("escape", Mods::default());
    std::thread::sleep(Duration::from_millis(100));
    writeln!(out, "key to letter      {}", spread(echoes))?;
    writeln!(out, "  the call         {}", spread(calls))?;

    Ok(())
}

/// A long text for a program that doesn't read, each time before the last one is through. In a terminal of its own,
/// because the shell would read all of it afterwards.
fn paste(out: &mut impl Write, launch: Launch, size: Size) -> Result<(), Failure> {
    let mut terminal = Terminal::start(launch, size);
    terminal.until_prompt();
    terminal.session.input("ping -n 1000 127.0.0.1\r");
    std::thread::sleep(Duration::from_secs(1));
    let text = "a line of text\r\n".repeat(300_000 / 16);
    let (mut prepared, mut calls, mut gaps) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..50 {
        let start = Instant::now();
        let bytes = keys::paste(&text, Modes::BRACKETED_PASTE);
        prepared.push(start.elapsed());
        let start = Instant::now();
        terminal.session.input(bytes);
        calls.push(start.elapsed());
        gaps.push(longest_gap(Duration::from_millis(20)));
    }
    writeln!(out, "pasting 300 KB     {}", spread(calls))?;
    writeln!(out, "  its text         {}", spread(prepared))?;
    writeln!(out, "  nobody's fault   {}", spread(gaps))?;
    let mut calls = Vec::new();
    for _ in 0..100 {
        let text = vec![b' '; 100_000];
        let start = Instant::now();
        terminal.session.input(text);
        calls.push(start.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    writeln!(out, "  100 KB more      {}", spread(calls))?;
    let start = Instant::now();
    terminal.session.close();
    let closed = terminal.session.wait_closed(LONG);
    writeln!(
        out,
        "  closed with it   after {:.0} ms{}",
        ms(start.elapsed()),
        if closed { "" } else { ", NEVER" }
    )?;
    Ok(())
}

/// How long this thread isn't let run at a time while it only looks at the clock. A call can't be blamed for that.
fn longest_gap(time: Duration) -> Duration {
    let (start, mut longest) = (Instant::now(), Duration::ZERO);
    let mut last = start;
    while last - start < time {
        let now = Instant::now();
        longest = longest.max(now - last);
        last = now;
    }
    longest
}

struct Flood {
    updates: Vec<Duration>,
    wakes: usize,
    silence: Duration,
    ended: bool,
}

/// Runs a command and draws what changed 60 times a second, as the window does. Presses Ctrl+C after a while.
fn watch(terminal: &mut Terminal, command: &str, mut stop: Option<Duration>) -> Flood {
    terminal.look();
    while terminal.woken.try_recv().is_ok() {}
    let mut flood = Flood {
        updates: Vec::new(),
        wakes: 0,
        silence: Duration::ZERO,
        ended: false,
    };
    let start = Instant::now();
    terminal.session.input(format!("{command}\r"));
    let (mut ran, mut last) = (false, start);
    loop {
        if terminal.woken.recv_timeout(LONG).is_err() {
            return flood;
        }
        flood.wakes += 1;
        // The next frame.
        let since = start.elapsed().as_nanos() % FRAME.as_nanos();
        std::thread::sleep(FRAME - Duration::from_nanos(since as u64));
        let News {
            activity, screen, ..
        } = terminal.session.take_news();
        if screen {
            let start = Instant::now();
            terminal.session.update(&mut terminal.screen);
            flood.updates.push(start.elapsed());
        }
        flood.silence = flood.silence.max(last.elapsed());
        last = Instant::now();
        ran |= activity;
        if stop.is_some_and(|stop| start.elapsed() >= stop) {
            stop = None;
            terminal.press("c", ctrl());
        }
        if ran && terminal.session.activity() == Activity::Prompt {
            flood.ended = true;
            return flood;
        }
    }
}

fn spread(mut times: Vec<Duration>) -> String {
    times.sort();
    let at = |part: usize| times.get(times.len() * part / 100).or(times.last());
    let show = |part| at(part).map_or(0.0, |time| ms(*time));
    format!(
        "median {:.2} ms, 99 of 100 below {:.2} ms, longest {:.2} ms",
        show(50),
        show(99),
        show(100)
    )
}

fn memory() -> String {
    bex_platform::process::memory().map_or("-".into(), |memory| {
        let (used, committed) = (memory.working_set as f64 / MB, memory.committed as f64 / MB);
        format!("{used:.1} MB in memory, {committed:.1} MB committed")
    })
}

const LINE: &str =
    "the quick brown fox jumps over the lazy dog, again and again, until it is out of breath";

/// Numbered lines. Returns how many bytes.
pub fn write_lines(mut to: impl Write, bytes: usize) -> std::io::Result<usize> {
    let (mut written, mut number) = (0, 0);
    while written < bytes {
        let line = format!("line {number:08} {LINE}\r\n");
        to.write_all(line.as_bytes())?;
        written += line.len();
        number += 1;
    }
    to.flush()?;
    Ok(written)
}

fn last_line(bytes: usize) -> String {
    let line = "line 00000000 \r\n".len() + LINE.len();
    format!("{:08}", bytes / line - 1)
}

/// A folder in the temp folder that goes away with this.
pub struct TestFolder {
    pub path: PathBuf,
}

impl TestFolder {
    pub fn new() -> std::io::Result<Self> {
        let name = format!("bex-term-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path)?;
        // The temp folder can be given in its short form, and shells report the long one.
        let path = path.canonicalize()?;
        Ok(Self { path })
    }

    pub fn local(&self) -> Option<LocalPath> {
        LocalPath::from_path(&self.path)
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        for _ in 0..20 {
            // A shell that is just ending can still be in it.
            if std::fs::remove_dir_all(&self.path).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("can't remove {}", self.path.display());
    }
}
