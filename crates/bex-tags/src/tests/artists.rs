//! Several artists, and the tags of 2.4 that several album artists need.

use super::*;

/// The version of a file, and its frames with their flags as the file has them. Panics at a size that isn't right.
/// The id, the flags and the content of a frame.
type RawFrame = ([u8; 4], [u8; 2], Vec<u8>);

fn raw(mp3: &Mp3) -> (u8, Vec<RawFrame>) {
    let bytes = mp3.bytes();
    let (version, end) = (bytes[3], Header::parse(&bytes).unwrap().length as usize);
    assert_eq!((&bytes[..3], bytes[5]), (&b"ID3"[..], 0));
    let mut rest = &bytes[HEADER..end];
    let mut frames = Vec::new();
    while rest.first().is_some_and(|byte| *byte != 0) {
        let size: [u8; 4] = rest[4..8].try_into().unwrap();
        let size = match version {
            4 => {
                assert!(size.iter().all(|byte| *byte < 0x80), "{size:?}");
                size.iter().fold(0, |n, byte| n << 7 | *byte as usize)
            }
            _ => u32::from_be_bytes(size) as usize,
        };
        let id = rest[..4].try_into().unwrap();
        frames.push((id, [rest[8], rest[9]], rest[10..10 + size].to_vec()));
        rest = &rest[10 + size..];
    }
    assert!(rest.iter().all(|byte| *byte == 0));
    (version, frames)
}

fn bodies(mp3: &Mp3, id: &[u8; 4]) -> Vec<Vec<u8>> {
    let frames = raw(mp3).1.into_iter();
    frames.filter(|it| &it.0 == id).map(|it| it.2).collect()
}

fn version(mp3: &Mp3) -> u8 {
    raw(mp3).0
}

fn mp3(version: u8, frames: &[Vec<u8>]) -> Mp3 {
    Mp3::new(&[tag(version, 0, frames, 10), sound(4)].concat())
}

/// UTF-16 with a zero between two values, each with its own mark.
fn several(values: &[&str]) -> Vec<u8> {
    let values: Vec<_> = values.iter().map(|value| utf16(value)).collect();
    [&[1], &values.join(&[0, 0][..])[..]].concat()
}

#[test]
fn several_artists_are_joined_in_2_3() {
    let mp3 = Mp3::new(&sound(4));
    let written = mp3.change(|tags| {
        tags.artists = names(&[" Ann ", "", "Ben", "Ann", "  "]);
        tags.album_artists = names(&["Cara", "Cara", ""]);
    });
    assert_eq!(written.unwrap(), mp3.tags());
    assert_eq!(version(&mp3), 3);
    assert_eq!(mp3.frame(b"TPE1"), [b"\0Ann/Ben"]);
    assert_eq!(mp3.frame(b"TPE2"), [b"\0Cara"]);
    assert_eq!(mp3.tags().artists, names(&["Ann", "Ben"]));

    mp3.change(|tags| tags.artists = names(&["דנה", "Ben", "להקת הבדיקה"]))
        .unwrap();
    let hebrew = [&[1], &utf16("דנה/Ben/להקת הבדיקה")[..]].concat();
    assert_eq!(mp3.frame(b"TPE1"), [hebrew]);
    assert_eq!(mp3.tags().artists, names(&["דנה", "Ben", "להקת הבדיקה"]));

    mp3.change(|tags| tags.artists = names(&["", " "])).unwrap();
    assert!(mp3.frame(b"TPE1").is_empty());
    assert_eq!(mp3.rest(), sound(4));
}

