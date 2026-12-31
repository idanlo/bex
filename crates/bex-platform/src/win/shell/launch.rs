//! Opening files, their properties, and what programs there are for them (windows-shell.md, sections 5 and 6).
//!
//! Everything that can show a window runs on a thread of its own: a question about an unknown publisher stays open
//! until somebody answers it, and icons and other files must not wait for that.

use std::sync::Arc;

use bex_core::{
    dir::Sort,
    error::{Error, ErrorKind, Reason, Result},
    location::Location,
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, ERROR_NO_ASSOCIATION, HINSTANCE, HWND, S_FALSE},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            GetFileAttributesW, INVALID_FILE_ATTRIBUTES, WIN32_FIND_DATAW,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IDataObject, IPersistFile,
                IServiceProvider, STGM_READ,
            },
            Environment::ExpandEnvironmentStringsW,
        },
        UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    core::{Interface, PCWSTR, PWSTR, w},
};

use super::{
    super::{disk, error, pcwstr, programs::why_not, text},
    items::{Group, ItemId, about, shell_name, window, window_or_none},
    neighbours,
};
use crate::{App, IconOf, OpenAs, Owner};

/// Opens a file. Returns when the program has started, or when the person has answered whatever Windows asked.
/// `sort` is the order of the list that the file is in, if it is in the one of its folder.
pub fn open(owner: Owner, path: &LocalPath, how: OpenAs, sort: Option<Sort>) -> Result<()> {
    // The program would start and say that a permission is missing.
    let there = disk::open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT);
    if let Err(e) = there
        && e.reason() == Some(Reason::BeingDeleted)
    {
        return Err(e.at(&Location::Local(path.clone())));
    }
    let result = match how {
        OpenAs::Default => match open_default(owner, path, sort) {
            // Explorer asks for a program then, and so do we.
            Err(e) if e.code() == ERROR_NO_ASSOCIATION.to_hresult() => choose(owner, path),
            result => result,
        },
        OpenAs::Administrator => execute(owner, path, w!("runas")),
        OpenAs::Choose => choose(owner, path),
        OpenAs::With(app) => return open_with(owner, path, &app, sort),
    };
    let at = Location::Local(path.clone());
    result.map_err(|e| why_not(e).at(&at))
}

fn open_default(owner: Owner, path: &LocalPath, sort: Option<Sort>) -> windows::core::Result<()> {
    let class = sort.and_then(|_| association(&dotted(&extension(path)), ASSOCSTR_PROGID));
    if let Some(class) = class
        && let Some(result) = open_among(owner, path, &class, None, sort)
    {
        return result;
    }
    execute(owner, path, PCWSTR::null())
}

/// Opens a picture together with the ones around it. `None` if nothing was opened, and it has to be opened by itself:
/// when this is of no use for the program, and whenever something about it fails.
fn open_among(
    owner: Owner,
    path: &LocalPath,
    class: &str,
    with: Option<&[u16]>,
    sort: Option<Sort>,
) -> Option<windows::core::Result<()>> {
    let (sort, folder) = (sort?, path.parent()?);
    if !neighbours::helps(&dotted(&extension(path)), class) {
        return None;
    }
    let site = neighbours::site(&folder, sort)
        .inspect_err(|e| log::warn!("can't say what a picture is opened among: {e}"))
        .ok()?;
    let among = Among {
        site: &site,
        class: with,
    };
    match execute_with(owner, path, PCWSTR::null(), Some(among)) {
        Err(e)
            if ![ERROR_CANCELLED, ERROR_NO_ASSOCIATION]
                .iter()
                .any(|known| e.code() == known.to_hresult()) =>
        {
            log::warn!("can't open a picture among others: {e}");
            None
        }
        result => Some(result),
    }
}

/// What the program may ask about, and the class of file whose program it is, if that is not the default one.
struct Among<'a> {
    site: &'a IServiceProvider,
    class: Option<&'a [u16]>,
}

