use std::{
    fs,
    io::Cursor,
    path::PathBuf,
    time::{Duration, Instant},
};

use proptest::prelude::*;

use super::*;
use crate::frame::{Frame, HEADER, Header, as_synchsafe, parse};

mod artists;

const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0\0\x10JFIF\0 a picture \xFF\0\xFF\xD9";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n another one";

/// Silence: 44,100 a second, 128 kbit, stereo.
fn sound(frames: usize) -> Vec<u8> {
    let mut frame = vec![0; 417];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0]);
    frame.repeat(frames)
}

fn plain_size(n: usize) -> [u8; 4] {
    (n as u32).to_be_bytes()
}

fn safe_size(n: usize) -> [u8; 4] {
    as_synchsafe(n as u32)
}

/// A frame of 2.3, or of 2.4 with the other kind of size.
fn frame(id: &[u8; 4], flags: [u8; 2], body: &[u8], size: fn(usize) -> [u8; 4]) -> Vec<u8> {
    [&id[..], &size(body.len()), &flags, body].concat()
}

fn f3(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    frame(id, [0, 0], body, plain_size)
}

fn f4(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    frame(id, [0, 0], body, safe_size)
}

fn f2(id: &[u8; 3], body: &[u8]) -> Vec<u8> {
    [&id[..], &plain_size(body.len())[1..], body].concat()
}

fn tag(version: u8, flags: u8, frames: &[Vec<u8>], padding: usize) -> Vec<u8> {
    let mut body = frames.concat();
    body.resize(body.len() + padding, 0);
    let size = safe_size(body.len());
    [&[b'I', b'D', b'3', version, 0, flags], &size[..], &body].concat()
}

fn utf16(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().flat_map(u16::to_le_bytes);
    [0xFF, 0xFE].into_iter().chain(units).collect()
}

fn found(file: &[u8]) -> Found {
    read_from(&mut Cursor::new(file)).unwrap()
}

