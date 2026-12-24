//! The accent colour, the text size, the caret, the animation switch of Windows and whether it draws Mica, now and
//! whenever they change.
//!
//! Light and dark are not among them: GPUI knows those before the first frame and tells every window when they change.
//! The rest takes Windows some milliseconds to answer, so a thread of its own asks, and until then the defaults are used.

use std::sync::Arc;

use bex_core::worker::Worker;
use bex_platform::{Look, Rgb, System};
use bex_settings::perf;
use bex_ui::{AccentRamp, ActiveTheme as _, SystemLook, Theme};
use bex_workbench::Workbench;
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, Global};

/// Set once Windows has said everything.
struct Known;

impl Global for Known {}

/// Whether Windows draws Mica, for a window that opens before the look is known. Without it that window would be grey for
/// a moment on every PC, and on the wrong guess see-through.
pub fn before_known(no_mica: Option<&'static str>, cx: &mut App) {
    if !cx.has_global::<Known>() {
        let system = SystemLook {
            no_mica,
            ..cx.theme().system
        };
        Theme::set_system(system, cx);
    }
}

/// Applies the look and keeps following it.
pub fn follow(system: Arc<dyn System>, cx: &mut App) {
    let (sender, mut looks) = mpsc::unbounded();
    let worker = Worker::new("bex-look");
    let read = {
        let system = system.clone();
        // The receiver is gone only when Bex is closing.
        move || _ = sender.unbounded_send(to_ui(&system.look()))
    };
    let changed = {
        // Windows calls on a thread of its own, once for each part of a change.
        let (worker, read) = (worker.clone(), read.clone());
        move || _ = worker.post(read.clone())
    };
    let again = {
        let (worker, read) = (worker.clone(), read.clone());
        move || _ = worker.post(read.clone())
    };
    // Windows tells about most changes. For the others, everything is asked again when the person comes back to a window.
    cx.observe_new::<Workbench>(move |_, window, cx| {
        let Some(window) = window else { return };
        let again = again.clone();
        cx.observe_window_activation(window, move |_, window, _| {
            if window.is_window_active() {
                again();
            }
        })
        .detach();
    })
    .detach();
    worker.post(move || {
        match system.on_change(Arc::new(changed)) {
            // It is wanted for as long as Bex runs.
            Ok(registration) => std::mem::forget(registration),
            Err(error) => log::debug!("changes of the look are not followed: {error}"),
        }
        read();
    });
    cx.spawn(async move |cx| {
        let mut said = None;
        while let Some(mut look) = looks.next().await {
            while let Ok(newer) = looks.try_recv() {
                look = newer;
            }
            if said != Some(look.no_mica) {
                said = Some(look.no_mica);
                match look.no_mica {
                    None => log::info!("Windows draws Mica behind the windows"),
                    Some(reason) => log::info!("windows get a solid background: {reason}"),
                }
            }
            cx.update(|cx| {
                cx.set_global(Known);
                Theme::set_system(look, cx);
            });
            perf::mark("look applied");
        }
    })
    .detach();
}

fn to_ui(look: &Look) -> SystemLook {
    let color = |Rgb(red, green, blue): Rgb| u32::from_be_bytes([0, red, green, blue]);
    let accent = &look.accent;
    SystemLook {
        accent: AccentRamp::from_rgb(
            color(accent.base),
            color(accent.light2),
            color(accent.light3),
            color(accent.dark1),
            color(accent.dark2),
        ),
        reduced_motion: !look.animations,
        no_mica: look.no_mica,
        text_scale: look.text_scale,
        caret_blink: look.caret_blink,
    }
}

#[cfg(test)]
mod tests {
    use bex_platform::Services;

    use super::*;

    /// The accents stand in opposite orders in the two crates, and a swapped pair looks almost right.
    #[test]
    fn every_shade_lands_where_it_belongs() {
        let mut look = Services::fallback().system.look();
        look.accent.dark2 = Rgb(0x01, 0x02, 0x03);
        look.accent.light3 = Rgb(0xA1, 0xA2, 0xA3);
        look.animations = false;
        let ui = to_ui(&look);
        assert_eq!(
            ui.accent,
            AccentRamp::from_rgb(0x0078D4, 0x4CC2FF, 0xA1A2A3, 0x005FB8, 0x010203)
        );
        assert!(ui.reduced_motion && ui.no_mica.is_none());
        look.no_mica = Some("this is a remote session");
        assert_eq!(to_ui(&look).no_mica, look.no_mica);
        assert_eq!(ui.caret_blink, look.caret_blink);
    }
}
