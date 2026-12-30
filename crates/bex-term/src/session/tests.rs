//! With a real shell on the Mac, and without one for what the UI sees.

use super::*;
use crate::screen::{Cell, Row};

fn detached(columns: u16, rows: u16) -> Session {
    Session::detached(Size::new(columns, rows), Options::default())
}

#[test]
fn news() {
    let shell = Shell::new(
        "cmd",
        "Command Prompt",
        ShellKind::Cmd,
        r"C:\W\cmd.exe".into(),
    );
    let shared = Session::detached(Size::new(20, 4), Options::default());
    assert_eq!(shared.take_news(), News::default());
    shared.feed(b"\x1b]0;make\x07\x07hi\x1b]9;9;\"/tmp/a b\"\x07\x1b]52;c;aGk=\x07");
    let news = shared.take_news();
    assert!(news.title && news.bell && news.screen);
    assert_eq!(news.copy.as_deref(), Some("hi"));
    assert_eq!(shared.title().as_deref(), Some("make"));
    assert_eq!(
        shared.take_news(),
        News {
            screen: true,
            ..News::default()
        }
    );

    shared.feed(b"\x1b]133;D;5\x07\x1b]133;A\x07$ \x1b]133;B\x07");
    assert!(shared.take_news().activity);
    assert_eq!(
        (shared.activity(), shared.last_exit_code()),
        (Activity::Prompt, Some(5))
    );
    shared.feed(b"\x1b]133;C\x07");
    assert_eq!(shared.activity(), Activity::Running);

    for (title, shown) in [
        (r"C:\WINDOWS\system32\cmd.exe", None),
        (r"Administrator: C:\WINDOWS\system32\cmd.exe", None),
        (r"Command Prompt - ping  127.0.0.1", Some("ping 127.0.0.1")),
        (
            r"C:\WINDOWS\system32\cmd.exe - ping  127.0.0.1",
            Some("ping 127.0.0.1"),
        ),
        ("vim - notes.txt", Some("vim - notes.txt")),
        ("  ", None),
    ] {
        assert_eq!(shown_title(title, &shell).as_deref(), shown, "{title}");
    }
}

/// Any file can say where the shell is. It must not send people to a server that they don't know.
#[test]
fn folders_on_servers_need_the_secret() {
    let session = |folder: Option<&str>, kind| {
        let mut launch = Launch::new(Shell::new("x", "x", kind, String::new()), None);
        launch.folder = folder.and_then(LocalPath::parse);
        let size = Size::new(20, 4);
        let session = Session::new(launch, size, Options::default(), Box::new(|| {}));
        let secret = session.shared.run.lock().secret.clone();
        (session, secret)
    };
    let at = |session: &Session| session.folder().map(|at| at.display().into_owned());
    let say = |folder: &str| format!("\x1b]9;9;{folder}\x07");

    let (one, secret) = session(Some(r"C:\x"), ShellKind::Cmd);
    one.feed(say(r"\\evil\share").as_bytes());
    one.feed(format!("\x1b]133;A\x07{}", say(r"\\evil\share")).as_bytes());
    one.feed(format!("\x1b]133;A;aid=0123\x07{}", say(r"\\evil\share")).as_bytes());
    assert_eq!(at(&one).as_deref(), Some(r"C:\x"));
    assert!(!one.take_news().folder);
    // A drive is the person's own.
    one.feed(say(r"D:\y").as_bytes());
    assert_eq!(at(&one).as_deref(), Some(r"D:\y"));
    let prompt = format!("\x1b]133;A;aid={secret}\x07");
    one.feed(format!("{prompt}{}", say(r"\\srv\share\a")).as_bytes());
    assert_eq!(at(&one).as_deref(), Some(r"\\srv\share\a"));
    // One prompt, one folder. The secret doesn't last, and is another one for the next shell.
    one.feed(say(r"\\evil\share").as_bytes());
    assert_eq!(at(&one).as_deref(), Some(r"\\srv\share\a"));
    assert!(secret.len() == 32 && session(None, ShellKind::Cmd).1 != secret);

    // On the server where the terminal was opened, and in Linux.
    let (two, _) = session(Some(r"\\srv\share"), ShellKind::Other);
    two.feed(say(r"\\SRV\other").as_bytes());
    assert_eq!(at(&two).as_deref(), Some(r"\\SRV\other"));
    two.feed(say(r"\\evil\share").as_bytes());
    assert_eq!(at(&two).as_deref(), Some(r"\\SRV\other"));
    let (three, _) = session(None, ShellKind::Wsl("U".into()));
    three.feed(b"\x1b]7;file://host/home/me\x07");
    assert_eq!(at(&three).as_deref(), Some(r"\\wsl.localhost\U\home\me"));

    // The prompt of Git Bash names its folder in the title too, for when nothing of Bex's is left in it.
    let (git, secret) = session(Some(r"C:\x"), ShellKind::GitBash);
    git.feed(format!("\x1b]133;A;aid={secret}\x1b\\\x1b]9;9;/d/a b\x1b\\").as_bytes());
    assert_eq!(at(&git).as_deref(), Some(r"D:\a b"));
    git.feed(b"\x1b]0;MINGW64:/c/Users\x07");
    assert_eq!(at(&git).as_deref(), Some(r"C:\Users"));
    git.feed(b"\x1b]0;MINGW64:/usr/bin\x07\x1b]0;MINGW64://elsewhere/share\x07");
    assert_eq!(at(&git).as_deref(), Some(r"C:\Users"));
}

