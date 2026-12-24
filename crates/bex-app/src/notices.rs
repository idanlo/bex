//! The licences and notices of what Bex is built with: "Open-source licences" in Settings, About.
//!
//! The text is inside bex.exe, so that it goes wherever the program goes. `tools/notices` writes it.

use std::{fs, path::Path, sync::Arc};

use bex_core::{Error, path::LocalPath};
use bex_platform::{OpenAs, Owner, Shell};
use bex_workbench::{Dialog, SettingRow, SettingsSection, register_settings_rows, show_dialog};
use futures::channel::oneshot;
use gpui::{App, AppContext as _, Window};

use crate::services::Services;

const TEXT: &str = include_str!("../resources/third-party-notices.txt");
const NAME: &str = "Third-party notices.txt";

pub fn init(services: &Services, cx: &mut App) {
    let shell = services.platform.shell.clone();
    let rows = move |_: &App| {
        let shell = shell.clone();
        vec![
            SettingRow::new("opensource", "Open-source software in Bex").button(
                "licences",
                "Open-source licences",
                move |window, cx| open(shell.clone(), window, cx),
            ),
        ]
    };
    register_settings_rows(SettingsSection::About, rows, cx);
}

/// Opens the text in the program that the PC has for text files.
fn open(shell: Arc<dyn Shell>, window: &mut Window, cx: &mut App) {
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let written = cx.background_spawn(async { write_to(&std::env::temp_dir().join("Bex")) });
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
    if !fs::read(&file).is_ok_and(|there| there == TEXT.as_bytes()) {
        fs::create_dir_all(folder)?;
        fs::write(&file, TEXT)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_becomes_a_file_once() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Bex");
        let file = folder.join(NAME);
        assert_eq!(write_to(&folder).unwrap().to_path_buf(), file);
        assert_eq!(fs::read_to_string(&file).unwrap(), TEXT);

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
        assert_eq!(fs::read_to_string(&file).unwrap(), TEXT);
    }

    #[test]
    fn the_text_names_what_is_inside() {
        for name in [
            "gpui",
            "hayro-font",
            "schannel",
            "alacritty_terminal",
            "two-face",
        ] {
            assert!(TEXT.contains(&format!("\n  {name} ")), "{name}");
        }
        for name in ["Rust standard library", "WebView2 loader", "rustyfiles"] {
            assert!(TEXT.contains(name), "{name}");
        }
        // Bex has no licence of its own yet, and this is not the place to give it one.
        assert!(!TEXT.contains("\n  bex-"));
    }
}
