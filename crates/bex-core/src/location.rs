//! Where a tab is, what the address bar says and what the history remembers.

use std::{fmt, sync::Arc};

use crate::{
    entry::Kind,
    name::{Name, NameRef},
    path::LocalPath,
    wtf8,
};

/// Identifies a saved S3 connection. Made when the connection is saved, never changes, and says nothing to a person.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ConnId(Arc<str>);

impl ConnId {
    /// An id from the list of saved connections.
    pub fn new(id: &str) -> Self {
        Self(id.into())
    }

    /// "Not known yet": what [`Location::parse`] gives, because address-bar text does not name a connection.
    pub fn unresolved() -> Self {
        Self::new("")
    }

    /// Whether a connection still has to be chosen for the bucket.
    pub fn is_unresolved(&self) -> bool {
        self.0.is_empty()
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where a tab is, or where an item is. Cheap to clone.
///
/// Parses from and prints to address-bar text: `C:\Users\me`, `\\server\share\x`, `s3://bucket/prefix/`,
/// `C:\a.zip\inner\dir`, `Home`, `This PC`. That text is for people. To store a location use
/// [`to_key`](Self::to_key), which keeps the S3 connection and odd names as well.
///
/// Which backend serves a location is the business of [`Backends`](crate::backend::Backends). UI code asks what a
/// place can do ([`Caps`](crate::backend::Caps)) and does not match on this type to find out.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Location {
    /// The start page.
    Home,
    /// The list of drives.
    ThisPc,
    /// A path on a disk or a share.
    Local(LocalPath),
    /// Something in S3 or a server that speaks its protocol.
    S3 {
        /// The saved connection to use.
        conn: ConnId,
        /// The bucket. Empty: the list of the connection's buckets.
        bucket: Arc<str>,
        /// The object's key, or a folder's prefix, which ends in `/`. Empty: the top of the bucket.
        key: Arc<str>,
    },
    /// A folder or a file inside an archive.
    Archive {
        /// The archive file. Can be inside another archive.
        file: Arc<Location>,
        /// The path inside, with `/` between the parts and none at either end. Empty: the top of the archive.
        inner: Arc<str>,
    },
}

/// The kinds of location, one per backend.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Scheme {
    /// Home and This PC. Pages that Bex draws, not folders.
    Page,
    /// Disks and shares.
    Local,
    /// S3.
    S3,
    /// Inside an archive.
    Archive,
}

/// Why text is not a location.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseError {
    /// There is nothing but spaces.
    Empty,
    /// Not an absolute place. It may still be a relative path, a command or a web address: see ux-spec.md section 5.
    NotAPlace,
}

/// One step of the breadcrumb.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Crumb {
    /// What to show. For a drive this is `C:`; the UI replaces it with "Local Disk (C:)" when it knows the label.
    pub label: String,
    /// Where a click goes.
    pub location: Location,
}