fn tags_of(tag: Vec<u8>) -> Tags {
    found(&[tag, sound(3)].concat()).tags
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

struct Mp3 {
    folder: tempfile::TempDir,
    path: PathBuf,
}

impl Mp3 {
    fn new(content: &[u8]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.mp3");
        fs::write(&path, content).unwrap();
        Self { folder, path }
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(&self.path).unwrap()
    }

    fn change(&self, change: impl FnOnce(&mut Tags)) -> Result<Tags> {
        let mut tags = self.tags();
        change(&mut tags);
        write(&self.path, &tags)
    }

    fn tags(&self) -> Tags {
        read(&self.path).unwrap().tags
    }

    /// The frames, after a look at the header: 2.3 and nothing special.
    fn frames(&self) -> Vec<Frame> {
        let bytes = self.bytes();
        assert_eq!(bytes[..6], *b"ID3\x03\0\0");
        let header = Header::parse(&bytes).unwrap();
        parse(&header, &bytes[HEADER..header.length as usize])
    }

    fn frame(&self, id: &[u8; 4]) -> Vec<Vec<u8>> {
        let frames = self.frames().into_iter();
        frames.filter(|f| &f.id == id).map(|f| f.body).collect()
    }

    /// What is behind the tag.
    fn rest(&self) -> Vec<u8> {
        let bytes = self.bytes();
        let end = Header::parse(&bytes).map_or(0, |header| header.length as usize);
        bytes[end..].to_vec()
    }

    fn is_alone(&self) -> bool {
        fs::read_dir(self.folder.path()).unwrap().count() == 1
    }
}

fn everything() -> Tags {
    Tags {
        title: some("שיר של בוקר"),
        artists: names(&["להקת הבדיקה"]),
        album: some("Album"),
        album_artists: names(&["Björk"]),
        track: Some(3),
        track_total: Some(12),
        disc: Some(1),
        disc_total: Some(2),
        year: some("2004"),
        genre: some("Rock"),
        composer: some("מלחין"),
        comment: some("הערה\nבשתי שורות"),
        lyrics: some("🎵 la"),
        picture: Picture::new(JPEG),
    }
}

#[test]
fn everything_comes_back() {
    let sound = sound(20);
    let mp3 = Mp3::new(&sound);
    assert_eq!(read(&mp3.path).unwrap().version, None);
    write(&mp3.path, &everything()).unwrap();
    let found = read(&mp3.path).unwrap();
    assert_eq!(found.version, Some(Version::V2_3));
    assert_eq!(found.tags, everything());
    assert_eq!(mp3.rest(), sound);
    assert!(mp3.is_alone());
    // As the standard has it, to the byte.
    assert_eq!(mp3.frame(b"TALB"), [b"\0Album"]);
    assert_eq!(
        mp3.frame(b"TIT2"),
        [[&[1], &utf16("שיר של בוקר")[..]].concat()]
    );
    assert_eq!(mp3.frame(b"TPE2"), [[&[1], &utf16("Björk")[..]].concat()]);
    assert_eq!(mp3.frame(b"TRCK"), [b"\x003/12"]);
    let comment = [b"\x01eng\xFF\xFE\0\0", &utf16("הערה\nבשתי שורות")[..]].concat();
    assert_eq!(mp3.frame(b"COMM"), [comment]);
    let picture = [b"\0image/jpeg\0\x03\0", JPEG].concat();
    assert_eq!(mp3.frame(b"APIC"), [picture]);
    let padding = mp3.bytes().len() - mp3.rest().len();
    let frames: usize = mp3.frames().iter().map(|f| f.body.len() + HEADER).sum();
    assert_eq!(padding, HEADER + frames + 2048);
}

#[test]
fn every_version_is_read() {
    let title = [&[3], "שיר".as_bytes()].concat();
    let long = [&[3], "é".repeat(200).as_bytes()].concat();
    let artist = [&[2, 0xFE, 0xFF], &[0, b'A'][..]].concat();
    let new = [
        f4(b"TIT2", &title),
        f4(b"TPE1", &artist),
        f4(b"TDRC", b"\x002004-12-31"),
    ];
    let tags = tags_of(tag(4, 0, &new, 50));
    assert_eq!((tags.title, tags.artists), (some("שיר"), names(&["A"])));
    assert_eq!(tags.year, some("2004"));

    // The same frames with sizes as iTunes wrote them, and with the right ones.
    for size in [plain_size, safe_size] {
        let frames = [
            frame(b"TIT2", [0, 0], &long, size),
            frame(b"TALB", [0, 0], b"\0B", size),
        ];
        let tags = tags_of(tag(4, 0, &frames, 0));
        assert_eq!((tags.title, tags.album), (Some("é".repeat(200)), some("B")));
    }

    let picture = [b"\0PNG\x03\0", PNG].concat();
    let old = [
        f2(b"TT2", b"\0T"),
        f2(b"TRK", b"\x005/9"),
        f2(b"TCO", b"\0(17)"),
        f2(b"PIC", &picture),
    ];
    let tags = tags_of(tag(2, 0, &old, 9));
    assert_eq!((tags.title, tags.genre), (some("T"), some("Rock")));
    assert_eq!((tags.track, tags.track_total), (Some(5), Some(9)));
    assert_eq!(tags.picture, Picture::new(PNG));
}

#[test]
fn unsynchronisation_and_extended_headers_are_read() {
    let apart = |data: &[u8]| -> Vec<u8> {
        let apart = |b: &u8| if *b == 0xFF { vec![0xFF, 0] } else { vec![*b] };
        data.iter().flat_map(apart).collect()
    };
    let picture = [b"\0image/jpeg\0\x03\0", JPEG].concat();
    // 2.3: the whole tag, extended header included.
    let extended = [0, 0, 0, 6, 0, 0, 0, 0, 0, 0].to_vec();
    let body = apart(&[extended, f3(b"APIC", &picture), f3(b"TIT2", b"\0T")].concat());
    let old = [&b"ID3\x03\0\xC0"[..], &safe_size(body.len()), &body].concat();
    // 2.4: each frame, with the length it has without.
    let inner = [&safe_size(picture.len())[..], &apart(&picture)].concat();
    let new = [
        [0, 0, 0, 6, 1, 0].to_vec(),
        frame(b"APIC", [0, 3], &inner, safe_size),
        f4(b"TIT2", b"\0T"),
    ];
    // Says that it is unsynchronised, and isn't.
    let liar = [f4(b"TIT2", b"\0T"), f4(b"APIC", &picture)];
    // Says that there is an extended header, and there is none.
    let other_liar = [f3(b"TIT2", b"\0T"), f3(b"APIC", &picture)];
    for tag in [
        old,
        tag(4, 0xC0, &new, 0),
        tag(4, 0x80, &liar, 0),
        tag(3, 0x40, &other_liar, 0),
    ] {
        let tags = tags_of(tag);
        assert_eq!(tags.title, some("T"));
        assert_eq!(tags.picture, Picture::new(JPEG));
    }
}

fn old_tag(title: &[u8], comment: &[u8], track: u8, genre: u8) -> [u8; 128] {
    let mut tag = [0; 128];
    tag[..3].copy_from_slice(b"TAG");
    tag[3..3 + title.len()].copy_from_slice(title);
    tag[97..97 + comment.len()].copy_from_slice(comment);
    tag[126] = track;
    tag[127] = genre;
    tag
}

#[test]
fn the_old_tag_at_the_end_is_read_and_brought_up_to_date() {
    let sound = sound(5);
    let file = [&sound[..], &old_tag(b"Old  ", b"c", 7, 17)].concat();
    let found = found(&file);
    assert_eq!(found.version, Some(Version::Id3v1));
    assert_eq!(found.audio.bytes, 0..sound.len() as u64);
    assert_eq!((found.tags.title, found.tags.track), (some("Old"), Some(7)));
    assert_eq!(
        (found.tags.genre, found.tags.comment),
        (some("Rock"), some("c"))
    );

    let mp3 = Mp3::new(&file);
    mp3.change(|tags| {
        tags.title = some("A title of more than thirty letters");
        tags.artists = names(&["זמר"]);
        tags.genre = None;
    })
    .unwrap();
    let now = mp3.tags();
    assert_eq!(now.title, some("A title of more than thirty letters"));
    assert_eq!((now.track, now.comment), (Some(7), some("c")));
    let rest = mp3.rest();
    assert_eq!(rest[..sound.len()], sound);
    let end = &rest[sound.len()..];
    assert_eq!(end.len(), 128);
    assert_eq!(&end[..33], b"TAGA title of more than thirty le");
    assert_eq!(end[33..63], [0; 30], "no question marks");
    assert_eq!((end[126], end[127]), (7, 255));
}

#[test]
fn blocks_of_others_at_the_end_stay() {
    let sound = sound(5);
    // Header, 8 bytes of content, footer. The size counts the last two.
    let block = |flags: u32| {
        let numbers = [2000u32, 40, 1, flags].map(u32::to_le_bytes);
        [b"APETAGEX", numbers.as_flattened(), &[0; 8]].concat()
    };
    let ape = [&block(0xA000_0000)[..], &[7; 8], &block(0x8000_0000)].concat();
    let lyrics = b"LYRICSBEGININD0000200000021LYRICS200";
    let end = [&ape[..], lyrics].concat();
    let mp3 = Mp3::new(&[&sound[..], &end, &old_tag(b"Old", b"", 0, 255)].concat());
    let audio = read(&mp3.path).unwrap().audio;
    assert_eq!(audio.bytes, 0..sound.len() as u64);
    for title in ["one", "two"] {
        mp3.change(|tags| tags.title = some(title)).unwrap();
        let rest = mp3.rest();
        assert_eq!(rest[..sound.len()], sound);
        assert_eq!(rest[sound.len()..sound.len() + end.len()], end);
        assert_eq!(
            rest[sound.len() + end.len()..],
            old_tag(title.as_bytes(), b"", 0, 255)
        );
    }
}

#[test]
fn what_is_not_edited_keeps_its_bytes() {
    let back = [b"\x03image/png\0\x04back\0", PNG].concat(); // an encoding 2.3 doesn't have
    let packed = {
        use std::io::Write as _;
        let mut out = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        out.write_all(b"\0Packed").unwrap();
        [&[0, 0, 0, 7][..], &out.finish().unwrap()].concat()
    };
    let frames = [
        f3(b"TIT2", b"\0Title"),
        f3(b"TXXX", b"\0replaygain_track_gain\0-3 dB"),
        f3(b"PRIV", b"owner\0\xFF\xFF\0"),
        f3(b"UFID", b"http://x\x00123"),
        f3(b"TCON", b"\0(17)(18)more"),
        frame(b"TALB", [0, 0x80], &packed, plain_size),
        frame(b"TPE1", [0x60, 0x60], b"\x01\x02secret", plain_size),
        f3(b"COMM", b"\0engiTunNORM\0 0001"),
        f3(b"COMM", b"\0heb\0hello"),
        f3(
            b"CHAP",
            b"c1\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0TIT2\0\0\0\x02\0\0\0A",
        ),
        f3(b"TRCK", b"\0A7"),
        f3(b"XYZ1", b"nobody knows"),
        f3(b"APIC", &back),
        f3(b"APIC", &[b"\0image/jpeg\0\x03x\0", JPEG].concat()),
    ];
    let mp3 = Mp3::new(&[tag(3, 0, &frames, 10), sound(4)].concat());
    let tags = mp3.tags();
    assert_eq!(tags.album, some("Packed"));
    assert_eq!(tags.genre, some("Rock/Techno/more"));
    assert_eq!(tags.comment, some("hello"));
    assert_eq!((tags.artists, tags.track), (vec![], None));
    assert_eq!(tags.picture, Picture::new(JPEG));
    let before = mp3.frames();
    mp3.change(|tags| {
        tags.title = some("כותרת חדשה");
        tags.picture = Picture::new(PNG);
        tags.year = some("1999");
    })
    .unwrap();
    let mut after = mp3.frames();
    let year = after.iter().position(|f| &f.id == b"TYER").unwrap();
    after.remove(year);
    assert_eq!(after.len(), before.len());
    for (old, new) in before.iter().zip(&after) {
        let is_edited = &old.id == b"TIT2" || old.body.ends_with(JPEG);
        assert_eq!(old == new, !is_edited, "{old:?} {new:?}");
    }
    assert_eq!(mp3.tags().picture, Picture::new(PNG));
}

#[test]
fn what_has_no_value_any_more_is_gone() {
    let mp3 = Mp3::new(&sound(4));
    write(&mp3.path, &everything()).unwrap();
    mp3.change(|tags| {
        tags.artists.clear();
        tags.comment = some("");
        tags.track = None;
        tags.lyrics = None;
        tags.picture = None;
    })
    .unwrap();
    let ids: Vec<_> = mp3.frames().iter().map(|f| f.id).collect();
    for id in [b"TPE1", b"COMM", b"TRCK", b"USLT", b"APIC"] {
        assert!(!ids.contains(id), "{ids:?}");
    }
    assert_eq!(ids.len(), 7);
    mp3.change(|tags| (tags.year, tags.genre) = (some(""), some("")))
        .unwrap();
    assert_eq!(mp3.frames().len(), 5);
    // A tag without any frame is not allowed.
    write(&mp3.path, &Tags::default()).unwrap();
    assert_eq!(mp3.bytes(), sound(4));
}

#[test]
fn the_newer_version_becomes_the_older_one() {
    let chapter = [
        &b"c1\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0"[..],
        &f4(b"TIT2", "\x03שיר".as_bytes()),
    ]
    .concat();
    let frames = [
        f4(b"TDRC", b"\x032004-12-31T23:59:01"),
        f4(b"TDOR", b"\x031987-01"),
        f4(b"TIPL", b"\x03producer\0Ann\0"),
        f4(b"TMCL", "\x03guitar\0בן".as_bytes()),
        f4(b"TPE1", b"\x03One\0Two"),
        f4(b"TCON", b"\x0317\0Polka"),
        f4(b"TXXX", "\x03key\0ערך".as_bytes()),
        f4(b"WXXX", b"\x03about\0http://x"),
        f4(b"TSOP", b"\0Sorted"),
        f4(b"TMOO", b"\0sad"),
        f4(b"RVA2", b"x\0\x01\0\0\0"),
        f4(b"CHAP", &chapter),
        frame(b"PRIV", [0x40, 0x41], b"\x09\0\0\0\x03o\0d", safe_size),
        frame(b"TIT3", [0, 0x04], b"\x01secret", safe_size),
        f4(
            b"APIC",
            &["\x03image/png\0\x04גב\0".as_bytes(), PNG].concat(),
        ),
        f4(b"SYLT", b"\x03eng\x02\x01\0la\0\0\0\0\x01"),
    ];
    let mp3 = Mp3::new(&[tag(4, 0, &frames, 0), sound(4)].concat());
    mp3.change(|_| {}).unwrap();
    let is = |id, body: &[u8]| assert_eq!(mp3.frame(id), [body], "{id:?}");
    is(b"TYER", b"\x002004");
    is(b"TDAT", b"\x003112");
    is(b"TIME", b"\x002359");
    is(b"TORY", b"\x001987");
    is(b"TPE1", b"\0One/Two");
    is(b"TCON", b"\0Rock/Polka");
    is(b"WXXX", b"\0about\0http://x");
    is(b"TSOP", b"\0Sorted");
    is(b"SYLT", b"\0eng\x02\x01\0la\0\0\0\0\x01");
    let z = b"\0\0";
    let texts =
        |head: &[u8], texts: [&str; 2]| [head, &utf16(texts[0]), z, &utf16(texts[1])].concat();
    is(b"TXXX", &texts(&[1], ["key", "ערך"]));
    let people = ["producer", "Ann", "guitar", "בן"];
    let people: Vec<u8> = people
        .iter()
        .flat_map(|p| [&utf16(p)[..], z].concat())
        .collect();
    is(b"IPLS", &[&[1], &people[..]].concat());
    is(
        b"APIC",
        &[b"\x01image/png\0\x04", &utf16("גב")[..], z, PNG].concat(),
    );
    let inner = f3(b"TIT2", &[&[1], &utf16("שיר")[..]].concat());
    is(b"CHAP", &[&chapter[..19], &inner].concat());
    let private = mp3.frames().into_iter().find(|f| &f.id == b"PRIV").unwrap();
    assert_eq!(
        (private.flags, &private.body[..]),
        ([0x80, 0x20], &b"\x09o\0d"[..])
    );
    assert_eq!(mp3.frames().len(), 14, "nothing else is there");

    // The day belongs to the old year, and would make a date of the new one that nobody has said.
    mp3.change(|tags| tags.year = some("1990")).unwrap();
    is(b"TYER", b"\x001990");
    assert!(mp3.frame(b"TDAT").is_empty() && mp3.frame(b"TIME").is_empty());
}

#[cfg(unix)]
#[test]
fn small_changes_are_written_in_place() {
    use std::os::unix::fs::MetadataExt as _;

    let id = |mp3: &Mp3| fs::metadata(&mp3.path).unwrap().ino();
    let mp3 = Mp3::new(&sound(40));
    mp3.change(|tags| tags.title = some("one")).unwrap();
    let (before, length) = (id(&mp3), mp3.bytes().len());
    mp3.change(|tags| tags.title = some("another, longer one"))
        .unwrap();
    assert_eq!((id(&mp3), mp3.bytes().len()), (before, length));
    assert_eq!(mp3.tags().title, some("another, longer one"));
    // Nothing to do, so nothing is written.
    let date = fs::metadata(&mp3.path).unwrap().modified().unwrap();
    mp3.change(|_| {}).unwrap();
    assert_eq!(fs::metadata(&mp3.path).unwrap().modified().unwrap(), date);
    // It would fit once the padding is 9 KB, and a power cut could leave the half of it.
    mp3.change(|tags| tags.lyrics = Some("la ".repeat(3000)))
        .unwrap();
    let before = id(&mp3);
    mp3.change(|tags| tags.lyrics = Some("da ".repeat(3000)))
        .unwrap();
    assert_ne!(id(&mp3), before);
    assert_eq!(mp3.rest(), sound(40));
    assert!(mp3.is_alone());
}

#[test]
fn what_cannot_be_written_changes_nothing() {
    let file = [tag(3, 0, &[f3(b"TIT2", b"\0T")], 10), sound(4)].concat();
    let mp3 = Mp3::new(&file);
    let refused = |change: fn(&mut Tags)| mp3.change(change).unwrap_err().kind();
    assert_eq!(
        refused(|tags| tags.year = some("99")),
        ErrorKind::Unsupported
    );
    let odd = |tags: &mut Tags| {
        tags.picture = Some(Picture {
            mime: "image/png".to_owned(),
            data: b"GIF89a"[..].into(),
        })
    };
    assert_eq!(refused(odd), ErrorKind::Unsupported);
    assert_eq!(Picture::new(&b"GIF89a"[..]), None);
    let mut about = fs::metadata(&mp3.path).unwrap().permissions();
    about.set_readonly(true);
    fs::set_permissions(&mp3.path, about).unwrap();
    let read_only = mp3.change(|tags| tags.title = None).unwrap_err();
    assert_eq!(read_only.reason(), Some(Reason::ReadOnly));
    assert_eq!(mp3.bytes(), file);
    assert!(mp3.is_alone());

    let other = Mp3::new(b"RIFF this is no MP3 at all");
    let refused = write(&other.path, &everything()).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Unsupported);
    fs::remove_file(&other.path).unwrap();
    assert_eq!(read(&other.path).unwrap_err().kind(), ErrorKind::NotFound);
    let gone = write(&other.path, &everything()).unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
}

