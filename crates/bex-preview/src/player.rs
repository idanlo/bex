//! Plays a sound with Windows' own player (`Windows.Media.Playback.MediaPlayer`), from a [`ByteSource`].
//!
//! Each [`Player`] has a thread, which makes the player, talks to it and closes it: a server that doesn't answer can hold
//! up nobody else. There is none before somebody presses Play. While a sound plays the thread says four times in a second
//! how far it is. Paused, it waits, and after [`REST`] it says so and ends, with everything that Windows had for it.
//!
//! On the Mac there is no sound, only a clock that goes on: enough to build and test the screen.

use std::{
    io,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use crate::{
    api::{ByteSource, Cancel},
    model::CardReason,
};

/// How often the place is told while a sound plays.
const STEP: Duration = Duration::from_millis(250);
/// A paused player is kept this long, so that going on is immediate. Then it costs nothing any more.
pub const REST: Duration = Duration::from_secs(10);

/// What to play.
pub struct Track {
    /// The file.
    pub source: Arc<dyn ByteSource>,
    /// What Windows calls the format.
    pub mime: &'static str,
    /// For the controls that Windows shows itself.
    pub title: String,
    /// The same.
    pub artist: String,
    /// The same.
    pub album: String,
}

/// How to play it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Start {
    /// Where to begin.
    pub at: Duration,
    /// From 0 to 1.
    pub volume: f32,
    /// No sound for now.
    pub muted: bool,
    /// Whether there is one before it and one after it, for the media keys.
    pub beside: (bool, bool),
}

/// What a player says. Called on threads of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    /// How long the sound is. Better than what the file says about itself.
    Length(Duration),
    /// Where it is, and whether it goes on.
    At(Duration, bool),
    /// It has played to its end, and stands at the start again.
    Ended,
    /// It has been paused for so long that the player has ended. Start another one to go on.
    Rested,
    /// The key for the track before this one, or in Windows' own controls.
    Previous,
    /// The key for the next one.
    Next,
    /// It can't go on. The player has ended.
    Failed(Trouble),
}

/// Why a sound doesn't play.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// Windows can't play what is in the file.
    Format,
    /// Nothing is there to hear it with.
    NoDevice,
    /// Windows has no player: the "N" editions, without the Media Feature Pack.
    NoPlayer,
    /// The file can't be read.
    Reading(CardReason),
}

pub(crate) enum Order {
    Play,
    Pause,
    Seek(Duration),
    Volume(f32, bool),
    #[cfg(windows)]
    Heard(crate::win::player::Heard),
    Close,
}

/// A sound that plays, or is paused. Dropping it stops it, and lets go of the file.
pub struct Player {
    orders: Sender<Order>,
    cancel: Cancel,
    ended: Receiver<()>,
}

pub(crate) type Say = Arc<dyn Fn(Said) + Send + Sync>;

impl Player {
    /// Starts to play. Returns at once.
    pub fn start(
        track: Track,
        start: Start,
        say: impl Fn(Said) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (orders, heard) = unbounded();
        let cancel = Cancel::new();
        let (sender, stop) = (orders.clone(), cancel.clone());
        let (ends, ended) = unbounded();
        thread::Builder::new()
            .name("bex-player".into())
            .spawn(move || {
                let source = track.source.clone();
                run(track, start, sender, &heard, &(Arc::new(say) as Say), stop);
                source.release(); // so that it can be renamed at once
                drop(ends);
            })?;
        Ok(Self {
            orders,
            cancel,
            ended,
        })
    }

    /// Stops it, and waits until the file is let go, for this long at most. Blocks.
    pub fn close(self, most: Duration) {
        let ended = self.ended.clone();
        drop(self);
        _ = ended.recv_timeout(most); // nothing is ever sent: it hears that the thread has let go of its end
    }

    fn tell(&self, order: Order) {
        _ = self.orders.send(order); // it may have ended by itself
    }

    /// Goes on.
    pub fn play(&self) {
        self.tell(Order::Play);
    }

    /// Stands still.
    pub fn pause(&self) {
        self.tell(Order::Pause);
    }

    /// Goes to a place. It plays on if it did.
    pub fn seek(&self, to: Duration) {
        self.tell(Order::Seek(to));
    }

    /// Sets how loud it is, from 0 to 1.
    pub fn set_volume(&self, volume: f32, muted: bool) {
        self.tell(Order::Volume(volume, muted));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.cancel.cancel(); // a read that is going on ends too
        self.tell(Order::Close);
    }
}

/// Windows' player, or here only a clock.
pub(crate) trait Engine {
    fn play(&mut self);
    fn pause(&mut self);
    fn seek(&mut self, to: Duration);
    fn volume(&mut self, volume: f32, muted: bool);
    fn position(&self) -> Duration;
}

