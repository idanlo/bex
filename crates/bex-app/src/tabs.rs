//! The kinds of tab beside folders: Terminal, Storage and S3.
//!
//! Each crate brings its tab, its commands, its keys and its part of the navigation pane by itself. Here is what none of
//! them can know alone: in which order they start, which words of the address bar are theirs, and what the row of a folder
//! or a drive offers of them.

use std::path::Path;

use bex_core::Location;
use bex_ui::IconName;
use bex_workbench::{
    Destination, MenuEntry, MenuItem, OpenIn, TabRequest, not_found, register_address_words,
};
use gpui::{App, SharedString, Task, Window};

use crate::{place, services::Services};

/// Starts all three. Call it after what registers `files.*`: the Storage tab has commands of its own on the same keys, and
/// the last one that is registered gets a key first. `cache` is the folder for what can be made again.
pub fn init(services: &Services, cache: &Path, cx: &mut App) {
    bex_terminal_ui::init(cx);
    bex_storage_ui::init(&services.backends, &services.platform, cx);
    bex_storage_ui::set_cache_folder(cache.join("storage"), cx);
    let s3 = bex_s3_ui::Setup {
        s3: services.s3.clone(),
        store: services.connections.clone(),
        format: services.platform.format.clone(),
        backends: services.backends.clone(),
    };
    bex_s3_ui::init(s3, cx);
    // Lists `s3://` places. The Files tab does it better, and comes first as soon as it serves them.
    bex_s3_ui::demo::register(services.platform.sort_keyer.clone(), cx);

    register_address_words(tab_in_words, cx);
    register_address_words(saved_location, cx);
    place::init(services, cx);
}

type Answer = Task<Result<Destination, SharedString>>;

/// `Storage`, `Storage > C:\Users`, `cmd`, `powershell`, `pwsh`, `wsl`.
fn tab_in_words(text: &str, base: Option<&Location>, cx: &mut App) -> Option<Answer> {
    let request = bex_storage_ui::parse_address(text)
        .or_else(|| bex_terminal_ui::request_for_address(text, base, cx))?;
    Some(Task::ready(Ok(Destination::Tab(request))))
}

/// `s3://bucket/folder/`, which doesn't say whose bucket. If no saved location has it, "Add S3 location" opens with the
/// bucket filled in, and what is added opens then.
fn saved_location(text: &str, _: Option<&Location>, cx: &mut App) -> Option<Answer> {
    let address = Location::parse(text.trim()).ok()?;
    if !matches!(&address, Location::S3 { conn, .. } if conn.is_unresolved()) {
        return None;
    }
    let window = cx.active_window()?;
    let text = SharedString::from(text.to_owned());
    Some(cx.spawn(async move |cx| {
        let found = window.update(cx, |_, window, cx| {
            bex_s3_ui::open_address(&address, window, cx)
        });
        match found {
            Ok(Some(location)) => Ok(Destination::Place {
                location,
                select: None,
            }),
            Ok(None) => Ok(Destination::Elsewhere),
            Err(_) => Err(not_found(&text)),
        }
    }))
}

/// "Open in terminal" and "Show in Storage", for the menu of a folder or a drive. Nothing for places that are neither.
pub fn menu_entries(place: &Location) -> Vec<MenuEntry> {
    let Location::Local(folder) = place else {
        return Vec::new();
    };
    let item = |id: &'static str, name: &'static str, icon, request: TabRequest| {
        MenuItem::new(id, name)
            .icon(icon)
            .on_choose(move |window, cx| open(request.clone(), window, cx))
            .into()
    };
    let mut entries = vec![item(
        "openinterminal",
        "Open in terminal",
        IconName::Terminal,
        bex_terminal_ui::request(Some(folder.clone()), None),
    )];
    if !folder.is_server() {
        entries.push(item(
            "showinstorage",
            "Show in Storage",
            IconName::Storage,
            bex_storage_ui::request(place.clone()),
        ));
    }
    entries
}

fn open(request: TabRequest, window: &mut Window, cx: &mut App) {
    if let Some(workbench) = bex_workbench::Workbench::of(window, cx) {
        workbench.update(cx, |workbench, cx| {
            workbench.open(request, OpenIn::NewTab, window, cx);
        });
    }
}

#[cfg(test)]
pub mod tests {
    use bex_core::location::ConnId;
    use bex_settings::{Connection, Connections, SignIn, Store};
    use bex_ui::{Theme, ThemeChoice};
    use bex_workbench::{Command, WindowRequest, open_window};
    use gpui::{TestAppContext, TestBackgroundExecutorExt as _};

