//! Gives the look of Windows to the theme, now and whenever it changes.

use std::sync::Arc;

use bex_platform::{Look, Rgb, System};
use bex_ui::{AccentRamp, SystemLook, Theme};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, AppContext as _, Hsla, rgb};

/// Applies the look and keeps following it.
pub fn follow(system: Arc<dyn System>, cx: &mut App) {
    let (tell, mut changes) = mpsc::unbounded::<()>();
    // The look at the start is fetched like every later one. Nobody can have closed the channel yet.
    let _ = tell.unbounded_send(());
    let listening = system.on_change(Arc::new(move || {
        // The receiver is gone only when Bex is closing.
        let _ = tell.unbounded_send(());
    }));
    if let Err(error) = &listening {
        log::warn!("changes of the look of Windows are not noticed: {error}");
    }
    cx.spawn(async move |cx| {
        let _listening = listening; // ends with this task
        while changes.next().await.is_some() {
            // One change in Settings arrives as several events.
            while changes.try_recv().is_ok() {}
            let system = system.clone();
            // The first answer takes some milliseconds.
            let look = cx.background_spawn(async move { system.look() }).await;
            cx.update(|cx| Theme::set_system(for_theme(&look), cx));
        }
    })
    .detach();
}

fn for_theme(look: &Look) -> SystemLook {
    let color =
        |Rgb(red, green, blue)| -> Hsla { rgb(u32::from_be_bytes([0, red, green, blue])).into() };
    SystemLook {
        accent: AccentRamp {
            base: color(look.accent.base),
            light_2: color(look.accent.light2),
            light_3: color(look.accent.light3),
            dark_1: color(look.accent.dark1),
            dark_2: color(look.accent.dark2),
        },
        reduced_motion: !look.animations,
        transparency: look.transparency,
        text_scale: look.text_scale,
        caret_blink: look.caret_blink,
    }
}
