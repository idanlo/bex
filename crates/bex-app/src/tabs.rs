//! The kinds of tab beside folders: Terminal, Storage and S3.
//!
//! Each crate brings its tab, its commands, its keys and its part of the navigation pane by itself. Here is what none of
//! them can know alone: in which order they start, which words of the address bar are theirs, and what the row of a folder
//! or a drive offers of them.

use std::path::Path;

use bex_browser::{Elsewhere, FilesTab, Notice, Trouble, set_elsewhere, set_place_menu};
use bex_core::{Location, error::Error};
use bex_ops::Engine;
use bex_s3_ui::{Action, PlacesEvent, Remedy};
use bex_settings::UnknownCertificate;
use bex_ui::IconName;
use bex_workbench::{
    Address, AppSettings, CommandScope, Destination, MenuEntry, MenuItem, OpenIn, SettingRow,
    SettingsSection, Shell, TabRequest, not_found, register_address_words, register_settings_rows,
    set_shells, settings_rows_changed,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, SharedString, Task, Window};

use crate::{place, services::Services};

/// Starts all three. Call it after what registers `files.*`: the Storage tab has Ctrl+Enter for itself, and the command that
/// is registered last gets a key first. `cache` is the folder for what can be made again.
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
    let settings = AppSettings::store(cx);
    services.s3.decide_by(move || {
        let settings = settings.get();
        bex_s3::Rules {
            unknown: settings.unknown_certificate,
            fetch: settings.fetch_certificates,
        }
    });
    // The Files tab lists `s3://` places like any folder. These are the words for them.
    set_elsewhere(S3Words, cx);
    follow_s3(cx);
    set_place_menu(menu_entries, cx);
    tell_storage(&services.operations, cx);
    fill_settings(cx);

    register_address_words(tab_in_words, cx);
    register_address_words(saved_location, cx);
    place::init(services, cx);
}

/// What `bex-s3-ui` knows about S3 places, for the lists.
struct S3Words;

impl Elsewhere for S3Words {
    fn title(&self, at: &Location, cx: &App) -> Option<SharedString> {
        bex_s3_ui::title(at, cx)
    }

    fn address(&self, at: &Location, cx: &App) -> Option<Address> {
        bex_s3_ui::address(at, cx)
    }

    fn trouble(&self, error: &Error, at: &Location, cx: &App) -> Option<Trouble> {
        let trouble = bex_s3_ui::trouble(error, at, Action::List, cx)?;
        Some(Trouble {
            text: trouble.text.to_string(),
            buttons: trouble.remedies.iter().map(|r| trouble.label(*r)).collect(),
        })
    }

    fn answer(
        &self,
        button: usize,
        name: &str,
        error: &Error,
        at: &Location,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(trouble) = bex_s3_ui::trouble(error, at, Action::List, cx) else {
            return false;
        };
        match trouble.remedies.get(button).copied() {
            // Another copy may have met another certificate just now. The name of the server that Bex can ask is on the
            // button, and nobody has agreed to another one.
            Some(remedy) if trouble.label(remedy) != name => true,
            Some(Remedy::OpenTerminal) => {
                bex_terminal_ui::open(None, None, OpenIn::NewTab, window, cx);
                true
            }
            Some(remedy) => bex_s3_ui::follow(&trouble, remedy, at, window, cx),
            None => false,
        }
    }

    fn notice(&self, at: &Location, cx: &App) -> Option<Notice> {
        let notice = bex_s3_ui::notice(at, cx)?;
        Some(Notice {
            about: notice.about,
            text: notice.text,
            buttons: notice.buttons.iter().map(|b| b.label().into()).collect(),
            closes: notice.closes,
        })
    }

    fn answer_notice(
        &self,
        notice: &Notice,
        button: Option<usize>,
        at: &Location,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Bex may have met another certificate since, and nobody has answered about that one.
        let now = bex_s3_ui::notice(at, cx).filter(|now| now.about == notice.about);
        if let Some(now) = now {
            let button = button.and_then(|index| now.buttons.get(index).copied());
            bex_s3_ui::answer_notice(&now, button, at, window, cx);
        }
    }

