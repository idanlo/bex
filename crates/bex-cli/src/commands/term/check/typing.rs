//! What programs get of keys and of pasted text.

use bex_term::{Launch, Modes, ShellKind, keys};

use super::*;
use crate::commands::term::ourselves;

const NONE: Mods = Mods {
    shift: false,
    alt: false,
    ctrl: false,
    windows: false,
};
const SHIFT: Mods = Mods {
    shift: true,
    ..NONE
};
const CTRL: Mods = Mods { ctrl: true, ..NONE };
const ALT: Mods = Mods { alt: true, ..NONE };
const ALT_SHIFT: Mods = Mods { shift: true, ..ALT };
const CTRL_ALT: Mods = Mods { ctrl: true, ..ALT };
const CTRL_SHIFT: Mods = Mods {
    shift: true,
    ..CTRL
};

/// A terminal in which `term keys` runs and prints what it gets.
struct Reader {
    terminal: Terminal,
    /// Lines that have been looked at.
    lines: usize,
}

impl Reader {
    fn start(launch: &Launch, arguments: &str) -> Result<Self, Failure> {
        let mut terminal = Terminal::start(launch.clone(), SIZE);
        terminal.until_prompt();
        let command = ourselves(&launch.shell.kind, arguments)?;
        terminal.session.input(format!("{command}\r"));
        terminal.until(LONG, |terminal, _| {
            terminal.screen.text().lines().any(|line| line == "ready")
        });
        let lines = 0;
        Ok(Self { terminal, lines })
    }

    /// The lines that have come since the last time, up to one that ends like that. Without their numbers.
    fn until(&mut self, end: &str) -> String {
        let mut seen: Vec<String> = Vec::new();
        let known = self.lines;
        self.terminal.until(Duration::from_secs(2), |terminal, _| {
            let text = terminal.screen.text();
            let new = text.lines().filter_map(|line| {
                let (number, rest) = line.split_once(": ")?;
                (number.parse::<usize>().ok()? > known).then(|| rest.to_owned())
            });
            seen = new.collect();
            seen.iter().any(|line| line.ends_with(end))
        });
        self.lines += seen.len();
        match seen.is_empty() {
            true => "nothing".to_owned(),
            false => seen.join(", "),
        }
    }
}

fn name(key: &str, mods: Mods) -> String {
    let held = [
        (mods.ctrl, "Ctrl+"),
        (mods.alt, "Alt+"),
        (mods.shift, "Shift+"),
    ];
    let held: String = held
        .iter()
        .filter_map(|(held, name)| held.then_some(*name))
        .collect();
    held + key
}