impl Location {
    /// Reads what a person typed or pasted into the address bar.
    ///
    /// - Spaces and quotes around the text are ignored. `Home` and `This PC` work in any case.
    /// - Paths follow [`LocalPath::parse`]. Relative paths, `~`, `%VAR%` and commands are [`ParseError::NotAPlace`]:
    ///   they need to know the current folder and the environment. See [`LocalPath::resolve`].
    /// - `s3://bucket/key` gives [`ConnId::unresolved`]. The caller picks the saved connection for the bucket and sets
    ///   it with [`with_conn`](Self::with_conn).
    /// - **Text can't tell an archive from a folder that is named like one.** `C:\a.zip\docs` is read as "docs inside
    ///   the archive a.zip", which is nearly always right. When that isn't found, try
    ///   [`without_archives`](Self::without_archives). `C:\a.zip` alone is the file; `C:\a.zip\` is its inside.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let text = text.trim();
        let text = text
            .strip_prefix('"')
            .map_or(text, |t| t.strip_suffix('"').unwrap_or(t));
        if text.trim().is_empty() {
            return Err(ParseError::Empty);
        }
        if text.eq_ignore_ascii_case("home") {
            return Ok(Self::Home);
        }
        if text.eq_ignore_ascii_case("this pc") {
            return Ok(Self::ThisPc);
        }
        if text
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("s3://"))
        {
            return Self::parse_s3(&text[5..]).ok_or(ParseError::NotAPlace);
        }
        let path = LocalPath::parse(text).ok_or(ParseError::NotAPlace)?;
        let inside = text.ends_with('\\') || text.ends_with('/');
        Ok(Self::find_archives(path, inside))
    }

    fn parse_s3(rest: &str) -> Option<Self> {
        let (bucket, key) = rest.split_once('/').unwrap_or((rest, ""));
        let odd = |c: char| c.is_whitespace() || c.is_control() || c == '\\';
        if bucket.contains(odd) || (bucket.is_empty() && !key.is_empty()) {
            return None;
        }
        let s3 = |key: &str| Self::S3 {
            conn: ConnId::unresolved(),
            bucket: bucket.into(),
            key: key.into(),
        };
        // Everything up to the first part named like an archive is the object, the rest is inside it.
        let mut from = 0;
        while let Some(end) = key[from..].find('/').map(|p| from + p) {
            if NameRef::new(&key[from..end]).is_archive() {
                return Some(Self::nest(s3(&key[..end]), key[end + 1..].split('/')));
            }
            from = end + 1;
        }
        Some(s3(key))
    }

    /// Splits a path at each part that is named like an archive and has something after it.
    fn find_archives(path: LocalPath, inside: bool) -> Self {
        let count = path.components().count();
        let mut file = path.root();
        for (at, name) in path.components().enumerate() {
            let Some(next) = file.join(name) else { break };
            file = next;
            if name.is_archive() && (at + 1 < count || inside) {
                let rest: Option<Vec<&str>> = path
                    .components()
                    .skip(at + 1)
                    .map(NameRef::to_str)
                    .collect();
                // A name that isn't text can't be inside an archive, so this must be a folder.
                let Some(rest) = rest else { break };
                return Self::nest(Self::Local(file), rest.into_iter());
            }
        }
        Self::Local(path)
    }

    /// The place `parts` below the top of an archive, opening archives inside it on the way.
    fn nest<'a>(file: Self, parts: impl Iterator<Item = &'a str>) -> Self {
        let parts: Vec<&str> = parts.filter(|p| !p.is_empty()).collect();
        let last = parts.len().saturating_sub(1);
        let split = parts
            .iter()
            .enumerate()
            .position(|(at, p)| at < last && NameRef::new(p).is_archive());
        let (here, below) = parts.split_at(split.map_or(parts.len(), |at| at + 1));
        let place = Self::Archive {
            file: Arc::new(file),
            inner: here.join("/").into(),
        };
        if below.is_empty() {
            place
        } else {
            Self::nest(place, below.iter().copied())
        }
    }

    /// The same place with archives read as ordinary folders. For when a folder is named `backup.zip`.
    pub fn without_archives(&self) -> Location {
        let Self::Archive { file, inner } = self else {
            return self.clone();
        };
        let mut place = file.without_archives();
        if let Self::S3 { conn, bucket, key } = &place {
            let slash = if inner.is_empty() { "" } else { "/" };
            return Self::S3 {
                conn: conn.clone(),
                bucket: bucket.clone(),
                key: format!("{key}/{inner}{slash}").into(),
            };
        }
        for part in inner.split('/').filter(|p| !p.is_empty()) {
            place = place
                .child(NameRef::new(part), Kind::Folder)
                .unwrap_or(place);
        }
        place
    }

    /// Which backend serves it.
    pub fn scheme(&self) -> Scheme {
        match self {
            Self::Home | Self::ThisPc => Scheme::Page,
            Self::Local(_) => Scheme::Local,
            Self::S3 { .. } => Scheme::S3,
            Self::Archive { .. } => Scheme::Archive,
        }
    }

    /// The path, for places that have one. Archives and S3 don't.
    pub fn local(&self) -> Option<&LocalPath> {
        match self {
            Self::Local(path) => Some(path),
            _ => None,
        }
    }

    /// The same S3 place through a certain connection, also below archives. Other places are returned unchanged.
    pub fn with_conn(&self, conn: &ConnId) -> Location {
        match self {
            Self::S3 { bucket, key, .. } => Self::S3 {
                conn: conn.clone(),
                bucket: bucket.clone(),
                key: key.clone(),
            },
            Self::Archive { file, inner } => Self::Archive {
                file: Arc::new(file.with_conn(conn)),
                inner: inner.clone(),
            },
            _ => self.clone(),
        }
    }

    /// Where "Up" goes. `None` at Home.
    ///
    /// Above a drive is This PC, above that Home. Above the top of an archive is the folder the archive is in. Above a
    /// bucket is the list of buckets, and above that Home. A saved connection can start at a bucket or a prefix: at
    /// that point the UI sends the person to Home instead.
    pub fn parent(&self) -> Option<Location> {
        match self {
            Self::Home => None,
            Self::ThisPc => Some(Self::Home),
            Self::Local(path) => Some(path.parent().map_or(Self::ThisPc, Self::Local)),
            Self::S3 { conn, bucket, key } => {
                let s3 = |bucket: &Arc<str>, key: &str| Self::S3 {
                    conn: conn.clone(),
                    bucket: bucket.clone(),
                    key: key.into(),
                };
                if bucket.is_empty() {
                    return Some(Self::Home);
                }
                if key.is_empty() {
                    return Some(s3(&"".into(), ""));
                }
                let folder = key.strip_suffix('/').unwrap_or(key);
                Some(s3(
                    bucket,
                    folder.rfind('/').map_or("", |at| &key[..at + 1]),
                ))
            }
            Self::Archive { file, inner } => {
                if inner.is_empty() {
                    return file.parent();
                }
                let up = inner.rfind('/').map_or("", |at| &inner[..at]);
                Some(Self::Archive {
                    file: file.clone(),
                    inner: up.into(),
                })
            }
        }
    }

    /// The place of an item in this folder.
    ///
    /// The kind matters for S3, where a folder's key ends in `/` and an object and a folder can have the same name.
    /// `None` when there is no such place: on the pages, for names that would lead out of the folder, and for names
    /// that aren't text in S3 and archives.
    pub fn child<'a>(&self, name: impl Into<NameRef<'a>>, kind: Kind) -> Option<Location> {
        let name = name.into();
        match self {
            Self::Home | Self::ThisPc => None,
            Self::Local(path) => path.join(name).map(Self::Local),
            Self::S3 { conn, bucket, key } => {
                let name = name.to_str().filter(|n| !n.is_empty())?;
                let place = |bucket: Arc<str>, key: String| Self::S3 {
                    conn: conn.clone(),
                    bucket,
                    key: key.into(),
                };
                if bucket.is_empty() {
                    return Some(place(name.into(), String::new()));
                }
                let below = if key.is_empty() || key.ends_with('/') {
                    ""
                } else {
                    "/"
                };
                let end = if kind.is_container() { "/" } else { "" };
                Some(place(bucket.clone(), format!("{key}{below}{name}{end}")))
            }
            Self::Archive { file, inner } => {
                let name = name
                    .to_str()
                    .filter(|n| !matches!(*n, "" | "." | "..") && !n.contains('/'))?;
                let inner = if inner.is_empty() {
                    name.into()
                } else {
                    format!("{inner}/{name}").into()
                };
                Some(Self::Archive {
                    file: file.clone(),
                    inner,
                })
            }
        }
    }

    /// The inside of the archive file at this location.
    pub fn enter_archive(&self) -> Location {
        Self::Archive {
            file: Arc::new(self.clone()),
            inner: "".into(),
        }
    }

    /// The last part, for finding the item in its parent's listing. `None` for the pages, drives, servers and the
    /// bucket list.
    pub fn file_name(&self) -> Option<Name> {
        match self {
            Self::Home | Self::ThisPc => None,
            Self::Local(path) => path
                .file_name()
                .map(NameRef::to_name)
                .or_else(|| path.share().map(NameRef::to_name)),
            Self::S3 { bucket, key, .. } => {
                let key = key.strip_suffix('/').unwrap_or(key);
                let name = if key.is_empty() {
                    bucket
                } else {
                    key.rsplit('/').next().unwrap_or(key)
                };
                (!name.is_empty()).then(|| Name::from(name))
            }
            Self::Archive { file, inner } => {
                if inner.is_empty() {
                    file.file_name()
                } else {
                    inner.rsplit('/').next().map(Name::from)
                }
            }
        }
    }

    /// Short text for a tab: the last part, or `C:`, `Home`, `This PC`.
    pub fn title(&self) -> String {
        match self {
            Self::Home => "Home".into(),
            Self::ThisPc => "This PC".into(),
            Self::Local(path) => path.name_or_root().display().into_owned(),
            Self::S3 { .. } | Self::Archive { .. } => self
                .file_name()
                .map_or_else(|| "S3".into(), |n| n.display().into_owned()),
        }
    }

    /// The steps from the top down to here, this place included. Paths on disks start at This PC.
    pub fn breadcrumbs(&self) -> Vec<Crumb> {
        let mut crumbs = Vec::new();
        let mut at = Some(self.clone());
        while let Some(location) = at {
            at = match &location {
                // Home is not above anything: Explorer's breadcrumb starts at This PC, and S3's at the bucket list.
                Self::ThisPc => None,
                Self::S3 { bucket, .. } if bucket.is_empty() => None,
                // The archive file is the step above its content, and leads to its top. The two are one step.
                Self::Archive { file, inner } if inner.is_empty() => file.parent(),
                _ => location.parent(),
            };
            crumbs.push(Crumb {
                label: location.title(),
                location,
            });
        }
        crumbs.reverse();
        crumbs
    }

    /// Whether Windows would call both the same place: paths ignore case, keys and names in archives don't.
    pub fn is_same(&self, other: &Location) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => a.is_same(b),
            (Self::Archive { file: a, inner: x }, Self::Archive { file: b, inner: y }) => {
                a.is_same(b) && x == y
            }
            _ => self == other,
        }
    }

    /// Text that brings back exactly this location with [`from_key`](Self::from_key). For files and map keys.
    ///
    /// Unlike the address-bar text it keeps the S3 connection, archives and unpaired surrogates. It stays readable:
    /// `local:C:\Users\me`, `s3:work/backups-prod/nightly/`.
    pub fn to_key(&self) -> String {
        match self {
            Self::Home => "home".into(),
            Self::ThisPc => "this-pc".into(),
            Self::Local(path) => format!("local:{}", escape(path.as_bytes(), "")),
            Self::S3 { conn, bucket, key } => {
                format!(
                    "s3:{}/{}/{}",
                    escape(conn.0.as_bytes(), "/"),
                    escape(bucket.as_bytes(), "/"),
                    escape(key.as_bytes(), "")
                )
            }
            Self::Archive { file, inner } => {
                format!(
                    "archive:{}|{}",
                    escape(file.to_key().as_bytes(), "|"),
                    escape(inner.as_bytes(), "|")
                )
            }
        }
    }

    /// Reads [`to_key`](Self::to_key). `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        let text = |t: &str| String::from_utf8(unescape(t)?).ok();
        match key.split_once(':') {
            None => match key {
                "home" => Some(Self::Home),
                "this-pc" => Some(Self::ThisPc),
                _ => None,
            },
            Some(("local", path)) => LocalPath::from_wtf8(&unescape(path)?).map(Self::Local),
            Some(("s3", rest)) => {
                let mut parts = rest.splitn(3, '/');
                let (conn, bucket, key) = (parts.next()?, parts.next()?, parts.next()?);
                Some(Self::S3 {
                    conn: ConnId::new(&text(conn)?),
                    bucket: text(bucket)?.into(),
                    key: text(key)?.into(),
                })
            }
            Some(("archive", rest)) => {
                let (file, inner) = rest.split_once('|')?;
                let file = Arc::new(Self::from_key(&text(file)?)?);
                Some(Self::Archive {
                    file,
                    inner: text(inner)?.into(),
                })
            }
            _ => None,
        }
    }

    /// A key that is the same for every spelling of a place, for settings remembered per folder. Not reversible.
    pub fn folder_key(&self) -> String {
        match self {
            Self::Local(path) => format!("local:{}", escape(&wtf8::folded(path.as_bytes()), "")),
            _ => self.to_key(),
        }
    }
}