#[cfg(unix)]
#[test]
fn a_link_stays_a_link() {
    let mp3 = Mp3::new(&sound(4));
    let link = mp3.folder.path().join("link.mp3");
    std::os::unix::fs::symlink(&mp3.path, &link).unwrap();
    write(&link, &everything()).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(mp3.tags(), everything());
}

#[test]
fn the_length_is_known() {
    let second = Duration::from_millis(1000);
    let near = |length: Option<Duration>, wanted| {
        let length: Duration = length.unwrap();
        assert!(
            length.abs_diff(wanted) < Duration::from_millis(5),
            "{length:?}"
        );
    };
    // 38.28 frames are one second. A frame has 417.96 bytes, which encoders even out and these files don't.
    let constant = found(&sound(3828)).audio;
    near(
        constant.length.map(|length| length.mul_f64(417.96 / 417.0)),
        100 * second,
    );
    assert_eq!(
        (constant.bit_rate, constant.sample_rate),
        (Some(128_000), Some(44_100))
    );
    assert_eq!(constant.channels, Some(2));
    // The encoder says that there are more frames than fit at this rate, so the rate varies.
    let mut varies = sound(1000);
    varies[36..40].copy_from_slice(b"Xing");
    varies[40..44].copy_from_slice(&3u32.to_be_bytes());
    varies[44..48].copy_from_slice(&3828u32.to_be_bytes());
    varies[48..52].copy_from_slice(&417_000u32.to_be_bytes());
    let varies = found(&varies).audio;
    near(varies.length, 100 * second);
    assert_eq!(varies.bit_rate.map(|rate| rate / 100), Some(333));
    // Behind zeros that somebody forgot, and behind something that only looks like a frame.
    let late = [
        &[0; 40_000][..],
        &[0xFF, 0xFB, 0x90, 0],
        &[1; 500],
        &sound(5),
    ]
    .concat();
    assert_eq!(found(&late).audio.bytes.start, 40_504);
}

