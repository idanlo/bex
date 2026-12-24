//! Places of which another crate knows more than their listing says: S3.
//!
//! That crate knows what the person calls a saved location, why a server said no, and what else can be done there. The
//! crates beside this one don't know each other, so `bex-app` puts what the lists ask into [`set_elsewhere`].

use std::rc::Rc;

use bex_core::{Location, dir::LoadState, error::Error};
use bex_ops::{OnConflict, Request};
use bex_platform::{KnownFolder, OpenAs};
use bex_ui::{Button, InfoBar, Severity, metrics};
use bex_workbench::{Address, CommandScope, MenuEntry, TabEvent, TabItem as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _,
    PathPromptOptions, SharedString, Styled as _, Window, div,
};

use crate::{
    listing::Listing,
    objects::{Stands, what_is_at},
    shared::Shared,
    tab::FilesTab,
    work::Then,
};

/// What a crate says about its own places. Everything is asked on the main thread, and `None` means: not mine.
pub trait Elsewhere {
    /// What a tab at this place is called.
    fn title(&self, at: &Location, cx: &App) -> Option<SharedString>;

    /// What the address bar shows. The first crumb with a place is the top: Up goes to Home from there.
    fn address(&self, at: &Location, cx: &App) -> Option<Address>;

    /// Why the place can't be listed.
    fn trouble(&self, error: &Error, at: &Location, cx: &App) -> Option<Trouble>;

    /// The button of [`Trouble::buttons`] with this number and this name was pressed. False when all that helps is to try
    /// again. If the button has another name by now, nobody pressed that one.
    fn answer(
        &self,
        button: usize,
        name: &str,
        error: &Error,
        at: &Location,
        window: &mut Window,
        cx: &mut App,
    ) -> bool;

    /// Something to know about the place while its list is there or on its way: a line above the list. `None` if there is
    /// nothing, or nothing any more.
    fn notice(&self, _at: &Location, _cx: &App) -> Option<Notice> {
        None
    }

    /// A button of [`Notice::buttons`] was pressed, or the line was closed: `None`. `notice` is the one that the person saw.
    fn answer_notice(
        &self,
        _notice: &Notice,
        _button: Option<usize>,
        _at: &Location,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    /// What the menu of a list there has besides the entries for files.
    fn menu_entries(&self, scope: &CommandScope, cx: &App) -> Vec<MenuEntry>;
}

/// A sentence for the person, and the names of the buttons below it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trouble {
    pub text: String,
    pub buttons: Vec<SharedString>,
}

/// A line above the list, with the names of its buttons.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notice {
    /// What it is about. The same one again has the same.
    pub about: SharedString,
    pub text: SharedString,
    pub buttons: Vec<SharedString>,
    /// Whether it stays until it is closed.
    pub closes: bool,
}

/// Puts in what the lists ask about places that are neither on a disk nor in an archive.
pub fn set_elsewhere(elsewhere: impl Elsewhere + 'static, cx: &mut App) {
    cx.global_mut::<Shared>().elsewhere = Some(Rc::new(elsewhere));
}

/// The one to ask, if the place is that kind of place.
pub(crate) fn of(at: &Location, cx: &App) -> Option<Rc<dyn Elsewhere>> {
    let elsewhere = Shared::of(cx).elsewhere.as_ref()?;
    matches!(at, Location::S3 { .. }).then(|| elsewhere.clone())
}

/// What a place is called.
pub(crate) fn title(at: &Location, cx: &App) -> SharedString {
    of(at, cx)
        .and_then(|elsewhere| elsewhere.title(at, cx))
        .unwrap_or_else(|| Shared::of(cx).places.read(cx).title(at))
}

/// Whether files can be put there: in a bucket, not in the list of buckets.
pub(crate) fn takes_files(at: &Location) -> bool {
    matches!(at, Location::S3 { bucket, .. } if !bucket.is_empty())
}