/// Who hears of something that a program did can see what it showed before that.
#[test]
fn the_screen_comes_with_its_news() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let session = Arc::new(detached(20, 4));
    let writer = {
        let session = session.clone();
        thread::spawn(move || {
            for number in 0..5000 {
                let copied = STANDARD.encode(format!("{number:04}"));
                session.feed(format!("{number:04}\x1b]52;c;{copied}\x07\r").as_bytes());
            }
        })
    };
    let mut screen = Screen::new();
    while !writer.is_finished() {
        let news = session.take_news();
        if news.screen {
            session.update(&mut screen);
        }
        if let Some(number) = news.copy {
            assert!(screen.text() >= number, "{} {number}", screen.text());
        }
    }
    writer.join().unwrap();
}

/// A program can't fill the memory with what takes no room on the screen.
#[test]
fn memory_has_an_end() {
    let session = detached(20, 4);
    session.feed("a".as_bytes());
    let marks = "\u{301}".repeat(8000);
    for _ in 0..100 {
        session.feed(marks.as_bytes());
    }
    let mut screen = Screen::new();
    session.update(&mut screen);
    let combining = |screen: &Screen| screen.rows()[0].extra(0).unwrap().combining.clone();
    assert_eq!(combining(&screen).chars().count(), 8);
    session.feed(format!("\x1b]0;{}\x07", "long ".repeat(600)).as_bytes());
    assert!(session.title().unwrap().len() <= 256);
    // Longer than a title can be: the old one stays, and what comes after it is shown.
    session.feed(b"\x1b]0;new\x07\x1b]0;");
    for _ in 0..100 {
        session.feed(&[b'x'; 10_000]);
    }
    session.feed(b"\x07\r\nafter");
    session.update(&mut screen);
    assert_eq!(session.title().as_deref(), Some("new"));
    assert_eq!(screen.rows()[1].text(), "after");
}

/// The console reads a certain number of bytes at a time, from where it stopped.
#[test]
fn sequences_are_read_whole() {
    /// What a pipe holds, and what was read from it.
    #[derive(Default)]
    struct Pipe {
        waiting: Vec<u8>,
        reads: Vec<Vec<u8>>,
    }
    /// The pipe's reader. Like the console it takes what there is, but only so much.
    #[derive(Clone, Default)]
    struct Reader(Arc<Mutex<Pipe>>, usize);
    impl Reader {
        fn read(&self) {
            let pipe = &mut *self.0.lock();
            while !pipe.waiting.is_empty() {
                let length = pipe.waiting.len().min(self.1);
                pipe.reads.push(pipe.waiting.drain(..length).collect());
            }
        }
    }
    impl Write for Reader {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().waiting.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.read();
            Ok(())
        }
    }
    let end = b"\x1b[201~";
    for at_once in [READ_AT_ONCE, 4096] {
        for length in (0..600).chain(4000..4200).chain([100_000]) {
            let reader = Reader(Arc::default(), at_once);
            let mut input = Input {
                to: Box::new(reader.clone()),
                unread: 0,
            };
            // Something from before is still on its way, and more keys come after it.
            input.write(b"\x1b[A").unwrap();
            let text = [
                &vec![b'x'; length],
                &end[..],
                b"\x1b[27;1;27;1;0;1_\x1b[27;1;27;0;0;1_",
            ];
            input.write(&text.concat()).unwrap();
            input.write(b"\x1b[B").unwrap();
            reader.read();
            for read in &reader.0.lock().reads {
                let last = read.iter().rposition(|byte| *byte == 0x1b);
                let whole = last.is_none_or(|at| {
                    let ends = |byte: &u8| (0x40..0x7f).contains(byte) && *byte != b'[';
                    read[at..].iter().any(ends)
                });
                assert!(
                    whole,
                    "{length} {at_once}: {:?}",
                    String::from_utf8_lossy(read)
                );
            }
            let all = reader.0.lock().reads.concat();
            assert_eq!(all.len(), 3 + text.concat().len() + 3);
        }
    }
}

