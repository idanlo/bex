use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
};

use tempfile::TempDir;

use super::{fetch::Server, offer::*, swap::tidy_beside, *};

mod signed;

fn version(text: &str) -> Version {
    text.parse().unwrap()
}

fn read(text: &str) -> Result<Offer, Refusal> {
    offer::read(text.as_bytes(), signed::KEY, "x64")
}

#[test]
fn versions_are_compared_as_numbers() {
    assert!(version("0.1.10") > version("0.1.9"));
    assert!(version("0.2.0") > version("0.1.99"));
    assert!(version("1.0.0") > version("0.99.99"));
    assert_eq!(version("0.1.8").to_string(), "0.1.8");
    assert_eq!(Version::of_this_bex().to_string(), super::version());
    for text in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "1.2.x",
        "1.2.+3",
        "01.2.3",
        "1.2.3 ",
        "1..3",
        "1.2.4294967296",
    ] {
        assert!(text.parse::<Version>().is_err(), "{text:?}");
    }
}

#[test]
fn a_signed_file_is_read() {
    let offer = read(signed::OFFER).unwrap();
    assert_eq!(offer.version, version("9.0.10"));
    let exe = offer.exe.unwrap();
    assert_eq!(exe.file, "bex-9.0.10-x64.exe");
    assert_eq!(exe.size, signed::EXE.len() as u64);
    // What a server, an editor or a later release may do to the file.
    for text in [
        signed::OFFER.replace('\n', "\r\n"),
        format!("\u{FEFF}{}", signed::OFFER),
        format!("{}a second signature\n", signed::OFFER),
        signed::OFFER.trim_end().to_owned(),
    ] {
        assert!(read(&text).is_ok(), "{text:?}");
    }
    assert_eq!(read(signed::ELSEWHERE).unwrap().exe, None);
}

#[test]
fn whatever_was_changed_is_refused() {
    let refused = |text: &str| read(text).unwrap_err().0;
    assert_eq!(refused(signed::OTHER_KEY), "the signature is wrong");
    let of = |text: &'static str| text.lines().nth(1).unwrap();
    for (from, to) in [
        ("9.0.10\"", "9.0.11\""),
        (".exe", ".exf"),
        ("\"size\":2", "\"size\":3"),
        // The right signature of another text.
        (of(signed::OFFER), of(signed::OLD)),
    ] {
        let text = signed::OFFER.replace(from, to);
        assert_ne!(text, signed::OFFER);
        assert_eq!(refused(&text), "the signature is wrong");
    }
    let nothing = format!("{}==", "A".repeat(86));
    assert_eq!(
        refused(&signed::OFFER.replace(of(signed::OFFER), &nothing)),
        "the signature is wrong"
    );
    for text in [
        "",
        "bex-update 1\n",
        "<html>\n<body>\nPlease sign in\n</body>",
    ] {
        read(text).unwrap_err();
    }
    read(&signed::OFFER.replace("bex-update 1", "bex-update 2")).unwrap_err();
    read(&signed::OFFER.replace(of(signed::OFFER), "AAAA")).unwrap_err();
    offer::read(b"\xFF\xFE", signed::KEY, "x64").unwrap_err();
    offer::read(signed::OFFER.as_bytes(), "", "x64").unwrap_err();
    // Signed, and still not taken.
    read(signed::PATH).unwrap_err();
    read(signed::NO_VERSION).unwrap_err();
}

type Answers = HashMap<&'static str, (String, Vec<u8>)>;

/// A web server on this PC that writes down what it is asked.
struct Web {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Web {
    fn new(answers: Answers) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/bex/", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let list = asked.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(&stream).lines();
                let head: Vec<_> = lines
                    .map(|line| line.unwrap_or_default())
                    .take_while(|line| !line.is_empty())
                    .collect();
                let path = head[0].split(' ').nth(1).unwrap_or_default().to_owned();
                list.lock().unwrap().push(head.join("\n"));
                let not_found = ("404 Not Found".to_owned(), Vec::new());
                let (status, body) = answers.get(path.as_str()).unwrap_or(&not_found);
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                // Whoever has read enough hangs up.
                _ = stream.write_all(head.as_bytes());
                _ = stream.write_all(body);
            }
        });
        Self { address, asked }
    }

    /// With this file and this `bex.exe`.
    fn with(file: &str, exe: &[u8]) -> Self {
        Self::new(HashMap::from([
            ("/bex/bex-update.txt", ("200 OK".into(), file.into())),
            ("/bex/bex-9.0.10-x64.exe", ("200 OK".into(), exe.into())),
        ]))
    }

    fn asked(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        let first = |head: &String| head.lines().next().unwrap().to_owned();
        asked.iter().map(first).collect()
    }
}