impl FilesTab {
    /// The line above the list, if another crate has one for this place.
    pub(crate) fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.place().clone();
        let elsewhere = of(&at, cx)?;
        let notice = Rc::new(elsewhere.notice(&at, cx)?);
        let press = |button: Option<usize>| {
            let (elsewhere, notice, at) = (elsewhere.clone(), notice.clone(), at.clone());
            let list = self.focus_handle.clone();
            move |_: &bex_ui::Press, window: &mut Window, cx: &mut App| {
                // The line may be gone soon, and the keyboard with it.
                window.focus(&list, cx);
                let (elsewhere, notice, at) = (elsewhere.clone(), notice.clone(), at.clone());
                // A dialog looks at the current tab, which is being drawn right now.
                window.defer(cx, move |window, cx| {
                    elsewhere.answer_notice(&notice, button, &at, window, cx);
                });
            }
        };
        let buttons = notice.buttons.iter().enumerate().map(|(index, name)| {
            let button = Button::new(format!("files.notice.action:{index}"), name.clone());
            match self.notice_stops.get(index) {
                Some(stop) => button.track_focus(stop),
                None => button,
            }
            .on_press(press(Some(index)))
        });
        let mut bar = InfoBar::new("files.notice", Severity::Info, notice.text.clone());
        if !notice.buttons.is_empty() {
            bar = bar.action(div().flex().gap(metrics::SPACE_S).children(buttons));
        }
        if notice.closes {
            let [.., stop] = &self.notice_stops;
            bar = bar.on_close("Close", press(None)).close_stop(stop);
        }
        let line = div()
            .flex_none()
            .w_full()
            .px(metrics::SPACE_M)
            .py(metrics::SPACE_S)
            .child(bar);
        Some(line.into_any_element())
    }

    /// Every Files tab of every window, for a crate whose places changed. Go on with [`FilesTab::place`],
    /// [`FilesTab::failure`], [`FilesTab::refresh`] and [`FilesTab::belongs_at`].
    pub fn all(cx: &App) -> Vec<Entity<Self>> {
        Shared::tabs(cx)
    }

    /// Why the current place can't be listed.
    pub fn failure(&self) -> Option<Error> {
        match self.listing.as_ref()?.snapshot.state() {
            LoadState::Failed(error) => Some(error.clone()),
            _ => None,
        }
    }

    /// What contains the current place. The top of a saved location is in Home, whatever its bucket has above it.
    pub(crate) fn above(&self, cx: &App) -> Option<Location> {
        let address = of(self.place(), cx).and_then(|e| e.address(self.place(), cx));
        let Some(address) = address else {
            return self.place().parent();
        };
        let mut places = address.crumbs.into_iter().rev().filter_map(|c| c.location);
        places.next(); // this one
        Some(places.next().unwrap_or(Location::Home))
    }

    /// The selected things, when they are in S3.
    pub(crate) fn chosen_elsewhere(&self, cx: &App) -> Vec<Location> {
        if !matches!(self.place(), Location::S3 { .. }) {
            return Vec::new();
        }
        let items = self.selection(cx).items();
        items.into_iter().map(|item| item.location).collect()
    }

    /// "Download": into the folder Downloads.
    pub(crate) fn download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let places = Shared::of(cx).places.read(cx);
        if let Some(folder) = places.known(KnownFolder::Downloads).cloned() {
            self.download_into(Location::Local(folder), window, cx);
        }
    }

    fn download_into(&mut self, folder: Location, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.sources(cx);
        if !items.is_empty() && matches!(self.place(), Location::S3 { .. }) {
            let request = Request::copy(items, folder).on_conflict(OnConflict::Ask);
            self.start(request, Then::Select, window, cx);
        }
    }

    /// "Download to…": asks for the folder.
    pub(crate) fn download_to(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.ask_for_paths(false, "Download", cx, |tab, mut paths, window, cx| {
            if let Some(folder) = paths.pop() {
                tab.download_into(folder, window, cx);
            }
        });
    }

    /// "Upload files…" and "Upload folder…": asks what, and copies it into the place on the screen.
    pub(crate) fn upload(&mut self, files: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Some(into) = self.writable().filter(|at| takes_files(at)).cloned() else {
            return;
        };
        self.ask_for_paths(files, "Upload", cx, move |tab, paths, window, cx| {
            let request = Request::copy(paths, into).on_conflict(OnConflict::Ask);
            tab.start(request, Then::Select, window, cx);
        });
    }

    fn ask_for_paths(
        &self,
        files: bool,
        button: &'static str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<Location>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories: !files,
            multiple: files,
            prompt: Some(button.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let paths = paths.iter();
            let paths: Vec<_> = paths
                .filter_map(|path| bex_core::LocalPath::from_path(path).map(Location::Local))
                .collect();
            if !paths.is_empty() {
                this.update(cx, |tab, cx| {
                    tab.in_window(cx, move |tab, window, cx| then(tab, paths, window, cx));
                })
                .ok();
            }
        })
        .detach();
    }

    /// Enter on an object: it is downloaded into a folder for temporary files, and opened when it is there.
    pub(crate) fn open_from_elsewhere(
        &mut self,
        at: Location,
        how: OpenAs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let made = cx.background_spawn(async { crate::extract::make_folder_to_open() });
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let made = made.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |tab, cx| match made {
                        Ok(folder) => {
                            let request = Request::copy([at], Location::Local(folder));
                            tab.start(request, Then::OpenCopy(how), window, cx);
                        }
                        Err(error) => tab.could_not_open(&at, &error, window, cx),
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    /// S3 lists the address of an object as an empty folder, and one that leads to nothing as well. So the server is
    /// asked what is there: an object is shown in its folder, and nothing is called that.
    pub(crate) fn look_at_address(&mut self, cx: &mut Context<Self>) {
        let at = self.place().clone();
        let is_address = matches!(&at, Location::S3 { key, .. } if !key.is_empty());
        let listed = |listing: &Listing| {
            let failed = matches!(listing.snapshot.state(), LoadState::Failed(_));
            !failed && listing.snapshot.is_empty() && listing.location() == &at
        };
        if !is_address || !self.ready().is_some_and(listed) || self.results.is_some() {
            return;
        }
        let backends = Shared::of(cx).services.backends.clone();
        let asked = at.clone();
        let found = cx.background_spawn(async move { what_is_at(&backends, &asked) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |tab, cx| {
                if tab.place() != &at || tab.results.is_some() {
                    return; // the person has gone on
                }
                match found {
                    Ok(Stands::Object) => {
                        if let (Some(folder), Some(name)) = (at.parent(), at.file_name()) {
                            tab.go_instead(folder, name, cx);
                        }
                    }
                    Ok(Stands::Nothing) => {
                        if let Some(listing) = &mut tab.listing {
                            listing.nothing_there = true;
                            cx.notify();
                        }
                    }
                    Ok(Stands::Folder) => {}
                    Err(error) => log::debug!("can't tell what is at an address: {error}"),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens the copy of an object that was downloaded for it. A program says that it saved a file, and not where: so
    /// this one can't be changed, the program has to say so, and the status bar says what it is.
    pub(crate) fn open_copy(&mut self, copy: Location, how: OpenAs, cx: &mut Context<Self>) {
        let Some(path) = copy.local().map(bex_core::LocalPath::to_path_buf) else {
            return;
        };
        let locked = cx.background_spawn(async move { crate::extract::make_read_only(&path) });
        cx.spawn(async move |this, cx| {
            let locked = locked.await;
            this.update(cx, |tab, cx| {
                tab.in_window(cx, move |tab, window, cx| match locked {
                    Ok(()) => {
                        tab.opened_copy = Some(crate::words::opened_copy(&copy.title()));
                        cx.emit(TabEvent::Status);
                        tab.open_file(copy, how, window, cx);
                    }
                    Err(error) => tab.could_not_open(&copy, &error, window, cx),
                });
            })
            .ok();
        })
        .detach();
    }

    /// The place on the screen was changed by whoever it belongs to, and this is where the tab belongs now.
    pub fn belongs_at(&mut self, place: Location, cx: &mut Context<Self>) {
        if place.is_same(self.place()) {
            self.try_again(cx);
        } else {
            self.go(place, None, cx);
        }
    }
}
