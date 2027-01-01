//! Video and music.

use super::Facts;
use crate::{
    api::{Fail, Request},
    audio::SoundInfo,
};

/// What Windows knows about the file. Nothing for files without a path: the property handlers insist on one.
#[cfg(windows)]
pub fn facts(req: &Request) -> Result<Facts, Fail> {
    let Some(path) = req.source.local_path() else {
        return Ok(Facts::default());
    };
    req.cancel.check()?;
    let known = match crate::win::media::properties(path) {
        Ok(known) => known,
        Err(_) => return Ok(Facts::default()), // a damaged file is a file without facts
    };
    let mut facts = Facts::default();
    facts.add("Title", known.title);
    facts.add("Artist", known.artist);
    facts.add("Album", known.album);
    facts.add("Duration", known.duration.map(duration));
    let size = known.width.zip(known.height);
    facts.add("Dimensions", size.map(|(w, h)| format!("{w} × {h}")));
    facts.add("Frame rate", known.frame_rate.map(frame_rate));
    facts.add("Codec", known.codec);
    let rate = |r: u64| format!("{} kbit/s", (r + 500) / 1000);
    facts.add("Bit rate", known.bit_rate.map(rate));
    if size.is_none() {
        let rate = |r: u64| format!("{} kHz", r as f64 / 1000.0);
        facts.add("Sample rate", known.sample_rate.map(rate));
    }
    Ok(facts)
}

/// The same of a sound, for its player.
#[cfg(windows)]
pub fn sound(req: &Request, mime: &'static str) -> Result<SoundInfo, Fail> {
    req.cancel.check()?;
    let known = req
        .source
        .local_path()
        .and_then(|path| crate::win::media::properties(path).ok());
    let known = known.unwrap_or_default();
    let mut facts = Facts::default();
    let rate = |r: u64| format!("{} kbit/s", (r + 500) / 1000);
    facts.add("Bit rate", known.bit_rate.map(rate));
    let rate = |r: u64| format!("{} kHz", r as f64 / 1000.0);
    facts.add("Sample rate", known.sample_rate.map(rate));
    Ok(SoundInfo {
        tags: bex_tags::Tags {
            title: known.title,
            artists: known.artist.into_iter().collect(),
            album: known.album,
            ..Default::default()
        },
        length: known
            .duration
            .map(|ticks| std::time::Duration::from_nanos(ticks.saturating_mul(100))),
        tint: None,
        source: req.source.clone(),
        mime,
        facts: facts.0,
    })
}

/// Elsewhere there is nobody to ask.
#[cfg(not(windows))]
pub fn sound(req: &Request, mime: &'static str) -> Result<SoundInfo, Fail> {
    Ok(SoundInfo {
        tags: Default::default(),
        length: None,
        tint: None,
        source: req.source.clone(),
        mime,
        facts: Vec::new(),
    })
}

/// Elsewhere there is nobody to ask.
#[cfg(not(windows))]
pub fn facts(_: &Request) -> Result<Facts, Fail> {
    Ok(Facts::default())
}

/// From steps of 100 ns to `3:45` or `1:02:03`.
#[cfg(any(windows, test))]
fn duration(ticks: u64) -> String {
    let seconds = (ticks + 5_000_000) / 10_000_000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// From frames in 1000 seconds to `29.97 fps`.
#[cfg(any(windows, test))]
fn frame_rate(rate: u64) -> String {
    format!("{} fps", (rate as f64 / 10.0).round() / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(duration(2_250_000_000), "3:45");
        assert_eq!(duration(37_230_000_000), "1:02:03");
        assert_eq!(duration(0), "0:00");
        assert_eq!(frame_rate(29_970), "29.97 fps");
        assert_eq!(frame_rate(25_000), "25 fps");
    }
}