/// Percent-encodes `%`, control characters, bytes that aren't UTF-8 and the characters in `also`.
fn escape(bytes: &[u8], also: &str) -> String {
    let mut out = String::with_capacity(bytes.len());
    let hex = |unit: u16| {
        char::from_digit(unit as u32 & 0xF, 16)
            .unwrap_or('0')
            .to_ascii_uppercase()
    };
    let push =
        |byte: u8, out: &mut String| out.extend(['%', hex(byte as u16 >> 4), hex(byte as u16)]);
    let mut at = 0;
    for (text, unit) in wtf8::chunks(bytes) {
        for c in text.chars() {
            if c == '%' || (c as u32) < 0x20 || also.contains(c) {
                push(c as u8, &mut out)
            } else {
                out.push(c)
            }
        }
        at += text.len();
        if unit.is_some() {
            bytes[at..at + 3].iter().for_each(|&b| push(b, &mut out));
            at += 3;
        }
    }
    out
}

fn unescape(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    let digit = |b: Option<u8>| (b? as char).to_digit(16);
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            (digit(bytes.next())? << 4 | digit(bytes.next())?) as u8
        } else {
            b
        });
    }
    Some(out)
}

impl From<LocalPath> for Location {
    fn from(path: LocalPath) -> Self {
        Self::Local(path)
    }
}

