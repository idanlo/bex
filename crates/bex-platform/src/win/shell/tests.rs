//! What the shell of Windows really answers. These run in a test VM.

use std::{
    fs,
    path::Path,
    sync::mpsc::{Receiver, channel},
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

use bex_core::{error::ErrorKind, job::Cancel};
use tempfile::TempDir;
use windows::{
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
            FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{HSTRING, Interface},
};

use super::{apartment::Apartment, *};
use crate::{ThumbnailRequest, Thumbnails};

const WAIT: Duration = Duration::from_secs(60);

/// An address that is set aside for examples, so that nobody ever answers there.
const NOBODY: &str = r"\\192.0.2.1\share";

fn answer<T: Send + 'static>(ask: impl FnOnce(Reply<T>)) -> Result<T> {
    let (tx, rx) = channel();
    ask(Box::new(move |result| {
        let _ = tx.send(result);
    }));
    rx.recv_timeout(WAIT).expect("no answer")
}

fn icon(of: IconOf, size: u32) -> Arc<Image> {
    answer(|reply| WindowsIcons.icon(of, size, reply)).unwrap()
}

fn path(text: &str) -> LocalPath {
    LocalPath::parse(text).unwrap()
}

fn local(path: &Path) -> LocalPath {
    LocalPath::from_path(path).unwrap()
}

fn request(path: LocalPath, size: u32, cached_only: bool) -> ThumbnailRequest {
    ThumbnailRequest {
        path,
        size,
        cached_only,
        cancel: Cancel::new(),
    }
}

/// A picture of one colour, blue, green, red and alpha.
fn png(path: &Path, side: u32, color: [u8; 4]) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, side, side);
    encoder.set_color(png::ColorType::Rgba);
    let [b, g, r, a] = color;
    let pixels = [r, g, b, a].repeat((side * side) as usize);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
}

fn mark(path: &Path, attributes: FILE_FLAGS_AND_ATTRIBUTES) {
    unsafe { SetFileAttributesW(&HSTRING::from(path), attributes) }.unwrap();
}

fn shortcut(at: &Path, target: &str, icon: Option<&Path>) {
    let (at, target) = (HSTRING::from(at), HSTRING::from(target));
    let icon = icon.map(HSTRING::from);
    let work = move || unsafe {
        let _com = Apartment::enter(apartment::Waker::new());
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.SetPath(&target).unwrap();
        if let Some(icon) = icon {
            link.SetIconLocation(&icon, 0).unwrap();
        }
        let file: IPersistFile = link.cast().unwrap();
        file.Save(&at, true).unwrap();
    };
    thread::spawn(work).join().unwrap();
}

/// Makes a shortcut lead to another name of the same length. Windows doesn't write shortcuts to shortcuts: it takes the
/// target of the second. But others can make such a file.
fn redirect(link: &Path, from: &str, to: &str) {
    let mut bytes = fs::read(link).unwrap();
    let wide = |text: &str| text.bytes().flat_map(|b| [b, 0]).collect::<Vec<u8>>();
    for (from, to) in [(from.into(), to.into()), (wide(from), wide(to))] {
        for i in 0..bytes.len() {
            if bytes[i..].starts_with(&from) {
                bytes[i..i + to.len()].copy_from_slice(&to);
            }
        }
    }
    fs::write(link, bytes).unwrap();
}

