//! What typed text means, on made-up disks.

use std::{sync::Arc, time::Instant};

use bex_core::{
    Location,
    testing::{MemBackend, Op, at},
};
use bex_platform::{Changed, Drive, Registration, VolumeInfo};
use gpui::{TestAppContext, TestBackgroundExecutorExt as _};

use super::*;
use crate::{TabKind, register_address_words};

struct Home;

impl Places for Home {
    fn known_folder(&self, which: KnownFolder) -> Option<LocalPath> {
        LocalPath::parse(match which {
            KnownFolder::Profile => r"C:\Users\sam",
            KnownFolder::Downloads => r"D:\Loads",
            KnownFolder::Documents => r"C:\Users\sam\Documents",
            KnownFolder::RoamingAppData => r"C:\Users\sam\AppData\Roaming",
            _ => return None,
        })
    }
    fn drives(&self) -> Vec<Drive> {
        Vec::new()
    }
    fn volume_info(&self, _: &LocalPath) -> bex_core::Result<VolumeInfo> {
        Err(Error::unsupported())
    }
    fn on_drives_changed(&self, _: Changed) -> bex_core::Result<Registration> {
        Err(Error::unsupported())
    }
}

fn variable(name: &str) -> Option<String> {
    match name.to_uppercase().as_str() {
        "TEMP" => Some(r"C:\Users\sam\AppData\Local\Temp".into()),
        "SYSTEMDRIVE" => Some("C:".into()),
        "ROOT" => Some(r"C:\".into()),
        _ => None,
    }
}

/// The disks, and a resolver that looks at them.
fn setup(cx: &mut TestAppContext) -> (MemBackend, Addresses) {
    cx.executor().allow_parking();
    let disk = MemBackend::new();
    for folder in [
        r"C:\Users\sam\Documents",
        r"C:\Users\sam\AppData\Local\Temp\logs",
        r"C:\Users\sam\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup",
        r"C:\Users\public",
        r"C:\work\releases",
        r"C:\work\Release notes",
        r"C:\work\src\cmd",
        r"C:\Windows",
        r"D:\Loads",
        r"\\files01\drops\in",
    ] {
        disk.add_dir(&at(folder));
    }
    disk.add_file(&at(r"C:\work\report.pdf"), "x");
    disk.edit(&at(r"C:\Users\sam\AppData"), |entry| {
        entry.attrs |= Attrs::HIDDEN;
    });
    let backends = Backends::new();
    backends.register(Scheme::Local, {
        let disk = disk.clone();
        move |_, _| Ok(Arc::new(disk.clone()))
    });
    cx.update(|cx| {
        bex_ui::Theme::init(bex_ui::ThemeChoice::Dark, cx);
        crate::init(cx);
    });
    let known = Known::new(Arc::new(Home), variable);
    let addresses = Addresses::new(backends, known, Arc::new(Started::default()));
    (disk, addresses)
}

/// Remembers what would have been started.
#[derive(Default)]
struct Started {
    log: Mutex<Vec<String>>,
    /// `PATH` leads to a server that is off.
    hangs: bool,
}

impl Programs for Started {
    fn find(&self, name: &str) -> Option<PathBuf> {
        if self.hangs {
            std::thread::sleep(PATIENCE + Duration::from_millis(300));
        }
        ["notepad", "calc", "regedit", "broken", "my tool"]
            .contains(&name)
            .then(|| name.into())
    }

    fn start(
        &self,
        _: Owner,
        program: &Path,
        arguments: &str,
        folder: Option<&LocalPath>,
    ) -> bex_core::Result<()> {
        let folder = folder.map(ToString::to_string).unwrap_or_default();
        let program = program.display();
        self.log
            .lock()
            .push(format!("{folder}> {program} [{arguments}]"));
        match program.to_string().as_str() {
            "regedit" => Err(Error::cancelled()),
            "broken" => Err(Error::other("This is not a program.").with_code(193)),
            _ => Ok(()),
        }
    }
}

/// Where the text leads, in words, once the disk has said how it is written.
async fn go(addresses: &Addresses, text: &str, base: &str, cx: &mut TestAppContext) -> String {
    let told = Rc::new(RefCell::new(None));
    let hears = told.clone();
    cx.update(|cx| {
        on_spelling(
            move |spelling, _| *hears.borrow_mut() = Some(spelling.clone()),
            cx,
        )
    });
    let opened = opens(addresses, text, base, cx).await;
    let (place, name) = match opened.split_once(" > ") {
        Some((place, name)) => (place, format!(" > {name}")),
        None => (&*opened, String::new()),
    };
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(1));
        cx.executor().advance_clock(SPELLING_AFTER);
        cx.run_until_parked();
    }
    let told = told.borrow_mut().take();
    let at = Location::parse(place).ok();
    let spelled = at
        .zip(told)
        .and_then(|(at, told): (_, Spelling)| told.of(&at));
    spelled.map_or(opened.clone(), |at| format!("{at}{name}"))
}