/// A folder with a `bex.exe`.
struct Pc {
    folder: TempDir,
    exe: PathBuf,
    told: RefCell<Vec<State>>,
}

const OLD: &[u8] = b"the old one";

impl Pc {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let exe = folder.path().join("bex.exe");
        fs::write(&exe, OLD).unwrap();
        Self {
            folder,
            exe,
            told: RefCell::default(),
        }
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.folder.path()).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Nothing happened to `bex.exe`, and nothing lies beside it.
    fn is_as_before(&self) {
        assert_eq!(self.names(), ["bex.exe"]);
        assert_eq!(fs::read(&self.exe).unwrap(), OLD);
    }

    fn look(&self, web: &Web) -> State {
        self.look_with(web, None, false, &|_| Some("9.0.10".into()))
    }

    fn look_with(
        &self,
        web: &Web,
        skip: Option<&str>,
        is_temporary: bool,
        ask_version: &dyn Fn(&Path) -> Option<String>,
    ) -> State {
        let look = Look {
            source: Source {
                address: "",
                key: signed::KEY,
            },
            newer_than: version("0.1.7"),
            skip,
        };
        let server = Server::new(&web.address);
        look.at(&self.exe, is_temporary, &server, ask_version, &|state| {
            self.told.borrow_mut().push(state);
        })
    }
}

#[test]
fn a_new_version_takes_the_place() {
    let (pc, web) = (Pc::new(), Web::with(signed::OFFER, signed::EXE));
    let new = version("9.0.10");
    let asked = RefCell::new(None);
    let state = pc.look_with(&web, None, false, &|path| {
        // It is whole, under its own name, and the old one is still there.
        assert_eq!(fs::read(path).unwrap(), signed::EXE);
        assert_eq!(fs::read(&pc.exe).unwrap(), OLD);
        *asked.borrow_mut() = Some(path.file_name().unwrap().to_owned());
        Some("9.0.10".into())
    });
    assert_eq!(state, State::Ready(new));
    assert_eq!(asked.into_inner().unwrap(), "bex-new.exe");
    assert_eq!(*pc.told.borrow(), [State::Asking, State::Fetching(new)]);
    assert_eq!(pc.names(), ["bex.exe", "bex.exe.old"]);
    assert_eq!(fs::read(&pc.exe).unwrap(), signed::EXE);
    assert_eq!(fs::read(pc.folder.path().join("bex.exe.old")).unwrap(), OLD);

    // Another Bex that runs from the old file looks too. It fetches nothing.
    let before = web.asked().len();
    assert_eq!(pc.look(&web), State::Ready(new));
    assert_eq!(web.asked().len(), before + 1);

    tidy_beside(&pc.exe);
    assert_eq!(pc.names(), ["bex.exe"]);
    assert_eq!(fs::read(&pc.exe).unwrap(), signed::EXE);
}

/// The version information of a program, as Windows' resource compiler writes it.
fn exe_of(version: &str) -> Vec<u8> {
    let text = format!("FileVersion\0\0{version}\0\0ProductVersion\0");
    let info = text.encode_utf16().flat_map(u16::to_le_bytes);
    // The name can also stand elsewhere, and nothing says that it begins at an even place.
    let before = "FileVersion\0nonsense\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes);
    b"MZ.".iter().copied().chain(before).chain(info).collect()
}

#[test]
fn a_newer_bex_that_is_there_already_is_not_replaced_by_an_older_one() {
    // This process is 0.1.7 and the server has 9.0.10.
    for (there, is_kept) in [("9.0.11", true), ("9.0.10", true), ("9.0.9", false)] {
        let (pc, web) = (Pc::new(), Web::with(signed::OFFER, signed::EXE));
        fs::write(&pc.exe, exe_of(there)).unwrap();
        let state = pc.look(&web);
        if is_kept {
            assert_eq!(state, State::Ready(version(there)));
            assert_eq!(pc.names(), ["bex.exe"]);
            assert_eq!(fs::read(&pc.exe).unwrap(), exe_of(there));
            assert_eq!(web.asked().len(), 1, "nothing is fetched for it");
        } else {
            assert_eq!(state, State::Ready(version("9.0.10")));
            assert_eq!(fs::read(&pc.exe).unwrap(), signed::EXE);
        }
    }
}

