//! What all Files tabs share.

use std::{rc::Rc, sync::Arc};

use bex_archive::Archives;
use bex_core::{Location, backend::Backends, dir::DirEngine};
use bex_platform::{IconOf, NewItem, Services};
use bex_settings::{FolderViews, Settings, State, Store};
use bex_ui::metrics;
use bex_workbench::{AppSettings, MenuEntry, Workbench};
use gpui::{App, AppContext as _, Entity, Global, WeakEntity, Window};

use crate::{
    clipboard::OnClipboard, drag_out::Copies, icons::Icons, pictures::Pictures, places::Places,
    tab::FilesTab, work::Work,
};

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
    /// What the person chose in Settings: [`AppSettings::store`]. Changes go through [`AppSettings::update`], which
    /// tells everybody.
    pub settings: Store<Settings>,
    /// Pins and recent places: `AppState::store`.
    pub state: Store<State>,
    /// The view of each folder.
    pub views: Store<FolderViews>,
}

/// Opens or closes Quick Look for the selection of a window's current tab. See [`set_quick_look`].
pub type QuickLook = Rc<dyn Fn(&Entity<Workbench>, &mut Window, &mut App)>;

/// More entries for a place. See [`set_place_menu`].
pub type PlaceMenu = Rc<dyn Fn(&Location) -> Vec<MenuEntry>>;

pub(crate) struct Shared {
    pub services: BrowserServices,
    pub icons: Entity<Icons>,
    pub pictures: Entity<Pictures>,
    pub places: Entity<Places>,
    pub work: Entity<Work>,
    pub clipboard: Entity<OnClipboard>,
    /// What was extracted to be dragged.
    pub copies: Copies,
    pub quick_look: Option<QuickLook>,
    pub elsewhere: Option<Rc<dyn crate::elsewhere::Elsewhere>>,
    pub place_menu: Option<PlaceMenu>,
    /// What the "New" menu offers besides a folder. Empty until Windows has said it.
    pub new_items: Rc<[NewItem]>,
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
        tabs.push(tab.clone());
        if let Some(tab) = tab.upgrade() {
            Self::fetch_new_icons(tab.read(cx).scale, cx);
        }
    }

    /// Asks for the icons of the "New" menu on a screen with this scale, so that they are here before it opens. Does
    /// nothing for those that were asked for already.
    pub fn fetch_new_icons(scale: f32, cx: &mut App) {
        let shared = Self::of(cx);
        if shared.new_items.is_empty() {
            return; // Windows has not said yet what is in it
        }
        let (items, icons) = (shared.new_items.clone(), shared.icons.clone());
        let size = menu_icon_size(scale);
        icons.update(cx, |icons, _| {
            icons.keep(IconOf::Folder, size);
            for item in items.iter() {
                icons.keep(IconOf::Extension(item.extension.clone()), size);
            }
        });
    }
}

/// An icon in a menu, in physical pixels.
pub(crate) fn menu_icon_size(scale: f32) -> u32 {
    f32::from(metrics::ICON_SIZE * scale).round() as u32
}

