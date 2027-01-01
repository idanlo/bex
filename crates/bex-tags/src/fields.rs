//! Between the frames of a tag and [`Tags`].

use std::sync::Arc;

use bex_core::error::Result;

use crate::{
    Picture, Tags, Version, convert,
    frame::{Frame, Id, list_frame, text_frame},
    genre, refuse,
    text::{self, Encoding},
};

const COVER: u8 = 3;

pub fn read(frames: &[Frame]) -> Tags {
    let text = |id: &Id| {
        let mut texts = frames.iter().filter(|frame| &frame.id == id);
        texts.find_map(|frame| frame.text().filter(|text| !text.is_empty()))
    };
    let names = |id: &Id| {
        let same = frames.iter().filter(|frame| &frame.id == id);
        let names: Vec<String> = same.flat_map(convert::values).collect();
        text::distinct(names.iter().map(String::as_str))
    };
    // One frame is shown as it is. What several say is what they are united to when the tag is written.
    let is_repeated = |id: &Id| {
        let same = frames.iter().filter(|frame| &frame.id == id);
        same.filter(|frame| frame.text().is_some()).count() > 1
    };
    let listed = |id: &Id| Some(names(id).join("/")).filter(|text| !text.is_empty());
    let plain = |id| Some(text::joined(&text(id)?)).filter(|text| !text.is_empty());
    let (track, track_total) = pair(plain(b"TRCK"));
    let (disc, disc_total) = pair(plain(b"TPOS"));
    let about = |id: &Id, wanted: &dyn Fn(&str) -> bool| {
        let mut texts = frames.iter().filter(|frame| &frame.id == id);
        texts.find_map(|frame| {
            let (_, about, text) = described(frame)?;
            (wanted(&about) && !text.is_empty()).then_some(text)
        })
    };
    Tags {
        title: plain(b"TIT2"),
        artists: names(b"TPE1"),
        album: plain(b"TALB"),
        album_artists: names(b"TPE2"),
        track,
        track_total,
        disc,
        disc_total,
        year: plain(b"TYER"),
        genre: match is_repeated(b"TCON") {
            true => listed(b"TCON"),
            false => text(b"TCON").map(|text| genre::name(&text)),
        },
        composer: match is_repeated(b"TCOM") {
            true => listed(b"TCOM"),
            false => plain(b"TCOM"),
        },
        comment: about(b"COMM", &str::is_empty),
        lyrics: about(b"USLT", &|_| true),
        picture: shown(frames).and_then(|at| Some(picture(&frames[at])?.1)),
    }
}

/// "3/12"
fn pair(text: Option<String>) -> (Option<u32>, Option<u32>) {
    let text = text.unwrap_or_default();
    let (first, second) = text.split_once('/').unwrap_or((&text, ""));
    let number = |text: &str| text.trim().parse().ok();
    (number(first), number(second))
}

/// The language, the description and the text of a comment or of lyrics.
fn described(frame: &Frame) -> Option<([u8; 3], String, String)> {
    let content = frame.content()?;
    let (encoding, rest) = content.split_first()?;
    let encoding = Encoding::from_byte(*encoding)?;
    let (language, rest) = rest.split_first_chunk::<3>()?;
    let (about, rest) = encoding.split(rest);
    let text = encoding.decode(encoding.split(rest).0);
    Some((*language, encoding.decode(about), text))
}

/// What a picture is of, and the picture.
fn picture(frame: &Frame) -> Option<(u8, Picture)> {
    let content = frame.content()?;
    let (encoding, rest) = content.split_first()?;
    let (mime, rest) = text::split_at_zero(rest);
    let (kind, rest) = rest.split_first()?;
    let data = Encoding::from_byte(*encoding)?.split(rest).1;
    // Instead of a picture there may be the address of one, which nobody asked to open.
    if mime == b"-->" || data.is_empty() {
        return None;
    }
    let data: Arc<[u8]> = data.into();
    let mime = match mime_of(&data) {
        Some(mime) => mime.to_owned(),
        None => text::latin1(mime),
    };
    Some((*kind, Picture { mime, data }))
}

