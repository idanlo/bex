//! What the Windows shell knows and does: types, opening, properties, the native menu.

use std::sync::Arc;

use bex_core::{error::Result, path::LocalPath};

use crate::{Changed, Owner, Registration, Reply};

/// How to open a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OpenAs {
    /// Double click: the default action of the file's type.
    #[default]
    Default,
    /// "Run as administrator".
    Administrator,
    /// With a certain program, from [`Shell::apps_for`].
    With(App),
    /// Let the person choose a program in Windows' own dialog.
    Choose,
}

/// A program that can open files of a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// Its name for people.
    pub name: String,
    /// What Windows calls it: the path of the program or the id of a packaged app. Only for the shell service.
    pub id: String,
}

/// What the native context menu is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuTarget {
    /// Items of one folder.
    Items(Vec<LocalPath>),
    /// The empty space in a folder.
    Background(LocalPath),
}

/// What came of the native context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuChoice {
    /// Closed without a choice.
    Nothing,
    /// The chosen command was carried out by whoever added it.
    Done,
    /// A command that Bex does better itself. Windows' own name for it: `cut`, `copy`, `paste`, `delete`, `rename`,
    /// `link`, `properties`.
    Ours(String),
}

/// The Windows shell (windows-shell.md, sections 5 to 7), on a thread of its own, `bex-shell`, and `bex-menu` for menus.
///
/// All methods return at once. Errors to treat specially: `Cancelled` when the person said no to the administrator
/// prompt, `NotFound` when the file is gone. Extensions are in lower case and without a dot.
pub trait Shell: Send + Sync {
    /// Asks how Windows names the types of files with these extensions: `("pdf", "PDF Document")`. The answer fits
    /// `bex_core::dir::Dir::set_type_names`.
    fn type_names(&self, extensions: Vec<Arc<str>>, reply: Reply<Vec<(Arc<str>, Arc<str>)>>);

    /// Asks which programs are recommended for a type, for the "Open with" menu.
    fn apps_for(&self, extension: Arc<str>, reply: Reply<Vec<App>>);

    /// Opens a file. Not for folders and shortcuts to folders, which Bex shows itself.
    ///
    /// Downloads the file first if it is only in the cloud: this is what the person asked for.
    fn open(&self, owner: Owner, path: LocalPath, how: OpenAs, reply: Reply<()>);

    /// Where a shortcut leads. `NotFound` if that is gone.
    fn shortcut_target(&self, shortcut: LocalPath, reply: Reply<LocalPath>);

    /// Shows Windows' own Properties window for items of one folder.
    fn properties(&self, owner: Owner, items: Vec<LocalPath>, reply: Reply<()>);

    /// Shows an item in Explorer, for the few things Bex leaves to it.
    fn reveal_in_explorer(&self, path: LocalPath, reply: Reply<()>);

    /// Asks which programs have these files open, by their names for people: "PowerPoint". For the text of an `InUse`
    /// error, so ask only after one. Empty if nobody has, or if Windows can't tell: that is the case for folders and
    /// for what other computers do to a share. Windows' own way is the Restart Manager (windows-shell.md, section 8).
    fn who_uses(&self, files: Vec<LocalPath>, reply: Reply<Vec<String>>);

    /// Starts to build the native menu, since that takes up to a second the first time. Call it when our own menu has
    /// been open for 300 ms.
    fn prepare_menu(&self, target: MenuTarget);

    /// Shows the native menu, "Show more options", at a screen position in physical pixels.
    ///
    /// `extended` is for Shift + right click. Fails with `Other` when an extension of another program hangs for more
    /// than 3 seconds.
    fn show_menu(
        &self,
        target: MenuTarget,
        x: i32,
        y: i32,
        extended: bool,
        reply: Reply<MenuChoice>,
    );

    /// Calls back when programs were installed or types changed: names and icons have to be asked for again.
    fn on_types_changed(&self, changed: Changed) -> Result<Registration>;
}
