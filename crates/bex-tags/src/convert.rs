//! From the frames of ID3v2.2 and 2.4 to those of 2.3, and from 2.3 to 2.4. What has no form in the other version is listed
//! on the first page of the crate.

use crate::{
    Version,
    frame::{self, Frame, Frame24, GROUPED, Id, Newer, list_frame, text_frame},
    genre,
    text::{self, Encoding},
};

/// The names of 2.2 and what they are called in 2.3. The second half is not in the standard; iTunes writes them.
const NAMES: [(&[u8; 3], &Id); 77] = [
    (b"BUF", b"RBUF"),
    (b"CNT", b"PCNT"),
    (b"COM", b"COMM"),
    (b"CRA", b"AENC"),
    (b"ETC", b"ETCO"),
    (b"EQU", b"EQUA"),
    (b"GEO", b"GEOB"),
    (b"IPL", b"IPLS"),
    (b"MCI", b"MCDI"),
    (b"MLL", b"MLLT"),
    (b"PIC", b"APIC"),
    (b"POP", b"POPM"),
    (b"REV", b"RVRB"),
    (b"RVA", b"RVAD"),
    (b"SLT", b"SYLT"),
    (b"STC", b"SYTC"),
    (b"TAL", b"TALB"),
    (b"TBP", b"TBPM"),
    (b"TCM", b"TCOM"),
    (b"TCO", b"TCON"),
    (b"TCR", b"TCOP"),
    (b"TDA", b"TDAT"),
    (b"TDY", b"TDLY"),
    (b"TEN", b"TENC"),
    (b"TFT", b"TFLT"),
    (b"TIM", b"TIME"),
    (b"TKE", b"TKEY"),
    (b"TLA", b"TLAN"),
    (b"TLE", b"TLEN"),
    (b"TMT", b"TMED"),
    (b"TOA", b"TOPE"),
    (b"TOF", b"TOFN"),
    (b"TOL", b"TOLY"),
    (b"TOR", b"TORY"),
    (b"TOT", b"TOAL"),
    (b"TP1", b"TPE1"),
    (b"TP2", b"TPE2"),
    (b"TP3", b"TPE3"),
    (b"TP4", b"TPE4"),
    (b"TPA", b"TPOS"),
    (b"TPB", b"TPUB"),
    (b"TRC", b"TSRC"),
    (b"TRD", b"TRDA"),
    (b"TRK", b"TRCK"),
    (b"TSI", b"TSIZ"),
    (b"TSS", b"TSSE"),
    (b"TT1", b"TIT1"),
    (b"TT2", b"TIT2"),
    (b"TT3", b"TIT3"),
    (b"TXT", b"TEXT"),
    (b"TXX", b"TXXX"),
    (b"TYE", b"TYER"),
    (b"UFI", b"UFID"),
    (b"ULT", b"USLT"),
    (b"WAF", b"WOAF"),
    (b"WAR", b"WOAR"),
    (b"WAS", b"WOAS"),
    (b"WCM", b"WCOM"),
    (b"WCP", b"WCOP"),
    (b"WPB", b"WPUB"),
    (b"WXX", b"WXXX"),
    (b"GP1", b"GRP1"),
    (b"MVI", b"MVIN"),
    (b"MVN", b"MVNM"),
    (b"PCS", b"PCST"),
    (b"TCP", b"TCMP"),
    (b"TCT", b"TCAT"),
    (b"TDS", b"TDES"),
    (b"TID", b"TGID"),
    (b"TKW", b"TKWD"),
    (b"TS2", b"TSO2"),
    (b"TSA", b"TSOA"),
    (b"TSC", b"TSOC"),
    (b"TSP", b"TSOP"),
    (b"TST", b"TSOT"),
    (b"WFD", b"WFED"),
    (b"RVB", b"RVRB"),
];

/// What a name of 2.2 is called in 2.3.
pub fn name(old: &[u8]) -> Option<Id> {
    Some(*NAMES.iter().find(|(name, _)| *name == old)?.1)
}

/// A 2.2 frame. The two versions lay out everything but the picture in the same way.
pub fn from_2_2(id: &[u8], data: &[u8]) -> Option<(Id, Vec<u8>)> {
    let name = name(id)?;
    if &name != b"APIC" {
        return Some((name, data.to_vec()));
    }
    // The type is three letters, where 2.3 has a text with a zero at its end.
    let (encoding, rest) = data.split_first()?;
    let (format, rest) = rest.split_first_chunk::<3>()?;
    let mime: &[u8] = match &format.to_ascii_uppercase()[..] {
        b"JPG" => b"image/jpeg",
        b"PNG" => b"image/png",
        b"BMP" => b"image/bmp",
        b"GIF" => b"image/gif",
        b"-->" => b"-->",
        _ => b"image/",
    };
    Some((name, [&[*encoding], mime, &[0], rest].concat()))
}

