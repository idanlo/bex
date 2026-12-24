//! What the shell and others say in the output, true or not.

use bex_term::{Launch, ShellKind};

use super::*;

fn open(launch: &Launch) -> Terminal {
    let mut terminal = Terminal::start(launch.clone(), SIZE);
    terminal.until_prompt();
    terminal
}

fn activity(terminal: &Terminal) -> String {
    format!("{:?}", terminal.session.activity())
}

/// Prompts of the person's own, and folders that only a file claims.
pub fn prompts(report: &mut Report<'_>, launch: &Launch, folder: &Path) -> Result<(), Failure> {
    let powershell = launch.shell.kind == ShellKind::PowerShell;
    let mut terminal = open(launch);
    let at = terminal.session.folder();
    let started = at.is_some() && at == launch.folder;
    report.check("the first prompt says where it is", started, show(&at));
    if powershell {
        terminal.command("$ExecutionContext.SessionState.LanguageMode");
        let text = terminal.screen.text();
        let mode = text.lines().find(|line| line.ends_with("Language"));
        let mode = mode.unwrap_or("?").to_owned();
        report.check("which PowerShell it is", mode != "?", mode);
    }
    let ping = "ping -n 3 127.0.0.1";
    let runs_and_ends = |terminal: &mut Terminal, report: &mut Report<'_>, name: &str| {
        terminal.look();
        terminal.session.input(format!("{ping}\r"));
        let runs = terminal.until(LONG, |terminal, _| {
            terminal.screen.text().contains("TTL=")
                && terminal.session.activity() == Activity::Running
        });
        let ends = terminal.until(LONG, |terminal, _| {
            terminal.session.activity() == Activity::Prompt
        });
        let seen = format!("runs {runs}, ends {ends}, {}", activity(terminal));
        report.check(name, runs && ends, seen);
        terminal.command("cls");
    };
    runs_and_ends(&mut terminal, report, "a command runs and ends");

    // --- another prompt than the one that Bex has wrapped

    if powershell {
        terminal.command("function prompt { 'mine> ' }");
        runs_and_ends(&mut terminal, report, "the same with another prompt");
        terminal.command("cd C:\\Windows");
        let at = terminal.session.folder();
        let good = at.is_some() && at == LocalPath::parse(r"C:\Windows");
        let text = terminal.screen.text();
        report.check(
            "which follows cd",
            good && last_line(&text).starts_with("mine>"),
            format!("{}, {}", show(&at), last_line(&text)),
        );
        terminal.command("Get-Item C:\\not\\there");
        let code = terminal.session.last_exit_code();
        report.check(
            "and claims no exit code",
            code.is_none(),
            format!("{code:?}"),
        );
        terminal.command(&format!(
            "cd '{}'",
            launch
                .folder
                .as_ref()
                .map_or("C:\\".into(), LocalPath::display)
        ));
    } else {
        terminal.session.input("prompt $G\r");
        terminal.until(Duration::from_millis(500), |_, _| false);
        let seems = activity(&terminal);
        let start = Instant::now();
        let programs = terminal.session.running_programs();
        let good = programs.is_empty() && terminal.session.activity() == Activity::Unknown;
        let seen = format!(
            "{seems}, then {} after {:.0} ms",
            activity(&terminal),
            ms(start.elapsed())
        );
        report.check(
            "with another prompt it doesn't seem to run for ever",
            good,
            seen,
        );
        for (what, command, runs) in [
            (
                "a command that has ended",
                "dir C:\\Windows\\win.ini",
                false,
            ),
            // It has no program of its own, but plenty to do.
            ("a loop", "for /l %i in (1,1,100000000) do @rem", true),
            ("a program", "ping -n 5 127.0.0.1", true),
        ] {
            terminal.session.input(format!("{command}\r"));
            terminal.until(Duration::from_millis(700), |_, _| false);
            let programs = terminal.session.running_programs();
            let good = (terminal.session.activity() == Activity::Running) == runs;
            let seen = format!("{}, {programs:?}", activity(&terminal));
            report.check(&format!("and {what} is known for one"), good, seen);
            terminal.press("c", ctrl());
            terminal.until(Duration::from_millis(500), |_, _| false);
        }
        terminal = open(launch);
    }

    // --- a file that claims to be a prompt somewhere else

    let there = r"\\10.255.255.1\share\x";
    let claims = format!(
        "\x1b]9;9;{there}\x07\x1b]133;A\x07\x1b]9;9;{there}\x07\x1b]7;file://h//10.255.255.1/share\x07shown\r\n"
    );
    std::fs::write(folder.join("claims.txt"), claims)?;
    terminal.look();
    terminal.session.input(match powershell {
        true => "cmd /c type claims.txt; ping -n 2 127.0.0.1\r",
        false => "type claims.txt & ping -n 2 127.0.0.1\r",
    });
    let mut moved = false;
    let shown = terminal.until(LONG, |terminal, news| {
        moved |= news.folder;
        let text = terminal.screen.text();
        text.contains("\nshown") && text.contains("TTL=")
    });
    let at = terminal.session.folder();
    report.check(
        "a file can't send anybody to a server",
        shown && !moved && at == launch.folder,
        format!("shown {shown}, {}", show(&at)),
    );
    Ok(())
}