#[test]
fn only_bex_and_its_processor_are_told() {
    let (pc, web) = (Pc::new(), Web::with(signed::OFFER, signed::EXE));
    pc.look(&web);
    let asked = web.asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    for head in asked.iter() {
        for line in head.lines().skip(1) {
            let (name, value) = line.split_once(": ").unwrap();
            match name.to_ascii_lowercase().as_str() {
                "user-agent" => {
                    assert_eq!(value, format!("bex/{} ({ARCHITECTURE})", super::version()));
                }
                "host" | "accept" | "accept-encoding" => {}
                other => panic!("{other}: {value}"),
            }
        }
    }
}

#[test]
fn what_is_not_the_signed_exe_is_thrown_away() {
    let mut changed = signed::EXE.to_vec();
    changed[5] ^= 1;
    let longer = [signed::EXE, b"."].concat();
    for exe in [&changed[..], &longer, &signed::EXE[1..], b""] {
        let (pc, web) = (Pc::new(), Web::with(signed::OFFER, exe));
        assert_eq!(pc.look(&web), State::Damaged(version("9.0.10")));
        pc.is_as_before();
    }
}

#[test]
fn a_file_that_is_not_good_changes_nothing() {
    for (file, state) in [
        (signed::OTHER_KEY, State::NotSigned),
        (
            &signed::OFFER.replace("9.0.10\"", "9.0.11\""),
            State::NotSigned,
        ),
        ("<html>", State::NotSigned),
        (signed::OLD, State::Newest),
        (signed::ELSEWHERE, State::NotForThisPc(version("9.0.10"))),
    ] {
        let (pc, web) = (Pc::new(), Web::with(file, signed::EXE));
        assert_eq!(pc.look(&web), state);
        assert_eq!(web.asked(), ["GET /bex/bex-update.txt HTTP/1.1"]);
        pc.is_as_before();
    }
}

#[test]
fn one_that_does_not_start_is_not_put_there_and_not_fetched_again() {
    let (pc, web) = (Pc::new(), Web::with(signed::OFFER, signed::EXE));
    for says in [None, Some("9.0.1"), Some("")] {
        let state = pc.look_with(&web, None, false, &|_| says.map(str::to_owned));
        let State::DoesNotStart { version: which, .. } = state else {
            panic!("{state:?}");
        };
        assert_eq!(which, version("9.0.10"));
        pc.is_as_before();
    }
    let sha256 = read(signed::OFFER).unwrap().exe.unwrap().sha256;
    let before = web.asked().len();
    let state = pc.look_with(&web, Some(&sha256), false, &|_| panic!("started again"));
    assert!(matches!(state, State::DoesNotStart { .. }));
    assert_eq!(web.asked().len(), before + 1);
}

#[test]
fn no_server() {
    let pc = Pc::new();
    assert_eq!(pc.look(&Web::new(HashMap::new())), State::NoServer);
    // The file is there and the exe isn't.
    let web = Web::new(HashMap::from([(
        "/bex/bex-update.txt",
        ("200 OK".into(), signed::OFFER.into()),
    )]));
    assert_eq!(pc.look(&web), State::NoServer);
    let nobody = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Web {
            address: format!("http://{}/", listener.local_addr().unwrap()),
            asked: Arc::default(),
        }
    };
    assert_eq!(pc.look(&nobody), State::NoServer);
    pc.is_as_before();
}

#[test]
fn from_some_places_nobody_is_asked() {
    let (pc, web) = (Pc::new(), Web::with(signed::OFFER, signed::EXE));
    let state = pc.look_with(&web, None, true, &|_| None);
    assert_eq!(state, State::TemporaryPlace);
    pc.is_as_before();
    // Windows has other rights. Those are looked at in a VM (docs/updates.md).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let may = |mode| {
            fs::set_permissions(pc.folder.path(), fs::Permissions::from_mode(mode)).unwrap();
        };
        may(0o555);
        assert_eq!(pc.look(&web), State::LockedPlace);
        may(0o755);
        pc.is_as_before();
    }
    assert!(web.asked().is_empty());
}