#[test]
fn copies_only_what_changed() {
    let session = detached(20, 4);
    let mut screen = Screen::new();
    session.feed(b"one\r\ntwo\r\nthree");
    assert!(session.update(&mut screen));
    assert!(!session.update(&mut screen));
    let stamps = |screen: &Screen| {
        screen
            .rows()
            .iter()
            .map(crate::Row::stamp)
            .collect::<Vec<_>>()
    };
    let before = stamps(&screen);
    session.feed(b"\x1b[2;1Htwo2");
    assert!(session.update(&mut screen));
    let after = stamps(&screen);
    let same: Vec<bool> = before.iter().zip(&after).map(|(a, b)| a == b).collect();
    assert_eq!(same, [true, false, true, true]);
    // Written again but the same: nothing to draw.
    session.feed(b"\x1b[2;1Htwo2");
    assert!(!session.update(&mut screen));
    // A second view gets everything, and then the first one again.
    let mut other = Screen::new();
    assert!(session.update(&mut other));
    assert_eq!(other.text(), "one\ntwo2\nthree");
    session.feed(b"\x1b[1;1HONE");
    session.update(&mut other);
    session.update(&mut screen);
    assert_eq!(screen.text(), "ONE\ntwo2\nthree");
}

#[test]
fn selects_and_copies() {
    let session = detached(10, 6);
    session.feed("0123456789abc\r\nשלום 漢字x\r\nC:\\a\\b.txt:5".as_bytes());
    let at = |row, column, right_half| At {
        row,
        column,
        right_half,
    };
    session.select(Select::Text, at(0, 2, false));
    session.extend_selection(at(1, 1, true));
    assert_eq!(session.selected_text().as_deref(), Some("23456789ab")); // wrapped, so one line
    let mut screen = Screen::new();
    session.update(&mut screen);
    assert_eq!(
        (screen.selected(0), screen.selected(1), screen.selected(2)),
        (Some(2..10), Some(0..2), None)
    );
    session.select(Select::Words, at(3, 4, false));
    assert_eq!(session.selected_text().as_deref(), Some("C:\\a\\b.txt:5"));
    // A click on half of a wide character takes all of it.
    session.select(Select::Text, at(2, 5, false));
    session.extend_selection(at(2, 5, true));
    assert_eq!(session.selected_text().as_deref(), Some("漢"));
    session.update(&mut screen);
    assert_eq!(screen.selected(2), Some(5..7));
    session.select_all();
    let all = session.selected_text().unwrap().replace("\r\n", "\n");
    assert_eq!(all, "0123456789abc\nשלום 漢字x\nC:\\a\\b.txt:5");
    assert!(session.clear_selection() && session.selected_text().is_none());
    // A click without a drag selects nothing.
    session.select(Select::Text, at(0, 2, false));
    session.update(&mut screen);
    assert!(!screen.has_selection());
}

#[test]
fn history() {
    let session = detached(20, 5);
    for line in 0..100 {
        session.feed(format!("line {line}\r\n").as_bytes());
    }
    let mut screen = Screen::new();
    session.scroll(Scroll::Above(10));
    session.update(&mut screen);
    assert_eq!(
        (screen.scroll().above, screen.rows()[0].text().as_str()),
        (10, "line 10")
    );
    // New output doesn't move the view of somebody who reads.
    session.feed(b"more\r\n");
    session.update(&mut screen);
    assert_eq!(screen.rows()[0].text(), "line 10");
    assert_eq!(screen.cursor(), None);
    session.scroll(Scroll::PageUp);
    session.update(&mut screen);
    assert_eq!(screen.scroll().above, 5);
    session.input("x");
    session.update(&mut screen);
    assert_eq!(screen.scroll().below, 0);
    session.clear();
    session.update(&mut screen);
    assert_eq!(
        (screen.scroll().above, screen.rows()[3].text().as_str()),
        (0, "more")
    );
}

#[test]
fn finds() {
    let session = detached(12, 4);
    let wait = |session: &Session| loop {
        if let Some(found) = session.take_news().found {
            return (found.current, found.total);
        }
        thread::sleep(Duration::from_millis(1));
    };
    for line in 0..50 {
        session.feed(format!("number {line} Needle\r\n").as_bytes()); // wraps
    }
    session.find("needle", false);
    assert_eq!(wait(&session), (50, 50));
    assert_eq!(session.selected_text().as_deref(), Some("Needle"));
    session.find_next(Direction::Up);
    assert_eq!(wait(&session), (49, 50));
    session.find_next(Direction::Down);
    session.take_news();
    session.find_next(Direction::Down);
    assert_eq!(wait(&session).1, 50);
    session.find("needle", true);
    assert_eq!(wait(&session), (0, 0));
    session.find("number 7 n", false);
    assert_eq!(wait(&session), (1, 1));
    let mut screen = Screen::new();
    session.update(&mut screen);
    let marked: Vec<_> = (0..4)
        .flat_map(|row| screen.matches(row).map(move |range| (row, range)))
        .collect();
    assert_eq!(marked.len(), 1);
    assert!(screen.rows()[marked[0].0].text().starts_with("number 7"));
    // New output: they can be counted again, and nothing moves.
    session.find("needle", false);
    assert_eq!(wait(&session).1, 50);
    session.find_next(Direction::Up);
    let before = wait(&session);
    session.feed(b"needle needle\r\n");
    session.update(&mut screen);
    let (selected, above) = (session.selected_text(), screen.scroll().above);
    session.count_matches();
    assert_eq!(wait(&session), (before.0, 52));
    session.update(&mut screen);
    assert_eq!(
        (session.selected_text(), screen.scroll().above),
        (selected, above)
    );
    session.clear_selection();
    session.count_matches();
    assert_eq!(wait(&session), (0, 52));

    session.find("", false);
    session.update(&mut screen);
    assert!((0..4).all(|row| screen.matches(row).next().is_none()) && !screen.has_selection());
}

