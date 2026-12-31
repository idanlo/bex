//! `Windows.Media.Playback.MediaPlayer`, which Windows 10 and 11 both have.
//!
//! It is asked for by name when somebody presses Play, so `bex.exe` imports nothing for it and starts on a Windows that has
//! no player. The keys for media and the controls that Windows shows come with it.

use std::time::Duration;

use crossbeam_channel::Sender;
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Media::{
        Core::MediaSource,
        MediaPlaybackType,
        Playback::{
            MediaCommandEnablingRule, MediaPlaybackItem, MediaPlaybackSession, MediaPlaybackState,
            MediaPlayer, MediaPlayerAudioCategory, MediaPlayerError, MediaPlayerFailedEventArgs,
        },
    },
    Storage::Streams::IRandomAccessStream,
    Win32::System::WinRT::{BSOS_DEFAULT, CreateRandomAccessStreamOverStream},
};
use windows_core::{HRESULT, HSTRING, Ref, Result};

use super::stream::{self, ReadError};
use crate::{
    api::Cancel,
    pipeline::unreadable,
    player::{Engine, Order, Start, Track, Trouble},
};

/// What Windows says about the sound, on threads of its own.
pub enum Heard {
    Length(Duration),
    Playing(bool),
    Ended,
    Previous,
    Next,
    Failed(Trouble),
}

pub struct Media {
    player: MediaPlayer,
    session: MediaPlaybackSession,
    /// Ends the reads when it is dropped.
    stop: Cancel,
}

/// `MF_E_NO_AUDIO_PLAYBACK_DEVICE` and the three after it: in use, taken away, and the audio service doesn't run.
const NO_DEVICE: std::ops::RangeInclusive<u32> = 0xC00D_4E84..=0xC00D_4E87;

fn trouble(code: HRESULT) -> Trouble {
    if NO_DEVICE.contains(&(code.0 as u32)) {
        Trouble::NoDevice
    } else {
        Trouble::Format
    }
}

fn span(time: Duration) -> TimeSpan {
    TimeSpan {
        Duration: i64::try_from(time.as_nanos() / 100).unwrap_or(i64::MAX),
    }
}

fn time(span: TimeSpan) -> Duration {
    Duration::from_nanos(
        u64::try_from(span.Duration)
            .unwrap_or(0)
            .saturating_mul(100),
    )
}

impl Media {
    /// Makes the player and lets it play. What goes wrong with the file is heard later.
    pub fn open(
        track: Track,
        start: Start,
        orders: Sender<Order>,
        stop: Cancel,
    ) -> std::result::Result<Self, Trouble> {
        super::com();
        let player = MediaPlayer::new().map_err(|error| {
            log::warn!("Windows has no player for sounds: {error}");
            Trouble::NoPlayer
        })?;
        let session = player.PlaybackSession().map_err(|e| trouble(e.code()))?;
        let media = Self {
            player,
            session,
            stop,
        };
        media.set_up(track, start, orders).map_err(|error| {
            log::warn!("a sound can't be played: {error}");
            trouble(error.code())
        })?;
        Ok(media)
    }

