//! What plays in a window: one sound at a time, shared by the pane and Quick Look.

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use bex_core::Location;
use bex_preview::{
    audio::SoundInfo,
    player::{Player, Said, Start, Track, Trouble},
};
use bex_workbench::AppState;
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, Context, Task};

/// Left and Right.
pub(crate) const JUMP: Duration = Duration::from_secs(5);

/// A key or a button of Windows for another track. The one who knows the list does it.
pub(crate) struct Step(pub isize);

impl gpui::EventEmitter<Step> for Playback {}

/// The player of a window. Nothing of Windows is in it before somebody presses Play, nor a while after a pause.
pub(crate) struct Playback {
    /// What the place below belongs to.
    of: Option<Location>,
    player: Option<Player>,
    /// Tells players apart: what an older one still says is not heard.
    number: u64,
    at: Duration,
    /// As the player measures it.
    length: Option<Duration>,
    pub playing: bool,
    /// Where the pointer holds the seek bar.
    pub held: Option<Duration>,
    /// The file as it was loaded when somebody pressed Play.
    info: Weak<SoundInfo>,
    trouble: Option<(Trouble, Weak<SoundInfo>)>,
    said: mpsc::UnboundedSender<(u64, Said)>,
    _hear: Task<()>,
}

impl Playback {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (said, mut heard) = mpsc::unbounded::<(u64, Said)>();
        let hear = cx.spawn(async move |this, cx| {
            while let Some((number, said)) = heard.next().await {
                if this
                    .update(cx, |this, cx| this.hear(number, said, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            of: None,
            player: None,
            number: 0,
            at: Duration::ZERO,
            length: None,
            playing: false,
            held: None,
            info: Weak::new(),
            trouble: None,
            said,
            _hear: hear,
        }
    }

    /// Another item is shown now, or none. What played stops, and lets go of its file.
    pub fn turn_to(&mut self, location: Option<&Location>, cx: &mut Context<Self>) {
        if self.of.as_ref() == location {
            return;
        }
        self.stop();
        self.of = location.cloned();
        (self.at, self.length, self.held) = (Duration::ZERO, None, None);
        self.trouble = None;
        cx.notify();
    }

    /// Stops and lets go of the file. The place is kept, and Play goes on from there.
    pub fn stop(&mut self) -> Option<Player> {
        self.number += 1;
        self.playing = false;
        self.player.take()
    }

    fn hear(&mut self, number: u64, said: Said, cx: &mut Context<Self>) {
        if number != self.number {
            return;
        }
        match said {
            Said::Length(length) => self.length = Some(length).filter(|it| !it.is_zero()),
            Said::At(at, playing) => (self.at, self.playing) = (at, playing),
            Said::Ended => (self.at, self.playing) = (Duration::ZERO, false),
            Said::Rested => {
                self.stop();
            }
            Said::Previous => cx.emit(Step(-1)),
            Said::Next => cx.emit(Step(1)),
            Said::Failed(trouble) => {
                self.stop();
                self.trouble = Some((trouble, self.info.clone()));
            }
        }
        cx.notify();
    }

    pub fn toggle(
        &mut self,
        info: &Arc<SoundInfo>,
        title: &str,
        beside: (bool, bool),
        cx: &mut Context<Self>,
    ) {
        match &self.player {
            Some(player) if self.playing => {
                player.pause();
                self.playing = false;
            }
            Some(player) => {
                player.play();
                self.playing = true;
            }
            None => self.start(info, title, beside, cx),
        }
        cx.notify();
    }

    pub fn start(
        &mut self,
        info: &Arc<SoundInfo>,
        title: &str,
        beside: (bool, bool),
        cx: &mut Context<Self>,
    ) {
        self.stop();
        let text = |text: &Option<String>| text.clone().unwrap_or_default();
        let track = Track {
            source: info.source.clone(),
            mime: info.mime,
            title: title.into(),
            artist: info.tags.artists.join(", "),
            album: text(&info.tags.album),
        };
        let (volume, muted) = volume(cx);
        let start = Start {
            at: self.at,
            volume,
            muted,
            beside,
        };
        let (said, number) = (self.said.clone(), self.number);
        self.trouble = None;
        self.info = Arc::downgrade(info);
        match Player::start(track, start, move |what| {
            _ = said.unbounded_send((number, what));
        }) {
            Ok(player) => {
                (self.player, self.playing) = (Some(player), true);
            }
            Err(error) => {
                log::error!("no thread for a sound: {error}");
                self.trouble = Some((Trouble::NoPlayer, self.info.clone()));
            }
        }
        cx.notify();
    }

    /// Why it doesn't play. Not after the file has been loaded anew: then it may.
    pub fn trouble(&self, info: &Arc<SoundInfo>) -> Option<&Trouble> {
        let (trouble, of) = self.trouble.as_ref()?;
        std::ptr::eq(of.as_ptr(), Arc::as_ptr(info)).then_some(trouble)
    }

    /// How long the sound is: what the player says, or else the file.
    pub fn length(&self, info: &SoundInfo) -> Option<Duration> {
        self.length.or(info.length)
    }

    /// Where it is, or where the pointer holds it.
    pub fn place(&self, info: &SoundInfo) -> Duration {
        let at = self.held.unwrap_or(self.at);
        self.length(info).map_or(at, |length| at.min(length))
    }

    pub fn seek(&mut self, to: Duration, info: &SoundInfo, cx: &mut Context<Self>) {
        // At its very end there is nothing to hear, and Play would seem to do nothing.
        let last = self
            .length(info)
            .map(|it| it.saturating_sub(Duration::from_millis(200)));
        self.at = last.map_or(to, |last| to.min(last));
        self.held = None;
        if let Some(player) = &self.player {
            player.seek(self.at);
        }
        cx.notify();
    }

    /// Five seconds on or back.
    pub fn jump(&mut self, on: bool, info: &SoundInfo, cx: &mut Context<Self>) {
        let to = match on {
            true => self.at + JUMP,
            false => self.at.saturating_sub(JUMP),
        };
        self.seek(to, info, cx);
    }

    pub fn set_volume(&mut self, volume: f32, muted: bool, cx: &mut Context<Self>) {
        let volume = volume.clamp(0., 1.);
        AppState::update(cx, |state| {
            state.player_volume = Some(volume);
            state.player_muted = muted;
        });
        if let Some(player) = &self.player {
            player.set_volume(volume, muted);
        }
        cx.notify();
    }
}

/// How loud sounds are, from 0 to 1, and whether they are muted. The same in every window, and remembered.
pub(crate) fn volume(cx: &App) -> (f32, bool) {
    let state = AppState::get(cx);
    let volume = state.player_volume.unwrap_or(1.).clamp(0., 1.);
    (volume, state.player_muted)
}

/// `1:12`, and `1:02:03` from an hour on.
pub(crate) fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match h {
        0 => format!("{m}:{s:02}"),
        _ => format!("{h}:{m:02}:{s:02}"),
    }
}

/// The same for a screen reader: "1 minute 12 seconds".
pub(crate) fn spoken(time: Duration) -> String {
    let seconds = time.as_secs();
    let part = |count: u64, name: &str| match count {
        0 => None,
        1 => Some(format!("1 {name}")),
        _ => Some(format!("{count} {name}s")),
    };
    let parts = [
        part(seconds / 3600, "hour"),
        part(seconds / 60 % 60, "minute"),
        part(seconds % 60, "second"),
    ];
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    match parts.is_empty() {
        true => "0 seconds".into(),
        false => parts.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let s = Duration::from_secs;
        assert_eq!(clock(s(72)), "1:12");
        assert_eq!(clock(s(3723)), "1:02:03");
        assert_eq!(spoken(s(72)), "1 minute 12 seconds");
        assert_eq!(spoken(s(3600)), "1 hour");
        assert_eq!(spoken(s(0)), "0 seconds");
    }
}