#[test]
fn a_redirect_is_only_followed_where_it_may_lead() {
    let there = Web::with(signed::OFFER, signed::EXE);
    let leads = |to: &str, file: &str| {
        let status = format!("302 Found\r\nLocation: {to}{file}");
        (status, Vec::new())
    };
    let here = Web::new(HashMap::from([
        (
            "/bex/bex-update.txt",
            leads(&there.address, "bex-update.txt"),
        ),
        (
            "/bex/bex-9.0.10-x64.exe",
            leads(&there.address, "bex-9.0.10-x64.exe"),
        ),
        ("/bex/round", leads("", "/bex/round")),
    ]));
    let pc = Pc::new();
    assert_eq!(pc.look(&here), State::NoServer);
    assert!(there.asked().is_empty());

    let mut server = Server::new(&here.address);
    server.may_lead_to = |_, to| to.port_u16().is_some();
    let exe = read(signed::OFFER).unwrap().exe.unwrap();
    assert_eq!(server.text(offer::FILE).unwrap(), signed::OFFER.as_bytes());
    let mut file = fs::File::create(pc.folder.path().join("fetched")).unwrap();
    server.exe(&exe, &mut file).unwrap();
    assert_eq!(there.asked().len(), 2);
}

#[test]
fn only_github_leads_somewhere() {
    let may = |from: &str, to: &str| {
        (Server::new("").may_lead_to)(&from.parse().unwrap(), &to.parse().unwrap())
    };
    let github = "https://github.com/idanlo/bex/releases/latest/download/bex-update.txt";
    let files =
        "https://release-assets.githubusercontent.com/github-production-release-asset/1?a=b";
    assert!(may(
        github,
        "https://github.com/idanlo/bex/releases/download/v0.1.8/bex-update.txt"
    ));
    assert!(may(github, files));
    for (from, to) in [
        (github, "http://github.com/a"),
        (github, "https://github.com:8443/a"),
        (github, "https://github.com.example.com/a"),
        (github, "https://githubusercontent.com.example.com/a"),
        (github, "https://evilgithubusercontent.com/a"),
        (github, "/a"),
        (github, "https://github.com@updates.example/a"),
        (github, "https://updates.example/github.com"),
        (github, "https://updates.example/https://github.com/a"),
        (github, "https://updates.example:443/a"),
        (github, "https://140.82.121.3/a"),
        (github, "https://githubusercontent.com/a"),
        (github, "https://github.com:443/a"),
        ("https://github.com.example.com/a", files),
        (files, files),
        ("https://updates.example/bex/a", files),
        ("https://updates.example/bex/a", "https://updates.example/b"),
        ("http://github.com/a", "https://github.com/a"),
    ] {
        assert!(!may(from, to), "{from} to {to}");
    }
}

#[test]
fn a_name_that_is_in_use_is_passed_over() {
    let (pc, web) = (Pc::new(), Web::with(signed::OFFER, signed::EXE));
    // A folder can't be deleted as a file, like an exe that runs.
    fs::create_dir(pc.folder.path().join("bex.exe.old")).unwrap();
    assert_eq!(pc.look(&web), State::Ready(version("9.0.10")));
    assert_eq!(pc.names(), ["bex.exe", "bex.exe.old", "bex.exe.old2"]);
    tidy_beside(&pc.exe);
    assert_eq!(pc.names(), ["bex.exe", "bex.exe.old"]);
}

#[test]
fn what_an_interrupted_update_left_is_deleted() {
    let pc = Pc::new();
    fs::write(pc.folder.path().join("bex-new.exe"), b"half").unwrap();
    tidy_beside(&pc.exe);
    pc.is_as_before();
}

#[test]
fn a_program_is_asked_for_its_version() {
    // A test program does answer, with something else, and ends well.
    let this = std::env::current_exe().unwrap();
    assert_ne!(swap::ask_version(&this).as_deref(), Some("9.0.10"));
    assert_eq!(swap::ask_version(Path::new("no such file")), None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let pc = Pc::new();
        let says = |script: &str| {
            fs::write(&pc.exe, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&pc.exe, fs::Permissions::from_mode(0o755)).unwrap();
            swap::ask_version(&pc.exe)
        };
        assert_eq!(says("[ $1 = --version ] && echo 0.1.8").unwrap(), "0.1.8");
        assert_eq!(says("echo 0.1.8; exit 3"), None);
    }
}