    fn set_up(&self, track: Track, start: Start, orders: Sender<Order>) -> Result<()> {
        let (stream, errors) = stream::over(track.source.clone(), self.stop.clone());
        // SAFETY: the stream is a valid COM object, and the function keeps its own reference to it.
        let stream: IRandomAccessStream =
            unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT) }?;
        let source = MediaSource::CreateFromStream(&stream, &HSTRING::from(track.mime))?;
        let item = MediaPlaybackItem::Create(&source)?;
        let shown = item.GetDisplayProperties()?;
        shown.SetType(MediaPlaybackType::Music)?;
        let music = shown.MusicProperties()?;
        music.SetTitle(&HSTRING::from(track.title))?;
        music.SetArtist(&HSTRING::from(track.artist))?;
        music.SetAlbumTitle(&HSTRING::from(track.album))?;
        item.ApplyDisplayProperties(&shown)?;
        self.player.SetAutoPlay(false)?;
        self.player
            .SetAudioCategory(MediaPlayerAudioCategory::Media)?;
        self.player.SetVolume(f64::from(start.volume))?;
        self.player.SetIsMuted(start.muted)?;
        self.listen(orders.clone(), errors)?;
        self.offer(start.beside, orders)?;
        self.player.SetSource(&item)?;
        if !start.at.is_zero() {
            self.session.SetPosition(span(start.at))?;
        }
        self.player.Play()
    }

    fn listen(&self, orders: Sender<Order>, errors: ReadError) -> Result<()> {
        let send = move |heard| _ = orders.send(Order::Heard(heard));
        let opened = send.clone();
        self.player.MediaOpened(&TypedEventHandler::new(
            move |player: Ref<'_, MediaPlayer>, _| {
                let length = player.ok()?.PlaybackSession()?.NaturalDuration()?;
                opened(Heard::Length(time(length)));
                Ok(())
            },
        ))?;
        let ended = send.clone();
        self.player
            .MediaEnded(&TypedEventHandler::new(move |_, _| {
                ended(Heard::Ended);
                Ok(())
            }))?;
        let failed = send.clone();
        self.player.MediaFailed(&TypedEventHandler::new(
            move |_, about: Ref<'_, MediaPlayerFailedEventArgs>| {
                let about = about.ok()?;
                let (kind, code) = (about.Error()?, about.ExtendedErrorCode()?);
                // The reason that a file can't be read is only known to who read it.
                let reading = errors.take();
                log::warn!("a sound doesn't play: {kind:?}, {code:?}, {reading:?}");
                failed(Heard::Failed(match reading {
                    Some(crate::api::Fail::Io(error)) => Trouble::Reading(unreadable(error, false)),
                    _ if kind == MediaPlayerError::Aborted => return Ok(()),
                    _ => trouble(code),
                }));
                Ok(())
            },
        ))?;
        // Paused with a key or from Windows' controls. What it says while it opens and fills its buffer is no news.
        self.session.PlaybackStateChanged(&TypedEventHandler::new(
            move |session: Ref<'_, MediaPlaybackSession>, _| {
                match session.ok()?.PlaybackState()? {
                    MediaPlaybackState::Playing => send(Heard::Playing(true)),
                    MediaPlaybackState::Paused => send(Heard::Playing(false)),
                    _ => {}
                }
                Ok(())
            },
        ))?;
        Ok(())
    }

    /// The keys for the track before and after this one.
    fn offer(&self, beside: (bool, bool), orders: Sender<Order>) -> Result<()> {
        let commands = self.player.CommandManager()?;
        let rule = |there| match there {
            true => MediaCommandEnablingRule::Always,
            false => MediaCommandEnablingRule::Never,
        };
        commands
            .PreviousBehavior()?
            .SetEnablingRule(rule(beside.0))?;
        commands.NextBehavior()?.SetEnablingRule(rule(beside.1))?;
        let back = orders.clone();
        commands.PreviousReceived(&TypedEventHandler::new(move |_, _| {
            _ = back.send(Order::Heard(Heard::Previous));
            Ok(())
        }))?;
        commands.NextReceived(&TypedEventHandler::new(move |_, _| {
            _ = orders.send(Order::Heard(Heard::Next));
            Ok(())
        }))?;
        Ok(())
    }
}

impl Engine for Media {
    fn play(&mut self) {
        said("play", self.player.Play());
    }

    fn pause(&mut self) {
        said("pause", self.player.Pause());
    }

    fn seek(&mut self, to: Duration) {
        said("seek", self.session.SetPosition(span(to)));
    }

    fn volume(&mut self, volume: f32, muted: bool) {
        said("set the volume", self.player.SetVolume(f64::from(volume)));
        said("mute", self.player.SetIsMuted(muted));
    }

    fn position(&self) -> Duration {
        self.session.Position().map(time).unwrap_or_default()
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.stop.cancel();
        said("close", self.player.Close());
    }
}

fn said(what: &str, result: Result<()>) {
    if let Err(error) = result {
        log::warn!("the player can't {what}: {error}");
    }
}