#[test]
fn a_slash_in_a_name() {
    let mp3 = mp3(3, &[f3(b"TPE1", b"\0AC/DC"), f3(b"TPE2", b"\0AC/DC")]);
    let before = mp3.bytes();
    let tags = mp3.tags();
    assert_eq!(tags.artists, names(&["AC", "DC"]));
    assert_eq!(tags.album_artists, names(&["AC/DC"]));
    mp3.change(|_| {}).unwrap();
    assert_eq!(mp3.bytes(), before, "nothing was changed");
    mp3.change(|tags| tags.title = some("T")).unwrap();
    assert_eq!(mp3.frame(b"TPE1"), [b"\0AC/DC"]);
    // Somebody puts the two fields together. It is the same text, and the two are there again.
    let written = mp3.change(|tags| tags.artists = names(&["AC/DC"])).unwrap();
    assert_eq!(mp3.frame(b"TPE1"), [b"\0AC/DC"]);
    assert_eq!(written.artists, names(&["AC", "DC"]));
    // 2.4 can tell.
    let written = mp3.change(|tags| {
        tags.artists = names(&["AC/DC", "Ann"]);
        tags.album_artists = names(&["AC/DC", "Ben"]);
    });
    assert_eq!(written.unwrap().artists, names(&["AC/DC", "Ann"]));
    assert_eq!(bodies(&mp3, b"TPE1"), [b"\0AC/DC\0Ann"]);
    assert_eq!(bodies(&mp3, b"TPE2"), [b"\0AC/DC\0Ben"]);
}

#[test]
fn several_album_artists_make_it_2_4() {
    let mp3 = Mp3::new(&sound(4));
    let mut tags = everything();
    tags.artists = names(&["להקת הבדיקה", "Ann"]);
    tags.album_artists = names(&["Björk", "דנה"]);
    assert_eq!(write(&mp3.path, &tags).unwrap(), tags);
    assert_eq!(mp3.tags(), tags);
    assert_eq!(read(&mp3.path).unwrap().version, Some(Version::V2_4));
    let (version, frames) = raw(&mp3);
    assert_eq!(version, 4);
    assert_eq!(bodies(&mp3, b"TPE1"), [several(&["להקת הבדיקה", "Ann"])]);
    assert_eq!(bodies(&mp3, b"TPE2"), [several(&["Björk", "דנה"])]);
    assert_eq!(bodies(&mp3, b"TDRC"), [b"\x002004"]);
    assert_eq!(bodies(&mp3, b"TRCK"), [b"\x003/12"]);
    let mut ids: Vec<_> = frames.iter().map(|it| it.0).collect();
    assert!(!ids.contains(b"TYER"));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), frames.len(), "no frame twice");
    assert_eq!(mp3.rest(), sound(4));

    // Nothing to do, so nothing is written.
    let before = mp3.bytes();
    mp3.change(|_| {}).unwrap();
    assert_eq!(mp3.bytes(), before);

    mp3.change(|tags| tags.album_artists = names(&["Björk"]))
        .unwrap();
    assert_eq!(
        mp3.frame(b"TPE1"),
        [[&[1], &utf16("להקת הבדיקה/Ann")[..]].concat()]
    );
    assert_eq!(mp3.frame(b"TYER"), [b"\x002004"]);
    assert!(mp3.frame(b"TDRC").is_empty());
    assert_eq!(mp3.tags().artists, tags.artists);
    assert_eq!(mp3.rest(), sound(4));
    assert!(mp3.is_alone());
}

