//! Everything the Terminal tab needs of a shell, tried with a real one.

mod prompts;
mod typing;

use std::{
    io::Write,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use bex_core::path::LocalPath;
use bex_term::{
    Activity, Direction, Launch, LinkTarget, Modes, Rgb, Shell, ShellKind, Size, Status, Style,
    keys::{self, Action, Mods},
    mouse::{self, Button, MouseEvent},
};

use super::{LONG, Terminal, bench::TestFolder, ctrl};
use crate::{Context, Failure, commands::ms};

/// Counts, and prints as it goes.
struct Report<'a> {
    out: &'a mut dyn Write,
    failed: Vec<String>,
    count: usize,
}

impl Report<'_> {
    fn check(&mut self, what: &str, good: bool, seen: impl std::fmt::Display) {
        self.count += 1;
        let result = if good { "ok  " } else { "FAIL" };
        let _ = writeln!(self.out, "{result} {what}: {seen}");
        let _ = self.out.flush();
        if !good {
            self.failed.push(what.to_owned());
        }
    }
}

const TEXT: &str = "\x1b[31mred\x1b[0m \x1b[1;38;2;1;2;3;48;5;21mtrue\x1b[0m \x1b[4:3mcurly\x1b[0m \x1b[7mreverse\x1b[0m\r\n\
                    שלום עולם|\r\n漢字かな|\r\nنص عربي|\r\ne\u{301}|\r\n";

/// A full-screen program that waits for a click. Reads bytes, as programs from Unix do.
const MOUSE: &str = r#"
$k = Add-Type -PassThru -Name K -Namespace Bex -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern IntPtr GetStdHandle(int n);
[DllImport("kernel32.dll")] public static extern bool GetConsoleMode(IntPtr h, out int m);
[DllImport("kernel32.dll")] public static extern bool SetConsoleMode(IntPtr h, int m);
'@
$in = $k::GetStdHandle(-10); $old = 0
[void]$k::GetConsoleMode($in, [ref]$old); [void]$k::SetConsoleMode($in, 0x200)
$e = [string][char]27
[Console]::Write("$e[?1049h$e[?1000h$e[?1006h$e[Hclick me")
$bytes = New-Object byte[] 64
$n = [Console]::OpenStandardInput().Read($bytes, 0, 64)
[Console]::Write("$e[?1000l$e[?1006l$e[?1049l")
[void]$k::SetConsoleMode($in, $old)
'got ' + [Text.Encoding]::ASCII.GetString($bytes, 1, $n - 1)
"#;

const STUBBORN: &str = r#"
Add-Type -Namespace Bex -Name S -MemberDefinition @'
public delegate bool H(int why);
static H keep = why => { System.Threading.Thread.Sleep(60000); return true; };
[DllImport("kernel32.dll")] static extern bool SetConsoleCtrlHandler(H h, bool add);
public static void Go() { SetConsoleCtrlHandler(keep, true); }
'@
[Bex.S]::Go()
'stubborn'
Start-Sleep 60
"#;

/// `only` one of the parts below, or everything.
pub fn run(context: &mut Context, shell: Shell, only: Option<&str>) -> Result<(), Failure> {
    let mut report = Report {
        out: &mut context.out,
        failed: Vec::new(),
        count: 0,
    };
    let folder = TestFolder::new()?;
    let launch = Launch::new(shell, folder.local());
    let parts: [(&str, Part); 6] = [
        ("keys", typing::keys),
        ("paste", typing::paste),
        ("long", typing::long_paste),
        ("prompts", prompts::prompts),
        ("limits", prompts::limits),
        ("shares", prompts::shares),
    ];
    if only.is_some_and(|only| !parts.iter().any(|(name, _)| *name == only)) {
        return Err(Failure::Usage(format!("term check can't {only:?}")));
    }
    for (_, part) in parts
        .iter()
        .filter(|(name, _)| only.is_none_or(|only| only == *name))
    {
        part(&mut report, &launch, &folder.path)?;
    }
    if only.is_none() {
        everything_else(&mut report, launch.shell.clone(), &folder)?;
    }
    finish(report)
}