#[test]
fn sizes_in_a_file_are_not_believed() {
    let started = Instant::now();
    let largest = [&b"ID3\x03\0\0\x7F\x7F\x7F\x7F"[..], &f3(b"TIT2", b"\0T")].concat();
    assert_eq!(found(&largest).tags.title, some("T"));
    let frame = [
        &b"ID3\x03\0\0\0\0\0\x20"[..],
        b"TIT2\xFF\xFF\xFF\xFF\0\0\0T",
    ]
    .concat();
    assert_eq!(found(&frame).tags, Tags::default());
    // 64 MB of zeros in a few KB.
    let bomb = {
        use std::io::Write as _;
        let mut out = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        out.write_all(&vec![0; 64 << 20]).unwrap();
        [&[0, 0, 0, 7][..], &out.finish().unwrap()].concat()
    };
    let bomb = tag(
        3,
        0,
        &[frame_with(b"TIT2", [0, 0x80], &bomb), f3(b"TALB", b"\0B")],
        0,
    );
    let tags = tags_of(bomb);
    assert_eq!((tags.title, tags.album), (None, some("B")));
    assert!(started.elapsed() < Duration::from_secs(20));
}

fn frame_with(id: &[u8; 4], flags: [u8; 2], body: &[u8]) -> Vec<u8> {
    frame(id, flags, body, plain_size)
}

