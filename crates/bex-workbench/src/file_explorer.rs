//! "Open in File Explorer": the way back to what Windows has, also when Win+E opens Bex.

use std::path::{Path, PathBuf};

use bex_core::path::LocalPath;
use bex_platform::Owner;
use bex_ui::IconName;
use gpui::{App, AppContext as _};

use crate::{Command, actions::OpenInFileExplorer, register_action, register_command};

pub(crate) fn init(cx: &mut App) {
    register_command(
        Command::new("explorer.open", "Open in File Explorer", OpenInFileExplorer)
            .icon(IconName::Folder)
            // Not `.open`: that is Settings in the same menu. Two items with one id share a press, and it is lost.
            .automation_id("commands.fileexplorer"),
        cx,
    );
    register_action(
        |_: &OpenInFileExplorer, workbench, window, cx| {
            let scope = workbench.read(cx).command_scope(window, cx);
            let location = scope.location(cx);
            let folder = location.as_ref().and_then(|location| location.local());
            let arguments = arguments(folder);
            cx.background_spawn(async move {
                let started =
                    bex_platform::start_program(Owner::NONE, &program(), &arguments, None);
                if let Err(error) = started {
                    log::error!("File Explorer does not start: {error}");
                }
            })
            .detach();
        },
        cx,
    );
}

/// The one of Windows, wherever `PATH` leads.
fn program() -> PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&windows).join("explorer.exe")
}

/// Always with a place. Without one, `explorer.exe` opens whatever Win+E opens, and that can be Bex.
fn arguments(folder: Option<&LocalPath>) -> String {
    match folder.filter(|folder| folder.works_without_prefix()) {
        // Without the quotes a comma would end the path.
        Some(folder) => format!("\"{folder}\""),
        None => "shell:MyComputerFolder".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_always_a_place() {
        let arguments = |path: &str| arguments(LocalPath::parse(path).as_ref());
        assert_eq!(arguments(r"C:\a, b"), r#""C:\a, b""#);
        assert_eq!(arguments(r"\\files01\שיתוף"), r#""\\files01\שיתוף""#);
        assert_eq!(arguments(r"C:\"), r#""C:\""#);
        assert_eq!(arguments(r"C:\ends with a dot."), "shell:MyComputerFolder");
        assert_eq!(super::arguments(None), "shell:MyComputerFolder");
    }
}
