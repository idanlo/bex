//! What the Windows shell knows and does: types, opening, properties, the native menu.

use std::sync::Arc;

use bex_core::{dir::Sort, error::Result, path::LocalPath};

use crate::{Changed, IconOf, Owner, Registration, Reply};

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
    /// What to ask [`Icons`](crate::Icons) for to show it.
    pub icon: IconOf,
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
    /// `link`, `properties`, and for folders `open` and `explore`, which would start Explorer.
    Ours(String),
}

/// An entry of the native context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    /// As it is in the menu: `&` before the letter that chooses it, and a tab before a key. Empty for a separator.
    pub text: String,
    /// Windows' own name for the command, the same in every language. Many have none.
    pub verb: Option<String>,
    /// Whether it can be chosen.
    pub enabled: bool,
    /// The submenu.
    pub items: Vec<MenuItem>,
}

/// A type of file that can be made with the "New" menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewItem {
    /// In lower case and without a dot.
    pub extension: Arc<str>,
    /// What the menu says: "Text Document".
    pub type_name: Arc<str>,
    /// How the new file is called, unless there is one already: "New Text Document.txt".
    pub file_name: String,
    /// What is in it.
    pub content: NewContent,
}

/// What a new file starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewContent {
    /// Nothing.
    Empty,
    /// These bytes.
    Bytes(Vec<u8>),
    /// The same as this file, which came with the program for the type.
    CopyOf(LocalPath),
}

/// What to ask with [`Shell::choose_folder`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderQuestion {
    /// The folder that is open in the dialog at first. Windows takes the last one it was used for when there is none.
    pub start: Option<LocalPath>,
    /// What the button says that takes the folder: "Extract".
    pub button: String,
    /// A box to tick below the folders, and whether it is ticked at first.
    pub option: Option<(String, bool)>,
}

/// The answer to a [`FolderQuestion`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenFolder {
    /// The folder.
    pub folder: LocalPath,
    /// Whether the box is ticked. False if there was none.
    pub option: bool,
}

/// The Windows shell (windows-shell.md, sections 5 to 7). Questions are answered on `bex-shell`. Whatever may show a
/// window has a thread of its own, `bex-open` or `bex-menu`, so that nothing waits for a person or a program that hangs.
///
/// All methods return at once. Errors to treat specially: `Cancelled` when the person said no to the administrator
/// prompt, `NotFound` when the file is gone. Extensions are in lower case and without a dot.
pub trait Shell: Send + Sync {
    /// Asks how Windows names the types of files with these extensions: `("pdf", "PDF Document")`. The answer fits
    /// `bex_core::dir::Dir::set_type_names`.
    fn type_names(&self, extensions: Vec<Arc<str>>, reply: Reply<Vec<(Arc<str>, Arc<str>)>>);

    /// Asks which programs are recommended for a type, for the "Open with" menu. The one that a double click starts is
    /// the first.
    fn apps_for(&self, extension: Arc<str>, reply: Reply<Vec<App>>);

