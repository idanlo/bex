//! What all Files tabs share.

use std::rc::Rc;

use bex_archive::Archives;
use bex_core::{Location, backend::Backends, dir::DirEngine};
use bex_platform::Services;
use bex_settings::{FolderViews, Settings, State, Store};
use bex_workbench::Workbench;
use gpui::{App, AppContext as _, Entity, Global, WeakEntity, Window};

use crate::{icons::Icons, places::Places, tab::FilesTab};

/// What the Files tab needs from the rest of Bex. One set for the whole process.
#[derive(Clone)]
pub struct BrowserServices {
    /// Windows: icons, type names, opening files, the clipboard.
    pub platform: Services,
    /// Where listings and operations find the code for a place. With the disks and the archives registered.
    pub backends: Backends,
    /// Opens folders.
    pub dirs: DirEngine,
    /// Copies, moves, renames and deletes.
    pub ops: bex_ops::Engine,
    /// Extracts and makes archives.
    pub archives: Archives,
    /// What the person chose in Settings.
    pub settings: Store<Settings>,
    /// Pins and recent places.
    pub state: Store<State>,
    /// The view of each folder.
    pub views: Store<FolderViews>,
}

/// Opens or closes Quick Look for the selection of a window's current tab. See [`set_quick_look`].
pub type QuickLook = Rc<dyn Fn(&Entity<Workbench>, &mut Window, &mut App)>;

pub(crate) struct Shared {
    pub services: BrowserServices,
    pub icons: Entity<Icons>,
    pub places: Entity<Places>,
    pub quick_look: Option<QuickLook>,
    tabs: Vec<WeakEntity<FilesTab>>,
}

impl Global for Shared {}

impl Shared {
    pub fn of(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Every Files tab of every window.
    pub fn tabs(cx: &App) -> Vec<Entity<FilesTab>> {
        let tabs = &Self::of(cx).tabs;
        tabs.iter().filter_map(WeakEntity::upgrade).collect()
    }

    /// Remembers a new tab, and forgets those that are gone.
    pub fn add_tab(tab: WeakEntity<FilesTab>, cx: &mut App) {
        let tabs = &mut cx.global_mut::<Self>().tabs;
        tabs.retain(|tab| tab.upgrade().is_some());
        tabs.push(tab);
    }
}

pub(crate) fn install(services: BrowserServices, cx: &mut App) {
    let icons = cx.new(|cx| Icons::new(&services.platform, cx));
    let places = cx.new(|cx| Places::new(&services, icons.clone(), cx));
    cx.set_global(Shared {
        services,
        icons,
        places,
        quick_look: None,
        tabs: Vec::new(),
    });
}

/// Whether a Files tab can show a place.
pub(crate) fn is_listable(location: &Location) -> bool {
    match location {
        Location::Home | Location::ThisPc | Location::Archive { .. } => true,
        // A server is a list of shares. Everything else on a disk is a folder until its listing says otherwise.
        Location::Local(_) => true,
        // Until the S3 tab registers itself for these.
        Location::S3 { .. } => true,
    }
}

/// Sets what Space does on a selected item. The list keeps the keyboard, and calls this for each press.
pub fn set_quick_look(
    show: impl Fn(&Entity<Workbench>, &mut Window, &mut App) + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Shared>().quick_look = Some(Rc::new(show));
}

/// Tells every open folder to look at the settings again: hidden items, file name extensions, row height. Call it after
/// changing the store that was given to [`crate::init`].
pub fn settings_changed(cx: &mut App) {
    for tab in Shared::tabs(cx) {
        tab.update(cx, |tab, cx| tab.settings_changed(cx));
    }
}
