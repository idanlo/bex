//! Music: what a file says about itself, its cover and the colour of that. [`crate::player`] plays it.

use std::{sync::Arc, time::Duration};

use bex_tags::{Found, Tags};
use parking_lot::Mutex;

use crate::{
    api::{
        Bitmap, ByteSource, Cancel, Content, Cost, Fact, Fail, FileKind, Provider, Request, Tier,
    },
    docs::Picture,
    model::{CardReason, InfoCard},
    source::WindowReader,
};

/// A sound that can be played, with what is known about it.
pub struct Sound {
    /// The words, the length and the file.
    pub info: Arc<SoundInfo>,
    /// The cover, at the size it is shown.
    pub cover: Option<Bitmap>,
    /// There is a cover, and it follows.
    pub cover_follows: bool,
}

/// What a sound says about itself, without the pixels.
pub struct SoundInfo {
    /// The fields of its tag. `picture` is always `None`: nobody needs the bytes of the picture file while it is shown.
    pub tags: Tags,
    /// How long it plays, if that is written down.
    pub length: Option<Duration>,
    /// The colour of the cover, as red, green and blue. Comes with the cover.
    pub tint: Option<[u8; 3]>,
    /// The file, for the player.
    pub source: Arc<dyn ByteSource>,
    /// What Windows calls the format.
    pub mime: &'static str,
    /// Bit rate and the like, for the lines below the preview.
    pub facts: Vec<Fact>,
}

impl SoundInfo {
    /// Whether it is an MP3, whose tags Bex can write.
    pub fn is_mp3(&self) -> bool {
        self.mime == MP3
    }

    pub(crate) fn byte_len(&self) -> usize {
        let tags = &self.tags;
        let texts = [
            &tags.title,
            &tags.album,
            &tags.genre,
            &tags.composer,
            &tags.comment,
            &tags.lyrics,
        ];
        let names = tags.artists.iter().chain(&tags.album_artists);
        let names = names.map(|name| size_of::<String>() + name.len());
        let texts = texts.into_iter().flatten().map(String::len);
        size_of::<Self>() + texts.chain(names).sum::<usize>()
    }
}

const MP3: &str = "audio/mpeg";

/// The formats that get a player, by the end of the name. Notes (MIDI) and AIFF keep their card: Windows' player takes
/// neither.
fn mime(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "mp3" => MP3,
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "wma" => "audio/x-ms-wma",
        "ogg" | "opus" => "audio/ogg",
        _ => return None,
    })
}

/// Shows sounds as a player.
pub struct Sounds;

impl Provider for Sounds {
    fn name(&self) -> &'static str {
        "sound"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Audio
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        // A tag is a few kilobytes, and a cover of a megabyte takes some milliseconds. The property handlers that say it
        // for the other formats take longer.
        let mp3 = mime(&req.name) == Some(MP3);
        (tier == Tier::Full).then_some(if mp3 { Cost::Fast } else { Cost::Slow })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let mime = mime(&req.name).ok_or(Fail::Unsupported)?;
        if mime == MP3 {
            mp3(req, emit)
        } else {
            emit(Content::Sound(Sound {
                info: Arc::new(crate::card::sound(req, mime)?),
                cover: None,
                cover_follows: false,
            }));
            Ok(())
        }
    }
}

fn mp3(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    let mut reader = WindowReader::new(req.source.clone(), req.cancel.clone());
    let found = bex_tags::read_from(&mut reader);
    req.cancel.check()?;
    let Found {
        mut tags, audio, ..
    } = found.map_err(|error| {
        log::debug!("no tags of {}: {error}", req.name);
        Fail::Io(std::io::Error::from(error))
    })?;
    if audio.sample_rate.is_none() {
        emit(Content::Card(InfoCard {
            reason: Some(CardReason::NoSound),
            ..InfoCard::default()
        }));
        return Ok(());
    }
    let picture = tags.picture.take();
    let mut facts: Vec<Fact> = Vec::new();
    let mut add = |name: &str, value: Option<String>| {
        if let Some(value) = value {
            facts.push((name.into(), value.into()));
        }
    };
    let of = |number: Option<u32>, total: Option<u32>| {
        number.map(|number| match total {
            Some(total) => format!("{number} of {total}"),
            None => number.to_string(),
        })
    };
    add("Track", of(tags.track, tags.track_total));
    add("Genre", tags.genre.clone());
    let rate = |rate: u32| format!("{} kbit/s", (rate + 500) / 1000);
    add("Bit rate", audio.bit_rate.map(rate));
    let rate = |rate: u32| format!("{} kHz", f64::from(rate) / 1000.0);
    add("Sample rate", audio.sample_rate.map(rate));
    let info = |tint| {
        Arc::new(SoundInfo {
            tags: tags.clone(),
            length: audio.length,
            tint,
            source: req.source.clone(),
            mime: MP3,
            facts: facts.clone(),
        })
    };
    // The words don't wait for the cover, which on a share can be a second later.
    emit(Content::Sound(Sound {
        info: info(None),
        cover: None,
        cover_follows: picture.is_some(),
    }));
    let Some(picture) = picture else {
        return Ok(());
    };
    let side = cover_side(req.key.px, req.key.cover);
    let cover = cover(picture.data.to_vec(), side, &req.cancel);
    drop(picture);
    req.cancel.check()?;
    emit(Content::Sound(Sound {
        info: info(cover.as_ref().and_then(tint)),
        cover,
        cover_follows: false,
    }));
    Ok(())
}