#[test]
fn icons_have_the_size_that_was_asked_for() {
    for size in [16, 20, 24, 32, 48, 256] {
        for of in [
            IconOf::Extension("txt".into()),
            IconOf::Folder,
            IconOf::Item(path(r"C:\Windows\explorer.exe")),
        ] {
            let first = icon(of.clone(), size);
            assert_eq!((first.width, first.height), (size, size), "{of:?}");
            assert_eq!(first.pixels.len() as u32, size * size * 4);
            assert!(first.pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
            assert!(Arc::ptr_eq(&first, &icon(of.clone(), size)), "{of:?}");
        }
    }
}

#[test]
fn an_item_that_is_gone_gets_the_icon_of_its_type() {
    let gone = icon(IconOf::Item(path(r"C:\no such folder\a.exe")), 16);
    let class = icon(IconOf::Extension("exe".into()), 16);
    assert!(Arc::ptr_eq(&gone, &class));
}

#[test]
fn the_menu_of_a_file_and_what_can_be_made() {
    let shell = WindowsShell::new();
    let target = MenuTarget::Items(vec![path(r"C:\Windows\win.ini")]);
    let items = answer(|reply| shell.menu_items(target, false, reply)).unwrap();
    for verb in ["copy", "properties"] {
        assert!(
            items.iter().any(|item| item.verb.as_deref() == Some(verb)),
            "{verb}"
        );
    }
    let new = answer(|reply| shell.new_items(reply)).unwrap();
    assert!(new.iter().any(|item| &*item.extension == "zip"));
    assert!(new.iter().all(|item| &*item.extension != "lnk"));
}

/// Whoever asks may hold a lock that the answer needs.
#[test]
fn nothing_is_answered_on_the_thread_that_asks() {
    let (tx, rx) = channel::<(ThreadId, bool)>();
    let me = thread::current().id();
    for i in 0..3000 {
        let tx = tx.clone();
        let of = IconOf::Extension(format!("made-up-{}", i % 10).into());
        let reply: Reply<_> = Box::new(move |icon| {
            tx.send((thread::current().id(), icon.is_ok())).unwrap();
        });
        WindowsIcons.icon(of, 16, reply);
    }
    let answers: Vec<_> = (0..3000).map(|_| rx.recv_timeout(WAIT).unwrap()).collect();
    assert!(answers.iter().all(|(thread, _)| *thread != me));
    assert!(answers.iter().filter(|(_, good)| *good).count() >= 1024);
}

/// Files whose content is somewhere else: asking for their icon must not fetch it.
#[test]
fn what_would_have_to_be_downloaded_is_not_opened() {
    let folder = TempDir::new().unwrap();
    let at = |name: &str| folder.path().join(name);
    let item = |name: &str| icon(IconOf::Item(local(&at(name))), 32);
    let program = |name: &str| {
        fs::copy(r"C:\Windows\regedit.exe", at(name)).unwrap();
    };
    program("here.exe");
    program("away.exe");
    program("other.exe");
    mark(&at("away.exe"), FILE_ATTRIBUTE_OFFLINE);
    mark(&at("other.exe"), FILE_ATTRIBUTE_OFFLINE);
    let to = |name: &str| at(name).to_str().unwrap().to_owned();
    shortcut(&at("here.lnk"), &to("here.exe"), None);
    shortcut(&at("away.lnk"), &to("away.exe"), None);
    shortcut(&at("other.lnk"), &to("other.exe"), None);
    let class = icon(IconOf::Extension("exe".into()), 32);
    assert!(Arc::ptr_eq(&item("away.exe"), &class));
    assert!(!Arc::ptr_eq(&item("here.exe"), &class));
    // With the arrow, so not the same picture as that of the type.
    let away = item("away.lnk");
    assert!(Arc::ptr_eq(&away, &item("other.lnk")) && *away != *class);
    assert_ne!(*away, *item("here.lnk"));

    // The target is here, but not the picture that was chosen for the shortcut.
    let mut chosen = Vec::new();
    for (name, icon) in [("a", "here.exe"), ("b", "away.exe"), ("c", "other.exe")] {
        let name = format!("{name}.lnk");
        shortcut(&at(&name), r"C:\Windows\notepad.exe", Some(&at(icon)));
        chosen.push(item(&name));
    }
    assert_eq!(*chosen[0], *item("here.lnk"));
    assert!(Arc::ptr_eq(&chosen[1], &chosen[2]) && *chosen[1] != *chosen[0]);

    let plain = icon(IconOf::Folder, 32);
    for (name, attributes, own) in [
        ("near", FILE_ATTRIBUTE_SYSTEM, true),
        ("far", FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_OFFLINE, false),
    ] {
        let about = at(name).join("desktop.ini");
        fs::create_dir(at(name)).unwrap();
        fs::write(
            &about,
            "[.ShellClassInfo]\r\nIconResource=C:\\Windows\\regedit.exe,0\r\n",
        )
        .unwrap();
        mark(&about, attributes);
        mark(&at(name), FILE_ATTRIBUTE_READONLY);
        assert_eq!(!Arc::ptr_eq(&item(name), &plain), own, "{name}");
        shortcut(&at(&format!("{name}.lnk")), &to(name), None);
    }
    assert_ne!(*item("near.lnk"), *item("far.lnk"));
}

/// The alpha as it is in the file, and nothing where there is nothing.
#[test]
fn transparent_pictures_keep_their_colours() {
    let folder = TempDir::new().unwrap();
    let thumbnails = WindowsThumbnails::new();
    let color = [20, 40, 60];
    for alpha in [0, 64, 128, 200, 255] {
        for (side, size) in [(400, 96), (64, 256)] {
            let file = folder.path().join(format!("{alpha}-{side}.png"));
            let [b, g, r] = color;
            png(&file, side, [b, g, r, alpha]);
            let wanted = request(local(&file), size, false);
            let image = answer(|reply| thumbnails.thumbnail(wanted, reply)).unwrap();
            assert_eq!(image.width, side.min(size));
            for pixel in image.pixels.as_chunks::<4>().0 {
                assert!(pixel[3].abs_diff(alpha) <= 2, "{alpha}: {pixel:?}");
                let near = |i: usize| pixel[i].abs_diff(color[i]) <= 2;
                assert!(alpha == 0 || (0..3).all(near), "{alpha}: {pixel:?}");
            }
        }
    }
}

/// The picture of a shortcut is that of the file it leads to, so the same care is due.
#[test]
fn the_picture_of_a_shortcut_is_not_taken_from_everywhere() {
    let folder = TempDir::new().unwrap();
    let at = |name: &str| folder.path().join(name);
    let thumbnails = WindowsThumbnails::new();
    let ask = |name: &str, cached_only| {
        let wanted = request(local(&at(name)), 96, cached_only);
        answer(|reply| thumbnails.thumbnail(wanted, reply))
    };
    for (name, color) in [("here", [20, 40, 60, 255]), ("away", [60, 40, 20, 255])] {
        let file = at(&format!("{name}.png"));
        png(&file, 200, color);
        shortcut(&at(&format!("{name}.lnk")), file.to_str().unwrap(), None);
    }
    shortcut(&at("chain.lnk"), at("here.xyz").to_str().unwrap(), None);
    redirect(&at("chain.lnk"), "here.xyz", "here.lnk");
    // An address with dots is a stranger to Windows, and this one answers at once.
    shortcut(&at("stranger.lnk"), r"\\127.0.0.1\none\a.png", None);
    mark(&at("away.png"), FILE_ATTRIBUTE_OFFLINE);

    let kind = |name: &str, cached_only| match ask(name, cached_only) {
        Ok(_) => panic!("{name} has a picture"), // which would fill the screen as a message
        Err(e) => e.kind(),
    };
    let same = ask("here.lnk", false).unwrap() == ask("here.png", false).unwrap();
    assert!(same);
    for cached_only in [false, true] {
        for name in ["away.lnk", "away.png"] {
            assert_eq!(kind(name, cached_only), ErrorKind::NotFound, "{name}");
        }
    }
    let chained = thread::spawn({
        let link = local(&at("chain.lnk"));
        move || {
            let _com = Apartment::enter(apartment::Waker::new());
            launch::Shortcut::read(&link).unwrap().target
        }
    });
    assert_eq!(chained.join().unwrap(), Some(local(&at("here.lnk"))));
    for name in ["chain.lnk", "stranger.lnk"] {
        assert_eq!(kind(name, false), ErrorKind::Unsupported, "{name}");
    }
}

/// What is on this computer doesn't wait for a server that is gone, and what is on the server doesn't wait for long.
#[test]
fn a_server_that_is_gone_holds_up_nothing_else() {
    let folder = TempDir::new().unwrap();
    let thumbnails = WindowsThumbnails::new();
    let start = Instant::now();
    let mut waiting: Vec<Receiver<(Duration, Result<()>)>> = Vec::new();
    for i in 0..30 {
        let (tx, rx) = channel();
        let sent = tx.clone();
        let wanted = request(path(&format!(r"{NOBODY}\{i}.jpg")), 96, i % 2 == 0);
        let reply: Reply<_> = Box::new(move |image: Result<Image>| {
            sent.send((start.elapsed(), image.map(drop))).unwrap();
        });
        thumbnails.thumbnail(wanted, reply);
        waiting.push(rx);
        let (tx, rx) = channel();
        let of = IconOf::Item(path(&format!(r"{NOBODY}\{i}.exe")));
        let reply: Reply<_> = Box::new(move |icon: Result<Arc<Image>>| {
            tx.send((start.elapsed(), icon.map(drop))).unwrap();
        });
        WindowsIcons.icon(of, 16, reply);
        waiting.push(rx);
    }
    let mut slowest = Duration::ZERO;
    for i in 0..24 {
        let file = folder.path().join(format!("{i}.png"));
        png(&file, 200, [i * 10, 0, 0, 255]);
        let asked = Instant::now();
        answer(|reply| thumbnails.thumbnail(request(local(&file), 96, false), reply)).unwrap();
        icon(
            IconOf::Item(path(r"C:\Windows\regedit.exe")),
            16 + u32::from(i),
        );
        slowest = slowest.max(asked.elapsed());
        thread::sleep(Duration::from_millis(250));
    }
    assert!(slowest < Duration::from_secs(1), "{slowest:?}");
    let mut last = Duration::ZERO;
    for (i, rx) in waiting.iter().enumerate() {
        let (when, result) = rx.recv_timeout(WAIT).unwrap();
        last = last.max(when);
        match result {
            Ok(()) => assert!(i % 2 == 1, "a thumbnail from nowhere"),
            Err(e) => assert!(i % 2 == 0 && e.kind() == ErrorKind::Offline, "{i}: {e}"),
        }
    }
    println!("slowest on this computer {slowest:?}, last for the server {last:?}");
    assert!(last < Duration::from_secs(12), "{last:?}");
}

/// A folder of old logs has a "type" for every day.
#[test]
fn icons_come_between_many_type_names() {
    let shell = WindowsShell::new();
    let days: Vec<Arc<str>> = (0..3000).map(|i| format!("2024{i:04}").into()).collect();
    let (tx, rx) = channel();
    let reply: Reply<launch::TypeNames> = Box::new(move |names| tx.send(names).unwrap());
    shell.type_names(days.clone(), reply);
    let start = Instant::now();
    icon(IconOf::Item(path(r"C:\Windows\regedit.exe")), 17);
    let took = start.elapsed();
    let names = rx.recv_timeout(WAIT).unwrap().unwrap();
    println!(
        "the icon after {took:?}, the names after {:?}",
        start.elapsed()
    );
    assert!(took < start.elapsed() / 2, "{took:?}");
    assert!(names.iter().map(|(day, _)| day).eq(&days));
    assert_eq!(&*names[7].1, "20240007 File");
}

#[test]
fn programs_have_their_own_icons() {
    let _com = Apartment::enter(apartment::Waker::new());
    let without = IconOf::Program {
        place: r"C:\no such folder\a.exe".into(),
        number: 0,
    };
    let without = icon(without, 24);
    let mut packaged = 0;
    for extension in ["jpg", "txt", "html", "mp3"] {
        let apps = answer(|reply| WindowsShell::new().apps_for(extension.into(), reply)).unwrap();
        assert!(!apps.is_empty(), "{extension}");
        for app in apps {
            let IconOf::Program { place, .. } = &app.icon else {
                panic!("{app:?}")
            };
            let is_packaged = place.starts_with(launch::APPS);
            packaged += usize::from(is_packaged);
            for size in [16, 24, 32] {
                let start = Instant::now();
                let image = icon(app.icon.clone(), size);
                println!("{extension} {} {size}: {:?}", app.name, start.elapsed());
                assert_eq!((image.width, image.height), (size, size), "{app:?}");
                let clear = image.pixels.as_chunks::<4>().0.iter().any(|p| p[3] < 128);
                assert!(clear || !is_packaged, "{app:?} has a plate or no alpha");
                if size == 24 {
                    assert_ne!(image.pixels, without.pixels, "{app:?}");
                }
            }
        }
    }
    assert!(packaged > 0, "none from the Store: {packaged}");
}