/// Where the text leads at first, in words.
async fn opens(addresses: &Addresses, text: &str, base: &str, cx: &mut TestAppContext) -> String {
    let base = Location::parse(base).ok();
    let going = cx.update(|cx| addresses.resolve(text, base.as_ref(), cx));
    match going.await {
        Ok(Destination::Place {
            location,
            select: None,
        }) => location.to_string(),
        Ok(Destination::Place {
            location,
            select: Some(name),
        }) => {
            format!("{location} > {}", name.display())
        }
        Ok(Destination::Tab(tab)) => format!("tab {} {:?}", tab.kind, tab.state),
        Ok(Destination::Elsewhere) => "elsewhere".into(),
        Err(message) => message.to_string(),
    }
}

async fn suggested(
    addresses: &Addresses,
    text: &str,
    base: &str,
    cx: &mut TestAppContext,
) -> Vec<String> {
    let base = Location::parse(base).ok();
    let suggesting = cx.update(|cx| addresses.suggest(text, base.as_ref(), cx));
    let list = suggesting.await.into_iter();
    list.map(|suggestion| suggestion.text.to_string()).collect()
}

#[gpui::test]
async fn every_way_to_write_a_place(cx: &mut TestAppContext) {
    let (_disk, addresses) = setup(cx);
    let work = r"C:\work";
    for (typed, leads_to) in [
        (r"C:\Users\sam", r"C:\Users\sam"),
        // As the disk writes it, in every part.
        ("  c:/users/SAM/ ", r"C:\Users\sam"),
        (r"c:\WORK\REPORT.pdf", r"C:\work > report.pdf"),
        (r"\\files01\drops\IN", r"\\files01\drops\in"),
        (r"C:\", r"C:\"),
        (r"C:\work\report.pdf", r"C:\work > report.pdf"),
        (r"C:\work\REPORT.PDF", r"C:\work > report.pdf"),
        ("releases", r"C:\work\releases"),
        ("report.pdf", r"C:\work > report.pdf"),
        (r"..\users", r"C:\Users"),
        (r"\Windows", r"C:\Windows"),
        ("~", r"C:\Users\sam"),
        (r"~\Documents", r"C:\Users\sam\Documents"),
        (r"%TEMP%\logs", r"C:\Users\sam\AppData\Local\Temp\logs"),
        ("%temp%", r"C:\Users\sam\AppData\Local\Temp"),
        (r"%SystemDrive%\work", r"C:\work"),
        (r"%ROOT%\work", r"C:\work"),
        ("downloads", r"D:\Loads"),
        ("Documents", r"C:\Users\sam\Documents"),
        ("shell:downloads", r"D:\Loads"),
        (
            "Shell:Startup",
            r"C:\Users\sam\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup",
        ),
        ("this pc", "This PC"),
        ("HOME", "Home"),
        (r"\\files01\drops", r"\\files01\drops"),
        (r"\\files01\drops\in", r"\\files01\drops\in"),
        ("file:///C:/work/Release%20notes", r"C:\work\Release notes"),
        ("FILE://files01/drops/in", r"\\files01\drops\in"),
    ] {
        assert_eq!(go(&addresses, typed, work, cx).await, leads_to, "{typed}");
    }
    // What is here comes before a name that means the same everywhere.
    let own = r"C:\work\src";
    assert_eq!(go(&addresses, "cmd", own, cx).await, r"C:\work\src\cmd");
}

#[gpui::test]
async fn a_typed_path_opens_before_its_folders_are_asked(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    disk.add_dir(&at(r"\\files01\drops\in\Team\Plans"));
    let typed = r"\\files01\drops\IN\TEAM\plans";
    let spelled = at(r"\\files01\drops\in\Team\Plans");
    let told = Rc::new(RefCell::new(Vec::new()));
    let hears = told.clone();
    cx.update(|cx| {
        on_spelling(
            move |spelling, _| hears.borrow_mut().push(spelling.clone()),
            cx,
        );
        AppState::update(cx, |state| state.visited(&at(typed)));
    });

    // One question, about the place itself. The server takes its time with those about the folders above it.
    let before = disk.calls(Op::Stat);
    let gate = disk.stall(Op::Stat, 2);
    let opened = opens(&addresses, typed, r"C:\work", cx).await;
    assert_eq!(opened, r"\\files01\drops\IN\TEAM\Plans");
    // The question that is held is one about the folders, and not the one below about another address.
    let asked = Instant::now();
    while disk.calls(Op::Stat) < before + 2 {
        assert!(asked.elapsed() < Duration::from_secs(20), "nobody asks");
        std::thread::sleep(Duration::from_millis(1));
    }
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(told.borrow().is_empty());

    // Another address on that server does not wait for them.
    let other = opens(&addresses, r"\\files01\drops\IN", r"C:\work", cx).await;
    assert_eq!(other, r"\\files01\drops\in");

    gate.release();
    for _ in 0..500 {
        std::thread::sleep(Duration::from_millis(1));
        cx.executor().advance_clock(SPELLING_AFTER);
        cx.run_until_parked();
        if !told.borrow().is_empty() {
            break;
        }
    }
    let told = told.borrow();
    let [spelling] = &told[..] else {
        panic!("told {} times", told.len());
    };
    assert_eq!(spelling.of(&at(typed)), Some(spelled.clone()));
    // Also where the person has gone on to, and not where the name is right or the place another one.
    let inside = at(&format!(r"{typed}\2026"));
    let right = at(r"\\files01\drops\in\Team\Plans\2026");
    assert_eq!(spelling.of(&inside), Some(right.clone()));
    assert_eq!(spelling.of(&right), None);
    assert_eq!(spelling.of(&at(r"\\files01\drops\IN")), None);
    let recent = cx.update(|cx| AppState::get(cx).recent_locations[0].0.clone());
    assert_eq!(recent, spelled);
}

/// Windows' short names, and any other name that is not the typed one in other capitals: the tab would have two places.
#[gpui::test]
async fn a_short_name_is_spelled_before_its_folder_opens(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    let called = |at_: &str, name: &str| disk.edit(&at(at_), |entry| entry.name = name.into());
    disk.add_file(&at(r"C:\LONGFO~1\sub\thing.txt"), "");
    called(r"C:\LONGFO~1", "Long Folder Name");
    let long = r"C:\Long Folder Name\sub";
    let short = r"c:\longfo~1\SUB";
    assert_eq!(opens(&addresses, short, "Home", cx).await, long);
    // Also when the suggestions have just seen it, and for a file in it.
    suggested(&addresses, r"C:\LONGFO~1\", "Home", cx).await;
    assert_eq!(opens(&addresses, short, "Home", cx).await, long);
    let file = opens(&addresses, r"C:\LONGFO~1\sub\THING.txt", "Home", cx).await;
    assert_eq!(file, format!("{long} > thing.txt"));

    disk.add_dir(&at(r"C:\alias\sub"));
    called(r"C:\alias", "Something Else");
    assert_eq!(
        go(&addresses, r"C:\alias\SUB", "Home", cx).await,
        r"C:\alias\sub"
    );
}

#[gpui::test]
async fn old_suggestions_do_not_spell_a_path(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    disk.add_dir(&at(r"C:\zed\one\two"));
    suggested(&addresses, r"C:\", "Home", cx).await;
    disk.edit(&at(r"C:\zed"), |entry| entry.name = "ZED".into());
    for (_, read, _) in &mut addresses.listing.state.lock().kept {
        *read = read
            .checked_sub(FRESH)
            .expect("the computer runs for longer");
    }
    let typed = r"C:\ZED\one\two";
    assert_eq!(go(&addresses, typed, "Home", cx).await, typed);
}

#[gpui::test]
async fn a_folder_that_was_suggested_is_opened_without_a_question(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    disk.add_dir(&at(r"C:\Users\sam\Case"));
    for typed in [r"C:\", r"C:\users\", r"C:\users\SAM\"] {
        suggested(&addresses, typed, "Home", cx).await;
    }
    let before = disk.calls(Op::Stat);
    assert_eq!(
        opens(&addresses, r"c:\users\SAM\documents", "Home", cx).await,
        r"C:\users\SAM\Documents"
    );
    // The names above it are known as well.
    assert_eq!(
        go(&addresses, r"c:\users\SAM\documents", "Home", cx).await,
        r"C:\Users\sam\Documents"
    );
    assert_eq!(disk.calls(Op::Stat), before);
    // What was not among them is asked for, and so is a name that can mean two things.
    disk.add_dir(&at(r"C:\Users\sam\new"));
    let new = opens(&addresses, r"C:\Users\sam\new", "Home", cx).await;
    assert_eq!(new, r"C:\Users\sam\new");
    assert_eq!(disk.calls(Op::Stat), before + 1);
    assert_eq!(
        opens(&addresses, "documents", r"C:\Users\sam", cx).await,
        r"C:\Users\sam\Documents"
    );
    assert!(disk.calls(Op::Stat) > before + 1);
}

#[gpui::test]
async fn what_is_not_there_is_said(cx: &mut TestAppContext) {
    let (_disk, addresses) = setup(cx);
    for typed in [
        "dowloads",
        r"C:\nowhere",
        r"%NOPE%\x",
        "a:b:c",
        r"..\..\..\nope",
        "file:///C:/nowhere",
        r"C:\work\notepad",
    ] {
        assert_eq!(
            go(&addresses, typed, r"C:\work", cx).await,
            format!("Bex can't find \u{201C}{typed}\u{201D}. Check the spelling and try again."),
        );
    }
}

#[gpui::test]
async fn the_path_of_an_archive_opens_it(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    disk.add_file(&at(r"C:\work\Report.zip"), "PK");
    disk.add_dir(&at(r"C:\work\old.zip").without_archives());
    for (typed, leads_to) in [
        (r"C:\work\report.ZIP", r"C:\work\Report.zip\"),
        (r"C:\work\Report.zip\", r"C:\work\Report.zip\"),
        ("Report.zip", r"C:\work\Report.zip\"),
        // Only a folder with such a name, and no archive.
        (r"C:\work\old.zip", r"C:\work\old.zip"),
        (r"C:\work\report.pdf", r"C:\work > report.pdf"),
    ] {
        assert_eq!(
            go(&addresses, typed, r"C:\work", cx).await,
            leads_to,
            "{typed}"
        );
    }
    // Where a folder is asked for, such as "Extract to", it is still the folder with the archive.
    let place = cx.update(|cx| addresses.resolve_place(r"C:\work\Report.zip", None, cx));
    let Ok(Destination::Place { location, .. }) = place.await else {
        panic!("it is there");
    };
    assert_eq!(location, at(r"C:\work"));
}

#[gpui::test]
async fn an_archive_can_be_a_folder_after_all(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    disk.add_dir(&at(r"C:\work\old.zip").without_archives());
    disk.add_dir(&at(r"C:\work\old.zip\docs").without_archives());
    let typed = r"C:\work\old.zip\docs";
    assert_eq!(go(&addresses, typed, "Home", cx).await, typed);
}

#[gpui::test]
async fn shells_and_other_words(cx: &mut TestAppContext) {
    let (_disk, addresses) = setup(cx);
    cx.update(|cx| {
        crate::register_tab_kind(
            TabKind::new(
                "terminal",
                0,
                |_, _, _, _| -> anyhow::Result<gpui::Entity<NoTab>> { anyhow::bail!("not needed") },
            ),
            cx,
        );
        register_address_words(
            |text, _, _| {
                let bucket = text.strip_prefix("s3://")?.to_owned();
                Some(Task::ready(Err(
                    format!("No connection has {bucket}.").into()
                )))
            },
            cx,
        );
    });
    assert_eq!(
        go(&addresses, "pwsh", r"C:\work", cx).await,
        r#"tab terminal Some(Object {"shell": String("pwsh")})"#
    );
    assert_eq!(
        go(&addresses, "s3://logs", r"C:\work", cx).await,
        "No connection has logs."
    );
    // Who owns a web address is asked before the browser gets it.
    cx.update(|cx| {
        register_address_words(
            |text, _, _| {
                text.starts_with("https://s3.example/")
                    .then(|| Task::ready(Err("Mine.".into())))
            },
            cx,
        );
    });
    let own = go(&addresses, "https://s3.example/logs/", r"C:\work", cx).await;
    assert_eq!((own, cx.platform().opened_url()), ("Mine.".into(), None));
    let page = "https://example.com/news";
    assert_eq!(go(&addresses, page, r"C:\work", cx).await, "elsewhere");
    assert_eq!(cx.platform().opened_url().as_deref(), Some(page));
}

/// Only its type is needed.
struct NoTab(gpui::FocusHandle);
impl gpui::EventEmitter<crate::TabEvent> for NoTab {}
impl gpui::Focusable for NoTab {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.0.clone()
    }
}
impl gpui::Render for NoTab {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
    }
}
impl crate::TabItem for NoTab {
    fn kind(&self) -> &'static str {
        "terminal"
    }
    fn title(&self, _: &App) -> SharedString {
        "Terminal".into()
    }
    fn icon(&self, _: &App) -> IconSource {
        IconName::Terminal.into()
    }
}

#[gpui::test]
async fn folders_are_completed(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    let work = r"C:\work";
    assert_eq!(
        suggested(&addresses, r"C:\Us", work, cx).await,
        [r"C:\Users"]
    );
    // Case does not matter, files are not in the list, and what was typed stays as it was typed.
    assert_eq!(
        suggested(&addresses, "c:/work/RE", work, cx).await,
        ["c:/work/Release notes", "c:/work/releases"]
    );
    assert_eq!(
        suggested(&addresses, "rele", work, cx).await,
        ["Release notes", "releases"]
    );
    assert_eq!(
        suggested(&addresses, r"~\Doc", work, cx).await,
        [r"~\Documents"]
    );
    assert_eq!(
        suggested(&addresses, r"%TEMP%\", work, cx).await,
        [r"%TEMP%\logs"]
    );
    assert_eq!(
        suggested(&addresses, r"..\wo", work, cx).await,
        [r"..\work"]
    );
    // Hidden folders only for those who know their name.
    assert_eq!(
        suggested(&addresses, r"~\", work, cx).await,
        [r"~\Documents"]
    );
    assert_eq!(
        suggested(&addresses, r"~\app", work, cx).await,
        [r"~\AppData"]
    );
    assert_eq!(
        suggested(&addresses, r"\\files01\drops\", work, cx).await,
        [r"\\files01\drops\in"]
    );
    // The name of a server is not looked up while it is typed.
    assert!(
        suggested(&addresses, r"\\files0", work, cx)
            .await
            .is_empty()
    );
    assert!(
        suggested(&addresses, r"C:\nowhere\x", work, cx)
            .await
            .is_empty()
    );

    // Typing on does not read the folder again.
    suggested(&addresses, r"C:\U", work, cx).await;
    let before = disk.calls(Op::List);
    suggested(&addresses, r"C:\Use", work, cx).await;
    suggested(&addresses, r"C:\User", work, cx).await;
    assert_eq!(disk.calls(Op::List), before);
}

#[gpui::test]
async fn history_comes_after_folders_and_once(cx: &mut TestAppContext) {
    let (_disk, addresses) = setup(cx);
    cx.update(|cx| {
        AppState::update(cx, |state| {
            for place in [r"C:\Users\sam\Documents", r"C:\Users", r"E:\Use cases"] {
                state.visited(&at(place));
            }
        });
        let recent: Vec<_> = addresses.recent(cx).into_iter().map(|s| s.name).collect();
        assert_eq!(recent, ["Use cases", "Users", "Documents"]);
        assert_eq!(
            addresses.recent(cx)[2].detail.as_deref(),
            Some(r"C:\Users\sam")
        );
    });
    assert_eq!(
        suggested(&addresses, r"C:\Us", r"C:\work", cx).await,
        [r"C:\Users", r"C:\Users\sam\Documents"]
    );
    // By name, also from somewhere else.
    assert_eq!(
        suggested(&addresses, "use", r"C:\work", cx).await,
        [r"E:\Use cases", r"C:\Users"]
    );
    assert_eq!(
        suggested(&addresses, "down", r"C:\work", cx).await,
        [r"D:\Loads"]
    );
}

#[gpui::test]
async fn a_server_that_hangs_holds_up_nothing(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    let gate = disk.stall(Op::List, 1);
    let start = Instant::now();
    let base = at(r"C:\work");
    let first = cx.update(|cx| addresses.suggest(r"\\files01\drops\", Some(&base), cx));
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "it does not wait"
    );
    assert!(first.await.is_empty());
    let later = cx.update(|cx| addresses.suggest_later(r"\\files01\drops\", cx));
    let later = later.expect("the folder is still being read");

    // Other drives answer meanwhile.
    assert_eq!(
        suggested(&addresses, r"C:\Us", r"C:\work", cx).await,
        [r"C:\Users"]
    );

    gate.release();
    let later: Vec<_> = later.await.into_iter().map(|s| s.text).collect();
    assert_eq!(later, [r"\\files01\drops\in"]);
}

#[gpui::test]
async fn enter_does_not_wait_for_a_server_that_hangs(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    let gate = disk.stall(Op::Stat, 1);
    let start = Instant::now();
    assert_eq!(
        go(&addresses, r"\\files01\drops\in", r"C:\work", cx).await,
        r"\\files01\drops\in",
        "the tab goes there and says that it is waiting"
    );
    assert!(start.elapsed() < PATIENCE + Duration::from_secs(1));
    gate.release();

    // A folder that nobody may read is a place too. The tab says why it is empty.
    let secret = at(r"C:\secret");
    disk.add_dir(&secret);
    disk.refuse(&secret, Some(ErrorKind::AccessDenied));
    assert_eq!(go(&addresses, r"C:\secret", "Home", cx).await, r"C:\secret");
}

#[gpui::test]
async fn programs_start_in_the_folder_of_the_tab(cx: &mut TestAppContext) {
    let (_disk, mut addresses) = setup(cx);
    let started = Arc::new(Started::default());
    addresses.programs = started.clone();
    let typed = r#"notepad "my notes.txt" /A"#;
    assert_eq!(go(&addresses, typed, r"C:\work", cx).await, "elsewhere");
    assert_eq!(
        go(&addresses, r#""my tool" x"#, "Home", cx).await,
        "elsewhere"
    );
    assert_eq!(
        go(&addresses, "regedit", "Home", cx).await,
        "elsewhere",
        "whoever says no to the administrator prompt knows that"
    );
    assert_eq!(
        go(&addresses, "broken", "Home", cx).await,
        "Windows can't start \u{201C}broken\u{201D}. This is not a program. (193)"
    );
    assert_eq!(
        *started.log.lock(),
        [
            r#"C:\work> notepad ["my notes.txt" /A]"#,
            r"C:\Users\sam> my tool [x]",
            r"C:\Users\sam> regedit []",
            r"C:\Users\sam> broken []",
        ]
    );
}

#[gpui::test]
async fn a_program_that_is_found_too_late_does_not_start(cx: &mut TestAppContext) {
    let (_disk, mut addresses) = setup(cx);
    let started = Arc::new(Started {
        hangs: true,
        ..Started::default()
    });
    addresses.programs = started.clone();
    let answer = go(&addresses, "notepad", r"C:\work", cx).await;
    assert!(answer.starts_with("Bex can't find"), "{answer}");
    std::thread::sleep(Duration::from_millis(500));
    assert!(started.log.lock().is_empty());
}

#[gpui::test]
async fn a_field_for_a_folder_starts_nothing(cx: &mut TestAppContext) {
    let (_disk, mut addresses) = setup(cx);
    let started = Arc::new(Started::default());
    addresses.programs = started.clone();
    let place = |text: &'static str| {
        let addresses = addresses.clone();
        move |cx: &mut App| addresses.resolve_place(text, None, cx)
    };
    for text in [
        "calc",
        "https://example.com",
        "settings",
        "shell:appsfolder",
    ] {
        let answer = cx.update(place(text)).await;
        assert_eq!(answer.expect_err(text), not_found(text));
    }
    for (text, leads_to) in [("downloads", r"D:\Loads"), (r"c:\WORK", r"C:\work")] {
        let Ok(Destination::Place { location, .. }) = cx.update(place(text)).await else {
            panic!("{text} is a place");
        };
        assert_eq!(location.to_string(), leads_to);
    }
    assert!(started.log.lock().is_empty());
}

#[gpui::test]
async fn back_in_a_folder_that_is_still_being_read(cx: &mut TestAppContext) {
    let (disk, addresses) = setup(cx);
    let gate = disk.stall(Op::List, 1);
    let base = at(r"C:\work");
    let ask = |text| {
        let base = Some(&base);
        cx.update(|cx| addresses.suggest(text, base, cx))
    };
    let first = ask(r"\\files01\drops\");
    assert!(first.await.is_empty());
    let deeper = ask(r"\\files01\drops\in\");
    assert!(deeper.await.is_empty());
    let again = ask(r"\\files01\drops\");
    assert!(again.await.is_empty());
    let later = cx.update(|cx| addresses.suggest_later(r"\\files01\drops\", cx));
    gate.release();
    let later = later.expect("it is still being read").await;
    let later: Vec<_> = later.into_iter().map(|s| s.text).collect();
    assert_eq!(later, [r"\\files01\drops\in"]);
}

#[gpui::test]
async fn places_on_one_drive_are_looked_up_side_by_side(cx: &mut TestAppContext) {
    let (_disk, addresses) = setup(cx);
    let texts = [
        r"C:\work",
        r"C:\Users",
        r"C:\nowhere",
        r"C:\work\src",
        r"D:\Loads",
    ];
    let looking = texts.map(|text| {
        let (addresses, mut cx) = (addresses.clone(), cx.to_async());
        async move { addresses.find_place(text, None, PATIENCE, &mut cx).await }
    });
    let found = futures::future::join_all(looking).await;
    let there: Vec<bool> = found.iter().map(Option::is_some).collect();
    assert_eq!(there, [true, true, false, true, true]);
}

#[test]
fn command_lines_are_taken_apart_once() {
    let parts = |text: &str| command_line(text).map(|(name, rest)| format!("{name}|{rest}"));
    assert_eq!(
        parts(r#" notepad  "my notes.txt" /A "#).as_deref(),
        Some(r#"notepad|"my notes.txt" /A"#)
    );
    assert_eq!(parts(r#""my tool" x"#).as_deref(), Some("my tool|x"));
    assert_eq!(parts("code").as_deref(), Some("code|"));
    assert_eq!(parts("  "), None);
    assert_eq!(parts(r#""open"#), None);
}

#[test]
fn file_addresses_are_paths() {
    for (text, path) in [
        ("file:///C:/Windows/Fonts", Some(r"C:\Windows\Fonts")),
        ("file://C:/Windows", Some(r"C:\Windows")),
        ("file:///C|/old", Some(r"C:\old")),
        ("file://localhost/C:/a%20b%25.txt#top", Some(r"C:\a b%.txt")),
        ("file://server/share/x", Some(r"\\server\share\x")),
        ("file:////server/share", Some(r"\\server\share")),
        ("file:///C:/%D7%90", Some("C:\\\u{5D0}")),
        ("file:///C:/100% done", Some(r"C:\100% done")),
        ("file:///C:/%FF", None),
        ("file:///etc/hosts", None),
        ("file:///", None),
        ("file", None),
        (r"C:\file", None),
    ] {
        assert_eq!(file_address(text).as_deref(), path, "{text}");
    }
}

#[test]
fn a_bucket_keeps_its_connection() {
    let work = ConnId::new("work");
    let inside = at("s3://logs/2026/").with_conn(&work);
    let typed = with_connection(at("s3://logs/a/"), Some(&inside), [].iter());
    assert_eq!(typed, at("s3://logs/a/").with_conn(&work));
    let other = with_connection(at("s3://other/"), Some(&inside), [].iter());
    assert_eq!(other, at("s3://other/"));
}