fn execute(owner: Owner, path: &LocalPath, verb: PCWSTR) -> windows::core::Result<()> {
    execute_with(owner, path, verb, None)
}

fn execute_with(
    owner: Owner,
    path: &LocalPath,
    verb: PCWSTR,
    among: Option<Among>,
) -> windows::core::Result<()> {
    let name = shell_name(path).unwrap_or_else(|_| path.to_shell()); // maybe the program can do it
    // The folder of the file, as when it is opened from Explorer. Programs from the last century rely on it.
    let folder = path.parent().and_then(|folder| shell_name(&folder).ok());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: we want to know whether it worked. NO_UI: the message about it is ours.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: window(owner),
        lpVerb: verb, // null: the default one, which isn't always "open"
        lpFile: pcwstr(&name),
        lpDirectory: folder.as_deref().map_or(PCWSTR::null(), pcwstr),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    if let Some(among) = &among {
        info.fMask |= SEE_MASK_FLAG_HINST_IS_SITE;
        info.hInstApp = HINSTANCE(among.site.as_raw());
        if let Some(class) = among.class {
            info.fMask |= SEE_MASK_CLASSNAME;
            info.lpClass = pcwstr(class);
        }
    }
    // SAFETY: all texts end with a zero and outlive the call, and so does the site.
    unsafe { ShellExecuteExW(&mut info) }
}

/// Windows' own dialog to choose a program.
fn choose(owner: Owner, path: &LocalPath) -> windows::core::Result<()> {
    let name = shell_name(path).unwrap_or_else(|_| path.to_shell());
    let about = OPENASINFO {
        pcszFile: pcwstr(&name),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION,
    };
    // SAFETY: the name ends with a zero and outlives the call.
    unsafe { SHOpenWithDialog(window_or_none(owner), &about) }
}

fn extension(path: &LocalPath) -> String {
    path.file_name().map_or(String::new(), |n| {
        String::from_utf8_lossy(n.extension()).into()
    })
}

fn open_with(owner: Owner, path: &LocalPath, app: &App, sort: Option<Sort>) -> Result<()> {
    let handler = handlers(&extension(path))?
        .into_iter()
        .find(|(known, _)| known.id == app.id)
        .ok_or_else(|| Error::other(format!("{} is not installed any more", app.name)))?;
    if sort.is_some()
        && let Some(class) = class_of(&handler.1)
        && let name = class.encode_utf16().chain([0]).collect::<Vec<u16>>()
        && let Some(result) = open_among(owner, path, &class, Some(&name), sort)
    {
        return result.map_err(|e| why_not(e).at(&Location::Local(path.clone())));
    }
    let object: IDataObject = Group::of(std::slice::from_ref(path))?.object(HWND::default())?;
    // SAFETY: both objects belong to this thread.
    unsafe { handler.1.Invoke(&object) }.map_err(about(path))
}

/// The class of file that belongs to a program for a type: `AppX...` for a packaged app.
fn class_of(handler: &IAssocHandler) -> Option<String> {
    let handler: IObjectWithProgID = handler.cast().ok()?;
    // SAFETY: the text is ours. It is read once and then freed.
    unsafe {
        let text = handler.GetProgID().ok()?;
        let own = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(own)
    }
}

/// The programs recommended for a type. The one that a double click starts comes first.
pub fn apps_for(extension: &str) -> Result<Vec<App>> {
    let mut apps: Vec<App> = handlers(extension)?
        .into_iter()
        .map(|(app, handler)| App {
            icon: icon_of(&handler),
            ..app
        })
        .collect();
    let default = default_app(extension);
    if let Some(at) = apps
        .iter()
        .position(|app| Some(&app.name) == default.as_ref())
    {
        apps[..=at].rotate_right(1);
    }
    Ok(apps)
}