#[cfg(windows)]
fn run(
    track: Track,
    start: Start,
    orders: Sender<Order>,
    heard: &Receiver<Order>,
    say: &Say,
    stop: Cancel,
) {
    crate::win::no_boost();
    match crate::win::player::Media::open(track, start, orders, stop) {
        Ok(engine) => follow(engine, heard, say, REST),
        Err(trouble) => say(Said::Failed(trouble)),
    }
}

#[cfg(not(windows))]
fn run(_: Track, start: Start, _: Sender<Order>, heard: &Receiver<Order>, say: &Say, _: Cancel) {
    let clock = Clock {
        at: start.at,
        since: Some(Instant::now()),
    };
    follow(clock, heard, say, REST);
}

/// Does what is ordered, until it is closed or has rested.
fn follow(mut engine: impl Engine, orders: &Receiver<Order>, say: &Say, rest: Duration) {
    let mut playing = true;
    let mut paused = Instant::now();
    let mut told = None;
    loop {
        let wait = if playing {
            STEP
        } else {
            rest.saturating_sub(paused.elapsed())
        };
        let mut next = match orders.recv_timeout(wait) {
            Ok(order) => Some(order),
            Err(RecvTimeoutError::Timeout) if playing => None,
            Err(RecvTimeoutError::Timeout) => return say(Said::Rested),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Of several places that were waited for only the last one counts, and it takes time to go to each.
        let mut place = None;
        while let Some(order) = next {
            let before = playing;
            match order {
                Order::Play => {
                    playing = true;
                    engine.play();
                }
                Order::Pause => {
                    playing = false;
                    engine.pause();
                }
                Order::Seek(to) => place = Some(to),
                Order::Volume(volume, muted) => engine.volume(volume, muted),
                Order::Close => return,
                #[cfg(windows)]
                Order::Heard(heard) => {
                    use crate::win::player::Heard::*;
                    match heard {
                        Length(length) => say(Said::Length(length)),
                        Playing(now) => playing = now,
                        Ended => {
                            playing = false;
                            engine.pause();
                            place = None;
                            engine.seek(Duration::ZERO);
                            say(Said::Ended);
                            told = Some((Duration::ZERO, false));
                        }
                        Previous => say(Said::Previous),
                        Next => say(Said::Next),
                        Failed(trouble) => return say(Said::Failed(trouble)),
                    }
                }
            }
            if before && !playing {
                paused = Instant::now();
            }
            next = orders.try_recv().ok();
        }
        if let Some(place) = place {
            paused = Instant::now();
            engine.seek(place);
            told = Some((place, playing));
            say(Said::At(place, playing));
            continue;
        }
        let now = (engine.position(), playing);
        if told != Some(now) {
            told = Some(now);
            say(Said::At(now.0, now.1));
        }
    }
}

/// Goes on like a sound that nobody hears.
#[cfg(any(not(windows), test))]
struct Clock {
    at: Duration,
    since: Option<Instant>,
}

#[cfg(any(not(windows), test))]
impl Engine for Clock {
    fn play(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    fn pause(&mut self) {
        self.at = self.position();
        self.since = None;
    }

    fn seek(&mut self, to: Duration) {
        self.at = to;
        self.since = self.since.map(|_| Instant::now());
    }

    fn volume(&mut self, _: f32, _: bool) {}

    fn position(&self) -> Duration {
        self.at + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn followed(rest: Duration) -> (Sender<Order>, Receiver<Said>) {
        let (orders, heard) = unbounded();
        let (sender, said) = unbounded();
        let say: Say = Arc::new(move |what| _ = sender.send(what));
        let clock = Clock {
            at: Duration::from_secs(5),
            since: Some(Instant::now()),
        };
        thread::spawn(move || follow(clock, &heard, &say, rest));
        (orders, said)
    }

    #[test]
    fn it_says_where_it_is_and_only_while_it_plays() {
        let (orders, said) = followed(Duration::from_millis(400));
        let wait = Duration::from_secs(20);
        assert!(matches!(said.recv_timeout(wait), Ok(Said::At(at, true)) if at.as_secs() >= 5));
        orders.send(Order::Seek(Duration::from_secs(1))).unwrap();
        orders.send(Order::Seek(Duration::from_secs(60))).unwrap();
        orders.send(Order::Pause).unwrap();
        let mut last = None;
        loop {
            match said.recv_timeout(wait).unwrap() {
                Said::At(at, playing) => last = Some((at.as_secs(), playing)),
                Said::Rested => break,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(last, Some((60, false)));
        // Its thread has ended, and nobody says anything any more.
        assert!(said.recv_timeout(wait).is_err());
        assert!(orders.send(Order::Play).is_err());
    }

    #[test]
    fn closing_ends_it() {
        let (orders, said) = followed(REST);
        orders.send(Order::Close).unwrap();
        while said.recv_timeout(Duration::from_secs(20)).is_ok() {}
        assert!(orders.send(Order::Play).is_err());
    }
}