/// `cargo test --release -p bex-term how_long -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn how_long_counting_takes() {
    for columns in [120, 240] {
        let session = detached(columns, 50);
        let line = "the quick brown fox jumps over the lazy dog ".repeat(6);
        for number in 0..10_100 {
            let text = format!("{number} {}\r\n", &line[..usize::from(columns) - 20]);
            session.feed(text.as_bytes());
        }
        for text in ["fox", "needle", "zzz"] {
            session
                .shared
                .emulator
                .lock()
                .highlight(Query::new(text, false));
            let start = Instant::now();
            let found = session.shared.emulator.lock().count_matches();
            println!(
                "{columns} columns, {text}: {found:?} in {:?}",
                start.elapsed()
            );
        }
    }
}

#[test]
fn answers_programs() {
    let mut emulator = Emulator::new(
        Size {
            cell: (10, 20),
            ..Size::new(80, 24)
        },
        10,
        Palette::DARK,
    );
    let mut asked = |question: &str| {
        String::from_utf8(emulator.feed(question.as_bytes()).replies)
            .unwrap()
            .replace('\x1b', "^")
    };
    assert_eq!(asked("\x1b[6n"), "^[1;1R");
    assert_eq!(asked("\x1b[c"), "^[?6c");
    assert_eq!(asked("\x1b[18t"), "^[8;24;80t");
    assert_eq!(asked("\x1b[14t"), "^[4;480;800t");
    assert_eq!(asked("\x1b]11;?\x07"), "^]11;rgb:0c0c/0c0c/0c0c\x07");
    assert_eq!(
        asked("\x1b]52;c;?\x07"),
        "",
        "the clipboard is nobody's business"
    );
}

/// The console draws its screen from the top after a change of size. The line there has to be the same one for us.
#[test]
fn another_size_keeps_the_first_line() {
    let new = |lines: std::ops::Range<u32>, long: &str| {
        let mut emulator = Emulator::new(Size::new(20, 10), 1000, Palette::DARK);
        for line in lines {
            emulator.feed(format!("line {line}{long}\r\n").as_bytes());
        }
        emulator
    };
    let rows = |emulator: &mut Emulator| {
        let mut screen = Screen::new();
        emulator.update(&mut screen);
        let rows: Vec<String> = screen.rows().iter().map(Row::text).collect();
        (
            rows,
            screen.cursor().map(|cursor| cursor.row),
            screen.scroll().above,
        )
    };
    // Taller, with a history: empty rows come below, and nothing comes back from the history.
    let mut emulator = new(0..50, "");
    assert_eq!(rows(&mut emulator).0[0], "line 41");
    emulator.resize(Size::new(20, 14));
    let (text, cursor, above) = rows(&mut emulator);
    assert_eq!(
        (
            text[0].as_str(),
            text[8].as_str(),
            text[9].as_str(),
            cursor,
            above
        ),
        ("line 41", "line 49", "", Some(9), 41)
    );
    // Shorter: only as much goes into the history as has no room.
    emulator.resize(Size::new(20, 12));
    assert_eq!(
        (rows(&mut emulator).0[0].as_str(), rows(&mut emulator).2),
        ("line 41", 41)
    );
    emulator.resize(Size::new(20, 5));
    assert_eq!(
        (rows(&mut emulator).0[0].as_str(), rows(&mut emulator).1),
        ("line 46", Some(4))
    );

    // Narrower, with room below: the lines get longer downwards.
    let mut emulator = new(0..3, " is not short"); // 19 or 20 letters
    emulator.resize(Size::new(12, 10));
    let (text, cursor, above) = rows(&mut emulator);
    assert_eq!(
        (text[0].as_str(), text[1].as_str(), text[2].as_str()),
        ("line 0 is no", "t short", "line 1 is no")
    );
    assert_eq!((cursor, above), (Some(6), 0));
    // Wider again.
    emulator.resize(Size::new(20, 10));
    assert_eq!(
        (rows(&mut emulator).0[2].as_str(), rows(&mut emulator).1),
        ("line 2 is not short", Some(3))
    );

    // The same with a history, and at once with another height.
    let mut emulator = new(0..50, " is not short");
    emulator.resize(Size::new(12, 10));
    assert_eq!(rows(&mut emulator).1, Some(9));
    let first = rows(&mut emulator).0[1].clone(); // the first row is the end of a line
    emulator.resize(Size::new(20, 30));
    let (text, ..) = rows(&mut emulator);
    assert!(text[1].starts_with(&first), "{first} {text:?}");
    // Nothing is lost. A line that began in the history is two lines now, as it is for the console.
    emulator.select_all();
    let all = emulator.selected_text().unwrap().replace('\n', "");
    assert!((0..50).all(|line| all.contains(&format!("line {line} is not short"))));

    // Below a full-screen program, whose own picture stays too.
    let mut emulator = new(0..50, "");
    emulator.feed(b"\x1b[?1049h\x1b[Hfull screen");
    emulator.resize(Size::new(20, 14));
    assert_eq!(rows(&mut emulator).0[0], "full screen");
    emulator.feed(b"\x1b[?1049l");
    let (text, cursor, above) = rows(&mut emulator);
    assert_eq!((text[0].as_str(), cursor, above), ("line 41", Some(9), 41));

    // The selection goes with its text.
    emulator.select(
        Select::Lines,
        At {
            row: 2,
            column: 0,
            right_half: false,
        },
    );
    assert_eq!(emulator.selected_text().as_deref(), Some("line 43"));
    emulator.resize(Size::new(20, 20));
    assert_eq!(emulator.selected_text().as_deref(), Some("line 43"));
}

