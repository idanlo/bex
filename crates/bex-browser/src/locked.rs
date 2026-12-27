//! Archives with a password: it is asked for when one is opened like a folder and when a file in it is opened, and holds
//! for the list, the preview and everything that is opened from then on.

use bex_core::{
    Location,
    error::{Error, ErrorKind},
    job::Cancel,
};
use bex_platform::{OpenAs, Secret};
use bex_ui::{FieldLook, TextField};
use bex_workbench::{Dialog, DialogAnswer, show_dialog};
use gpui::{App, AppContext as _, Context, EntityId, Focusable as _, Window};

use crate::{shared::Shared, tab::FilesTab};

/// Whether an error means that the archive wants a password. A server that wants one says so with a number or a text of
/// its own.
pub(crate) fn is_locked(at: &Location, error: &Error) -> bool {
    matches!(at, Location::Archive { .. })
        && error.kind() == ErrorKind::Auth
        && error.reason().is_none()
        && error.code().is_none()
        && error.text().is_none()
}

/// The question for the password. `None` is the answer of somebody who cancels.
pub(crate) fn ask_for_password(
    archive: &str,
    wrong: bool,
    button: &'static str,
    tab: Option<EntityId>,
    answered: impl FnOnce(Option<Secret>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let field = cx.new(|cx| {
        TextField::new("archive.password", "Password", window, cx)
            .look(FieldLook::Form)
            .password()
            .placeholder("Password")
    });
    if wrong {
        let error = "That password doesn't open this archive.";
        field.update(cx, |field, cx| field.set_error(Some(error.into()), cx));
    }
    let (typed, focus) = (field.clone(), field.focus_handle(cx));
    let mut dialog = Dialog::new("password", format!("“{archive}” is protected."), button)
        .content(field)
        .on_answer(move |answer, window, cx| {
            let secret = (answer == DialogAnswer::Primary)
                .then(|| Secret::new(typed.read(cx).text().to_string()));
            answered(secret, window, cx);
        });
    if let Some(tab) = tab {
        dialog = dialog.for_tab(tab);
    }
    show_dialog(dialog, window, cx);
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
}

impl FilesTab {
    /// The archive on the screen, if it can't be read or some of its files can't without a password.
    fn locked_archive(&self, cx: &App) -> Option<Location> {
        let Location::Archive { file, .. } = self.place() else {
            return None;
        };
        let locked = match self.failure() {
            Some(error) => is_locked(self.place(), &error),
            None => Shared::of(cx).services.archives.is_locked(file),
        };
        locked.then(|| (**file).clone())
    }

    /// Asks for the password of the archive that was just opened. Once: whoever cancels sees the names, if those are not
    /// protected too, and is asked again when they open a file.
    pub(crate) fn ask_if_locked(&mut self, cx: &mut Context<Self>) {
        let Location::Archive { file, .. } = self.place() else {
            self.asked_password = None;
            return;
        };
        let asked = self.asked_password.as_ref();
        if asked.is_some_and(|asked| asked.is_same(file)) {
            return;
        }
        let file = (**file).clone();
        if self.locked_archive(cx).is_some() {
            self.asked_password = Some(file);
            self.in_window(cx, |tab, window, cx| {
                tab.ask_password(None, false, window, cx);
            });
        }
    }

    /// Asks for the password of the archive on the screen, or of the one that `file` is in. Then the list is read again,
    /// or that file opens. Without an `OpenAs` it was about to be dragged, and there is nothing to do.
    pub(crate) fn ask_password(
        &mut self,
        file: Option<(Location, Option<OpenAs>)>,
        wrong: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = file.as_ref().map_or(self.place(), |(at, _)| at);
        let Location::Archive { file: archive, .. } = place else {
            return;
        };
        let archive = (**archive).clone();
        let tab = cx.weak_entity();
        ask_for_password(
            &archive.title(),
            wrong,
            "Open",
            Some(cx.entity_id()),
            move |secret, window, cx| {
                let Some(secret) = secret else {
                    return;
                };
                tab.update(cx, |tab, cx| tab.unlock(archive, secret, file, window, cx))
                    .ok();
            },
            window,
            cx,
        );
    }

    fn unlock(
        &mut self,
        archive: Location,
        secret: Secret,
        file: Option<(Location, Option<OpenAs>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let services = Shared::of(cx).services.clone();
        let (archives, backends) = (services.archives, services.backends);
        let at = archive.clone();
        let tried = cx.background_spawn(async move {
            archives.unlock(&backends, &archive, secret, &Cancel::new())
        });
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let tried = tried.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |tab, cx| match tried {
                        Err(error) if error.kind() == ErrorKind::Auth => {
                            tab.ask_password(file, true, window, cx);
                        }
                        // Anything else that is wrong with it, the list or the file will say.
                        _ => {
                            let shows_it = matches!(tab.place(), Location::Archive { file, .. }
                                if file.is_same(&at));
                            if shows_it {
                                // Also for the preview, which could not read the selected file before.
                                tab.try_again(cx);
                            }
                            if let Some((file, Some(how))) = file {
                                tab.open_from_archive(file, how, window, cx);
                            }
                        }
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }
}