    fn menu_entries(&self, scope: &CommandScope, cx: &App) -> Vec<MenuEntry> {
        bex_s3_ui::menu_entries(scope, cx)
    }
}

/// Tabs read their S3 place again when it has other settings or its server is back, and leave one that was removed.
fn follow_s3(cx: &mut App) {
    let places = bex_s3_ui::places(cx);
    cx.subscribe(&places, |_, event: &PlacesEvent, cx| {
        for tab in FilesTab::all(cx) {
            let (at, failure) = {
                let tab = tab.read(cx);
                (tab.place().clone(), tab.failure())
            };
            let Location::S3 { conn, .. } = &at else {
                continue;
            };
            match event {
                PlacesEvent::Saved(saved) => {
                    if let Some(place) = saved.place_for(&at) {
                        tab.update(cx, |tab, cx| tab.belongs_at(place, cx));
                    }
                }
                PlacesEvent::Removed(removed) if removed == conn => {
                    tab.update(cx, |tab, cx| tab.belongs_at(Location::Home, cx));
                }
                PlacesEvent::Reach => {
                    if failure.is_some_and(|error| bex_s3_ui::is_back(&error, &at, cx)) {
                        tab.update(cx, |tab, cx| tab.refresh(cx));
                    } else {
                        // There may be a line to show above the list, or none any more.
                        tab.update(cx, |_, cx| cx.notify());
                    }
                }
                PlacesEvent::Fetching(about) if about == conn => {
                    tab.update(cx, |_, cx| cx.notify());
                }
                PlacesEvent::Removed(_) | PlacesEvent::Fetching(_) => {}
            }
        }
    })
    .detach();
}

/// The parts of the settings page that only the terminal and S3 can fill.
fn fill_settings(cx: &mut App) {
    bex_terminal_ui::on_shells(
        |shells, cx| {
            let shells = shells.iter().map(|shell| Shell {
                id: shell.id.clone().into(),
                name: shell.name.clone().into(),
            });
            set_shells(shells.collect(), cx);
        },
        cx,
    );
    register_settings_rows(SettingsSection::S3, s3_rows, cx);
    let places = bex_s3_ui::places(cx);
    cx.observe(&places, |_, cx| settings_rows_changed(cx))
        .detach();
}

const CERTIFICATES: [(UnknownCertificate, &str); 3] = [
    (
        UnknownCertificate::Remember,
        "Remember it the first time, and stop if it changes",
    ),
    (UnknownCertificate::Ask, "Ask me first"),
    (UnknownCertificate::Refuse, "Refuse"),
];