#[test]
fn starts_over_clean() {
    let mut emulator = Emulator::new(Size::new(20, 4), 10, Palette::DARK);
    emulator.feed(
        b"old\x1b[?1049h\x1b[?1003h\x1b[?2004h\x1b[31mfull screen\x1b[?25l\x1b[?9001h\x1b[2;3r",
    );
    emulator.start_over();
    let mut screen = Screen::new();
    emulator.update(&mut screen);
    assert_eq!(
        (screen.text().as_str(), screen.scroll().above > 0),
        ("", true)
    );
    assert_eq!(screen.modes(), Modes::WHEEL_SENDS_ARROWS);
    assert_eq!(
        screen.cursor().map(|cursor| (cursor.row, cursor.column)),
        Some((0, 0))
    );
    emulator.feed(b"new");
    emulator.update(&mut screen);
    assert_eq!(screen.rows()[0].cells()[0].text, Palette::DARK.foreground);
}

/// The console of Windows 10 ends every row that it draws. Whoever copies a long line wants it whole all the same.
#[test]
fn joins_the_rows_of_the_old_console() {
    let rows =
        "PS> echo https://example.c\r\nom/a/long/path\r\n\r\nshort\r\nend 漢\r\n字\r\nlast row "
            .as_bytes();
    let take = |hello: &[u8]| {
        let mut emulator = Emulator::new(Size::new(26, 8), 100, Palette::DARK);
        emulator.begin_console();
        emulator.feed(hello);
        emulator.feed(rows);
        emulator
    };
    let copied = |emulator: &mut Emulator| {
        emulator.select_all();
        emulator.selected_text().unwrap_or_default()
    };
    let address = |emulator: &Emulator, row, column| match emulator.link(row, column)?.target {
        crate::LinkTarget::Web(address) => Some(address),
        _ => None,
    };
    let count = |emulator: &mut Emulator| {
        emulator.highlight(Query::new("example.com", false));
        emulator.count_matches().total
    };
    // It says nothing of itself.
    let mut old = take(b"");
    assert_eq!(
        copied(&mut old),
        "PS> echo https://example.com/a/long/path\n\nshort\nend 漢\n字\nlast row"
    );
    let whole = Some("https://example.com/a/long/path".to_owned());
    assert_eq!(
        (address(&old, 0, 20), address(&old, 1, 3)),
        (whole.clone(), whole)
    );
    assert_eq!(count(&mut old), 1);

    // One of Windows 11 asks for Windows keys first. It leaves the ends of long lines to the terminal, so an end that it
    // sends is one.
    let mut new = take(b"\x1b[?9001h\x1b[?1004h");
    assert!(copied(&mut new).starts_with("PS> echo https://example.c\nom/a/long/path\n"));
    assert_eq!(address(&new, 0, 20).as_deref(), Some("https://example.c"));
    assert_eq!(count(&mut new), 0);
    // Also after a program has switched them off.
    new.feed(b"\x1b[?9001l");
    assert!(copied(&mut new).starts_with("PS> echo https://example.c\n"));

    // A wide character in the last two cells, and a new shell in the same terminal.
    let mut wide = Emulator::new(Size::new(6, 4), 100, Palette::DARK);
    wide.feed(b"\x1b[?9001h");
    wide.start_over();
    wide.begin_console();
    wide.feed("abcd漢\r\n字".as_bytes());
    assert_eq!(copied(&mut wide).trim(), "abcd漢字");
    // The guess is not for another size: there the console and the terminal have to count alike.
    wide.resize(Size::new(12, 4));
    assert_eq!(copied(&mut wide).trim(), "abcd漢\n字");
}

