//! The file that says which version is the newest. docs/updates.md describes it for whoever writes one.
//!
//! **This format is for ever**: a Bex that was left alone for years has to understand what is published by then. So
//! what this reads may never be taken away or mean something else. New things go into new fields and new lines, which
//! older ones skip; what they couldn't understand at all needs a file with another name.
//!
//! ```text
//! bex-update 1
//! <the signature: r and s of ECDSA P-256, 64 bytes, in base64>
//! {"version":"0.1.8","exes":{"x64":{"file":"bex-0.1.8-x64.exe","size":44368384,"sha256":"…"},"arm64":{…}}}
//! ```
//!
//! What is signed is the first line, one `\n`, and the third line. So neither the line ends nor whatever comes behind
//! the third line matter: a server or a tool may have changed them.

use std::{collections::HashMap, fmt, str::FromStr};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::Deserialize;

use crate::signature;

/// Its name on the server. `.txt`, because that is what every web server hands out without being told what it is.
pub const FILE: &str = "bex-update.txt";
const FIRST_LINE: &str = "bex-update 1";
/// No `bex.exe` will be larger, and a mistake in the file must not fill a disk.
const LARGEST_EXE: u64 = 1 << 30;

/// Three numbers. Compared one after the other: 0.1.10 is newer than 0.1.9.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// The version of this build.
    pub fn of_this_bex() -> Self {
        crate::version().parse().unwrap_or(Self([0; 3]))
    }
}

impl FromStr for Version {
    type Err = Refusal;

    fn from_str(text: &str) -> Result<Self, Refusal> {
        let number = |part: &str| {
            let is_plain =
                part.bytes().all(|b| b.is_ascii_digit()) && (part == "0" || !part.starts_with('0'));
            part.parse().ok().filter(|_| is_plain)
        };
        let mut parts = text.split('.').map(number);
        match [parts.next(), parts.next(), parts.next(), parts.next()] {
            [Some(Some(a)), Some(Some(b)), Some(Some(c)), None] => Ok(Self([a, b, c])),
            _ => Err(Refusal(format!("{text:?} is no version"))),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// Why the file isn't taken.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal(pub String);

fn refuse<T>(why: &str) -> Result<T, Refusal> {
    Err(Refusal(why.into()))
}

/// What the server has.
#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    /// The one for this kind of processor, if there is one.
    pub exe: Option<NewExe>,
}

/// A `bex.exe` on the server.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NewExe {
    /// Its name, beside this file. No path and no address.
    pub file: String,
    pub size: u64,
    /// In small letters.
    pub sha256: String,
}

impl NewExe {
    fn is_sound(&self) -> bool {
        let is_name = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
        let is_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        (1..=100).contains(&self.file.len())
            && !self.file.starts_with('.')
            && self.file.bytes().all(is_name)
            && (1..=LARGEST_EXE).contains(&self.size)
            && self.sha256.len() == 64
            && self.sha256.bytes().all(is_hex)
    }
}

/// Fields that aren't known are skipped.
#[derive(Deserialize)]
struct Written {
    version: String,
    /// By the kind of processor. A value stays unread until it is the one that is wanted: a later one may look different.
    #[serde(default)]
    exes: HashMap<String, serde_json::Value>,
}

/// Reads the file. Nothing in it is looked at before the signature is found to be right.
pub fn read(text: &[u8], key: &str, architecture: &str) -> Result<Offer, Refusal> {
    let Ok(text) = std::str::from_utf8(text) else {
        return refuse("it is no text");
    };
    let mut lines = text
        .trim_start_matches('\u{FEFF}')
        .lines()
        .map(str::trim_end);
    let (Some(first), Some(signed), Some(content)) = (lines.next(), lines.next(), lines.next())
    else {
        return refuse("it has fewer than three lines");
    };
    if first != FIRST_LINE {
        return refuse("it doesn't begin with \"bex-update 1\"");
    }
    let bytes =
        |text: &str| -> Option<[u8; 64]> { BASE64_STANDARD.decode(text).ok()?.try_into().ok() };
    let (Some(signed), Some(key)) = (bytes(signed), bytes(key)) else {
        return refuse("the signature has the wrong length");
    };
    if !signature::is_right(&key, format!("{first}\n{content}").as_bytes(), &signed) {
        return refuse("the signature is wrong");
    }
    let written: Written = serde_json::from_str(content)
        .map_err(|error| Refusal(format!("it is signed and can't be read: {error}")))?;
    let version = written.version.parse()?;
    let exe = match written.exes.get(architecture) {
        None => None,
        Some(value) => match NewExe::deserialize(value) {
            Ok(exe) if exe.is_sound() => Some(exe),
            _ => return refuse("the entry for this processor makes no sense"),
        },
    };
    Ok(Offer { version, exe })
}