/// The largest side of a cover in a box, in pixels.
pub(crate) fn cover_side(px: (u16, u16), most: u16) -> u16 {
    px.0.min(px.1).min(most).max(1)
}

/// Decodes a JPEG or a PNG to a cover of at most this size. `None` if it can't be read. Blocks.
pub fn cover(file: Vec<u8>, side: u16, cancel: &Cancel) -> Option<Bitmap> {
    // Of the few that have to be unpacked as a whole only one at a time.
    static ALONE: Mutex<()> = Mutex::new(());
    let side = u32::from(side);
    Picture::look(file)?.decode((side, side), [0.0; 4], &ALONE, cancel)
}

/// The colour that a cover is remembered by: the most frequent one, and rather a lively one than a grey. `None` for one
/// that is nearly all see-through.
pub fn tint(cover: &Bitmap) -> Option<[u8; 3]> {
    #[derive(Clone, Copy, Default)]
    struct Pot {
        weight: f32,
        sum: [f32; 3],
    }
    /// So many looks along each side are enough for one colour.
    const LOOKS: u32 = 32;
    // Eight steps of each colour: close ones belong together.
    let mut pots = vec![Pot::default(); 512];
    let (width, height) = (cover.width(), cover.height());
    let pixels = cover.bytes().as_chunks::<4>().0;
    let (across, down) = (width.min(LOOKS), height.min(LOOKS));
    for row in 0..down {
        for column in 0..across {
            let x = (column * 2 + 1) * width / (across * 2);
            let y = (row * 2 + 1) * height / (down * 2);
            let Some(&[blue, green, red, alpha]) = pixels.get((y * width + x) as usize) else {
                continue;
            };
            if alpha < 128 {
                continue;
            }
            let colour = [red, green, blue];
            let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
            let lively = f32::from(most - least) / 255.0;
            // Black borders and white paper are on most covers, and say nothing about any of them.
            // Past a point a livelier one counts no more, or a small yellow spot would win over all the green around it.
            let weight = 0.05 + (lively / 0.35).min(1.0) * (0.3 + f32::from(most) / 255.0);
            let pot = colour
                .iter()
                .fold(0, |pot, part| pot << 3 | usize::from(part >> 5));
            pots[pot].weight += weight;
            for (sum, part) in pots[pot].sum.iter_mut().zip(colour) {
                *sum += f32::from(part) * weight;
            }
        }
    }
    let best = pots.iter().max_by(|a, b| a.weight.total_cmp(&b.weight))?;
    (best.weight > 0.0).then(|| best.sum.map(|sum| (sum / best.weight).round() as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(width: u32, height: u32, paint: impl Fn(u32, u32) -> [u8; 4]) -> Bitmap {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let pixels = pixels.flat_map(|(x, y)| paint(x, y)).collect();
        Bitmap::from_rgba(width, height, pixels).unwrap()
    }

    #[test]
    fn the_colour_of_a_cover() {
        // A red square on white paper.
        let red = painted(100, 100, |x, y| match (30..70).contains(&x.min(y)) {
            true => [200, 30, 40, 255],
            false => [255, 255, 255, 255],
        });
        assert_eq!(tint(&red), Some([200, 30, 40]));
        // A yellow spot on a calm green.
        let spot = painted(100, 100, |x, y| {
            match (30..70).contains(&x) && (25..75).contains(&y) {
                true => [240, 200, 80, 255],
                false => [34, 120, 110, 255],
            }
        });
        assert_eq!(tint(&spot), Some([34, 120, 110]));
        let grey = painted(5, 3, |_, _| [90, 90, 90, 255]);
        assert_eq!(tint(&grey), Some([90, 90, 90]));
        assert_eq!(tint(&painted(40, 40, |_, _| [9, 9, 9, 0])), None);
    }

    #[test]
    fn who_gets_a_player() {
        assert_eq!(mime("a.MP3"), Some("audio/mpeg"));
        assert_eq!(mime("a.b.flac"), Some("audio/flac"));
        assert_eq!(mime("a.mid"), None);
        assert_eq!(mime("mp3"), None);
    }

    #[test]
    fn a_cover_is_as_large_as_it_is_shown() {
        assert_eq!(cover_side((300, 900), 360), 300);
        assert_eq!(cover_side((1000, 600), 360), 360);
        assert_eq!(cover_side((0, 0), 360), 1);
        assert!(cover(b"not a picture".to_vec(), 100, &Cancel::new()).is_none());
    }
}