#[test]
fn genres_are_read_as_people_do() {
    for (text, name) in [
        ("(17)", "Rock"),
        ("17", "Rock"),
        ("(17)Rock", "Rock"),
        ("(4)Eurodisco", "Disco/Eurodisco"),
        ("(RX)(CR)", "Remix/Cover"),
        ("((not a number)", "(not a number)"),
        ("(huh)", "(huh)"),
        ("(255)", "(255)"),
        ("ישראלי", "ישראלי"),
    ] {
        assert_eq!(genre::name(text), name);
    }
    assert_eq!(genre::name(&genre::text("(odd) one")), "(odd) one");
    assert_eq!(
        (genre::number("rock"), genre::number("Polka; Rock")),
        (17, 75)
    );
    assert_eq!(genre::from_number(191), Some("Psybient"));
}

/// Whatever is in a file: no panic, and a save leaves a file whose sound is as it was.
fn survives(file: &[u8], title: &str) {
    let before = found(file);
    let mp3 = Mp3::new(file);
    let end = Header::parse(file).map_or(0, |h| (h.length as usize).min(file.len()));
    let mut tags = before.tags.clone();
    tags.title = some(title);
    match write(&mp3.path, &tags) {
        Err(_) => assert_eq!(mp3.bytes(), file),
        Ok(written) => {
            let (rest, old) = (mp3.rest(), &file[end..]);
            assert_eq!(rest.len(), old.len());
            let sound = old.len().saturating_sub(128);
            assert_eq!(rest[..sound], old[..sound]);
            assert_eq!(mp3.tags(), written);
            let is_newer = tags.album_artists.len() > 1;
            assert_eq!(mp3.bytes().starts_with(b"ID3\x04"), is_newer);
            if !is_newer {
                // A slash in a name of 2.4 separates two in 2.3.
                let joined = text::names(&tags.artists.join("/"), true);
                assert_eq!(
                    written,
                    Tags {
                        artists: joined,
                        ..tags
                    }
                );
                mp3.frames();
            } else {
                assert_eq!(written.album_artists, tags.album_artists);
                assert_eq!(written.artists, tags.artists);
                assert_eq!((written.title, written.comment), (tags.title, tags.comment));
                assert_eq!(written.picture, tags.picture);
            }
        }
    }
    assert!(mp3.is_alone());
}