    use super::*;

    const LOGS: &str = "s3://logs/2026/";

    /// Bex as it starts, with one saved S3 location for the bucket "logs".
    pub fn start(cx: &mut TestAppContext) -> (tempfile::TempDir, Services) {
        let folder = tempfile::tempdir().expect("a folder");
        let connections = Connections {
            connections: vec![Connection {
                id: "1".into(),
                name: "Logs".into(),
                bucket: "logs".into(),
                // Nobody answers there, and nobody asks: a tab lists its place when it is in front.
                endpoint: Some("http://127.0.0.1:1".into()),
                region: "us-east-1".into(),
                prefix: String::new(),
                sign_in: SignIn::None,
                addressing: Default::default(),
                trust: Default::default(),
                proxy: Default::default(),
            }],
        };
        let services = Services::new(
            bex_platform::Services::fallback(),
            Store::in_memory(connections),
            folder.path().join("journal"),
        );
        // Drives and shells are looked for on threads.
        cx.executor().allow_parking();
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            init(&services, folder.path(), cx);
        });
        (folder, services)
    }

    #[gpui::test]
    fn all_three_can_be_reached(cx: &mut TestAppContext) {
        let _folder = start(cx);
        cx.update(|cx| {
            for id in [
                "terminal.new",
                "terminal.open_here",
                "storage.show",
                "s3.add_location",
            ] {
                assert!(Command::find(id, cx).is_some(), "{id}");
            }
            let here = Location::parse(r"C:\Users").ok();
            let mut opens = |text: &str| {
                let request = bex_storage_ui::parse_address(text)
                    .or_else(|| bex_terminal_ui::request_for_address(text, here.as_ref(), cx))?;
                assert!(tab_in_words(text, here.as_ref(), cx).is_some());
                Some((request.kind.to_string(), request.location))
            };
            let kind = |kind: &str, at: Option<&str>| {
                Some((kind.to_owned(), at.map(|at| Location::parse(at).unwrap())))
            };
            assert_eq!(opens("pwsh"), kind("terminal", Some(r"C:\Users")));
            assert_eq!(opens("storage"), kind("storage", None));
            assert_eq!(opens(r"Storage > C:\"), kind("storage", Some(r"C:\")));
            assert_eq!(opens("storage.txt"), None);
            let logs = Location::parse(LOGS).unwrap().with_conn(&ConnId::new("1"));
            let request = TabRequest::for_location(&logs, cx).expect("somebody lists S3");
            assert_ne!(request.kind, bex_storage_ui::KIND);

            let ids = |place: &str| -> Vec<_> {
                let entries = menu_entries(&Location::parse(place).unwrap());
                let id = |entry| match entry {
                    MenuEntry::Item(item) => item.id().to_string(),
                    _ => String::new(),
                };
                entries.into_iter().map(id).collect()
            };
            assert_eq!(ids(r"C:\"), ["openinterminal", "showinstorage"]);
            assert_eq!(ids(r"\\server\share"), ["openinterminal", "showinstorage"]);
            assert_eq!(ids("Home"), [""; 0]);
        });
    }

    /// What somebody types says which bucket, and not whose.
    #[gpui::test]
    async fn an_s3_address_finds_its_saved_location(cx: &mut TestAppContext) {
        let _folder = start(cx);
        let request = WindowRequest {
            tabs: vec![TabRequest::new(bex_storage_ui::KIND)],
            ..WindowRequest::default()
        };
        let opening = cx.update(|cx| open_window(request, cx));
        let window = opening.await.expect("the window opens");
        window
            .update(cx, |_, window, _| window.activate_window())
            .expect("it is there");
        cx.run_until_parked();
        let ask = |text: &str, cx: &mut TestAppContext| {
            cx.update(|cx| saved_location(text, None, cx)).expect(text)
        };
        match ask(LOGS, cx).await {
            Ok(Destination::Place { location, .. }) => {
                let saved = Location::parse(LOGS).unwrap();
                assert_eq!(location, saved.with_conn(&ConnId::new("1")));
            }
            other => panic!("{other:?}"),
        }
        let elsewhere = ask("s3://nobody-has-this/", cx).await;
        assert!(
            matches!(elsewhere, Ok(Destination::Elsewhere)),
            "the dialog asks for it"
        );
        assert!(cx.update(|cx| saved_location(r"C:\", None, cx)).is_none());
    }
}