/// As recorded from the console of Windows 10 22H2: it writes the space at the end of a row, also after lines that are
/// a little shorter than the window.
#[test]
fn joins_rows_that_end_in_a_space() {
    let copied = |hello: &[u8], rows: &str| {
        let mut emulator = Emulator::new(Size::new(12, 12), 100, Palette::DARK);
        emulator.begin_console();
        emulator.feed(hello);
        emulator.feed(rows.as_bytes());
        emulator.select_all();
        emulator.selected_text().unwrap_or_default()
    };
    let words = "small files \r\nsmall files \x08\r\nend\r\n";
    for (rows, wanted) in [
        (words, "small files small files end"),
        ("of 漢字漢字 \r\nend", "of 漢字漢字 end"),
        // Not written, or erased after that.
        ("small files\r\nend", "small files\nend"),
        ("small files \r\x1b[K0123456789a\r\nend", "0123456789a\nend"),
        // Filled up, and nothing or an indented line below.
        ("0123456789  \r\nend", "0123456789\nend"),
        ("0123456789a \r\n\r\nend", "0123456789a\n\nend"),
        ("0123456789a \r\n end", "0123456789a\n end"),
        // A table that PowerShell has cut.
        (
            "1 C:\\Prog... \r\n2 C:\\Prog…  \r\nend",
            "1 C:\\Prog...\n2 C:\\Prog…\nend",
        ),
        ("1 C:\\Progr… \r\nend", "1 C:\\Progr…\nend"),
        ("Is it here. \r\nend", "Is it here. end"),
    ] {
        assert_eq!(copied(b"", rows).trim_end(), wanted, "{rows:?}");
    }
    // The console of Windows 11 says where lines end.
    assert_eq!(
        copied(b"\x1b[?9001h", words).trim_end(),
        "small files\nsmall files\nend"
    );
}

#[test]
fn finds_letters_of_two_cells() {
    let mut emulator = Emulator::new(Size::new(8, 4), 100, Palette::DARK);
    emulator.feed("שלום漢字かな漢字".as_bytes()); // the last two are on the second row
    emulator.highlight(Query::new("字か", false));
    assert_eq!(
        emulator.find(Direction::Up, true),
        Found {
            total: 1,
            current: 1
        }
    );
    assert_eq!(emulator.selected_text().as_deref(), Some("字か"));
    let mut screen = Screen::new();
    emulator.update(&mut screen);
    let marked: Vec<_> = (0..4)
        .flat_map(|row| screen.matches(row).map(move |range| (row, range)))
        .collect();
    assert_eq!(marked, [(0, 6..8), (1, 0..2)]);
    emulator.highlight(Query::new("ÉCOLE", false));
    emulator.feed("\r\nécole".as_bytes());
    assert_eq!(emulator.find(Direction::Up, true).total, 1);
}

/// Three inputs that `alacritty_terminal` 0.26 ends with a panic, or with lines that don't exist.
#[test]
fn survives_half_characters_and_scrolled_regions() {
    let mut screen = Screen::new();
    // The cursor on the second half of a character that has no first half.
    let mut emulator = Emulator::new(Size::new(12, 6), 20, Palette::DARK);
    emulator.feed("漢字\r\x1b[3P".as_bytes());
    emulator.update(&mut screen);
    assert_eq!(screen.cursor().map(|cursor| cursor.column), Some(0));

    // Reading the history while a program scrolls a part of the screen.
    let mut emulator = Emulator::new(Size::new(12, 6), 20, Palette::DARK);
    emulator.feed(b"one\r\n\x1b[2J");
    emulator.scroll(Scroll::Top);
    emulator.feed(b"\x1b[2;3r\x1b[3;1H\n\n\n\n\n\n");
    emulator.update(&mut screen);
    assert_eq!(
        (screen.scroll().above, screen.rows()[0].text().as_str()),
        (0, "one")
    );

    // A selection with a wide character that didn't fit on the first line.
    let mut emulator = Emulator::new(Size::new(6, 1), 20, Palette::DARK);
    emulator.feed("abcde漢".as_bytes());
    emulator.select_all();
    assert_eq!(emulator.selected_text().as_deref(), Some("abcde漢"));
}

/// What happens with a real shell. On Windows `bex-cli term check` does this.
#[cfg(not(windows))]
mod with_a_shell {
    use std::sync::{Condvar as StdCondvar, Mutex as StdMutex};