/// Whether S3 is shown, and what is decided for every location, which has to be in sight however many there are. Then the saved ones, each with
/// "Edit" and "Remove", and "Add S3 location" below them.
fn s3_rows(cx: &App) -> Vec<SettingRow> {
    let settings = AppSettings::get(cx);
    let choice = CERTIFICATES
        .iter()
        .position(|(choice, _)| *choice == settings.unknown_certificate);
    let mut rows = Vec::with_capacity(16);
    rows.push(
        SettingRow::new("s3.show", "Show S3 in the navigation pane")
            .explanation(if settings.show_s3 {
                "Off also takes it out of the menu for new tabs and the command palette. Saved locations and open tabs stay."
            } else {
                "This switch is the only way to bring S3 back. Saved locations and open tabs stay."
            })
            .switch(settings.show_s3, |on, _, cx| {
                AppSettings::update(cx, |to| to.show_s3 = on);
            }),
    );
    rows.push(
        SettingRow::new(
            "s3.certificates",
            "A certificate Windows doesn\u{2019}t know",
        )
        .explanation(match settings.unknown_certificate {
            UnknownCertificate::Remember => {
                "Bex connects and tells you once. Nobody has checked that certificate, but a different one later is refused, unless the same authority renewed it."
            }
            UnknownCertificate::Ask => {
                "Bex connects to a new server after you have looked at its certificate and trusted it. What it remembered before still counts."
            }
            UnknownCertificate::Refuse => {
                "Bex connects only if Windows accepts the certificate, or a file you chose for the location does. What was trusted before doesn\u{2019}t count."
            }
        })
        .choice(
            CERTIFICATES.iter().map(|(_, name)| *name),
            choice.unwrap_or(0),
            |index, _, cx| {
                if let Some((choice, _)) = CERTIFICATES.get(index) {
                    AppSettings::update(cx, |to| to.unknown_certificate = *choice);
                }
            },
        ),
    );
    rows.push(
        SettingRow::new("s3.fetch", "Fetch a missing issuer certificate")
            .explanation(if settings.fetch_certificates {
                "If a server leaves it out, Bex asks for it over http at the address in the server\u{2019}s own certificate, once for each certificate."
            } else {
                "Nothing is fetched until you press the button for it."
            })
            .switch(settings.fetch_certificates, |on, _, cx| {
                AppSettings::update(cx, |to| to.fetch_certificates = on);
            }),
    );
    let saved = bex_s3_ui::places(cx).read(cx).connections();
    rows.extend(saved.connections.iter().map(|connection| {
        let id = connection.id.clone();
        let (edited, removed) = (connection.conn_id(), connection.conn_id());
        SettingRow::new(format!("s3:{id}"), connection.name.clone())
            .explanation(match &connection.endpoint {
                Some(server) => format!("{} on {server}", connection.location()),
                None => connection.location().to_string(),
            })
            .button(
                format!("s3.edit:{id}"),
                "Edit\u{2026}",
                move |window, cx| {
                    bex_s3_ui::edit_location(&edited, window, cx);
                },
            )
            .button(
                format!("s3.remove:{id}"),
                "Remove\u{2026}",
                move |window, cx| {
                    bex_s3_ui::remove_location(&removed, window, cx);
                },
            )
    }));
    rows.push(
        SettingRow::new("s3.new", "Folders on S3 servers, beside the drives").button(
            "s3.add",
            "Add S3 location\u{2026}",
            bex_s3_ui::add_location,
        ),
    );
    rows
}

/// Storage tabs look again at the folders in which an operation has changed something.
fn tell_storage(operations: &Engine, cx: &mut App) {
    let (changed, mut changes) = mpsc::unbounded();
    operations.on_change(move |job| {
        if let Some(outcome) = job.outcome() {
            // Nobody listens any more when Bex is closing.
            changed.unbounded_send(outcome.folders.clone()).ok();
        }
    });
    cx.spawn(async move |cx| {
        while let Some(folders) = changes.next().await {
            cx.update(|cx| bex_storage_ui::folders_changed(&folders, cx));
        }
    })
    .detach();
}

type Answer = Task<Result<Destination, SharedString>>;

/// `Storage`, `Storage > C:\Users`, `cmd`, `powershell`, `pwsh`, `bash`, `wsl`.
fn tab_in_words(text: &str, base: Option<&Location>, cx: &mut App) -> Option<Answer> {
    let request = bex_storage_ui::parse_address(text)
        .or_else(|| bex_terminal_ui::request_for_address(text, base, cx))?;
    Some(Task::ready(Ok(Destination::Tab(request))))
}