pub(crate) fn install(services: BrowserServices, cx: &mut App) {
    let icons = cx.new(|cx| Icons::new(&services.platform, cx));
    let pictures = cx.new(|cx| Pictures::new(&services.platform, cx));
    let asked = crate::ahead::take_places(cx);
    let places = cx.new(|cx| Places::new(&services, icons.clone(), asked, cx));
    let work = cx.new(|cx| Work::new(&services.ops, cx));
    let clipboard = cx.new(|cx| OnClipboard::new(services.platform.clipboard.clone(), cx));
    cx.set_global(Shared {
        services,
        icons,
        pictures,
        places,
        work,
        clipboard,
        copies: Copies::new(),
        quick_look: None,
        elsewhere: None,
        place_menu: None,
        new_items: Rc::default(),
        tabs: Vec::new(),
    });
    cx.observe_global::<AppSettings>(settings_changed).detach();
    cx.on_app_quit(|cx| {
        let copies = Shared::of(cx).copies.clone();
        let closed =
            (!copies.is_empty()).then(|| cx.background_spawn(async move { copies.close() }));
        async move {
            if let Some(closed) = closed {
                closed.await;
            }
        }
    })
    .detach();
    let (changed, mut changes) = futures::channel::mpsc::unbounded();
    let on_change = Arc::new(move || _ = changed.unbounded_send(()));
    let shell = Shared::of(cx).services.platform.shell.clone();
    match shell.on_types_changed(on_change) {
        Ok(registration) => cx
            .spawn(async move |cx| {
                use futures::StreamExt as _;
                let _registration = registration;
                while changes.next().await.is_some() {
                    cx.update(|cx| {
                        let icons = Shared::of(cx).icons.clone();
                        icons.update(cx, |icons, cx| icons.clear(cx));
                        let pictures = Shared::of(cx).pictures.clone();
                        pictures.update(cx, |pictures, cx| pictures.clear(cx));
                        Shared::of(cx).services.dirs.type_names().forget();
                        for tab in Shared::tabs(cx) {
                            tab.update(cx, |tab, cx| tab.name_types_again(cx));
                        }
                        settings_changed(cx); // the rows hold on to their icons
                    });
                }
            })
            .detach(),
        Err(error) => log::debug!("new programs go unnoticed: {error}"),
    }
    bex_workbench::on_spelling(
        |spelling, cx| {
            for tab in Shared::tabs(cx) {
                tab.update(cx, |tab, cx| tab.respell(spelling, cx));
            }
        },
        cx,
    );
    cx.spawn(async move |cx| {
        // Nobody needs these for the first list, so they don't compete with it.
        cx.background_executor().timer(AFTER_START).await;
        let (reply, items) = futures::channel::oneshot::channel();
        cx.update(|cx| {
            let copies = Shared::of(cx).copies.clone();
            cx.background_spawn(async move {
                crate::extract::forget_opened();
                copies.forget_left();
            })
            .detach();
            let shell = &Shared::of(cx).services.platform.shell;
            shell.new_items(Box::new(move |items| _ = reply.send(items)));
        });
        match items.await {
            Ok(Ok(items)) => cx.update(|cx| {
                cx.global_mut::<Shared>().new_items = items.into();
                for tab in Shared::tabs(cx) {
                    Shared::fetch_new_icons(tab.read(cx).scale, cx);
                }
            }),
            Ok(Err(error)) => log::debug!("no types for the New menu: {error}"),
            Err(_) => {}
        }
    })
    .detach();
}

/// Asks all drives how much is free on them, for the navigation pane and Home.
pub(crate) fn measure_drives(cx: &mut App) {
    let places = Shared::of(cx).places.clone();
    places.update(cx, |places, _| places.measure());
}

/// When Bex asks for what the first window doesn't need.
const AFTER_START: std::time::Duration = std::time::Duration::from_millis(1500);

/// Whether a Files tab can show a place.
pub(crate) fn is_listable(location: &Location) -> bool {
    match location {
        Location::Home | Location::ThisPc | Location::Archive { .. } => true,
        // A server is a list of shares. Everything else on a disk is a folder until its listing says otherwise.
        Location::Local(_) => true,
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

/// Sets what the menu of a folder or a drive in the navigation pane offers besides opening and pinning it, such as "Open
/// in terminal". The commands of those crates are about the current tab, and this is about another place.
pub fn set_place_menu(entries: impl Fn(&Location) -> Vec<MenuEntry> + 'static, cx: &mut App) {
    cx.global_mut::<Shared>().place_menu = Some(Rc::new(entries));
}

/// Tells every open folder to look at the settings again: hidden items, file name extensions, row height. It happens by
/// itself when [`AppSettings`] change.
pub fn settings_changed(cx: &mut App) {
    for tab in Shared::tabs(cx) {
        tab.update(cx, |tab, cx| tab.settings_changed(cx));
    }
    let places = Shared::of(cx).places.clone();
    places.update(cx, |places, cx| places.settings_changed(cx));
}