    use super::*;
    use crate::shells::{choose, installed};

    /// Counts wakes, and lets a test wait for something.
    #[derive(Clone, Default)]
    struct Wakes(Arc<(StdMutex<usize>, StdCondvar)>);

    impl Wakes {
        fn ring(&self) {
            *self.0.0.lock().unwrap() += 1;
            self.0.1.notify_all();
        }

        fn count(&self) -> usize {
            *self.0.0.lock().unwrap()
        }

        /// Draws at every wake until something is so.
        fn until(
            &self,
            session: &Session,
            what: &str,
            mut is: impl FnMut(&Session, &Screen) -> bool,
        ) {
            let (mut screen, start) = (Screen::new(), Instant::now());
            loop {
                session.take_news();
                session.update(&mut screen);
                if is(session, &screen) {
                    return;
                }
                let text = screen.text();
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "no {what}:\n{text}"
                );
                let count = self.0.0.lock().unwrap();
                drop(
                    self.0
                        .1
                        .wait_timeout(count, Duration::from_millis(20))
                        .unwrap(),
                );
            }
        }
    }

    fn start(command: Option<&str>) -> (Session, Wakes) {
        let shells = installed();
        let mut launch = Launch::new(choose(&shells, Some("sh")).unwrap().clone(), None);
        launch.command = command.map(str::to_owned);
        launch.environment = vec![("PS1".into(), Some("$ ".into()))];
        let wakes = Wakes::default();
        let ring = wakes.clone();
        let session = Session::start(launch, Size::new(60, 10), Options::default(), move || {
            ring.ring()
        });
        (session, wakes)
    }

    fn text(session: &Session) -> String {
        let mut screen = Screen::new();
        session.update(&mut screen);
        screen.text()
    }

    #[test]
    fn runs_a_command_to_its_end() {
        let (session, wakes) = start(Some("printf 'one\\ntwo'; exit 7"));
        wakes.until(&session, "end", |session, _| {
            matches!(session.status(), Status::Exited(_))
        });
        assert_eq!(session.status(), Status::Exited(7));
        assert_eq!(text(&session), "one\ntwo");
        assert!(session.wait_closed(Duration::from_secs(5)));
        assert_eq!(session.process(), None);
    }

    #[test]
    fn types_resizes_and_starts_again() {
        let (session, wakes) = start(None);
        session.input("stty size\r"); // before it runs
        wakes.until(&session, "size", |_, screen| {
            screen.text().contains("10 60")
        });
        session.resize(Size::new(70, 12));
        session.input("sleep 0.1; stty size\r");
        wakes.until(&session, "new size", |_, screen| {
            screen.text().contains("12 70")
        });
        session.input("sleep 100\r");
        thread::sleep(Duration::from_millis(100));
        session.input("\x03");
        session.input("exit 3\r");
        wakes.until(&session, "end", |session, _| {
            session.status() == Status::Exited(3)
        });

        session.restart();
        assert_eq!(text(&session), "");
        session.input("echo again\r");
        wakes.until(&session, "second run", |_, screen| {
            screen.text().contains("\nagain") && screen.scroll().above > 0
        });
        session.close();
        assert!(session.wait_closed(Duration::from_secs(5)));
    }

    #[test]
    fn says_what_is_missing() {
        let launch = Launch::new(Shell::custom("Gone", "/no/such/shell"), None);
        let session = Session::start(launch, Size::new(60, 10), Options::default(), || {});
        assert!(session.wait_closed(Duration::from_secs(5)));
        let Status::Failed(error) = session.status() else {
            panic!("{:?}", session.status());
        };
        assert_eq!(error.kind(), bex_core::error::ErrorKind::NotFound);
        assert_eq!(session.shell().program_name(), "shell");
    }

    /// The UI isn't woken for output that it hasn't come for yet.
    #[test]
    fn a_flood_wakes_once() {
        let (session, wakes) = start(Some(
            "i=0; while [ $i -lt 20000 ]; do echo line $i; i=$((i+1)); done",
        ));
        assert!(session.wait_closed(Duration::from_secs(20)));
        // Once for the first output, once for the first news. The end came before anybody asked.
        assert!(wakes.count() <= 2, "{} wakes", wakes.count());
        assert!(text(&session).ends_with("line 19999"));
    }

    /// Programs that draw a frame in one piece are shown in one piece, or after a while if they forget to end it.
    #[test]
    fn shows_unfinished_updates_after_a_while() {
        let (session, wakes) = start(Some("printf 'a\\033[?2026hb'; sleep 1; printf c"));
        wakes.until(&session, "a alone", |_, screen| screen.text() == "a");
        let start = Instant::now();
        wakes.until(&session, "b", |_, screen| screen.text() == "ab");
        assert!(
            start.elapsed() < Duration::from_millis(600),
            "{:?}",
            start.elapsed()
        );
    }
}