pub fn mime_of(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else {
        None
    }
}

/// Which frame has the picture that is shown.
fn shown(frames: &[Frame]) -> Option<usize> {
    let mut first = None;
    for (at, frame) in frames.iter().enumerate() {
        if &frame.id != b"APIC" {
            continue;
        }
        let Some((kind, _)) = picture(frame) else {
            continue;
        };
        if kind == COVER {
            return Some(at);
        }
        first = first.or(Some(at));
    }
    first
}

/// Puts a new frame where the first one of its kind was, and takes away the others. `None` takes away all.
fn put(frames: &mut Vec<Frame>, is_same: impl Fn(&Frame) -> bool, new: Option<Frame>) {
    let at = frames.iter().position(&is_same);
    frames.retain(|frame| !is_same(frame));
    let Some(new) = new else {
        return;
    };
    // Texts go before the pictures: some players read only the beginning of a tag.
    let after_texts = || {
        let last = frames
            .iter()
            .rposition(|frame| frame.id[0] == b'T' || &frame.id == b"COMM");
        last.map_or(0, |last| last + 1)
    };
    let at = at.unwrap_or_else(after_texts).min(frames.len());
    frames.insert(at, new);
}

/// What is written for these tags. 2.3 has no way to say that there are two album artists.
pub fn version_for(tags: &Tags) -> Version {
    match text::distinct(tags.album_artists.iter().map(String::as_str)).len() {
        0 | 1 => Version::V2_3,
        _ => Version::V2_4,
    }
}

/// The names that are written.
fn clean(names: &[String]) -> Vec<String> {
    let names: Vec<String> = names.iter().map(|name| one_line(name)).collect();
    text::distinct(names.iter().map(String::as_str))
}