    /// Asks for the name of the program that a double click starts, for "Open with PowerPoint". `None` if there is none.
    /// To start it, use [`OpenAs::Default`]. Much quicker than [`apps_for`](Self::apps_for).
    fn default_app(&self, extension: Arc<str>, reply: Reply<Option<String>>) {
        let _ = extension;
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Asks which types of files can be made, for the "New" menu, in the order of their names. Folders and shortcuts are
    /// not among them, because Bex makes those itself.
    fn new_items(&self, reply: Reply<Vec<NewItem>>) {
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Opens a file. Not for folders and shortcuts to folders, which Bex shows itself.
    ///
    /// Downloads the file first if it is only in the cloud: this is what the person asked for. Without a program for the
    /// type, the dialog of [`OpenAs::Choose`] opens. The answer can take as long as the person does.
    fn open(&self, owner: Owner, path: LocalPath, how: OpenAs, reply: Reply<()>);

    /// The same, for a file in the list of its folder, which is shown in this order. A program for pictures that asks
    /// gets the others too, so that its arrows go on to the next one. Everything else opens as with [`open`](Self::open).
    fn open_in_list(
        &self,
        owner: Owner,
        path: LocalPath,
        how: OpenAs,
        sort: Sort,
        reply: Reply<()>,
    ) {
        let _ = sort;
        self.open(owner, path, how, reply);
    }

    /// Where a shortcut leads. `NotFound` if that is gone, with the target as the location of the error. `Unsupported` if
    /// it leads to something that is not a file or folder. As slow as the disk or server the target is on.
    fn shortcut_target(&self, shortcut: LocalPath, reply: Reply<LocalPath>);

    /// Shows Windows' own Properties window for items of one folder. It closes with Bex.
    fn properties(&self, owner: Owner, items: Vec<LocalPath>, reply: Reply<()>);

    /// Shows an item in Explorer, for the few things Bex leaves to it.
    fn reveal_in_explorer(&self, path: LocalPath, reply: Reply<()>);

    /// Asks for a folder in Windows' own dialog. `Cancelled` if the person closes it. The answer takes as long as the
    /// person does.
    fn choose_folder(&self, owner: Owner, question: FolderQuestion, reply: Reply<ChosenFolder>) {
        let _ = (owner, question);
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Shows Windows' own window for the user name and the password of a share, and connects to it. For a folder on a
    /// server, a server, or a drive letter that stands for a share. `Cancelled` if the person closes the window. The
    /// answer takes as long as the person does.
    fn sign_in(&self, owner: Owner, place: LocalPath, reply: Reply<()>) {
        let _ = (owner, place);
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Shows Windows' own "Map network drive". `Cancelled` if the person closes it.
    fn map_drive(&self, owner: Owner, reply: Reply<()>) {
        let _ = owner;
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Disconnects a network drive, so that Windows doesn't connect it again either. Fails while files on it are open,
    /// unless `anyway`.
    fn disconnect(&self, drive: LocalPath, anyway: bool, reply: Reply<()>) {
        let _ = (drive, anyway);
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Opens the Recycle Bin in File Explorer: Bex has no view of it.
    fn open_recycle_bin(&self, reply: Reply<()>) {
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Deletes for good what is in the Recycle Bin, on all drives. Windows asks first, and shows how far it is. `NotFound`
    /// if there is nothing in it. The answer takes as long as the person and the deleting do.
    fn empty_recycle_bin(&self, owner: Owner, reply: Reply<()>) {
        let _ = owner;
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Asks which programs have these files open, by their names for people: "PowerPoint". For the text of an `InUse`
    /// error, so ask only after one. Empty if nobody has, or if Windows can't tell: that is the case for folders and
    /// for what other computers do to a share. Windows' own way is the Restart Manager (windows-shell.md, section 8).
    fn who_uses(&self, files: Vec<LocalPath>, reply: Reply<Vec<String>>);

    /// Starts to build the native menu, since that takes up to a second the first time. Call it when our own menu has
    /// been open for 300 ms.
    ///
    /// Not on a click or when the selection changes. Every menu that is built costs something for good, even if nobody
    /// sees it: Windows' own "Work Folders" starts a thread for each and never ends it, in Explorer as well.
    fn prepare_menu(&self, target: MenuTarget);

    /// Shows the native menu, "Show more options", at a screen position in physical pixels.
    ///
    /// `extended` is for Shift + right click. Fails with `Other` when an extension of another program hangs for more
    /// than 3 seconds. The answer comes when the command is done, and some show a window first.
    ///
    /// The menu needs the keyboard, so Bex's window is not the active one while it is open. It is again afterwards. When
    /// the person has switched to another program before the menu was ready, it isn't shown: the answer is `Nothing`.
    fn show_menu(
        &self,
        target: MenuTarget,
        x: i32,
        y: i32,
        extended: bool,
        reply: Reply<MenuChoice>,
    );

    /// Asks what is in the native menu, without showing it.
    fn menu_items(&self, target: MenuTarget, extended: bool, reply: Reply<Vec<MenuItem>>) {
        let _ = (target, extended);
        reply(Err(bex_core::Error::unsupported()));
    }

    /// Calls back when programs were installed or types changed: names and icons have to be asked for again.
    fn on_types_changed(&self, changed: Changed) -> Result<Registration>;
}
