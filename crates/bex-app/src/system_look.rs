//! The accent colour, the text size, and the animation and transparency switches of Windows, now and whenever they
//! change.
//!
//! `UISettings` answers in about 2 ms the first time and it is COM, so a thread of its own asks. Later changes arrive on
//! threads of Windows. This moves to `bex-platform` when that crate exists.

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use bex_ui::{AccentRamp, SystemLook, Theme};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, Hsla, rgb};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::UI::WindowsAndMessaging::GetCaretBlinkTime,
};

/// Applies the look and keeps following it.
pub fn follow(cx: &mut App) {
    let (sender, mut looks) = mpsc::unbounded::<SystemLook>();
    let spawned = std::thread::Builder::new()
        .name("bex-look".into())
        .spawn(move || match watch(sender) {
            // The settings object has to live as long as its events are wanted: as long as Bex.
            Ok(settings) => std::mem::forget(settings),
            Err(error) => log::warn!("cannot read the accent colour: {error:#}"),
        });
    if let Err(error) = spawned {
        log::warn!("cannot read the accent colour: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while let Some(mut look) = looks.next().await {
            // One change in Settings arrives as several events. Only the last one matters.
            while let Ok(newer) = looks.try_recv() {
                look = newer;
            }
            cx.update(|cx| Theme::set_system(look, cx));
        }
    })
    .detach();
}

fn watch(sender: mpsc::UnboundedSender<SystemLook>) -> Result<Arc<UISettings>> {
    let settings = Arc::new(UISettings::new()?);
    let send = {
        let settings = Arc::downgrade(&settings);
        move || {
            if let Some(settings) = settings.upgrade() {
                match read(&settings) {
                    // The receiver is gone only when Bex is closing.
                    Ok(look) => _ = sender.unbounded_send(look),
                    Err(error) => log::warn!("cannot read the accent colour: {error:#}"),
                }
            }
        }
    };
    send();
    let on_colors = send.clone();
    settings.ColorValuesChanged(&TypedEventHandler::new(move |_, _| {
        on_colors();
        Ok(())
    }))?;
    let on_animations = send.clone();
    settings.AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| {
        on_animations();
        Ok(())
    }))?;
    let on_text = send.clone();
    settings.TextScaleFactorChanged(&TypedEventHandler::new(move |_, _| {
        on_text();
        Ok(())
    }))?;
    settings.AdvancedEffectsEnabledChanged(&TypedEventHandler::new(move |_, _| {
        send();
        Ok(())
    }))?;
    Ok(settings)
}

fn read(settings: &UISettings) -> Result<SystemLook> {
    let color = |kind| -> Result<Hsla> {
        let color = settings.GetColorValue(kind)?;
        let value = u32::from_be_bytes([0, color.R, color.G, color.B]);
        Ok(rgb(value).into())
    };
    Ok(SystemLook {
        accent: AccentRamp {
            base: color(UIColorType::Accent)?,
            light_2: color(UIColorType::AccentLight2)?,
            light_3: color(UIColorType::AccentLight3)?,
            dark_1: color(UIColorType::AccentDark1)?,
            dark_2: color(UIColorType::AccentDark2)?,
        },
        reduced_motion: !settings.AnimationsEnabled()?,
        transparency: settings.AdvancedEffectsEnabled()?,
        text_scale: settings.TextScaleFactor()? as f32,
        caret_blink: caret_blink(),
    })
}

/// Half a blink. `None` when the caret does not blink. There is no event for it: it is right again after another change
/// or the next start.
fn caret_blink() -> Option<Duration> {
    const NEVER: u32 = u32::MAX;
    // SAFETY: It takes nothing and only reads a setting of the session.
    match unsafe { GetCaretBlinkTime() } {
        0 | NEVER => None,
        milliseconds => Some(Duration::from_millis(milliseconds.into())),
    }
}