/// Each key is followed by a letter, which has to arrive as itself. All after an Escape, since which the console waits
/// for the end of whatever begins like a sequence.
pub fn keys(report: &mut Report<'_>, launch: &Launch, _: &Path) -> Result<(), Failure> {
    let mut reader = Reader::start(launch, "term keys")?;
    for (key, mods, wanted) in [
        ("escape", NONE, "27 1b"),
        ("]", ALT, "221 5d alt"),
        ("}", ALT, "221 7d shift alt"),
        ("p", ALT_SHIFT, "80 50 shift alt"),
        ("x", ALT_SHIFT, "88 58 shift alt"),
        ("o", ALT_SHIFT, "79 4f shift alt"),
        ("[", ALT, "219 5b alt"),
        ("_", ALT, "189 5f shift alt"),
        ("^", ALT, "54 5e shift alt"),
        ("x", ALT, "88 78 alt"),
        (".", ALT, "190 2e alt"),
        ("backspace", ALT, "8 8 alt"),
        ("enter", ALT, "13 d alt"),
        ("left", ALT, "37 0 alt"),
        ("c", CTRL, "67 3 ctrl"),
        ("d", CTRL, "68 4 ctrl"),
        ("]", CTRL, "221 1d ctrl"),
        ("[", CTRL, "219 1b ctrl"),
        ("0", CTRL, "48 0 ctrl"),
        ("=", CTRL, "187 0 ctrl"),
        ("+", CTRL, "187 0 shift ctrl"),
        (";", CTRL, "186 0 ctrl"),
        (",", CTRL, "188 0 ctrl"),
        (".", CTRL, "190 0 ctrl"),
        ("/", CTRL, "191 1f ctrl"),
        ("k", CTRL_SHIFT, "75 b shift ctrl"),
        ("3", CTRL_ALT, "51 1b ctrl alt"),
        ("k", CTRL_ALT, "75 b ctrl alt"),
        ("space", CTRL, "32 0 ctrl"),
        ("enter", CTRL, "13 a ctrl"),
        ("left", CTRL, "37 0 ctrl"),
        ("backspace", CTRL, "8 7f ctrl"),
        ("backspace", NONE, "8 8"),
        ("f5", NONE, "116 0"),
        ("delete", NONE, "46 0"),
    ] {
        reader.terminal.press(key, mods);
        reader.terminal.session.input("z");
        let seen = reader.until("90 7a");
        let good = seen == format!("{wanted}, 90 7a");
        report.check(&format!("key {}", name(key, mods)), good, seen);
    }
    let mut lost = Vec::new();
    for letter in 'a'..='z' {
        reader.terminal.press(&letter.to_string(), CTRL_ALT);
        reader.terminal.session.input("z");
        let seen = reader.until("90 7a");
        if !(seen.contains(" alt, ") && seen.ends_with(", 90 7a")) {
            lost.push(format!("{letter}: {seen}"));
        }
    }
    report.check(
        "keys Ctrl+Alt and any letter",
        lost.is_empty(),
        format!("{lost:?}"),
    );
    // Hebrew has no key of its own that we know, so it goes as bytes.
    reader.terminal.press("ש", ALT);
    reader.terminal.session.input("z");
    let seen = reader.until("90 7a");
    let good = seen.contains(" 5e9") && seen.contains(" alt, ") && seen.ends_with("90 7a");
    report.check("key Alt+ש", good, seen);
    reader.terminal.session.input("Q");
    drop(reader);

    let mut reader = Reader::start(launch, "term keys --raw")?;
    for (key, mods, wanted) in [
        ("escape", NONE, r"\x1b"),
        ("]", ALT, r"\x1b]"),
        ("p", ALT_SHIFT, r"\x1bP"),
        ("[", ALT, r"\x1b["),
        ("x", ALT, r"\x1bx"),
        ("backspace", ALT, r"\x1b\x7f"),
        ("c", CTRL, r"\x03"),
        ("k", CTRL_ALT, r"\x1b\x0b"),
        ("c", CTRL_ALT, r"\x1b\x03"),
        ("/", CTRL, r"\x1f"),
        ("]", CTRL, r"\x1d"),
        ("up", NONE, r"\x1b[A"),
        ("left", CTRL, r"\x1b[1;5D"),
        ("tab", SHIFT, r"\x1b[Z"),
        ("enter", NONE, r"\r"),
    ] {
        reader.terminal.press(key, mods);
        reader.terminal.session.input("Q");
        let seen = reader.until("Q..");
        let good = seen.split_once(' ').map(|(_, bytes)| bytes) == Some(&format!("{wanted}Q.."));
        report.check(&format!("bytes of {}", name(key, mods)), good, seen);
    }
    drop(reader);

    // What it is about: a program that has to stop, and a prompt that has to listen.
    let mut terminal = Terminal::start(launch.clone(), SIZE);
    terminal.until_prompt();
    terminal.press("escape", NONE);
    terminal.session.input("ping -t 127.0.0.1\r");
    terminal.until(LONG, |terminal, _| terminal.screen.text().contains("TTL="));
    terminal.press("]", ALT);
    terminal.press("p", ALT_SHIFT);
    let start = Instant::now();
    terminal.press("c", CTRL);
    let good = terminal.until(Duration::from_secs(5), |terminal, _| {
        terminal.session.activity() == Activity::Prompt
    });
    let programs = terminal.session.running_programs();
    let seen = format!("{:.0} ms, {programs:?}", ms(start.elapsed()));
    report.check(
        "Ctrl+C after Escape, Alt+] and Alt+Shift+P",
        good && programs.is_empty(),
        seen,
    );
    for (number, (key, mods)) in [("]", ALT), ("p", ALT_SHIFT), ("backspace", ALT)]
        .into_iter()
        .enumerate()
    {
        terminal.session.clear();
        terminal.until(Duration::from_millis(500), |_, _| false);
        terminal.press(key, mods);
        terminal.press("escape", NONE);
        std::thread::sleep(Duration::from_millis(100));
        terminal.command(&format!("echo heard-{number}"));
        let text = terminal.screen.text();
        report.check(
            &format!("a command after Clear and {}", name(key, mods)),
            text.contains(&format!("\nheard-{number}")),
            last_lines(&text, 3),
        );
    }
    Ok(())
}