#[test]
fn zeros_and_repeated_frames_of_2_3_are_read() {
    // As Mp3tag writes it, with a zero at the end too.
    let mp3tag = |values: &[&str]| [&several(values)[..], &[0, 0]].concat();
    let file = mp3(
        3,
        &[
            f3(b"TPE1", &mp3tag(&["AC/DC", "בן לוי"])),
            f3(b"TPE2", &mp3tag(&["Björk", "להקה"])),
        ],
    );
    let tags = file.tags();
    assert_eq!(tags.artists, names(&["AC/DC", "בן לוי"]));
    assert_eq!(tags.album_artists, names(&["Björk", "להקה"]));
    // Nobody else reads two album artists in 2.3, so it becomes 2.4 although nothing was changed.
    assert_eq!(file.change(|_| {}).unwrap(), tags);
    assert_eq!(version(&file), 4);
    assert_eq!(bodies(&file, b"TPE1"), [several(&["AC/DC", "בן לוי"])]);
    assert_eq!(bodies(&file, b"TPE2"), [several(&["Björk", "להקה"])]);

    let twice = mp3(
        3,
        &[
            f3(b"TPE2", b"\0Ann"),
            f3(b"TIT2", b"\0T"),
            f3(b"TPE2", b"\0Ben/Co"),
            f3(b"TPE2", b"\0Ann"),
        ],
    );
    let wanted = names(&["Ann", "Ben/Co"]);
    assert_eq!(twice.tags().album_artists, wanted);
    twice.change(|_| {}).unwrap();
    assert_eq!(version(&twice), 4);
    assert_eq!(bodies(&twice, b"TPE2"), [b"\0Ann\0Ben/Co"]);
    assert_eq!(twice.tags().album_artists, wanted);

    // The same one twice is one.
    let same = mp3(3, &[f3(b"TPE2", b"\0Ann"), f3(b"TPE2", b"\0Ann")]);
    let before = same.bytes();
    same.change(|_| {}).unwrap();
    assert_eq!(same.bytes(), before);
    same.change(|tags| tags.title = some("T")).unwrap();
    assert_eq!(same.frame(b"TPE2"), [b"\0Ann"]);

    // 2.2 is read by the rules of 2.3.
    let old = [f2(b"TP1", b"\0Ann/Ben"), f2(b"TP2", b"\0Cy\0Di")];
    let old = tags_of(tag(2, 0, &old, 9));
    assert_eq!(old.artists, names(&["Ann", "Ben"]));
    assert_eq!(old.album_artists, names(&["Cy", "Di"]));
}

#[test]
fn no_text_is_written_twice() {
    let frames = [
        f3(b"TIT2", b"\0"),
        f3(b"TIT2", b"\0One"),
        f3(b"TIT2", b"\0Two"),
        f3(b"TPE1", b"\0Ann"),
        f3(b"TPE1", b"\0Ben/Ann"),
        f3(b"TCOM", b"\0Cy"),
        f3(b"TCOM", b"\0Di"),
        f3(b"TCON", b"\0(17)"),
        f3(b"TCON", b"\0Polka"),
        f3(b"TXXX", b"\0a\x001"),
        f3(b"TXXX", b"\0b\x002"),
    ];
    let file = mp3(3, &frames);
    let tags = file.tags();
    assert_eq!(tags.artists, names(&["Ann", "Ben"]));
    assert_eq!(
        (&tags.composer, &tags.genre),
        (&some("Cy/Di"), &some("Rock/Polka"))
    );
    let written = file.change(|tags| tags.album = some("B")).unwrap();
    assert_eq!(
        written,
        Tags {
            album: some("B"),
            ..tags
        }
    );
    assert_eq!(file.frame(b"TIT2"), [b"\0One"]);
    assert_eq!(file.frame(b"TPE1"), [b"\0Ann/Ben"]);
    assert_eq!(file.frame(b"TCOM"), [b"\0Cy/Di"]);
    assert_eq!(file.frame(b"TCON"), [b"\0Rock/Polka"]);
    assert_eq!(file.frame(b"TXXX").len(), 2);
}