#[test]
fn the_host_is_named_and_nothing_else() {
    let host = |address| Source { address, key: "" }.host();
    assert_eq!(
        host("https://github.com/idanlo/bex/releases/latest/download/"),
        "github.com"
    );
    assert_eq!(host("http://127.0.0.1:8000/bex/"), "127.0.0.1:8000");
}

/// What `tools/sign-update` writes is what this reads.
#[cfg(target_os = "macos")]
#[test]
fn the_tool_for_releases_and_bex_agree() {
    let folder = tempfile::tempdir().unwrap();
    let tool = |args: &[&str]| {
        let done = std::process::Command::new("/usr/bin/python3")
            .arg("-I")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tools/sign-update"
            ))
            .args(args)
            .current_dir(&folder)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stderr).into_owned();
        if done.status.success() {
            Ok(())
        } else {
            Err(said)
        }
    };
    tool(&["new-key", "keys"]).unwrap();
    tool(&["new-key", "keys"]).unwrap_err();
    let key = fs::read_to_string(folder.path().join("keys/bex-update.pub")).unwrap();
    let key = key.trim();

    let write = |name: &str, machine: u16, version: &str, key: &str| {
        let mut exe = b"MZ".to_vec();
        exe.resize(0x3C, 0);
        exe.extend(0x40u32.to_le_bytes());
        exe.extend(b"PE\0\0");
        exe.extend(machine.to_le_bytes());
        let wide = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let info: Vec<u8> = wide(&format!("FileVersion\0\0{version}\0\0"));
        exe.extend(info);
        exe.extend(format!("bex-update-key:{key}").bytes());
        fs::write(folder.path().join(name), &exe).unwrap();
        exe
    };
    let exe = write("x64.exe", 0x8664, "0.1.12", key);
    write("arm64.exe", 0xAA64, "0.1.12", key);
    write("newer.exe", 0xAA64, "0.1.13", key);
    write("other.exe", 0x8664, "0.1.12", signed::KEY);
    write("plain.exe", 0x8664, "0.1.12", "");

    let sign = |out: &str, exes: &[&str]| {
        tool(&[&["sign", out, "--key", "keys/bex-update.key"], exes].concat())
    };
    sign("out", &["--x64", "x64.exe", "--arm64", "arm64.exe"]).unwrap();
    let text = fs::read(folder.path().join("out/bex-update.txt")).unwrap();
    let offer = offer::read(&text, key, "x64").unwrap();
    assert_eq!(offer.version, version("0.1.12"));
    let new = offer.exe.unwrap();
    assert_eq!(new.size, exe.len() as u64);
    assert_eq!(
        fs::read(folder.path().join("out").join(new.file)).unwrap(),
        exe
    );
    assert!(offer::read(&text, key, "arm64").unwrap().exe.is_some());

    sign("one", &["--arm64", "arm64.exe"]).unwrap();
    let text = fs::read(folder.path().join("one/bex-update.txt")).unwrap();
    assert_eq!(offer::read(&text, key, "x64").unwrap().exe, None);

    for (exes, why) in [
        (&["--x64", "arm64.exe"][..], "not for x64"),
        (
            &["--x64", "x64.exe", "--arm64", "newer.exe"],
            "two versions",
        ),
        (&["--x64", "other.exe"], "another key"),
        (&["--x64", "plain.exe"], "another key"),
        (&[], "at least one"),
    ] {
        let said = sign("no", exes).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    assert!(!folder.path().join("no").exists());
}

/// Needs a server with a certificate that nobody knows, such as one that made its own: `BEX_TEST_HTTPS` is the folder there that has
/// `bex-update.txt`. For a VM.
#[test]
#[ignore = "needs a server"]
fn a_certificate_that_nobody_knows_is_no_obstacle() {
    let address = std::env::var("BEX_TEST_HTTPS").unwrap();
    let text = Server::new(&address).text(offer::FILE).unwrap();
    assert!(text.starts_with(b"bex-update 1"));
}