type Part = fn(&mut Report<'_>, &Launch, &Path) -> Result<(), Failure>;

const SIZE: Size = Size {
    columns: 100,
    rows: 30,
    cell: (0, 0),
};

fn everything_else(
    report: &mut Report<'_>,
    shell: Shell,
    folder: &TestFolder,
) -> Result<(), Failure> {
    let inside = folder.path.join("a b שלום 漢字");
    std::fs::create_dir_all(&inside)?;
    std::fs::write(inside.join("text.txt"), TEXT)?;
    let size = SIZE;
    let kind = shell.kind.clone();
    let powershell = kind == ShellKind::PowerShell;
    let before = processes();

    let start = Instant::now();
    let mut terminal = Terminal::start(Launch::new(shell.clone(), folder.local()), size);
    let calling = start.elapsed();
    let good = terminal.until_prompt();
    let seen = format!(
        "{:.0} ms, the call took {:.2} ms",
        ms(start.elapsed()),
        ms(calling)
    );
    report.check("first prompt", good, seen);
    if !good {
        report.check(
            "",
            false,
            format!(
                "{:?}\n{}",
                terminal.session.status(),
                terminal.screen.text()
            ),
        );
        return Ok(());
    }
    // The mark comes first, the text after it.
    terminal.until(Duration::from_secs(1), |terminal, _| {
        terminal.screen.text().trim_end().ends_with('>')
    });
    let shown = terminal.screen.text();
    report.check(
        "the prompt is on the screen",
        shown.trim_end().ends_with('>'),
        last_line(&shown),
    );

    // --- output, folder, title, exit codes

    terminal.command("echo one-two");
    let text = terminal.screen.text();
    report.check("output", text.contains("\none-two"), "echo");

    let same = |a: Option<LocalPath>, b: Option<LocalPath>| a.is_some() && a == b;
    let at = terminal.session.folder();
    report.check(
        "starts in the folder",
        same(at.clone(), folder.local()),
        show(&at),
    );
    let enter = "a b שלום 漢字";
    terminal.command(&match powershell {
        true => format!("cd '{enter}'"),
        false => format!("cd \"{enter}\""),
    });
    let at = terminal.session.folder();
    report.check(
        "follows cd",
        same(at.clone(), LocalPath::from_path(&inside)),
        show(&at),
    );

    if powershell {
        terminal.command("cmd /c exit 5");
        let code = terminal.session.last_exit_code();
        report.check(
            "exit code of a program",
            code == Some(5),
            format!("{code:?}"),
        );
        terminal.command("Get-Item C:\\not\\there");
        let code = terminal.session.last_exit_code();
        report.check(
            "exit code of a command that fails",
            code == Some(1) || code == Some(5),
            format!("{code:?}"),
        );
        terminal.command("$null");
        let code = terminal.session.last_exit_code();
        report.check(
            "exit code of one that works",
            code == Some(0),
            format!("{code:?}"),
        );
        terminal.command("cd HKCU:\\Software");
        let at = terminal.session.folder();
        report.check(
            "the registry is no folder",
            same(at.clone(), LocalPath::from_path(&inside)),
            show(&at),
        );
        terminal.command("cd C:\\");
        terminal.command(&format!(
            "cd '{}'",
            inside.display().to_string().trim_start_matches(r"\\?\")
        ));
        terminal.command("$host.UI.RawUI.WindowTitle = 'my title'");
    } else {
        terminal.command("title my title");
    }
    terminal.until(Duration::from_secs(2), |terminal, _| {
        terminal
            .session
            .title()
            .is_some_and(|title| title.contains("my title"))
    });
    let title = terminal.session.title();
    report.check(
        "title",
        title.as_deref() == Some("my title"),
        format!("{title:?}"),
    );

    // --- colours and letters

    terminal.command(clear(&kind));
    if powershell {
        terminal.command("[Console]::OutputEncoding = [Text.Encoding]::UTF8");
        terminal.command("Get-Content -Encoding UTF8 text.txt");
    } else {
        terminal.command("chcp 65001 >nul");
        terminal.command("type text.txt");
    }
    let screen = &terminal.screen;
    let found = screen
        .rows()
        .iter()
        .position(|row| row.text().starts_with("red true"));
    if let Some(first) = found {
        let row = |at: usize| &screen.rows()[first + at];
        let cells = row(0).cells();
        let (red, truecolor, curly, reverse) = (cells[0], cells[4], cells[9], cells[15]);
        report.check(
            "a colour of the 16",
            red.text == Rgb(0xC5, 0x0F, 0x1F),
            format!("{:?}", red.text),
        );
        let good = truecolor.text == Rgb(1, 2, 3)
            && truecolor.background == Rgb(0, 0, 255)
            && truecolor.style.contains(Style::BOLD);
        report.check(
            "true colour, one of the 256, bold",
            good,
            format!("{truecolor:?}"),
        );
        report.check(
            "curly line",
            curly.style.contains(Style::CURLY_UNDERLINE),
            format!("{:?}", curly.style),
        );
        report.check(
            "reversed",
            reverse.background == Rgb(0xCC, 0xCC, 0xCC),
            format!("{:?}", reverse.background),
        );
        let end = |at: usize| row(at).cells().iter().position(|cell| cell.char == '|');
        report.check(
            "Hebrew",
            row(1).text() == "שלום עולם|" && end(1) == Some(9),
            row(1).text(),
        );
        let good = row(2).text() == "漢字かな|"
            && end(2) == Some(8)
            && row(2).cells()[0].style.contains(Style::WIDE)
            && row(2).cells()[1].style.contains(Style::WIDE_REST);
        report.check(
            "wide characters take two cells",
            good,
            format!("{} {:?}", row(2).text(), end(2)),
        );
        report.check("Arabic", row(3).text() == "نص عربي|", row(3).text());
        report.check(
            "combining marks",
            row(4).text() == "e\u{301}|" && end(4) == Some(1),
            row(4).text(),
        );
    } else {
        report.check("coloured text", false, screen.text());
    }
    // Typed, and not only shown.
    let typed = "echo שלום 漢字";
    terminal.command(typed);
    let text = terminal.screen.text();
    report.check(
        "typing Hebrew and Chinese",
        text.contains("\nשלום") && text.contains("漢字"),
        last_lines(&text, 4),
    );

    // --- another size

    terminal.command(clear(&kind));
    let long: String = (0..18).map(|number| format!("{number:09}-")).collect();
    terminal.command(&format!("echo {long}"));
    terminal.command("echo after");
    for columns in [57, 143, 100] {
        terminal.session.resize(Size::new(columns, 25));
        std::thread::sleep(Duration::from_millis(300));
        terminal.look();
        terminal.session.update(&mut terminal.screen);
        let all = terminal.everything().replace("\r\n", "\n");
        let lines = all.matches(&format!("\n{long}\n")).count();
        let shown = terminal
            .screen
            .rows()
            .iter()
            .filter(|row| row.wraps())
            .count();
        report.check(
            &format!("{columns} columns: the long line is whole"),
            lines == 1 && all.contains("\nafter\n"),
            format!("{lines}, {shown} rows go on"),
        );
        terminal.command(&format!("echo {columns}-is-the-width"));
        let all = terminal.everything().replace("\r\n", "\n");
        let good = all.contains(&format!("\n{columns}-is-the-width\n"));
        report.check(
            &format!("{columns} columns: goes on in the right place"),
            good,
            last_lines(&all, 6),
        );
        let ask = match powershell {
            true => "\"w=$([Console]::WindowWidth)\"".to_owned(),
            false => "mode con | findstr /r \"[0-9][0-9]\"".to_owned(),
        };
        terminal.command(&ask);
        let text = terminal.screen.text();
        report.check(
            &format!("{columns} columns: programs know it"),
            text.contains(&columns.to_string()),
            last_lines(&text, 5),
        );
    }
    terminal.session.resize(size);

    // --- keys

    terminal.command(clear(&kind));
    let ping = "ping -t 127.0.0.1";
    terminal.session.input(format!("{ping}\r"));
    let replies = terminal.until(LONG, |terminal, _| {
        terminal.screen.text().matches("TTL=").count() > 1
    });
    let programs = terminal.session.running_programs();
    report.check(
        "a program that runs",
        replies && programs == ["PING"],
        format!("{programs:?}, {:?}", terminal.session.activity()),
    );
    let title = terminal.session.title();
    report.check(
        "is in the title",
        powershell || title.as_deref().is_some_and(|title| title.contains("ping")),
        format!("{title:?}"),
    );
    let start = Instant::now();
    terminal.press("c", ctrl());
    let good = terminal.until(Duration::from_secs(5), |terminal, _| {
        terminal.session.activity() == Activity::Prompt
    });
    let programs = terminal.session.running_programs();
    report.check(
        "Ctrl+C stops it",
        good && programs.is_empty(),
        format!("{:.0} ms, {programs:?}", ms(start.elapsed())),
    );

    // Something that never reads what is typed must not hold up anybody.
    terminal.session.input(match powershell {
        true => "Start-Sleep 60\r",
        false => "ping -n 60 127.0.0.1 >nul\r",
    });
    std::thread::sleep(Duration::from_millis(500));
    let much = vec![b'x'; 300_000];
    let start = Instant::now();
    terminal.session.input(much);
    let calling = start.elapsed();
    std::thread::sleep(Duration::from_millis(300));
    terminal.press("c", ctrl());
    let good = terminal.until(LONG, |terminal, _| {
        terminal.session.activity() == Activity::Prompt
    });
    report.check(
        "typing 300 KB at a busy program",
        good,
        format!(
            "the call took {:.2} ms, prompt after {:.0} ms",
            ms(calling),
            ms(start.elapsed())
        ),
    );
    terminal.press("escape", Mods::default());
    std::thread::sleep(Duration::from_millis(500));

    if powershell {
        check_keys(report, &mut terminal);
    }

    // --- pasting

    terminal.command(clear(&kind));
    let pasted = keys::paste(
        "echo first-line\r\necho second-line\r\n",
        terminal.session.modes(),
    );
    let lines = keys::lines_to_paste("echo first-line\r\necho second-line\r\n");
    terminal.session.input(pasted);
    let good = terminal.until(LONG, |terminal, _| {
        let text = terminal.screen.text();
        text.contains("\nfirst-line") && text.contains("\nsecond-line")
    });
    report.check(
        "pasting two lines",
        good && lines == 2,
        last_lines(&terminal.screen.text(), 5),
    );
    std::thread::sleep(Duration::from_millis(300));
    terminal.look();

    // --- links, history, clear

    terminal.command("echo 'see https://example.com/a?b=c, and C:\\Windows\\win.ini'");
    let text = terminal
        .screen
        .rows()
        .iter()
        .position(|row| row.text().trim_start_matches('\'').starts_with("see https"));
    let link = |column| {
        text.and_then(|row| terminal.session.link_at(row, column))
            .map(|link| link.target)
    };
    let web = link(8);
    report.check(
        "a web address",
        web == Some(LinkTarget::Web("https://example.com/a?b=c".into())),
        format!("{web:?}"),
    );
    let path = match link(40) {
        Some(LinkTarget::Path(guesses)) => guesses.into_iter().map(|guess| guess.path).collect(),
        _ => Vec::new(),
    };
    report.check(
        "a path",
        path.contains(&r"C:\Windows\win.ini".to_owned()),
        format!("{path:?}"),
    );

    let many = match powershell {
        true => "1..300 | % { \"number $_\" }",
        false => "for /l %i in (1,1,300) do @echo number %i",
    };
    terminal.command(many);
    let above = terminal.screen.scroll().above;
    terminal.session.find("number 77", true);
    let mut found = None;
    terminal.until(LONG, |_, news| {
        found = found.or(news.found);
        found.is_some()
    });
    let selected = terminal.session.selected_text();
    let below = {
        terminal.session.update(&mut terminal.screen);
        terminal.screen.scroll().below
    };
    report.check(
        "finds in the history",
        found.is_some_and(|found| found.total == 1) && below > 0,
        format!("{found:?} {selected:?}, {above} lines above"),
    );
    terminal.session.find_next(Direction::Down);
    terminal.session.find("", true);
    let has_history = above > 200;
    // On the line of the prompt, and must not run together with what clears the screen.
    terminal.session.input("echo not-run");
    std::thread::sleep(Duration::from_millis(300));
    terminal.session.clear();
    let good = terminal.until(Duration::from_secs(3), |terminal, _| {
        terminal.screen.scroll().above == 0
            && terminal.screen.text().lines().count() <= 2
            && terminal.session.activity() == Activity::Prompt
    });
    std::thread::sleep(Duration::from_millis(300));
    terminal.look();
    let text = terminal.screen.text();
    report.check(
        "clear keeps the prompt",
        has_history
            && good
            && text
                .trim()
                .ends_with(if powershell { "> echo not-run" } else { ">" }),
        format!("{text:?}, {} lines above", terminal.screen.scroll().above),
    );
    terminal.press("escape", Mods::default());
    terminal.command("echo works");
    report.check(
        "and works after it",
        terminal.screen.text().contains("\nworks"),
        last_line(&terminal.screen.text()),
    );
    // Not by its prompt: the next one belongs to the clearing.
    terminal.session.clear();
    terminal.session.input(format!("{many}\r"));
    terminal.until(LONG, |terminal, _| {
        terminal.screen.text().contains("\nnumber 300\n")
    });
    terminal.until(Duration::from_millis(300), |_, _| false);
    let (missing, twice) = count_numbers(&terminal.everything(), 300);
    report.check(
        "what a command prints right after it stays",
        missing.is_empty() && twice == 0,
        format!("missing {missing:?}, {twice} twice"),
    );

    // --- another height, with a history above

    terminal.command(clear(&kind));
    terminal.command(many);
    let before_it = terminal.everything();
    for (columns, rows) in [(100, 45), (100, 12), (140, 40), (80, 30), (100, 30)] {
        terminal.session.resize(Size::new(columns, rows));
        terminal.until(Duration::from_millis(400), |_, _| false);
        let (missing, twice) = count_numbers(&terminal.everything(), 300);
        terminal.command("echo right-place");
        let text = terminal.screen.text();
        let good = missing.is_empty() && twice == 0;
        let placed = text.contains("\nright-place\n") && text.trim_end().ends_with('>');
        let seen = match good && placed {
            true => format!("{} rows", terminal.screen.rows().len()),
            false => format!(
                "missing {missing:?}, {twice} twice, {}",
                last_lines(&text, 6)
            ),
        };
        report.check(
            &format!("{columns} x {rows} over a history"),
            good && placed,
            seen,
        );
    }
    report.check(
        "the history was there",
        count_numbers(&before_it, 300).0.is_empty(),
        "300 lines",
    );

    terminal.session.clear();
    terminal.until(Duration::from_millis(500), |_, _| false);
    let more = many.replace("300", "3000");
    terminal.session.input(format!("{more}\r"));
    for columns in (60..=140).step_by(4).chain([100]) {
        std::thread::sleep(Duration::from_millis(20));
        let size = Size::new(columns, 20 + columns / 10);
        terminal.session.resize(size);
        terminal.look();
    }
    terminal.until(LONG, |terminal, _| {
        terminal.session.activity() == Activity::Prompt
    });
    terminal.until(Duration::from_millis(300), |_, _| false);
    let (missing, twice) = count_numbers(&terminal.everything(), 3000);
    report.check(
        "21 sizes while 3000 lines come: at most one line in a hundred is lost",
        missing.len() <= 30 && twice == 0,
        format!("missing {missing:?}, {twice} twice"),
    );
    terminal.command("echo right-place");
    let text = terminal.screen.text();
    report.check(
        "and the screen fits together after it",
        text.contains("\nright-place\n") && text.trim_end().ends_with('>'),
        last_lines(&text, 4),
    );
    terminal.session.resize(size);

    if powershell {
        std::fs::write(inside.join("mouse.ps1"), MOUSE)?;
        terminal.command("cls; 'before'");
        terminal.session.input("iex (Get-Content -Raw mouse.ps1)\r");
        let wanted = Modes::FULL_SCREEN | Modes::MOUSE_CLICKS | Modes::MOUSE_SGR;
        let good = terminal.until(LONG, |terminal, _| {
            terminal.screen.modes().contains(wanted) && terminal.screen.text().contains("click me")
        });
        let hidden = !terminal.screen.text().contains("before");
        report.check(
            "full screen",
            good && hidden,
            format!("{:?}", terminal.screen.modes()),
        );
        let press = MouseEvent::Press(Button::Left);
        let modes = terminal.screen.modes();
        if let Some(bytes) = mouse::encode(press, Mods::default(), 4, 9, modes) {
            terminal.session.report(bytes);
        }
        let good = terminal.until(LONG, |terminal, _| {
            terminal.session.activity() == Activity::Prompt
        });
        let text = terminal.screen.text();
        let modes = terminal.session.modes();
        report.check(
            "a click gets to the program",
            good && text.contains("got [<0;10;5M"),
            last_lines(&text, 3),
        );
        let good =
            !modes.intersects(Modes::FULL_SCREEN | Modes::ANY_MOUSE) && text.contains("before");
        report.check("and back", good, format!("{modes:?}"));
    }

    // --- the end

    let idle = cpu_while_idle();
    // Windows counts in steps of 15.6 ms. PowerShell and the console may have a thought of their own.
    let good = idle.split(' ').count() > 1
        && idle
            .split(' ')
            .filter_map(|one| one.split_once('='))
            .all(|(name, time)| {
                let most = if name == "bex-cli" { 0.0 } else { 16.0 };
                time.parse::<f64>().is_ok_and(|time| time <= most)
            });
    report.check("no work while idle", good, format!("{idle} ms in 5 s"));

    let (shell_id, at) = (terminal.session.process(), terminal.session.folder());
    terminal.session.input("exit 7\r");
    let good = terminal.until(LONG, |terminal, _| terminal.has_ended());
    let status = terminal.session.status();
    report.check(
        "exit code",
        good && status == Status::Exited(7),
        format!("{status:?}"),
    );
    let left = wait_for_no(&before);
    report.check(
        "nothing left after exit",
        left.is_empty(),
        format!("{left:?}"),
    );

    terminal.session.restart();
    let good = terminal.until_prompt();
    let (new, now) = (terminal.session.process(), terminal.session.folder());
    report.check(
        "starts again",
        good && new.is_some() && new != shell_id,
        format!("process {shell_id:?}, then {new:?}"),
    );
    terminal.command("echo again");
    let good = terminal.screen.text().contains("\nagain") && now == at;
    report.check("in the same folder", good, show(&now));

    // A window program stays, a console program goes with the terminal.
    terminal.session.input(format!("{ping}\r"));
    terminal.until(LONG, |terminal, _| terminal.screen.text().contains("TTL="));
    let start = Instant::now();
    terminal.session.close();
    let calling = start.elapsed();
    let good = terminal.session.wait_closed(LONG);
    report.check(
        "closing with a program that runs",
        good,
        format!(
            "the call took {:.2} ms, all gone after {:.0} ms",
            ms(calling),
            ms(start.elapsed())
        ),
    );
    let left = wait_for_no(&before);
    report.check(
        "nothing left after closing",
        left.is_empty(),
        format!("{left:?}"),
    );
    drop(terminal);

    // --- what one terminal leaves behind in Bex

    let rounds = |count| {
        for _ in 0..count {
            let mut terminal = Terminal::start(Launch::new(shell.clone(), folder.local()), size);
            terminal.until_prompt();
            terminal.session.close();
            terminal.session.wait_closed(LONG);
        }
        std::thread::sleep(Duration::from_secs(6)); // workers go after 5
        counts()
    };
    let (first, second) = (rounds(5), rounds(15));
    report.check(
        "handles and threads after 5 and 20 terminals",
        second.0 <= first.0 + 2 && second.1 <= first.1,
        format!("{first:?}, {second:?}"),
    );
    let left = wait_for_no(&before);
    report.check("no processes either", left.is_empty(), format!("{left:?}"));

    if powershell {
        // Takes no notice of being closed. Windows gives it five seconds.
        std::fs::write(folder.path.join("stubborn.ps1"), STUBBORN)?;
        let mut terminal = Terminal::start(Launch::new(shell.clone(), folder.local()), size);
        terminal.until_prompt();
        terminal
            .session
            .input("iex (Get-Content -Raw stubborn.ps1)\r");
        let runs = terminal.until(LONG, |terminal, _| {
            terminal.screen.text().contains("\nstubborn")
        });
        let start = Instant::now();
        terminal.session.close();
        let good = terminal.session.wait_closed(LONG);
        let left = wait_for_no(&before);
        report.check(
            "closing a program that ignores it",
            runs && good && left.is_empty(),
            format!("gone after {:.0} ms, {left:?}", ms(start.elapsed())),
        );
    }

    // --- what a person can set

    let mut launch = Launch::new(shell.clone(), folder.local());
    launch.environment = vec![
        ("BEX_TEST".into(), Some("a=b שלום %x% \"q\"".into())),
        ("PROMPT".into(), Some("mine$G".into())),
        ("OS".into(), None),
    ];
    let mut terminal = Terminal::start(launch, size);
    terminal.until_prompt();
    terminal.command(match powershell {
        true => "\"<$env:BEX_TEST> <$env:OS> <$env:TERM_PROGRAM> <$env:WT_SESSION>\"",
        false => "echo ^<%BEX_TEST%^> ^<%OS%^> ^<%TERM_PROGRAM%^>",
    });
    let text = terminal.screen.text();
    let wanted = match powershell {
        true => "\n<a=b שלום %x% \"q\"> <> <Bex> <>\n",
        false => "\n<a=b שלום %x% \"q\"> <%OS%> <Bex>\n",
    };
    report.check("environment", text.contains(wanted), last_lines(&text, 3));
    if kind == ShellKind::Cmd {
        let prompt = last_line(&text) == "mine>";
        terminal.command("cd ..");
        let at = terminal.session.folder();
        let parent = folder.path.parent().and_then(LocalPath::from_path);
        report.check(
            "a prompt of one's own",
            prompt && same(at.clone(), parent),
            show(&at),
        );
    }
    terminal.command(match powershell {
        true => "\"<$env:POWERSHELL_UPDATECHECK> <$env:POWERSHELL_TELEMETRY_OPTOUT>\"",
        false => "echo ^<%POWERSHELL_UPDATECHECK%^> ^<%POWERSHELL_TELEMETRY_OPTOUT%^>",
    });
    let text = terminal.screen.text();
    report.check(
        "PowerShell 7 calls nobody",
        text.contains("\n<Off> <1>\n"),
        last_lines(&text, 3),
    );
    drop(terminal);

    let own = Shell::custom(
        "Mine",
        "\"%SystemRoot%\\System32\\cmd.exe\" /k echo \"from the line\"",
    );
    let mut terminal = Terminal::start(Launch::new(own, folder.local()), size);
    terminal.until_prompt();
    let text = terminal.screen.text();
    report.check(
        "a shell of one's own",
        text.contains("\"from the line\"\n"),
        last_lines(&text, 3),
    );
    drop(terminal);

    let gone = Shell::custom("Gone", r"C:\not\there\shell.exe");
    let mut terminal = Terminal::start(Launch::new(gone, None), size);
    terminal.until(LONG, |terminal, _| terminal.has_ended());
    let status = terminal.session.status();
    let good =
        matches!(&status, Status::Failed(e) if e.kind() == bex_core::error::ErrorKind::NotFound);
    report.check("a shell that isn't there", good, format!("{status:?}"));

    let nowhere = LocalPath::parse(r"C:\not\there");
    let mut terminal = Terminal::start(Launch::new(shell.clone(), nowhere), size);
    let good = terminal.until_prompt();
    report.check(
        "a folder that isn't there",
        good,
        show(&terminal.session.folder()),
    );
    drop(terminal);

    // Every administrator's Windows shares its drives with itself.
    let share = LocalPath::parse(r"\\localhost\C$\Windows");
    if share.as_ref().is_some_and(|at| at.to_path_buf().is_dir()) {
        check_share(report, Launch::new(shell, share), size);
    }
    Ok(())
}

/// Command Prompt needs a drive letter there, which nobody should see or find afterwards.
fn check_share(report: &mut Report<'_>, launch: Launch, size: Size) {
    let before = drives();
    let mut terminal = Terminal::start(launch.clone(), size);
    terminal.until_prompt();
    let at = terminal.session.folder();
    terminal.until(Duration::from_millis(100), |_, _| false);
    let prompt = last_line(&terminal.screen.text());
    let good = at.is_some() && at == launch.folder;
    report.check(
        "a folder on a share",
        good,
        format!("{}, {prompt}", show(&at)),
    );
    terminal.command("cd Fonts");
    let fonts = terminal.session.folder();
    let wanted = launch.folder.as_ref().and_then(|at| at.join("Fonts"));
    let good = fonts.is_some() && fonts == wanted;
    report.check("and one in it", good, show(&fonts));
    let during = drives();
    terminal.session.input("exit\r");
    terminal.until(LONG, |terminal, _| terminal.has_ended());
    terminal.session.restart();
    terminal.until_prompt();
    let now = terminal.session.folder();
    let good = now.is_some() && now == wanted;
    report.check("starts again on the share", good, show(&now));
    let start = Instant::now();
    terminal.session.close();
    let good = terminal.session.wait_closed(LONG);
    let took = ms(start.elapsed());
    let after = drives();
    report.check(
        "no drive letter stays",
        good && after == before,
        format!("{before}, then {during}, {after} at the end, closed in {took:.0} ms"),
    );
}

fn drives() -> String {
    ('A'..='Z')
        .filter(|letter| Path::new(&format!("{letter}:\\")).exists())
        .collect()
}

fn check_keys(report: &mut Report<'_>, terminal: &mut Terminal) {
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    for (name, key, mods, wanted) in [
        ("Shift+Enter", "enter", shift, "Enter Shift"),
        ("Ctrl+Enter", "enter", ctrl(), "Enter Control"),
        ("Ctrl+Space", "space", ctrl(), "Spacebar Control"),
        ("F5", "f5", Mods::default(), "F5 0"),
        ("Ctrl+Left", "left", ctrl(), "LeftArrow Control"),
        ("Shift+Tab", "tab", shift, "Tab Shift"),
        (
            "Alt+x",
            "x",
            Mods {
                alt: true,
                ..Mods::default()
            },
            "X Alt",
        ),
        ("Escape", "escape", Mods::default(), "Escape 0"),
        ("Ctrl+Backspace", "backspace", ctrl(), "Backspace Control"),
        ("Ctrl+[", "[", ctrl(), "Oem4 Control"),
        (
            "Ctrl+Shift+K",
            "k",
            Mods {
                shift: true,
                ..ctrl()
            },
            "K Shift, Control",
        ),
        ("Delete", "delete", Mods::default(), "Delete 0"),
    ] {
        terminal.command("cls");
        terminal
            .session
            .input("$k=[Console]::ReadKey($true); \"<$($k.Key) $($k.Modifiers)>\"\r");
        terminal.until(LONG, |terminal, _| {
            terminal.session.activity() == Activity::Running
        });
        std::thread::sleep(Duration::from_millis(150));
        let action = terminal.press(key, mods);
        if !matches!(action, Action::Send(_)) {
            report.check(name, false, format!("{action:?}"));
            terminal.command("x");
            continue;
        }
        terminal.until(Duration::from_secs(3), |terminal, _| {
            terminal.session.activity() == Activity::Prompt
        });
        let text = terminal.screen.text();
        let line = text
            .lines()
            .find(|line| line.starts_with('<'))
            .unwrap_or("nothing")
            .to_owned();
        let good =
            line == format!("<{wanted}>") || line == format!("<{}>", wanted.replace(" 0", " None"));
        report.check(name, good, line);
    }
}

fn finish(report: Report<'_>) -> Result<(), Failure> {
    let failed = report.failed.len();
    writeln!(
        report.out,
        "{} of {} ok",
        report.count - failed,
        report.count
    )?;
    match failed {
        0 => Ok(()),
        _ => Err(
            bex_core::error::Error::other(format!("failed: {}", report.failed.join("; "))).into(),
        ),
    }
}

fn clear(kind: &ShellKind) -> &'static str {
    match kind {
        ShellKind::Cmd | ShellKind::PowerShell => "cls",
        _ => "clear",
    }
}

fn show(folder: &Option<LocalPath>) -> String {
    folder
        .as_ref()
        .map_or("none".into(), |folder| folder.display().into_owned())
}

/// Which of the lines "number 1" and so on aren't there, and how many are there more than once.
fn count_numbers(text: &str, last: u32) -> (Vec<u32>, usize) {
    let mut found: Vec<u32> = text
        .lines()
        .filter_map(|line| line.trim_end().strip_prefix("number ")?.parse().ok())
        .collect();
    let all = found.len();
    found.sort();
    found.dedup();
    let missing = (1..=last).filter(|number| found.binary_search(number).is_err());
    (missing.collect(), all - found.len())
}

fn last_line(text: &str) -> String {
    text.lines().last().unwrap_or_default().to_owned()
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    format!("{:?}", &lines[lines.len().saturating_sub(count)..])
}

/// What PowerShell says to a question about processes.
fn ask(question: &str) -> String {
    if cfg!(not(windows)) {
        return String::new();
    }
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", question])
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        Err(e) => e.to_string(),
    }
}