/// The console reads what is typed in pieces. Wherever they end, a program has to hear that a paste is over.
pub fn paste(report: &mut Report<'_>, launch: &Launch, _: &Path) -> Result<(), Failure> {
    let mut reader = Reader::start(launch, "term keys --raw")?;
    let on = |terminal: &Terminal| terminal.session.modes().contains(Modes::BRACKETED_PASTE);
    let good = reader.terminal.until(LONG, |terminal, _| on(terminal));
    report.check("a program that wants to know what is pasted", good, "?2004");
    let lengths = (225..=262).chain(4060..=4100).chain([65_530, 300_000]);
    let start = Instant::now();
    for before in ["", " after an Escape"] {
        if !before.is_empty() {
            reader.terminal.press("escape", NONE);
            reader.terminal.session.input("Q");
            reader.until("Q..");
        }
        let (mut wrong, mut count) = (Vec::new(), 0);
        for length in lengths.clone() {
            let text = "x".repeat(length);
            let bytes = keys::paste(&text, reader.terminal.session.modes());
            reader.terminal.session.input(bytes);
            reader.terminal.session.input("Q");
            let seen = reader.until("Q");
            let wanted = format!(r"{} \x1b[200~xxxxxx..xxxxx\x1b[201~Q", length + 13);
            count += 1;
            if seen != wanted {
                wrong.push(format!("{length}: {seen}"));
            }
        }
        wrong.truncate(5);
        report.check(
            &format!("{count} pastes{before}, all with their end"),
            wrong.is_empty(),
            format!("{wrong:?}, {:.0} ms", ms(start.elapsed())),
        );
    }
    if launch.shell.kind == ShellKind::PowerShell {
        return Ok(());
    }
    // Keys behind a long text that isn't marked. The second Escape would be `[27;1;27…` on the line.
    let mut reader = Reader::start(launch, "term keys --raw")?;
    let mut wrong = Vec::new();
    for length in lengths {
        reader.terminal.session.input("x".repeat(length));
        reader.terminal.press("up", NONE);
        reader.terminal.press("escape", NONE);
        reader.terminal.session.input("Q");
        let seen = reader.until("Q");
        if !seen.ends_with(r"x\x1b[A\x1bQ") {
            wrong.push(format!("{length}: {seen}"));
        }
    }
    wrong.truncate(5);
    report.check(
        "keys behind a long text",
        wrong.is_empty(),
        format!("{wrong:?}"),
    );
    Ok(())
}

/// Thousands of lines pasted into Command Prompt, each time the first thing in a new one, and all of them arrive.
///
/// A tester once lost lines 2 to 649 of 4000. That was `copy con` into a file that was already there: Command Prompt reads
/// the first line, asks whether to overwrite the file, and throws away what was typed until then.
pub fn long_paste(report: &mut Report<'_>, launch: &Launch, folder: &Path) -> Result<(), Failure> {
    const LINES: usize = 4000;
    const TIMES: usize = 50;
    if launch.shell.kind != ShellKind::Cmd {
        return Ok(());
    }
    let text: Vec<String> = (1..=LINES)
        .map(|line| format!("line {line} חשבוניות {}", "abcdefghij".repeat(3)))
        .collect();
    let text = text.join("\r\n");
    let file = folder.join("long.txt");
    // Returns the first numbers that are not where they belong, and the terminal.
    let paste = |pause: u64| -> Result<(Vec<String>, usize, Terminal), Failure> {
        let mut terminal = Terminal::start(launch.clone(), SIZE);
        terminal.until_prompt();
        terminal.session.input("copy con long.txt\r");
        std::thread::sleep(Duration::from_millis(pause));
        let bytes = keys::paste(&text, terminal.session.modes());
        terminal.session.input(bytes);
        terminal.session.input("\r\x1a\r");
        terminal.until_prompt();
        let written = std::fs::read(&file).unwrap_or_default();
        let written = String::from_utf8_lossy(&written);
        let lines: Vec<&str> = written.lines().collect();
        let is_line = |line: &str, number: usize| {
            line.starts_with(&format!("line {number} "))
                && line.ends_with(" abcdefghijabcdefghijabcdefghij")
        };
        let mut wrong: Vec<String> = (1..=LINES.max(lines.len()))
            .filter(|number| {
                !lines
                    .get(number - 1)
                    .is_some_and(|line| is_line(line, *number))
            })
            .map(|number| match lines.get(number - 1) {
                Some(line) => format!("{number}: {line}"),
                None => format!("{number}: nothing"),
            })
            .collect();
        wrong.truncate(2);
        Ok((wrong, lines.len(), terminal))
    };
    let start = Instant::now();
    let mut lost = Vec::new();
    for time in 0..TIMES {
        std::fs::remove_file(&file).ok();
        // Also before Command Prompt has got as far as reading.
        let (wrong, count, _) = paste([0, 20, 300][time % 3])?;
        if !wrong.is_empty() {
            lost.push(format!("{count} lines, {wrong:?}"));
        }
    }
    report.check(
        &format!("{TIMES} pastes of {LINES} lines, nothing lost"),
        lost.is_empty(),
        format!("{lost:?}, {:.0} ms", ms(start.elapsed())),
    );
    std::fs::write(&file, "older")?;
    let (wrong, count, terminal) = paste(300)?;
    let screen = terminal.everything();
    let question = screen.lines().find(|line| line.contains("(Yes/No/All)"));
    report.check(
        "Command Prompt itself drops lines when it asks whether to overwrite",
        question.is_some() && count < LINES,
        format!("{count} lines, {wrong:?}, asked {question:?}"),
    );
    Ok(())
}