/// 2.4 only, and there is nothing in 2.3 that says the same.
const DROPPED: [&Id; 11] = [
    b"ASPI", b"EQU2", b"RVA2", b"SEEK", b"SIGN", b"TDEN", b"TDRL", b"TDTG", b"TMOO", b"TPRO",
    b"TSST",
];

/// Texts whose values 2.3 separates with "/", says its standard.
const BY_SLASH: [&Id; 5] = [b"TPE1", b"TCOM", b"TEXT", b"TOLY", b"TOPE"];

/// Texts of which a person may want more than one.
fn is_list(id: &Id) -> bool {
    BY_SLASH.contains(&id) || matches!(id, b"TPE2" | b"TCON")
}

/// The values of a text frame, as its version separates them.
pub fn values(frame: &Frame) -> Vec<String> {
    if let Some(values) = &frame.values {
        return values.clone();
    }
    let text = frame.text().unwrap_or_default();
    match &frame.id {
        b"TCON" => genre::split(&text),
        id => text::names(&text, BY_SLASH.contains(&id)),
    }
}

/// Makes one frame of every text that is there more than once.
pub fn unite(frames: &mut Vec<Frame>) {
    let is_text = |frame: &Frame| {
        frame.id[0] == b'T' && &frame.id != b"TXXX" && !frame.only_newer && frame.text().is_some()
    };
    let mut at = 0;
    while let Some(id) = frames.get(at).map(|frame| frame.id) {
        let is_same = |frame: &Frame| frame.id == id && is_text(frame);
        if frames.iter().filter(|frame| is_same(frame)).count() > 1 && is_same(&frames[at]) {
            let same = || frames.iter().filter(|frame| is_same(frame));
            let all: Vec<String> = same().flat_map(values).collect();
            let all = text::distinct(all.iter().map(String::as_str));
            let first = same().find(|frame| frame.text().is_some_and(|text| !text.is_empty()));
            let one = match first.unwrap_or(&frames[at]) {
                first if !is_list(&id) || values(first) == all => first.clone(),
                _ if &id == b"TCON" => {
                    list_frame(&id, all.iter().map(|it| genre::text(it)).collect())
                }
                _ => list_frame(&id, all),
            };
            frames[at] = one;
            let mut seen = 0;
            frames.retain(|frame| {
                seen += is_same(frame) as usize;
                !is_same(frame) || seen == 1
            });
        }
        at += 1;
    }
}

/// What a frame that begins with an encoding is made of after that.
#[derive(Clone, Copy)]
enum Part {
    /// So many bytes.
    Bytes(usize),
    /// A text in Latin-1, with a zero.
    Latin,
    /// A text in the encoding of the frame, with a zero.
    Text,
    /// The same, and it is the last one.
    LastText,
    /// One text with all the values that are left.
    Values,
    /// Texts, each with a zero.
    List,
    /// Texts with a zero, and four bytes after each.
    Timed,
    /// Whatever is left.
    Rest,
}

fn layout(id: &Id) -> Option<&'static [Part]> {
    use Part::*;
    Some(match id {
        b"TXXX" => &[Text, Values],
        b"TIPL" | b"TMCL" | b"IPLS" => &[List],
        [b'T', ..] => &[Values],
        b"WXXX" => &[Text, Rest],
        b"COMM" | b"USLT" => &[Bytes(3), Text, LastText],
        b"USER" => &[Bytes(3), LastText],
        b"APIC" => &[Latin, Bytes(1), Text, Rest],
        b"GEOB" => &[Latin, Text, Text, Rest],
        b"OWNE" => &[Latin, Bytes(8), LastText],
        b"COMR" => &[Latin, Bytes(8), Latin, Bytes(1), Text, Text, Latin, Rest],
        b"SYLT" => &[Bytes(5), Text, Timed],
        // MVNM, MVIN and GRP1 are texts too, whatever their names say.
        b"MVNM" | b"MVIN" | b"GRP1" => &[Values],
        _ => return None,
    })
}

enum Piece<'a> {
    Raw(&'a [u8]),
    Text { text: String, ends: bool },
}

