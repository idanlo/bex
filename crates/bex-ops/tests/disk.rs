//! The same on a real disk, through the services of this system. On Windows that is what Bex runs with.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

use std::{fs, path::Path, time::Duration};

use bex_core::{backend::Backends, location::Location, path::LocalPath};
use bex_ops::*;
use bex_platform::Services;

fn at(path: &Path) -> Location {
    Location::Local(LocalPath::from_path(path).unwrap())
}

fn engine() -> Engine {
    let backends = Backends::new();
    bex_platform::register_disks(&backends);
    let services = if cfg!(windows) {
        Services::new()
    } else {
        Services::fallback()
    };
    Engine::new(Setup::new(backends, &services, None))
}

fn ends(job: Job) -> Outcome {
    let phase = job.wait_for(Duration::from_secs(60));
    assert!(phase.is_over(), "{phase:?} {:?}", job.questions());
    job.wait()
}

/// All paths below a folder, sorted, links with `@`.
fn below(folder: &Path) -> Vec<String> {
    fn add(folder: &Path, above: &str, out: &mut Vec<String>) {
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let name = format!("{above}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type().unwrap();
            if kind.is_symlink() {
                out.push(format!("{name}@"));
            } else if kind.is_dir() {
                add(&entry.path(), &format!("{name}/"), out);
                out.push(format!("{name}/"));
            } else {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    add(folder, "", &mut out);
    out.sort();
    out
}

fn link(to: &Path, at: &Path) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(to, at).is_ok();
    #[cfg(windows)]
    // A junction: anybody may make one.
    return std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([at, to])
        .output()
        .is_ok_and(|output| output.status.success());
}

#[test]
fn a_tree_with_a_link_in_it() {
    let temp = tempfile::tempdir().unwrap();
    let path = |name: &str| temp.path().join(name);
    fs::create_dir_all(path("in/sub/deep")).unwrap();
    fs::create_dir_all(path("outside")).unwrap();
    fs::create_dir_all(path("out")).unwrap();
    fs::write(path("outside/precious.txt"), "precious").unwrap();
    fs::write(path("in/a.txt"), "a").unwrap();
    fs::write(path("in/sub/deep/large.bin"), vec![7u8; 3 << 20]).unwrap();
    assert!(link(&path("outside"), &path("in/sub/link")));
    let tree = [
        "a.txt",
        "sub/",
        "sub/deep/",
        "sub/deep/large.bin",
        "sub/link@",
    ];
    let precious = || fs::read_to_string(path("outside/precious.txt")).unwrap();
    // macOS cuts off what is below a microsecond.
    let date = |name: &str| {
        let modified = fs::metadata(path(name)).unwrap().modified().unwrap();
        let since = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
        since.as_micros()
    };

    let engine = engine();
    let outcome = ends(engine.start(Request::copy([at(&path("in"))], at(&path("out")))));
    assert_eq!(outcome.problem_count, 0, "{outcome:?}");
    assert_eq!(below(&path("out/in")), tree);
    assert_eq!(date("in/a.txt"), date("out/in/a.txt"));
    assert_eq!(date("in/sub"), date("out/in/sub"));
    assert_eq!((outcome.items, outcome.bytes), (6, 1 + (3 << 20)));

    // Merges into what is there. Everything is a conflict, so nothing moves.
    let request =
        Request::move_to([at(&path("in"))], at(&path("out"))).on_conflict(OnConflict::Skip);
    let outcome = ends(engine.start(request));
    assert_eq!(below(&path("in")), tree);
    assert!(outcome.skipped >= 2, "{outcome:?}");

    ends(engine.start(Request::delete([at(&path("in"))])));
    assert!(!path("in").exists());
    ends(engine.start(Request::rename(at(&path("out/in")), "new".into())));
    assert_eq!(below(&path("out/new")), tree);
    assert_eq!(precious(), "precious");

    // Two undone: the rename, and the copy that was made before. The delete in between can't be.
    ends(engine.undo().unwrap());
    assert_eq!(below(&path("out/in")), tree);
    assert_eq!(precious(), "precious");
}

#[test]
fn a_changed_copy_stays() {
    let temp = tempfile::tempdir().unwrap();
    let path = |name: &str| temp.path().join(name);
    fs::create_dir_all(path("in")).unwrap();
    fs::create_dir_all(path("out")).unwrap();
    fs::write(path("in/a.txt"), "a").unwrap();
    let engine = engine();
    ends(engine.start(Request::copy([at(&path("in"))], at(&path("out")))));
    fs::write(path("out/in/a.txt"), "changed").unwrap();
    let outcome = ends(engine.undo().unwrap());
    assert_eq!(outcome.problems[0].kind, ProblemKind::Changed);
    assert_eq!(fs::read_to_string(path("out/in/a.txt")).unwrap(), "changed");
}