fn a_tag() -> impl Strategy<Value = Vec<u8>> {
    let id = prop::sample::select(vec![
        *b"TIT2", *b"TPE1", *b"TCON", *b"TDRC", *b"TDOR", *b"TIPL", *b"TMCL", *b"TXXX", *b"COMM",
        *b"USLT", *b"APIC", *b"CHAP", *b"CTOC", *b"SYLT", *b"GEOB", *b"COMR", *b"OWNE", *b"PRIV",
        *b"TT2\0", *b"PIC ", *b"TRCK", *b"TYER", *b"TPE2", *b"TPE2", *b"TPE2",
    ]);
    let body = prop::collection::vec(prop_oneof![4 => 0..4u8, 1 => any::<u8>()], 0..60);
    let one = (id, any::<[u8; 2]>(), any::<bool>(), body, any::<bool>());
    let one = one.prop_map(|(id, flags, has_flags, body, plain)| {
        let flags = if has_flags { flags } else { [0, 0] };
        frame(
            &id,
            flags,
            &body,
            if plain { plain_size } else { safe_size },
        )
    });
    let flags = prop::sample::select(vec![0u8, 0, 0, 0x80, 0x40, 0xC0, 0x10]);
    (2..5u8, flags, prop::collection::vec(one, 0..8), 0..200usize)
        .prop_map(|(version, flags, frames, padding)| tag(version, flags, &frames, padding))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn any_bytes_are_read(
        head in prop::sample::select(vec![&b""[..], b"ID3\x02\0", b"ID3\x03\0", b"ID3\x04\0"]),
        rest in prop::collection::vec(any::<u8>(), 0..600),
    ) {
        found(&[head, &rest].concat());
    }

    #[test]
    fn odd_tags_are_saved(tag in a_tag()) {
        survives(&[tag, sound(3)].concat(), "שיר");
    }

    #[test]
    fn a_good_file_with_some_bytes_changed(
        changes in prop::collection::vec((0..1200usize, any::<u8>()), 1..12),
        cut in 0..1500usize,
    ) {
        let mut file = [
            tag(4, 0, &[
                f4(b"TIT2", "\x03שיר".as_bytes()),
                f4(b"COMM", b"\x03eng\0hello"),
                f4(b"APIC", &[b"\0image/jpeg\0\x03\0", JPEG].concat()),
            ], 64),
            sound(3),
            old_tag(b"Old", b"c", 1, 17).to_vec(),
        ].concat();
        for (at, byte) in changes {
            let at = at % file.len();
            file[at] = byte;
        }
        file.truncate(file.len().saturating_sub(cut));
        survives(&file, "T");
    }
}