#[test]
fn the_older_version_becomes_the_newer_one() {
    let long = [&b"owner\0"[..], &[7; 300]].concat();
    let chapter = b"c1\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0";
    let inside = [f3(b"TIT2", &[b'a'; 200]), f3(b"TYER", b"\x001999")].concat();
    let packed = {
        use std::io::Write as _;
        let mut out = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        out.write_all(b"\0Packed").unwrap();
        out.finish().unwrap()
    };
    let compressed = [&[0, 0, 0, 7, 9][..], &packed].concat();
    let secret = [&[0, 0, 1, 0, 5, 9][..], b"secret"].concat();
    let frames = [
        f3(b"TYER", b"\x002004"),
        f3(b"TDAT", b"\x003112"),
        f3(b"TIME", b"\x002359"),
        f3(b"TORY", b"\x001987"),
        f3(b"IPLS", b"\0producer\0Ann\0"),
        f3(b"TCOM", b"\0Cy/Di"),
        f3(b"TCON", b"\0(17)(18)Folk/Rock"),
        f3(b"TIT3", b"\0this/that"),
        f3(b"TRDA", b"\0June"),
        f3(b"RVAD", b"\0\x10\0\0"),
        f3(b"PRIV", &long),
        f3(b"CHAP", &[&chapter[..], &inside].concat()),
        frame(b"TALB", [0x80, 0xA0], &compressed, plain_size),
        frame(b"TENC", [0x20, 0xE0], &secret, plain_size),
        f3(b"XYZ1", b"nobody knows"),
    ];
    let file = mp3(3, &frames);
    let old = file.tags();
    let written = file.change(|tags| tags.album_artists = names(&["A", "B"]));
    let genre = some("Rock/Techno/Folk/Rock");
    assert_eq!(old.genre, genre);
    assert_eq!(
        written.unwrap(),
        Tags {
            album_artists: names(&["A", "B"]),
            ..old
        }
    );
    let is = |id, body: &[u8]| assert_eq!(bodies(&file, id), [body], "{id:?}");
    is(b"TDRC", b"\x002004-12-31T23:59");
    is(b"TDOR", b"\x001987");
    is(b"TIPL", b"\0producer\0Ann\0");
    is(b"TCOM", b"\0Cy\0Di");
    is(b"TCON", b"\0Rock\0Techno\0Folk/Rock");
    is(b"TIT3", b"\0this/that");
    is(b"PRIV", &long);
    is(b"XYZ1", b"nobody knows");
    let inside = [f4(b"TIT2", &[b'a'; 200]), f4(b"TDRC", b"\x001999")].concat();
    is(b"CHAP", &[&chapter[..], &inside].concat());
    let flags = |id: &[u8; 4]| raw(&file).1.into_iter().find(|it| &it.0 == id).unwrap();
    assert_eq!(
        flags(b"TALB"),
        (*b"TALB", [0x40, 0x40], b"\x09\0Packed".to_vec())
    );
    // The group first, then the encryption, then the length with seven bits a byte.
    let secret = [&[9, 5, 0, 0, 2, 0][..], b"secret"].concat();
    assert_eq!(flags(b"TENC"), (*b"TENC", [0x10, 0x4D], secret));
    assert_eq!(raw(&file).1.len(), 12, "the rest is gone");

    file.change(|tags| tags.album_artists.clear()).unwrap();
    assert_eq!(file.frame(b"TYER"), [b"\x002004"]);
    assert_eq!(file.frame(b"TDAT"), [b"\x003112"]);
    assert_eq!(file.frame(b"TIME"), [b"\x002359"]);
    assert_eq!(file.frame(b"TCOM"), [b"\0Cy/Di"]);
    assert_eq!(file.frame(b"IPLS"), [b"\0producer\0Ann\0"]);
}