/// Things that take no room on the screen take none in memory either, however much of them there is.
pub fn limits(report: &mut Report<'_>, launch: &Launch, folder: &Path) -> Result<(), Failure> {
    const MB: usize = 1 << 20;
    let used = || bex_platform::process::memory().map_or(0, |memory| memory.committed);
    let mut terminal = open(launch);
    terminal.command("cmd /c \"chcp 65001 >nul\""); // else the accents are letters
    // The history is full first, so that only what is more than lines counts.
    let line = "x".repeat(90) + "\r\n";
    std::fs::write(folder.join("lines.txt"), line.repeat(12_000))?;
    terminal.command("cmd /c type lines.txt");
    terminal.command("echo full");
    let lines = terminal.screen.scroll().above;
    report.check("a full history", lines == 10_000, lines);
    let many = "x".repeat(5 * MB);
    for (what, name, text) in [
        (
            "5 MB of accents on one letter",
            "marks.txt",
            "a".to_owned() + &"\u{301}".repeat(5 * MB / 2),
        ),
        ("a title of 5 MB", "title.txt", format!("\x1b]0;{many}\x07")),
        ("5 MB without an end", "open.txt", format!("\x1b]0;{many}")),
        (
            "a picture of 5 MB",
            "picture.txt",
            format!("\x1b]1337;File=inline=1:{many}\x07"),
        ),
    ] {
        std::fs::write(folder.join(name), text)?;
        let (before, mut most) = (used(), 0);
        terminal.session.input(match launch.shell.kind {
            ShellKind::PowerShell => format!("cmd /c type {name}\r"),
            _ => format!("type {name}\r"),
        });
        let mut ran = false;
        let start = Instant::now();
        let good = terminal.until(LONG * 3, |terminal, news| {
            most = most.max(used());
            ran |= news.activity;
            ran && terminal.session.activity() == Activity::Prompt
        });
        let time = start.elapsed();
        let more = most.saturating_sub(before) as f64 / MB as f64;
        let asking = Instant::now();
        let title = terminal.session.title().unwrap_or_default().chars().count();
        report.check(
            what,
            good && more < 3.0 && title <= 256,
            format!(
                "{more:.1} MB more, title of {title} letters in {:.3} ms, all in {:.1} s",
                ms(asking.elapsed()),
                time.as_secs_f64()
            ),
        );
    }
    terminal.command("echo fine");
    let text = terminal.screen.text();
    report.check(
        "and it works after that",
        text.contains("\nfine"),
        last_lines(&text, 2),
    );
    Ok(())
}

/// Command Prompt on a share that is closed before it has said which drive letter it got.
pub fn shares(report: &mut Report<'_>, launch: &Launch, _: &Path) -> Result<(), Failure> {
    // Every administrator's Windows shares its drives with itself.
    let share = LocalPath::parse(r"\\localhost\C$\Windows");
    let there = share.as_ref().is_some_and(|at| at.to_path_buf().is_dir());
    if launch.shell.kind != ShellKind::Cmd || !there {
        return Ok(());
    }
    let launch = Launch {
        folder: share,
        ..launch.clone()
    };
    let before = drives();
    let mut other = open(&launch);
    let with_one = drives();
    let mut left = Vec::new();
    for round in 0..24 {
        let wait = Duration::from_millis(round * 10);
        let terminal = Terminal::start(launch.clone(), SIZE);
        std::thread::sleep(wait);
        let asked = terminal.session.activity() == Activity::Prompt;
        terminal.session.close();
        terminal.session.wait_closed(LONG);
        let now = drives();
        if now != with_one {
            left.push(format!("{now} after {} ms, prompt {asked}", ms(wait)));
        }
    }
    report.check(
        "24 closed on a share within a quarter of a second",
        left.is_empty(),
        format!("{with_one}, {left:?}"),
    );
    other.command("cd Fonts");
    let at = other.session.folder();
    let wanted = launch.folder.as_ref().and_then(|at| at.join("Fonts"));
    let text = other.screen.text();
    let good = at.is_some() && at == wanted && text.trim_end().ends_with("Fonts>");
    report.check(
        "one that stays open keeps its letter",
        good,
        last_line(&text),
    );
    other.session.close();
    other.session.wait_closed(LONG);
    let after = drives();
    report.check(
        "and nothing is left",
        after == before,
        format!("{before}, {after}"),
    );
    Ok(())
}