/// Address-bar text. [`Location::parse`] reads it back, except for the S3 connection and unpaired surrogates.
impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Home => f.write_str("Home"),
            Self::ThisPc => f.write_str("This PC"),
            Self::Local(path) => path.fmt(f),
            Self::S3 { bucket, key, .. } if bucket.is_empty() => write!(f, "s3://{key}"),
            Self::S3 { bucket, key, .. } => write!(f, "s3://{bucket}/{key}"),
            Self::Archive { file, inner } => {
                let mut outer = &**file;
                while let Self::Archive { file, .. } = outer {
                    outer = file;
                }
                let posix = outer
                    .local()
                    .is_some_and(|p| p.as_bytes().starts_with(b"/"));
                let separator = if posix || matches!(outer, Self::S3 { .. }) {
                    '/'
                } else {
                    '\\'
                };
                // The separator at the end says "the inside of it", and protects a space from being trimmed.
                // An archive in an archive already has it.
                let file = file.to_string();
                f.write_str(&file)?;
                if !file.ends_with(separator) {
                    fmt::Write::write_char(f, separator)?;
                }
                inner.chars().try_for_each(|c| {
                    fmt::Write::write_char(f, if c == '/' { separator } else { c })
                })?;
                let end = inner.ends_with(' ')
                    || inner
                        .rsplit('/')
                        .next()
                        .is_some_and(|n| NameRef::new(n).is_archive());
                if end {
                    fmt::Write::write_char(f, separator)
                } else {
                    Ok(())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn at(text: &str) -> Location {
        Location::parse(text).unwrap_or_else(|e| panic!("{text}: {e:?}"))
    }

    fn s3(bucket: &str, key: &str) -> Location {
        Location::S3 {
            conn: ConnId::unresolved(),
            bucket: bucket.into(),
            key: key.into(),
        }
    }

    fn inside(file: Location, inner: &str) -> Location {
        Location::Archive {
            file: Arc::new(file),
            inner: inner.into(),
        }
    }

    #[test]
    fn reads_address_text() {
        assert_eq!(at("C:"), at(r"C:\"));
        assert_eq!(at(r"C:\").to_string(), r"C:\");
        assert_eq!(at(r"C:\Users\me\").to_string(), r"C:\Users\me");
        assert_eq!(
            at(r#"  "C:\Program Files"  "#).to_string(),
            r"C:\Program Files"
        );
        assert_eq!(at("c:/users").to_string(), r"C:\users");
        assert_eq!(at(r"\\server\share\x").to_string(), r"\\server\share\x");
        assert_eq!(at("home"), Location::Home);
        assert_eq!(at(" This PC "), Location::ThisPc);
        assert_eq!(at("s3://bucket/prefix/"), s3("bucket", "prefix/"));
        assert_eq!(at("S3://bucket"), s3("bucket", ""));
        assert_eq!(at("s3://bucket/"), s3("bucket", ""));
        assert_eq!(at("s3://"), s3("", ""));
        assert_eq!(at("s3://b/a//b/ü %20"), s3("b", "a//b/ü %20"));
    }

    #[test]
    fn garbage() {
        assert_eq!(Location::parse("  "), Err(ParseError::Empty));
        assert_eq!(Location::parse("\"\""), Err(ParseError::Empty));
        for text in [
            "dowloads",
            "..\\x",
            "~",
            "%TEMP%",
            "https://example.com",
            "s3:/x",
            "s3:///x",
            "s3://my bucket/x",
            "C:x",
            "cmd",
            "shell:downloads",
            "C:\\a\u{1}",
            "s3:\\\\x",
            "\"",
            "日本",
        ] {
            assert!(
                Location::parse(text).is_err(),
                "{text:?} gave {:?}",
                Location::parse(text)
            );
        }
    }

    #[test]
    fn archives() {
        let zip = || at(r"C:\x\a.zip");
        assert_eq!(zip().scheme(), Scheme::Local); // the file itself
        assert_eq!(at(r"C:\x\a.zip\"), inside(zip(), ""));
        assert_eq!(at(r"C:\x\a.zip\inner\dir"), inside(zip(), "inner/dir"));
        assert_eq!(at(r"C:\x\a.zip\inner\dir\"), inside(zip(), "inner/dir"));
        assert_eq!(
            at(r"C:\x\a.zip\inner\dir").to_string(),
            r"C:\x\a.zip\inner\dir"
        );
        assert_eq!(inside(zip(), "").to_string(), r"C:\x\a.zip\");

        let nested = inside(inside(zip(), "b/c.7z"), "d");
        assert_eq!(at(r"C:\x\a.zip\b\c.7z\d"), nested);
        assert_eq!(nested.to_string(), r"C:\x\a.zip\b\c.7z\d");

        assert_eq!(
            at("s3://b/x/a.zip/in/side"),
            inside(s3("b", "x/a.zip"), "in/side")
        );
        assert_eq!(
            at("s3://b/x/a.zip/in/side").to_string(),
            "s3://b/x/a.zip/in/side"
        );
        assert_eq!(at("s3://b/x/a.zip"), s3("b", "x/a.zip"));

        // The other reading: a folder that happens to be called a.zip.
        assert_eq!(
            at(r"C:\x\a.zip\inner\dir").without_archives(),
            Location::Local(LocalPath::parse(r"C:\x\a.zip\inner\dir").unwrap())
        );
        assert_eq!(
            nested.without_archives().to_string(),
            r"C:\x\a.zip\b\c.7z\d"
        );
        assert_eq!(at("s3://b/a.zip/x").without_archives(), s3("b", "a.zip/x/"));
        assert_eq!(at("s3://b/a.zip/").without_archives(), s3("b", "a.zip/"));
    }

    #[test]
    fn up() {
        let ups = |text: &str| {
            let mut place = at(text);
            let mut out = Vec::new();
            while let Some(parent) = place.parent() {
                out.push(parent.to_string());
                place = parent;
            }
            out.join(" < ")
        };
        assert_eq!(ups(r"C:\a\b"), r"C:\a < C:\ < This PC < Home");
        assert_eq!(ups(r"\\s\h\x"), r"\\s\h < \\s < This PC < Home");
        assert_eq!(ups("s3://b/x/y/"), "s3://b/x/ < s3://b/ < s3:// < Home");
        assert_eq!(ups("s3://b/x/y"), "s3://b/x/ < s3://b/ < s3:// < Home");
        assert_eq!(
            ups(r"C:\x\a.zip\in\side"),
            r"C:\x\a.zip\in < C:\x\a.zip\ < C:\x < C:\ < This PC < Home"
        );
        assert_eq!(Location::Home.parent(), None);
    }

    #[test]
    fn down() {
        assert_eq!(at(r"C:\").child("a", Kind::Folder), Some(at(r"C:\a")));
        assert_eq!(at("s3://").child("b", Kind::Bucket), Some(s3("b", "")));
        assert_eq!(at("s3://b").child("x", Kind::Folder), Some(s3("b", "x/")));
        assert_eq!(at("s3://b/x/").child("y", Kind::File), Some(s3("b", "x/y")));
        assert_eq!(
            at(r"C:\a.zip\").child("x", Kind::File),
            Some(at(r"C:\a.zip\x"))
        );
        assert_eq!(at(r"C:\a.zip").enter_archive(), at(r"C:\a.zip\"));
        assert_eq!(at(r"C:\a.zip\").child("..", Kind::Folder), None);
        assert_eq!(at(r"C:\a").child("..", Kind::Folder), None);
        assert_eq!(Location::ThisPc.child("C:", Kind::Drive), None);
        let odd = Name::from_utf16(&[0xD800]);
        assert_eq!(at("s3://b").child(&odd, Kind::File), None);
        assert!(at(r"C:\").child(&odd, Kind::File).is_some());
    }

    #[test]
    fn crumbs() {
        let labels = |text: &str| {
            at(text)
                .breadcrumbs()
                .iter()
                .map(|c| c.label.clone())
                .collect::<Vec<_>>()
                .join(" > ")
        };
        assert_eq!(labels(r"C:\Users\me"), "This PC > C: > Users > me");
        assert_eq!(labels(r"C:\"), "This PC > C:");
        assert_eq!(
            labels(r"\\files01\drops\x"),
            "This PC > files01 > drops > x"
        );
        assert_eq!(labels("s3://b/x/y/"), "S3 > b > x > y");
        assert_eq!(
            labels(r"C:\x\a.zip\in\side"),
            "This PC > C: > x > a.zip > in > side"
        );
        assert_eq!(labels("Home"), "Home");
        assert_eq!(labels("This PC"), "This PC");
        let crumbs = at(r"C:\x\a.zip\in").breadcrumbs();
        assert_eq!(crumbs[3].location, at(r"C:\x\a.zip\"));
        assert_eq!(crumbs.last().unwrap().location, at(r"C:\x\a.zip\in"));
    }

    #[test]
    fn titles() {
        assert_eq!(at(r"C:\").title(), "C:");
        assert_eq!(at(r"C:\Users").title(), "Users");
        assert_eq!(at("s3://b/x/").title(), "x");
        assert_eq!(at("s3://b").title(), "b");
        assert_eq!(at("s3://").title(), "S3");
        assert_eq!(at(r"C:\a.zip\").title(), "a.zip");
        assert_eq!(at(r"\\s\h").title(), "h");
    }

    #[test]
    fn keys_keep_everything() {
        let odd = LocalPath::parse(r"C:\100% %41")
            .unwrap()
            .join(&Name::from_utf16(&[0xD812, b'a' as u16]))
            .unwrap();
        for place in [
            Location::Home,
            Location::ThisPc,
            at(r"C:\Users\me"),
            at(r"\\s\h\x"),
            Location::Local(odd),
            at("s3://b/x/ y/").with_conn(&ConnId::new("work/1|%")),
            at(r"C:\x\a.zip\b\c.7z\d"),
            inside(at("s3://b/x|y.zip"), "p|q").with_conn(&ConnId::new("w")),
        ] {
            assert_eq!(
                Location::from_key(&place.to_key()),
                Some(place.clone()),
                "{}",
                place.to_key()
            );
        }
        assert_eq!(at(r"C:\Users\me").to_key(), r"local:C:\Users\me");
        for bad in [
            "",
            "x",
            "local:x",
            "s3:a",
            "s3:a/b",
            "archive:home",
            "local:C:\\%G1",
            "local:C:\\%F",
        ] {
            assert_eq!(Location::from_key(bad), None, "{bad}");
        }
        assert_eq!(at(r"C:\USERS").folder_key(), at(r"c:\users").folder_key());
        assert_ne!(at("s3://b/A/").folder_key(), at("s3://b/a/").folder_key());
    }

    proptest! {
        #[test]
        fn printing_and_reading_agree(
            text in r#"(C:\\|\\\\srv\\share\\|s3://bucket/)(([a-zé][a-z .%é]{0,6}(\.zip|\.7z)?)[\\/]){0,4}[a-z]{0,3}( |\.zip)?"#,
            quoted in any::<bool>(),
        ) {
            let text = if quoted { format!("\"{text}\"") } else { text };
            if let Ok(place) = Location::parse(&text) {
                let ends_in_space = matches!(&place, Location::S3 { key, .. } if key.ends_with(' '));
                prop_assume!(!ends_in_space); // an object's key can't be protected: a slash would change it
                prop_assert_eq!(Location::parse(&place.to_string()), Ok(place.clone()), "{}", place);
                prop_assert_eq!(Location::from_key(&place.to_key()), Some(place.clone()));
                prop_assert_eq!(place.breadcrumbs().last().map(|c| c.location.clone()), Some(place));
            }
        }
    }
}