/// Writes the texts of a frame in an encoding that 2.3 knows. `None` if the frame is damaged.
fn transcode(id: &Id, data: &[u8]) -> Option<Vec<u8>> {
    let Some(layout) = layout(id) else {
        return Some(data.to_vec());
    };
    let (first, mut rest) = data.split_first()?;
    let encoding = Encoding::from_byte(*first)?;
    let has_zeros = || id[0] == b'T' && encoding.decode(rest).trim_end_matches('\0').contains('\0');
    if matches!(encoding, Encoding::Latin1 | Encoding::Utf16) && !has_zeros() {
        return Some(data.to_vec());
    }
    let mut pieces = Vec::new();
    let text = |data: &[u8], ends| Piece::Text {
        text: encoding.decode(data),
        ends,
    };
    for part in layout {
        match part {
            Part::Bytes(count) => {
                let (bytes, after) = rest.split_at_checked(*count)?;
                pieces.push(Piece::Raw(bytes));
                rest = after;
            }
            Part::Latin => {
                let (value, after) = text::split_at_zero(rest);
                pieces.extend([Piece::Raw(value), Piece::Raw(&[0])]);
                rest = after;
            }
            Part::Text => {
                let (value, after) = encoding.split(rest);
                pieces.push(text(value, true));
                rest = after;
            }
            Part::LastText => pieces.push(text(encoding.split(rest).0, false)),
            Part::Values => pieces.push(Piece::Text {
                text: match id {
                    b"TCON" => genre::name(&encoding.decode(rest)),
                    id if is_list(id) => text::names(&encoding.decode(rest), false).join("/"),
                    _ => text::joined(&encoding.decode(rest)),
                },
                ends: false,
            }),
            Part::List => {
                while !rest.is_empty() {
                    let (value, after) = encoding.split(rest);
                    pieces.push(text(value, true));
                    rest = after;
                }
            }
            Part::Timed => {
                while !rest.is_empty() {
                    let (value, after) = encoding.split(rest);
                    pieces.push(text(value, true));
                    let (time, after) = after.split_at_checked(4)?;
                    pieces.push(Piece::Raw(time));
                    rest = after;
                }
            }
            Part::Rest => pieces.push(Piece::Raw(rest)),
        }
    }
    let encoding = text::encoding_for(pieces.iter().filter_map(|piece| match piece {
        Piece::Text { text, .. } => Some(&text[..]),
        Piece::Raw(_) => None,
    }));
    let mut out = Vec::with_capacity(data.len() + 16);
    out.push(text::byte(encoding));
    for piece in &pieces {
        match piece {
            Piece::Raw(bytes) => out.extend_from_slice(bytes),
            Piece::Text { text, ends } => text::push(&mut out, encoding, text, *ends),
        }
    }
    Some(out)
}

/// A frame of 2.4, which is `newer` in the file. `None` if 2.3 has nothing for it. The dates and the lists of people still
/// have the names of 2.4, for [`finish_2_4`].
pub fn from_2_4(from: &Frame24<'_>, mut newer: Newer, depth: u8) -> Option<Frame> {
    let id = from.id;
    if DROPPED.contains(&&id) {
        return None;
    }
    let mut body = match &id {
        b"CHAP" | b"CTOC" if depth > 0 => return None, // the standard has none in there, and it ends the recursion
        b"CHAP" | b"CTOC" => chapter(&id, &from.data, depth)?,
        _ => transcode(&id, &from.data)?,
    };
    if matches!(&id, b"CHAP" | b"CTOC") && newer.flags[1] & !0x40 == 0 {
        // The sizes inside may be those of iTunes, like those outside.
        newer.body = from.group.into_iter().collect();
        newer
            .body
            .extend(chapter_2_4(Version::V2_4, &id, &from.data)?);
    }
    let values = is_list(&id).then(|| frame::text_of(&from.data)).flatten();
    let values = values.map(|text| match &id {
        b"TCON" => genre::names(&text).into_iter().map(str::to_owned).collect(),
        _ => text::names(&text, false),
    });
    let mut format = 0;
    if let Some(group) = from.group {
        body.insert(0, group);
        format = GROUPED;
    }
    // Names of 2.3 in a tag of 2.4: they are written as if they came from there.
    let is_old = matches!(&id, b"TYER" | b"TDAT" | b"TIME" | b"TORY" | b"IPLS");
    Some(Frame {
        id,
        flags: [from.status, format],
        body,
        newer: if is_old { Vec::new() } else { vec![newer] },
        values,
        only_newer: false,
    })
}