/// `s3://bucket/folder/`, which doesn't say whose bucket, or `https://server/bucket/folder/` on the server of a saved
/// location. If no saved location has it, "Add S3 location" opens with what the address says filled in, and what is added
/// opens then.
fn saved_location(text: &str, base: Option<&Location>, cx: &mut App) -> Option<Answer> {
    let address = bex_s3_ui::typed_address(text, base, cx)?;
    let window = cx.active_window()?;
    let text = SharedString::from(text.to_owned());
    Some(cx.spawn(async move |cx| {
        let found = window.update(cx, |_, window, cx| {
            bex_s3_ui::open_address(address, window, cx)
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

/// "Open in terminal" and "Scan storage", for the menu of a folder or a drive. Nothing for places that are neither.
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
            "Scan storage",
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
    use bex_settings::{Connection, Connections, FolderViews, SignIn, Store};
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
                accepted: Vec::new(),
                fetched: Vec::new(),
                ask_at: Vec::new(),
                told: Vec::new(),
                proxy: Default::default(),
            }],
            ..Connections::default()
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
            let views = Store::in_memory(FolderViews::default());
            crate::init_features(&services, views, folder.path(), cx);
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
            assert_eq!(request.kind, bex_browser::KIND);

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

    /// A saved location is a folder with the name that the person gave it, and what is wrong with it is said in words.
    #[gpui::test]
    async fn the_files_tab_shows_s3(cx: &mut TestAppContext) {
        let _folder = start(cx);
        let logs = Location::parse("s3://logs/")
            .unwrap()
            .with_conn(&ConnId::new("1"));
        let request = WindowRequest {
            tabs: vec![TabRequest::new(bex_browser::KIND).location(logs.clone())],
            ..WindowRequest::default()
        };
        let opening = cx.update(|cx| open_window(request, cx));
        let window = opening.await.expect("the window opens");
        cx.update(|cx| {
            let workbench = window.read(cx).expect("it is there");
            let tab = workbench.active_tab().expect("a tab");
            assert_eq!(tab.title(cx).as_ref(), "Logs");
            let crumbs = tab.address(cx).expect("an address").crumbs;
            let names: Vec<_> = crumbs.iter().map(|crumb| crumb.name.as_ref()).collect();
            assert_eq!(names, ["S3", "Logs"]);
            assert!(tab.navigation(cx).up, "to Home");
            let refused = Error::new(bex_core::ErrorKind::Offline);
            assert_eq!(S3Words.trouble(&refused, &logs, cx), None, "not S3's");
        });
        let places = cx.update(|cx| bex_s3_ui::places(cx));
        cx.update(|cx| {
            places.update(cx, |_, cx| {
                cx.emit(PlacesEvent::Removed(ConnId::new("1")));
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let tab = FilesTab::all(cx).pop().expect("the tab");
            assert_eq!(tab.read(cx).place(), &Location::Home);
        });
    }

    /// The list and the operations both have `files.delete`. The list's own is the one that counts: it asks its list, and
    /// hands on to the operations' in every other tab.
    #[gpui::test]
    fn commands_for_files_work_in_every_tab(cx: &mut TestAppContext) {
        let _folder = start(cx);
        cx.update(|cx| {
            for (id, own) in [
                ("files.delete", "files::Delete"),
                ("files.copy", "files::Copy"),
                ("files.paste", "files::Paste"),
                ("files.rename", "rename::Rename"),
            ] {
                let command = Command::find(id, cx).expect(id);
                assert_eq!(command.action().name(), own, "{id}");
            }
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
        // "Copy S3 URI" names the server.
        match ask("http://127.0.0.1:1/logs/2026/a%20b.txt", cx).await {
            Ok(Destination::Place { location, .. }) => {
                let saved = Location::parse("s3://logs/2026/a b.txt").unwrap();
                assert_eq!(location, saved.with_conn(&ConnId::new("1")));
            }
            other => panic!("{other:?}"),
        }
        for unsaved in ["s3://nobody-has-this/", "https://s3.example/logs/2026/"] {
            assert!(
                matches!(ask(unsaved, cx).await, Ok(Destination::Elsewhere)),
                "the dialog asks for {unsaved}"
            );
        }
        for other in [r"C:\", "https://example.com/news/today"] {
            assert!(cx.update(|cx| saved_location(other, None, cx)).is_none());
        }
    }
}