#[test]
fn what_is_not_edited_in_2_4_keeps_its_bytes() {
    let frames = [
        f4(b"TIT2", "\x03שיר".as_bytes()),
        f4(b"TPE2", b"\x03Ann\0Ben\0"),
        f4(b"TPE1", b"\x03AC/DC"),
        f4(b"TDRC", b"\x032004-12-31T23:59:01"),
        f4(b"TDOR", b"\x031987-01"),
        f4(b"TIPL", b"\x03producer\0Ann\0"),
        f4(b"TMCL", "\x03guitar\0בן".as_bytes()),
        f4(b"TMOO", b"\x03sad"),
        f4(b"RVA2", b"x\0\x01\0\0\0"),
        f4(b"COMM", "\x03eng\0שלום".as_bytes()),
        frame(b"TIT3", [0, 0x04], b"\x01secret", safe_size),
        frame(b"PRIV", [0x40, 0x41], b"\x09\0\0\0\x03o\0d", safe_size),
        f4(b"APIC", &[b"\x03image/jpeg\0\x03\0", JPEG].concat()),
        f4(b"XYZ1", &[5; 200]),
    ];
    let file = mp3(4, &frames);
    let before = file.bytes();
    assert_eq!(file.tags().artists, names(&["AC/DC"]), "no rule of 2.3");
    file.change(|_| {}).unwrap();
    assert_eq!(file.bytes(), before);
    let (_, old) = raw(&file);
    file.change(|tags| tags.title = some("New")).unwrap();
    let (version, new) = raw(&file);
    assert_eq!((version, &new[0].2[..]), (4, &b"\0New"[..]));
    assert_eq!(new[1..], old[1..]);
    // The year is one frame with the day there, and that goes with it.
    file.change(|tags| tags.year = some("1990")).unwrap();
    assert_eq!(bodies(&file, b"TDRC"), [b"\x001990"]);

    // Unsynchronised, and with the sizes of iTunes: both are written plainly.
    let picture = [b"\0image/jpeg\0\x03\0", JPEG].concat();
    let apart: Vec<u8> = picture
        .iter()
        .flat_map(|b| if *b == 0xFF { vec![0xFF, 0] } else { vec![*b] })
        .collect();
    let length = [&safe_size(picture.len())[..], &apart].concat();
    let frames = [
        f4(b"TPE2", b"\x03Ann\0Ben"),
        frame(b"APIC", [0, 3], &length, safe_size),
    ];
    let file = Mp3::new(&[tag(4, 0x80, &frames, 0), sound(4)].concat());
    file.change(|_| {}).unwrap();
    let (_, frames) = raw(&file);
    let picture = [&safe_size(picture.len())[..], &picture].concat();
    assert_eq!(frames[1], (*b"APIC", [0, 1], picture));
    assert_eq!(file.tags().picture, Picture::new(JPEG));
    let itunes = [
        frame(b"TPE2", [0, 0], b"\x03Ann\0Ben", plain_size),
        frame(b"PRIV", [0, 0], &[1; 300], plain_size),
        frame(b"TALB", [0, 0], b"\0B", plain_size),
    ];
    let file = mp3(4, &itunes);
    file.change(|tags| tags.title = some("T")).unwrap();
    assert_eq!(bodies(&file, b"PRIV"), [[1; 300]]);
}

#[test]
fn a_comment_of_no_language_gets_one_when_it_is_edited() {
    let frames = [f3(b"COMM", b"\0und\0old"), f3(b"COMM", b"\0heb\0other")];
    let file = mp3(3, &frames);
    file.change(|tags| tags.title = some("T")).unwrap();
    assert_eq!(file.frame(b"COMM")[0], b"\0und\0old");
    file.change(|tags| tags.comment = some("new")).unwrap();
    assert_eq!(file.frame(b"COMM"), [&b"\0eng\0new"[..], b"\0heb\0other"]);
}

#[test]
fn the_old_tag_at_the_end_has_all_artists() {
    let file = [sound(4), old_tag(b"Old", b"", 0, 255).to_vec()].concat();
    let mp3 = Mp3::new(&file);
    mp3.change(|tags| {
        tags.artists = names(&["Ann", "Ben"]);
        tags.album_artists = names(&["A", "B"]);
    })
    .unwrap();
    assert_eq!(version(&mp3), 4);
    let rest = mp3.rest();
    assert_eq!(&rest[rest.len() - 128 + 33..][..8], b"Ann/Ben\0");
    assert_eq!(rest[..sound(4).len()], sound(4));
}

#[test]
fn names_that_are_there_twice_or_have_two_lines() {
    let file = mp3(4, &[f4(b"TPE2", b"\x03Ann\0Ann")]);
    assert_eq!(file.tags().album_artists, names(&["Ann"]));
    file.change(|_| {}).unwrap();
    assert_eq!(file.frame(b"TPE2"), [b"\0Ann"]);
    // Nobody has touched them, so they stay as they are.
    let file = mp3(4, &[f4(b"TPE2", b"\x03An\nn\0Ben")]);
    let old = raw(&file).1;
    file.change(|tags| tags.title = some("T")).unwrap();
    assert!(raw(&file).1.contains(&old[0]));
}
