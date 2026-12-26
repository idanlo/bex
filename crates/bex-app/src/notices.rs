//! The licences and notices of what Bex is built with: "Open-source licences" in Settings, About.
//!
//! The text is inside bex.exe, so that it goes wherever the program goes. `tools/notices` writes it.

use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use bex_core::{Error, path::LocalPath};
use bex_platform::{OpenAs, Owner, Shell};
use bex_workbench::{Dialog, SettingRow, SettingsSection, register_settings_rows, show_dialog};
use futures::channel::oneshot;
use gpui::{App, AppContext as _, Window};

use crate::services::Services;

const COMPRESSED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/third-party-notices.zlib"));
const NAME: &str = "Third-party notices.txt";

fn notices_bytes() -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(COMPRESSED)
        .read_to_end(&mut out)
        .map_err(Error::from)?;
    Ok(out)
}

pub fn init(services: &Services, cx: &mut App) {
    let folder = std::env::temp_dir().join("Bex");
    add_button(services.platform.shell.clone(), folder, cx);
}

fn add_button(shell: Arc<dyn Shell>, folder: PathBuf, cx: &mut App) {
    let rows = move |_: &App| {
        let (shell, folder) = (shell.clone(), folder.clone());
        vec![
            SettingRow::new("opensource", "Open-source software in Bex").button(
                "licences",
                "Open-source licences",
                move |window, cx| open(shell.clone(), folder.clone(), window, cx),
            ),
        ]
    };
    register_settings_rows(SettingsSection::About, rows, cx);
}

/// Opens the text in the program that the PC has for text files.
fn open(shell: Arc<dyn Shell>, folder: PathBuf, window: &mut Window, cx: &mut App) {
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let written = cx.background_spawn(async move { write_to(&folder) });
        let opened = match written.await {
            Ok(path) => {
                let (reply, opened) = oneshot::channel();
                let reply = Box::new(move |result| _ = reply.send(result));
                shell.open(Owner::NONE, path, OpenAs::Default, reply);
                // Without an answer Bex is closing.
                opened.await.unwrap_or(Ok(()))
            }
            Err(error) => Err(error),
        };
        let Err(error) = opened else { return };
        if error.is_cancelled() {
            return;
        }
        log::warn!("cannot open the licences: {error}");
        let reason = match error.text().map(str::trim) {
            Some(text) if !text.is_empty() => format!("Windows says: {text}"),
            _ => "Windows doesn't say why.".into(),
        };
        let dialog = Dialog::new(
            "open",
            format!("Can't open \u{201C}{NAME}\u{201D}"),
            "Close",
        )
        .message(reason)
        .without_cancel();
        window
            .update(cx, |_, window, cx| _ = show_dialog(dialog, window, cx))
            .ok();
    })
    .detach();
}

/// The text as a file in this folder. One that is there already stays, also when a program holds it open. Blocks.
fn write_to(folder: &Path) -> Result<LocalPath, Error> {
    let file = folder.join(NAME);
    let path = LocalPath::from_path(&file)
        .ok_or_else(|| Error::other("There is no folder for temporary files"))?;
    let text = notices_bytes()?;
    if !fs::read(&file).is_ok_and(|there| there == text) {
        fs::create_dir_all(folder)?;
        fs::write(&file, &text)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bex_platform::{App as Program, Changed, MenuChoice, MenuTarget, Registration, Reply};
    use bex_ui::{Theme, ThemeChoice};
    use bex_workbench::{Command, WindowRequest, Workbench, open_window};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    /// Remembers what it should open, and opens the first one only.
    #[derive(Default)]
    struct Opened(Mutex<Vec<PathBuf>>);

    impl Shell for Opened {
        fn open(&self, _: Owner, path: LocalPath, how: OpenAs, reply: Reply<()>) {
            assert_eq!(how, OpenAs::Default);
            let mut opened = self.0.lock().unwrap();
            opened.push(path.to_path_buf());
            reply(match opened.len() {
                1 => Ok(()),
                _ => Err(Error::other("No program for it.")),
            });
        }

        fn type_names(&self, _: Vec<Arc<str>>, _: Reply<Vec<(Arc<str>, Arc<str>)>>) {}
        fn apps_for(&self, _: Arc<str>, _: Reply<Vec<Program>>) {}
        fn shortcut_target(&self, _: LocalPath, _: Reply<LocalPath>) {}
        fn properties(&self, _: Owner, _: Vec<LocalPath>, _: Reply<()>) {}
        fn reveal_in_explorer(&self, _: LocalPath, _: Reply<()>) {}
        fn who_uses(&self, _: Vec<LocalPath>, _: Reply<Vec<String>>) {}
        fn prepare_menu(&self, _: MenuTarget) {}
        fn show_menu(&self, _: MenuTarget, _: i32, _: i32, _: bool, _: Reply<MenuChoice>) {}
        fn on_types_changed(&self, _: Changed) -> Result<Registration, Error> {
            Err(Error::unsupported())
        }
    }

    #[gpui::test]
    async fn the_button_opens_the_text(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let shell = Arc::new(Opened::default());
        let opening = cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            add_button(shell.clone(), temp.path().join("Bex"), cx);
            open_window(WindowRequest::default(), cx)
        });
        let window = opening.await.expect("the window opens");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let settle = |cx: &mut VisualTestContext| {
            for _ in 0..150 {
                cx.run_until_parked();
                if !cx.platform_window().simulate_scheduled_frame() {
                    break;
                }
            }
        };
        cx.update(|window, cx| {
            window.activate_window();
            let settings = Command::find("settings.open", cx).expect("the command");
            Workbench::run(settings.action(), window, cx);
        });
        settle(&mut cx);
        let mut press = |id| {
            let button = cx.debug_bounds(id).expect(id);
            cx.simulate_click(button.center(), Modifiers::none());
            settle(&mut cx);
            cx.debug_bounds("dialog.open").is_some()
        };
        press("settings.nav:about");
        assert!(!press("settings.licences"), "it opened");
        let file = temp.path().join("Bex").join(NAME);
        assert_eq!(*shell.0.lock().unwrap(), std::slice::from_ref(&file));
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            String::from_utf8(notices_bytes().unwrap()).unwrap()
        );
        assert!(press("settings.licences"), "the dialog says why not");
    }

    #[test]
    fn the_text_becomes_a_file_once() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Bex");
        let file = folder.join(NAME);
        let expected = String::from_utf8(notices_bytes().unwrap()).unwrap();
        assert_eq!(write_to(&folder).unwrap().to_path_buf(), file);
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);

        // Read-only stands for a program that lets nobody else write.
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions.clone()).unwrap();
        write_to(&folder).unwrap();
        #[expect(clippy::permissions_set_readonly_false, reason = "a file of this test")]
        permissions.set_readonly(false);
        fs::set_permissions(&file, permissions).unwrap();

        // From another version of Bex, or changed by hand.
        fs::write(&file, "old").unwrap();
        write_to(&folder).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }

    #[test]
    fn the_text_names_what_is_inside() {
        let text = String::from_utf8(notices_bytes().unwrap()).unwrap();
        for name in [
            "gpui",
            "hayro-font",
            "schannel",
            "alacritty_terminal",
            "two-face",
        ] {
            assert!(text.contains(&format!("\n  {name} ")), "{name}");
        }
        for name in ["Rust standard library", "WebView2 loader", "rustyfiles"] {
            assert!(text.contains(name), "{name}");
        }
        // Bex has no licence of its own yet, and this is not the place to give it one.
        assert!(!text.contains("\n  bex-"));
    }
}