mod whatever_happens {
    use proptest::prelude::*;

    use super::*;

    #[derive(Clone, Debug)]
    enum Step {
        Output(Vec<u8>),
        Size(u16, u16),
        Scroll(Scroll),
        Select(Select, At, At),
        Find(&'static str),
    }

    fn step() -> impl Strategy<Value = Step> {
        let pieces = prop::sample::select(vec![
            "text",
            "\r\n",
            "\r\n\r\n",
            "漢字",
            "שלום",
            "e\u{301}",
            "a rather long line that has to wrap",
            "\t",
            "\x08",
            "\x1b[31m",
            "\x1b[7m",
            "\x1b[0m",
            "\x1b[H",
            "\x1b[2J",
            "\x1b[3J",
            "\x1b[K",
            "\x1b[3;4H",
            "\x1b[2;3r",
            "\x1b[r",
            "\x1b[L",
            "\x1b[M",
            "\x1bM",
            "\x1b[?1049h",
            "\x1b[?1049l",
            "\x1b[?25l",
            "\x1b[?25h",
            "\x1b[2 q",
            "\x1b[?2026h",
            "\x1b[?2026l",
            "\x1b]11;#102030\x07",
            "\x1b]8;;https://a.b\x07",
            "\x1b]8;;\x07",
            "\x1bc",
            "\x1b[5S",
            "\x1b[2T",
            "\x1b[3P",
            "\x1b[3@",
            "\x1b[4X",
            "\x1b#8",
            "\u{200d}",
            "👩‍👩‍👧",
        ]);
        let place =
            (-1isize..9, 0usize..14, any::<bool>()).prop_map(|(row, column, right_half)| At {
                row,
                column,
                right_half,
            });
        let kind = prop::sample::select(vec![
            Select::Text,
            Select::Words,
            Select::Lines,
            Select::Block,
        ]);
        prop_oneof![
            6 => prop::collection::vec(pieces, 1..8).prop_map(|all| Step::Output(all.concat().into_bytes())),
            1 => prop::collection::vec(any::<u8>(), 1..40).prop_map(Step::Output),
            1 => (1u16..14, 1u16..9).prop_map(|(columns, rows)| Step::Size(columns, rows)),
            1 => prop_oneof![Just(Scroll::Up(2)), Just(Scroll::PageDown), Just(Scroll::Top), (0usize..20).prop_map(Scroll::Above)]
                .prop_map(Step::Scroll),
            1 => (kind, place.clone(), place).prop_map(|(kind, from, to)| Step::Select(kind, from, to)),
            1 => prop::sample::select(vec!["t", "line that", "漢", "wrap"]).prop_map(Step::Find),
        ]
    }

    fn take(emulator: &mut Emulator, step: &Step) {
        match step {
            Step::Output(bytes) => drop(emulator.feed(bytes)),
            Step::Size(columns, rows) => drop(emulator.resize(Size::new(*columns, *rows))),
            Step::Scroll(scroll) => emulator.scroll(*scroll),
            Step::Select(kind, from, to) => {
                emulator.select(*kind, *from);
                emulator.extend_selection(*to);
            }
            Step::Find(text) => {
                emulator.highlight(Query::new(text, false));
                emulator.find(Direction::Up, false);
            }
        }
        emulator.selected_text();
        for row in 0..9 {
            emulator.link(row, 3);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 3000, ..ProptestConfig::default() })]

        /// Copying only the changes gives the same picture as copying everything.
        #[test]
        fn the_picture_is_right(steps in prop::collection::vec(step(), 1..12)) {
            let new = || Emulator::new(Size::new(12, 6), 20, Palette::DARK);
            let (mut one, mut two, mut kept) = (new(), new(), Screen::new());
            for step in &steps {
                take(&mut one, step);
                take(&mut two, step);
                one.update(&mut kept);
                let mut fresh = Screen::new();
                two.update(&mut fresh);
                let cells = |screen: &Screen| -> Vec<Vec<Cell>> {
                    screen.rows().iter().map(|row| row.cells().to_vec()).collect()
                };
                prop_assert_eq!(cells(&kept), cells(&fresh));
                prop_assert_eq!(kept.cursor(), fresh.cursor());
                prop_assert_eq!(kept.scroll(), fresh.scroll());
                prop_assert_eq!(kept.background(), fresh.background());
                for row in 0..kept.rows().len() {
                    prop_assert_eq!(kept.selected(row), fresh.selected(row));
                    prop_assert!(kept.matches(row).eq(fresh.matches(row)));
                    prop_assert_eq!(kept.rows()[row].text(), fresh.rows()[row].text());
                    prop_assert_eq!(kept.rows()[row].cells().len(), kept.columns());
                }
            }
        }
    }
}