/// A tag of 2.4 with these frames, without its header.
pub fn to_2_4(frames: &[Frame]) -> Vec<u8> {
    write_2_4(frames, 0)
}

fn write_2_4(frames: &[Frame], depth: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let has_newer = |id: &Id| {
        let mut newer = frames.iter().flat_map(|frame| &frame.newer);
        newer.any(|newer| &newer.id == id)
    };
    let (mut has_date, mut has_old_date) = (has_newer(b"TDRC"), has_newer(b"TDOR"));
    for frame in frames {
        let is_same = |other: &Frame| other.id == frame.id && !other.only_newer;
        // One that nobody can read, and there is another one now.
        if frame.only_newer
            && frame.id[0] == b'T'
            && &frame.id != b"TXXX"
            && frames.iter().any(is_same)
        {
            continue;
        }
        if !frame.newer.is_empty() {
            frame.newer.iter().for_each(|newer| newer.write(&mut out));
            continue;
        }
        let (flags, group) = frame.flags_2_4();
        let content = frame.content();
        let new = |id: &Id, content: &[u8]| Newer {
            id: *id,
            flags,
            body: [group, content].concat(),
        };
        let made = match (&frame.id, &content) {
            (b"TDAT" | b"TIME" | b"TRDA" | b"TSIZ" | b"EQUA" | b"RVAD", _) => None,
            (b"TYER" | b"TORY" | b"IPLS" | b"CHAP" | b"CTOC", None) => None,
            (b"TYER", Some(_)) if !has_date => date(frames).map(|date| {
                has_date = true;
                new(b"TDRC", &frame::texts(&[&date]))
            }),
            (b"TYER", _) => None,
            (b"TORY", Some(content)) if !has_old_date => {
                has_old_date = true;
                Some(new(b"TDOR", content))
            }
            (b"TORY", _) => None,
            (b"IPLS", Some(content)) => Some(new(b"TIPL", content)),
            (b"CHAP" | b"CTOC", Some(_)) if depth > 0 => None,
            (id @ (b"CHAP" | b"CTOC"), Some(content)) => {
                chapter_2_4(Version::V2_3, id, content).map(|content| new(id, &content))
            }
            (id, Some(content)) if is_list(id) => {
                let text = frame::text_of(content).unwrap_or_default();
                let mut values = values(frame);
                if id == b"TCON" {
                    values = values.iter().map(|name| genre::text(name)).collect();
                }
                // Also what can't be read as a text.
                let is_same = values.is_empty() || values == [text];
                let values: Vec<&str> = values.iter().map(String::as_str).collect();
                Some(match is_same {
                    true => new(id, content),
                    false => new(id, &frame::texts(&values)),
                })
            }
            (id, Some(content)) => Some(new(id, content)),
            (_, None) => frame.closed_2_4(),
        };
        if let Some(made) = made {
            made.write(&mut out);
        }
    }
    out
}

/// "2004-12-31T23:59", as much of it as the frames of 2.3 say.
fn date(frames: &[Frame]) -> Option<String> {
    let text = |id: &Id| {
        let mut same = frames.iter().filter(|frame| &frame.id == id);
        same.find_map(|frame| frame.text().filter(|text| !text.trim().is_empty()))
    };
    // "3112" as 31 and 12, if they are no larger than that.
    let pair = |id: &Id, largest: (u8, u8)| {
        let text = text(id)?;
        let text = text.trim();
        if text.len() != 4 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let (first, second): (u8, u8) = (text[..2].parse().ok()?, text[2..].parse().ok()?);
        (first <= largest.0 && second <= largest.1).then_some((first, second))
    };
    let mut date = text(b"TYER")?.trim().to_owned();
    if date.len() == 4
        && date.bytes().all(|byte| byte.is_ascii_digit())
        && let Some((day @ 1.., month @ 1..)) = pair(b"TDAT", (31, 12))
    {
        date += &format!("-{month:02}-{day:02}");
        if let Some((hour, minute)) = pair(b"TIME", (23, 59)) {
            date += &format!("T{hour:02}:{minute:02}");
        }
    }
    Some(date)
}

/// A chapter, or a list of them, has frames in it, which are in the form of 2.4 too.
fn chapter(id: &Id, data: &[u8], depth: u8) -> Option<Vec<u8>> {
    let (head, rest) = split_chapter(id, data)?;
    let mut out = head.to_vec();
    for frame in frame::frames(Version::V2_4, rest, false, depth + 1) {
        if !frame.only_newer {
            frame.write(&mut out);
        }
    }
    Some(out)
}