/// Every process with this one as its parent, and every `ping`, which only this test starts.
fn processes() -> Vec<String> {
    let answer = ask(&format!(
        "Get-CimInstance Win32_Process | ? {{ $_.Name -eq 'PING.EXE' -or \
         ($_.ParentProcessId -eq {} -and $_.ProcessId -ne $PID) }} | % {{ \"$($_.Name) $($_.ProcessId)\" }}",
        std::process::id()
    ));
    answer.lines().map(str::to_owned).collect()
}

/// What is there and wasn't, once that has had a moment to end.
fn wait_for_no(before: &[String]) -> Vec<String> {
    let mut left = Vec::new();
    for _ in 0..5 {
        left = processes();
        left.retain(|process| !before.contains(process));
        if left.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    left
}

/// Open handles and threads of this process.
fn counts() -> (usize, usize) {
    let answer = ask(&format!(
        "$p=Get-Process -Id {}; \"$($p.HandleCount) $($p.Threads.Count)\"",
        std::process::id()
    ));
    let mut numbers = answer
        .split_whitespace()
        .filter_map(|number| number.parse().ok());
    let mut next = || numbers.next().unwrap_or_default();
    (next(), next())
}

/// Processor time of this process, the shell and its console over 5 seconds at the prompt, in milliseconds. Asked in
/// one go, so that asking isn't counted.
fn cpu_while_idle() -> String {
    std::thread::sleep(Duration::from_secs(6)); // workers go after 5
    ask(&format!(
        "$ids=@({0})+@(Get-CimInstance Win32_Process -Filter 'ParentProcessId={0}' | \
         ? ProcessId -ne $PID | % ProcessId); $ps=$ids | % {{ Get-Process -Id $_ }}; \
         $a=$ps | % {{ $_.TotalProcessorTime.TotalMilliseconds }}; Start-Sleep 5; \
         $ps | % {{ $_.Refresh() }}; $i=0; \
         ($ps | % {{ \"$($_.Name)=$($_.TotalProcessorTime.TotalMilliseconds-$a[$i])\"; $i++ }}) -join ' '",
        std::process::id()
    ))
}