/// Where the icon of a program is. Opens no file.
fn icon_of(handler: &IAssocHandler) -> IconOf {
    let (mut place, mut number) = (PWSTR::null(), 0);
    // SAFETY: fills two variables of ours. The text is read once and then freed.
    let file = unsafe {
        let found = handler.GetIconLocation(&mut place, &mut number);
        found.ok().and_then(|()| take(place))
    };
    let place = match file {
        // `@{Package?ms-resource://...}`: a picture in a packaged app, which comes in many sizes, with and without a
        // coloured plate. The shell knows which one is meant for a menu when it is asked for the app itself.
        Some(file) if file.starts_with('@') => {
            let app = handler.cast::<IObjectWithAppUserModelID>();
            // SAFETY: as above.
            let id = app.and_then(|app| unsafe { app.GetAppID() });
            // SAFETY: as above.
            let id = id.ok().and_then(|id| unsafe { take(id) });
            id.map(|id| format!("{APPS}{id}"))
        }
        file => file,
    };
    IconOf::Program {
        place: place.unwrap_or_default().into(),
        number,
    }
}

/// The folder of the shell with all apps, each by its id.
pub const APPS: &str = r"shell:AppsFolder\";

/// A text that Windows gave us to keep.
///
/// # Safety
/// The text is null, or ends with a zero, came from the memory of COM and is not used again.
unsafe fn take(text: PWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller says so.
    unsafe {
        let own = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(own)
    }
}

fn handlers(extension: &str) -> Result<Vec<(App, IAssocHandler)>> {
    let mut found = Vec::new();
    // SAFETY: the texts Windows gives us are read once and then freed.
    unsafe {
        let all = SHAssocEnumHandlers(pcwstr(&dotted(extension)), ASSOC_FILTER_RECOMMENDED);
        let all = all.map_err(error)?;
        loop {
            let (mut next, mut count) = ([None], 0);
            if all.Next(&mut next, Some(&mut count)).is_err() || count == 0 {
                break;
            }
            let [Some(handler)] = next else { break };
            // One whose program was removed has no name. The others are still good.
            if let (Ok(name), Ok(id)) = (handler.GetUIName(), handler.GetName()) {
                let (name, id) = (take(name), take(id));
                let app = App {
                    name: name.unwrap_or_default(),
                    id: id.unwrap_or_default(),
                    icon: IconOf::Program {
                        place: "".into(), // asked for by `apps_for` alone
                        number: 0,
                    },
                };
                found.push((app, handler));
            }
        }
    }
    Ok(found)
}

/// The name of the program that a double click starts, `None` if there is none.
pub fn default_app(extension: &str) -> Option<String> {
    let extension = dotted(extension);
    // Without a program, Windows would answer with its own chooser: not a name for "Open with …".
    let ask = |what| association(&extension, what);
    let program = ask(ASSOCSTR_EXECUTABLE);
    let chooser = program.is_some_and(|p| p.to_ascii_lowercase().ends_with(r"\openwith.exe"));
    ask(ASSOCSTR_FRIENDLYAPPNAME).filter(|name| !name.is_empty() && !chooser)
}

/// What the registry says about an extension, given with its dot.
pub fn association(extension: &[u16], what: ASSOCSTR) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let result = {
        // SAFETY: the extension ends with a zero, and Windows is told the size of the buffer.
        unsafe {
            AssocQueryStringW(
                ASSOCF_NOTRUNCATE | ASSOCF_INIT_IGNOREUNKNOWN,
                what,
                pcwstr(extension),
                PCWSTR::null(),
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut length,
            )
        }
    };
    (result.is_ok() && result != S_FALSE).then(|| text(&buffer))
}

/// `pdf` as `.pdf`, with a zero at the end. A file without an extension has the type `.`.
fn dotted(extension: &str) -> Vec<u16> {
    ".".encode_utf16()
        .chain(extension.encode_utf16())
        .chain([0])
        .collect()
}

