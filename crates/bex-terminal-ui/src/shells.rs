//! The shells of this computer. Finding them reads the registry and looks for files, so a thread does it, once.

use bex_core::worker::Worker;
use bex_term::{Shell, shells};
use futures::channel::oneshot;
use gpui::{App, Global};

#[derive(Default)]
struct Shells {
    found: Option<Vec<Shell>>,
    looking: bool,
}

impl Global for Shells {}

pub fn init(cx: &mut App) {
    cx.set_global(Shells::default());
}

/// Looks for the shells, unless that has happened. [`when_known`] tells when it is done.
pub fn look_for(cx: &mut App) {
    let shells = cx.global_mut::<Shells>();
    if shells.looking || shells.found.is_some() {
        return;
    }
    shells.looking = true;
    let (answer, answered) = oneshot::channel();
    Worker::new("bex-shells").post(move || {
        answer.send(shells::installed()).ok();
    });
    cx.spawn(async move |cx| {
        let found = answered.await.unwrap_or_default();
        cx.update(|cx| {
            log::debug!(
                "shells: {:?}",
                found.iter().map(|s| &s.id).collect::<Vec<_>>()
            );
            set(found, cx);
        });
    })
    .detach();
}

/// Says which shells there are.
pub fn set(found: Vec<Shell>, cx: &mut App) {
    cx.set_global(Shells {
        found: Some(found),
        looking: false,
    });
}

/// The shells, the best first. `None` until they are known.
pub fn known(cx: &App) -> Option<&[Shell]> {
    cx.global::<Shells>().found.as_deref()
}

/// Calls `then` whenever it is found out which shells there are.
pub fn on_change(then: impl Fn(&[Shell], &mut App) + 'static, cx: &mut App) {
    cx.observe_global::<Shells>(move |cx| {
        if let Some(found) = cx.global::<Shells>().found.clone() {
            then(&found, cx);
        }
    })
    .detach();
}

/// Calls `then` once the shells are known.
pub fn when_known<T: 'static>(
    window: &gpui::Window,
    cx: &mut gpui::Context<T>,
    mut then: impl FnMut(&mut T, &mut gpui::Window, &mut gpui::Context<T>) + 'static,
) -> gpui::Subscription {
    cx.observe_global_in::<Shells>(window, move |this, window, cx| then(this, window, cx))
}