/// Changes the frames so that they say what `new` says. What is the same already keeps its bytes.
pub fn write(frames: &mut Vec<Frame>, new: &Tags) -> Result<()> {
    let old = read(frames);
    let mut set = |id: &Id, new: Option<&str>| {
        let new = new.map(one_line).filter(|new| !new.is_empty());
        let new = new.map(|new| text_frame(id, &new));
        put(frames, |frame| &frame.id == id, new);
    };
    for (id, old, new) in [
        (b"TIT2", &old.title, &new.title),
        (b"TALB", &old.album, &new.album),
        (b"TCOM", &old.composer, &new.composer),
    ] {
        if old != new {
            set(id, new.as_deref());
        }
    }
    for (id, old, new) in [
        (b"TPE1", &old.artists, &new.artists),
        (b"TPE2", &old.album_artists, &new.album_artists),
    ] {
        // First as they are: a name that nobody has touched keeps its bytes, also one with a line end in it.
        if old == new {
            continue;
        }
        let new = clean(new);
        if *old != new {
            let new = (!new.is_empty()).then(|| list_frame(id, new));
            put(frames, |frame| &frame.id == id, new);
        }
    }
    let mut set = |id: &Id, new: Option<&str>| {
        let new = new.map(one_line).filter(|new| !new.is_empty());
        let new = new.map(|new| text_frame(id, &new));
        put(frames, |frame| &frame.id == id, new);
    };
    let numbers = |number: Option<u32>, total: Option<u32>| match (number, total) {
        (None, _) => None,
        (Some(number), None) => Some(number.to_string()),
        (Some(number), Some(total)) => Some(format!("{number}/{total}")),
    };
    if (old.track, old.track_total) != (new.track, new.track_total) {
        set(b"TRCK", numbers(new.track, new.track_total).as_deref());
    }
    if (old.disc, old.disc_total) != (new.disc, new.disc_total) {
        set(b"TPOS", numbers(new.disc, new.disc_total).as_deref());
    }
    if old.genre != new.genre {
        set(b"TCON", new.genre.as_deref().map(genre::text).as_deref());
    }
    if old.year != new.year {
        let new = new.year.as_deref().map(str::trim).unwrap_or_default();
        if !new.is_empty() && !(new.len() == 4 && new.bytes().all(|byte| byte.is_ascii_digit())) {
            return Err(refuse("a year has four digits"));
        }
        set(b"TYER", Some(new));
        // The day and the minute of the old year. Other programs would show them with the new one, as a date that nobody
        // has ever said.
        set(b"TDAT", None);
        set(b"TIME", None);
    }
    if old.comment != new.comment {
        let is_plain =
            |frame: &Frame| described(frame).is_some_and(|(_, about, _)| about.is_empty());
        put_described(frames, b"COMM", is_plain, new.comment.as_deref());
    }
    if old.lyrics != new.lyrics {
        put_described(frames, b"USLT", |_| true, new.lyrics.as_deref());
    }
    if old.picture.as_ref().map(|old| &old.data) != new.picture.as_ref().map(|new| &new.data) {
        let at = shown(frames);
        let new = match &new.picture {
            Some(new) => {
                let mime = mime_of(&new.data);
                let mime = mime.ok_or_else(|| refuse("the picture is neither a JPEG nor a PNG"))?;
                let head = [&[0], mime.as_bytes(), &[0, COVER, 0]].concat();
                Some(Frame::new(b"APIC", [&head, &new.data[..]].concat()))
            }
            None => None,
        };
        match (at, new) {
            (Some(at), Some(new)) => frames[at] = new,
            (Some(at), None) => {
                frames.remove(at);
                // Another front cover would take its place, which is not what "remove" is for.
                frames.retain(|frame| {
                    &frame.id != b"APIC" || picture(frame).is_none_or(|(kind, _)| kind != COVER)
                });
            }
            (None, Some(new)) => frames.push(new),
            (None, None) => {}
        }
    }
    Ok(())
}

/// Replaces the first of the comments or lyrics that are meant. Those in other languages stay, unless all are to go.
fn put_described(
    frames: &mut Vec<Frame>,
    id: &Id,
    is_meant: impl Fn(&Frame) -> bool,
    new: Option<&str>,
) {
    let is_meant = |frame: &Frame| &frame.id == id && is_meant(frame);
    let new = new.map(|new| new.replace("\r\n", "\n").replace('\0', ""));
    let Some(new) = new.filter(|new| !new.is_empty()) else {
        return put(frames, is_meant, None);
    };
    // The one that `read` shows, which is not an empty one.
    let is_shown = |frame: &Frame| {
        is_meant(frame) && described(frame).is_some_and(|(_, _, text)| !text.is_empty())
    };
    let at = frames.iter().position(is_shown);
    let at = at.or_else(|| frames.iter().position(is_meant));
    let (language, about) = match at.and_then(|at| described(&frames[at])) {
        // "Undetermined", as ffmpeg writes it: Windows shows no comment that says so.
        Some((language, about, _)) if language.eq_ignore_ascii_case(b"und") => (*b"eng", about),
        Some((language, about, _)) => (language, about),
        None => (*b"eng", String::new()),
    };
    let encoding = text::encoding_for([&about[..], &new[..]].into_iter());
    let mut body = vec![text::byte(encoding)];
    body.extend_from_slice(&language);
    text::push(&mut body, encoding, &about, true);
    text::push(&mut body, encoding, &new, false);
    let new = Frame::new(id, body);
    match at {
        Some(at) => frames[at] = new,
        None => put(frames, |_| false, Some(new)),
    }
}

/// These fields have one line, and a zero would end them.
fn one_line(text: &str) -> String {
    let text = text.replace("\r\n", " ");
    text.replace(['\r', '\n'], " ").replace('\0', "")
}