/// Shows the Properties window. Returns when it is there. The thread has to go on until the window is closed.
pub fn properties(owner: Owner, items: &[LocalPath]) -> Result<()> {
    if let [one] = items {
        let name = shell_name(one)?;
        // SAFETY: the name ends with a zero.
        let shown = unsafe {
            SHObjectProperties(window_or_none(owner), SHOP_FILEPATH, pcwstr(&name), None)
        };
        return shown.ok().map_err(about(one));
    }
    let object: IDataObject = Group::of(items)?.object(window(owner))?;
    // SAFETY: the object belongs to this thread. The window comes up on one of the shell's, which holds on to this one.
    unsafe { SHMultiFileProperties(&object, 0) }.map_err(error)
}

/// Opens the folder of an item in Explorer, with the item selected. A drive opens itself.
pub fn reveal(path: &LocalPath) -> Result<()> {
    let id = ItemId::of(path)?;
    if path.is_root() {
        return execute(Owner::NONE, path, PCWSTR::null()).map_err(about(path));
    }
    // SAFETY: without a list of items, the id is that of the item to select.
    unsafe { SHOpenFolderAndSelectItems(id.as_ptr(), None, 0) }.map_err(about(path))
}

/// Where a shortcut leads. Touches the target to see whether it is there, so it may take as long as a dead server does.
pub fn shortcut_target(shortcut: &LocalPath) -> Result<LocalPath> {
    let target = Shortcut::read(shortcut)?.target.ok_or_else(|| {
        // A shortcut to something without a path, such as a control panel page.
        Error::unsupported().at(&Location::Local(shortcut.clone()))
    })?;
    // SAFETY: the path ends with a zero.
    if unsafe { GetFileAttributesW(pcwstr(&target.to_win32())) } == INVALID_FILE_ATTRIBUTES {
        let e = error(windows::core::Error::from_thread());
        let at = Location::Local(target);
        return Err(match e.kind() {
            ErrorKind::NotFound => Error::new(ErrorKind::NotFound).at(&at),
            _ => e.at(&at),
        });
    }
    Ok(target)
}

/// What is written in a shortcut.
pub struct Shortcut {
    /// `None` if it leads to something without a path.
    pub target: Option<LocalPath>,
    /// Whether the target was a folder when the shortcut was made.
    pub to_folder: bool,
}

impl Shortcut {
    /// Reads the shortcut and nothing else, so it doesn't matter where the target is.
    pub fn read(path: &LocalPath) -> Result<Self> {
        let about = about(path);
        let mut buffer = [0u16; 1024];
        let mut then = WIN32_FIND_DATAW::default();
        // SAFETY: the name ends with a zero, the buffer goes with its size, and the structure is ours.
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(error)?;
            let file: IPersistFile = link.cast().map_err(error)?;
            file.Load(pcwstr(&shell_name(path)?), STGM_READ)
                .map_err(&about)?;
            // Not `Resolve`: it would search the disk for a target that has moved, with a window.
            link.GetPath(&mut buffer, &mut then, SLGP_RAWPATH.0 as u32)
                .map_err(&about)?;
        }
        Ok(Self {
            target: LocalPath::from_utf16(&expand(&buffer)),
            to_folder: then.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        })
    }
}

/// `%windir%\x` as `C:\Windows\x`, without the zero at the end.
pub fn expand(text: &[u16]) -> Vec<u16> {
    let mut buffer = vec![0u16; 4096];
    // SAFETY: the text ends with a zero, as shell buffers do, and Windows is told the size of the buffer.
    let length =
        unsafe { ExpandEnvironmentStringsW(PCWSTR(text.as_ptr()), Some(&mut buffer)) } as usize;
    buffer.truncate(length.saturating_sub(1).min(4095));
    buffer
}

/// The names of the types of files with these extensions.
pub type TypeNames = Vec<(Arc<str>, Arc<str>)>;
