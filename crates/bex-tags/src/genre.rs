//! Genres. ID3v1 knows them by number, and ID3v2 lets a text name such a number.

use crate::text;

/// The 80 of the ID3v1 standard, and those that Winamp added.
const NAMES: [&str; 192] = [
    "Blues",
    "Classic Rock",
    "Country",
    "Dance",
    "Disco",
    "Funk",
    "Grunge",
    "Hip-Hop",
    "Jazz",
    "Metal",
    "New Age",
    "Oldies",
    "Other",
    "Pop",
    "R&B",
    "Rap",
    "Reggae",
    "Rock",
    "Techno",
    "Industrial",
    "Alternative",
    "Ska",
    "Death Metal",
    "Pranks",
    "Soundtrack",
    "Euro-Techno",
    "Ambient",
    "Trip-Hop",
    "Vocal",
    "Jazz+Funk",
    "Fusion",
    "Trance",
    "Classical",
    "Instrumental",
    "Acid",
    "House",
    "Game",
    "Sound Clip",
    "Gospel",
    "Noise",
    "Alternative Rock",
    "Bass",
    "Soul",
    "Punk",
    "Space",
    "Meditative",
    "Instrumental Pop",
    "Instrumental Rock",
    "Ethnic",
    "Gothic",
    "Darkwave",
    "Techno-Industrial",
    "Electronic",
    "Pop-Folk",
    "Eurodance",
    "Dream",
    "Southern Rock",
    "Comedy",
    "Cult",
    "Gangsta Rap",
    "Top 40",
    "Christian Rap",
    "Pop/Funk",
    "Jungle",
    "Native American",
    "Cabaret",
    "New Wave",
    "Psychedelic",
    "Rave",
    "Showtunes",
    "Trailer",
    "Lo-Fi",
    "Tribal",
    "Acid Punk",
    "Acid Jazz",
    "Polka",
    "Retro",
    "Musical",
    "Rock & Roll",
    "Hard Rock",
    "Folk",
    "Folk/Rock",
    "National Folk",
    "Swing",
    "Fast-Fusion",
    "Bebop",
    "Latin",
    "Revival",
    "Celtic",
    "Bluegrass",
    "Avantgarde",
    "Gothic Rock",
    "Progressive Rock",
    "Psychedelic Rock",
    "Symphonic Rock",
    "Slow Rock",
    "Big Band",
    "Chorus",
    "Easy Listening",
    "Acoustic",
    "Humour",
    "Speech",
    "Chanson",
    "Opera",
    "Chamber Music",
    "Sonata",
    "Symphony",
    "Booty Bass",
    "Primus",
    "Porn Groove",
    "Satire",
    "Slow Jam",
    "Club",
    "Tango",
    "Samba",
    "Folklore",
    "Ballad",
    "Power Ballad",
    "Rhythmic Soul",
    "Freestyle",
    "Duet",
    "Punk Rock",
    "Drum Solo",
    "A Cappella",
    "Euro-House",
    "Dance Hall",
    "Goa",
    "Drum & Bass",
    "Club-House",
    "Hardcore",
    "Terror",
    "Indie",
    "BritPop",
    "Afro-Punk",
    "Polsk Punk",
    "Beat",
    "Christian Gangsta Rap",
    "Heavy Metal",
    "Black Metal",
    "Crossover",
    "Contemporary Christian",
    "Christian Rock",
    "Merengue",
    "Salsa",
    "Thrash Metal",
    "Anime",
    "JPop",
    "Synthpop",
    "Abstract",
    "Art Rock",
    "Baroque",
    "Bhangra",
    "Big Beat",
    "Breakbeat",
    "Chillout",
    "Downtempo",
    "Dub",
    "EBM",
    "Eclectic",
    "Electro",
    "Electroclash",
    "Emo",
    "Experimental",
    "Garage",
    "Global",
    "IDM",
    "Illbient",
    "Industro-Goth",
    "Jam Band",
    "Krautrock",
    "Leftfield",
    "Lounge",
    "Math Rock",
    "New Romantic",
    "Nu-Breakz",
    "Post-Punk",
    "Post-Rock",
    "Psytrance",
    "Shoegaze",
    "Space Rock",
    "Trop Rock",
    "World Music",
    "Neoclassical",
    "Audiobook",
    "Audio Theatre",
    "Neue Deutsche Welle",
    "Podcast",
    "Indie Rock",
    "G-Funk",
    "Dubstep",
    "Garage Rock",
    "Psybient",
];

fn numbered(number: &str) -> Option<&'static str> {
    match number {
        "RX" => Some("Remix"),
        "CR" => Some("Cover"),
        _ => from_number(number.parse().ok()?),
    }
}

/// The name of an ID3v1 genre.
pub fn from_number(number: u8) -> Option<&'static str> {
    NAMES.get(number as usize).copied()
}

/// The number for ID3v1, of the first genre that has one. 255 is "none".
pub fn number(name: &str) -> u8 {
    let find = |name: &str| {
        NAMES
            .iter()
            .position(|known| known.eq_ignore_ascii_case(name.trim()))
    };
    find(name)
        .or_else(|| name.split(['/', ';', ',']).find_map(find))
        .map_or(255, |number| number as u8)
}

/// The text of a genre frame as a person reads it: "(17)", "17" and "(17)Rock" are all "Rock".
pub fn name(text: &str) -> String {
    names(text).join("/")
}

/// The same, one by one. A "/" stays as it is.
pub fn names(text: &str) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    let mut add = |name| {
        if !names.contains(&name) {
            names.push(name);
        }
    };
    for value in text::values(text) {
        let mut rest = value;
        // Two in a row stand for one that is meant to be seen.
        while let Some(inner) = rest.strip_prefix('(')
            && let Some((number, after)) = inner.split_once(')')
            && let Some(name) = numbered(number)
        {
            add(name);
            rest = after;
        }
        if let Some(escaped) = rest.strip_prefix('(').filter(|rest| rest.starts_with('(')) {
            rest = escaped;
        }
        match numbered(rest) {
            Some(name) => add(name),
            None if rest.is_empty() => {}
            None => add(rest),
        }
    }
    names
}

/// The genres in a text of 2.3, for the values of 2.4. 2.3 has no rule for several names, and "/" is what is used; some
/// genres have one in their own name.
pub fn split(text: &str) -> Vec<String> {
    let is_known = |name: &&str| NAMES.iter().any(|known| known.eq_ignore_ascii_case(name));
    let names = names(text)
        .into_iter()
        .flat_map(|name| match is_known(&name) {
            true => vec![name],
            false => name.split('/').collect(),
        });
    text::distinct(names)
}

/// The text for a genre frame.
pub fn text(name: &str) -> String {
    match name.starts_with('(') {
        true => format!("({name}"),
        false => name.to_owned(),
    }
}