/// The same for a tag of 2.4, from either version.
fn chapter_2_4(from: Version, id: &Id, data: &[u8]) -> Option<Vec<u8>> {
    let (head, rest) = split_chapter(id, data)?;
    let frames = frame::frames(from, rest, false, 1);
    Some([head, &write_2_4(&frames, 1)].concat())
}

/// What a chapter says itself, and the frames in it.
fn split_chapter<'a>(id: &Id, data: &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let mut rest = text::split_at_zero(data).1;
    if id == b"CHAP" {
        rest = rest.get(16..)?;
    } else {
        let count = *rest.get(1)?;
        rest = &rest[2..];
        for _ in 0..count {
            rest = text::split_at_zero(rest).1;
        }
    }
    Some(data.split_at(data.len() - rest.len()))
}

/// What becomes more than one frame, or less.
pub fn finish_2_4(frames: &mut Vec<Frame>) {
    let is = |frame: &Frame, id| &frame.id == id && !frame.only_newer;
    if let Some(at) = frames.iter().position(|frame| is(frame, b"TDRC")) {
        let date = frames.remove(at);
        let mut newer = Some(date.newer.clone());
        let date = first_value(&date).unwrap_or_default();
        let (year, day, time) = split_date(&date);
        for (id, value) in [(b"TIME", time), (b"TDAT", day), (b"TYER", year)] {
            if !value.is_empty() {
                frames.retain(|frame| &frame.id != id);
                let mut frame = text_frame(id, &value);
                if id == b"TYER" {
                    frame.newer = newer.take().unwrap_or_default();
                }
                frames.insert(at.min(frames.len()), frame);
            }
        }
    }
    if let Some(at) = frames.iter().position(|frame| is(frame, b"TDOR")) {
        let date = frames.remove(at);
        let year = split_date(&first_value(&date).unwrap_or_default()).0;
        if !year.is_empty() && !frames.iter().any(|frame| &frame.id == b"TORY") {
            let mut frame = text_frame(b"TORY", &year);
            frame.newer = date.newer.clone();
            frames.insert(at, frame);
        }
    }
    frames.retain(|frame| frame.only_newer || !matches!(&frame.id, b"TDRC" | b"TDOR"));
    // Who did what: two lists in 2.4, one in 2.3.
    let is_people =
        |frame: &Frame| matches!(&frame.id, b"TIPL" | b"TMCL" | b"IPLS") && !frame.only_newer;
    if let Some(at) = frames.iter().position(is_people) {
        let (mut people, mut newer) = (Vec::new(), Vec::new());
        for frame in frames.extract_if(.., |frame| is_people(frame)) {
            let Some((first, rest)) = frame.content().and_then(|content| {
                let (first, rest) = content.split_first()?;
                Some((Encoding::from_byte(*first)?, rest.to_vec()))
            }) else {
                continue;
            };
            newer.extend(frame.newer.iter().cloned());
            let mut rest = &rest[..];
            while !rest.is_empty() {
                let (value, after) = first.split(rest);
                people.push(first.decode(value));
                rest = after;
            }
        }
        if people.iter().any(|value| !value.is_empty()) {
            let encoding = text::encoding_for(people.iter().map(|value| &value[..]));
            let mut body = vec![text::byte(encoding)];
            for value in &people {
                text::push(&mut body, encoding, value, true);
            }
            let mut frame = Frame::new(b"IPLS", body);
            frame.newer = newer;
            frames.insert(at.min(frames.len()), frame);
        }
    }
}

fn first_value(frame: &Frame) -> Option<String> {
    text::values(&frame.text()?).next().map(str::to_owned)
}

/// "2004-12-31T23:59" as "2004", "3112" and "2359". What isn't there is empty.
fn split_date(date: &str) -> (String, String, String) {
    let digits = |from: usize| {
        let two = date.get(from..from + 2).unwrap_or_default();
        two.bytes().all(|byte| byte.is_ascii_digit()).then_some(two)
    };
    let pair = |a, b| match (digits(a), digits(b)) {
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => format!("{a}{b}"),
        _ => String::new(),
    };
    let year = pair(0, 2);
    if year.is_empty() {
        // Not a date. It stays as it is rather than getting lost.
        return (date.trim().to_owned(), String::new(), String::new());
    }
    (year, pair(8, 5), pair(11, 14))
}
