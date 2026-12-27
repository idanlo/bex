//! Folders that other programs keep at hand for the person: File Explorer's pins and Clover's bookmarks. And what was used
//! last in File Explorer.
//!
//! Only read, never written. What Clover's file looks like, and how that was found out, is in windows-shell.md, section 11.

use std::{fs::File, io::Read, path::Path, time::SystemTime};

use bex_core::{
    entry::Time,
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use serde_json::Value;

/// Who keeps the folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PinSource {
    /// What is pinned in File Explorer's Quick access. What was used last there comes with it, see [`OutsideRecents`].
    Explorer,
    /// The bookmarks of Clover, an add-on that gives File Explorer tabs and a bookmarks bar.
    Clover,
}

/// A folder that another program keeps. Whether it is there, nobody has looked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutsidePin {
    /// Where it is, as the other program has it.
    pub folder: LocalPath,
    /// What the person calls it there, if that program has names of its own.
    pub name: Option<String>,
    /// The bookmark folder it is in.
    pub group: Option<PinGroup>,
}

/// A bookmark folder. Two of them can have the same name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinGroup {
    /// With those around it: "Customers › Acme".
    pub name: String,
    /// The how-manieth bookmark folder of the file it is. One comes before those inside it, as on the screen of the other
    /// program, also when its own first bookmark comes after them.
    pub place: usize,
}

/// The folders of one program, in its order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutsidePins {
    /// The same folder can be in it more than once.
    pub pins: Vec<OutsidePin>,
    /// Empty for Clover.
    pub recents: OutsideRecents,
    /// To ask later whether there is something new. `None` if that can't be told.
    pub version: Option<PinsVersion>,
    /// What explains a list that is shorter than somebody expects, for the log and "Copy diagnostic info". It names no
    /// folder of the person.
    pub note: String,
}

/// What File Explorer lists by itself, where Windows' settings let it. Nobody has looked whether any of it is there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutsideRecents {
    /// The files that were opened last, and when. The last one comes first. `Time::UNKNOWN` if Explorer doesn't say.
    pub files: Vec<(LocalPath, Time)>,
    /// The folders that are used most. When they were used last, Explorer doesn't say.
    pub folders: Vec<LocalPath>,
}

/// The size and the date of the file with the pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinsVersion(u64, SystemTime);

impl PinsVersion {
    /// Of an open file.
    pub(crate) fn of(file: &File) -> Result<Self> {
        let about = file.metadata()?;
        if !about.is_file() {
            return Err(Error::other("not a file"));
        }
        Ok(Self(about.len(), about.modified()?))
    }

    /// Of a list that is kept in two files: whichever of them is written, this is another one.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn with(self, other: Self) -> Self {
        Self(self.0.wrapping_add(other.0), self.1.max(other.1))
    }
}

/// No person has a list this long, and the pane would be of no use with it.
pub(crate) const MOST_PINS: usize = 1000;

/// 300 bookmarks take 100 KB. A file larger than this is no list of folders.
const MOST_BYTES: u64 = 4 << 20;

/// A name is cut here.
const LONGEST_NAME: usize = 200;

/// What the log says about the file is cut here.
const LONGEST_SHAPE: usize = 300;

/// Reads the bookmarks of Clover, given `%LOCALAPPDATA%`. Blocks. `None`: nothing new since `known`.
///
/// `NotFound` if this Windows user has no Clover, with the place that was looked at as its text: nobody has seen yet where a
/// real Clover keeps its bookmarks. Every other error is about its file.
pub(crate) fn read_clover(
    app_data: &Path,
    known: Option<PinsVersion>,
) -> Result<Option<OutsidePins>> {
    let user_data = app_data.join("Clover").join("User Data");
    if !user_data.is_dir() {
        return Err(Error::new(ErrorKind::NotFound).with_text(missing_part(app_data)));
    }
    let mut file = match File::open(user_data.join("Default").join("Bookmarks")) {
        Ok(file) => file,
        // Clover writes it with the first bookmark.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(OutsidePins {
                pins: Vec::new(),
                recents: OutsideRecents::default(),
                version: None,
                note: missing_part(app_data),
            }));
        }
        Err(e) => return Err(e.into()),
    };
    let version = PinsVersion::of(&file)?;
    if known == Some(version) {
        return Ok(None);
    }
    if version.0 > MOST_BYTES {
        return Err(Error::other(format!(
            "{} bytes are too many for a list of bookmarks",
            version.0
        )));
    }
    let mut text = Vec::with_capacity(version.0 as usize);
    // It can grow while it is read.
    file.by_ref().take(MOST_BYTES).read_to_end(&mut text)?;
    let (pins, shape) = bookmarks(&text)?;
    Ok(Some(OutsidePins {
        pins,
        recents: OutsideRecents::default(),
        version: Some(version),
        note: format!("from a file of {} bytes: {shape}", version.0),
    }))
}

/// The first part of the way to Clover's bookmarks that isn't there. Written with `%LOCALAPPDATA%`, which has the person's
/// name in it.
fn missing_part(app_data: &Path) -> String {
    let (mut path, mut text) = (app_data.to_path_buf(), "%LOCALAPPDATA%".to_owned());
    for part in ["Clover", "User Data", "Default", "Bookmarks"] {
        path.push(part);
        text = format!(r"{text}\{part}");
        if !path.exists() {
            break;
        }
    }
    format!("{text} isn't there")
}

/// What Explorer said about the items in Quick access.
#[derive(Default)]
pub(crate) struct Tally {
    /// Pinned folders and frequent ones, and recent files.
    pub items: usize,
    /// The items that are pinned.
    pub pinned: usize,
    /// The items that don't say whether they are.
    pub silent: usize,
    /// The pinned ones that are folders with a path.
    pub folders: usize,
    /// Those of them that say at which place they are.
    pub placed: usize,
}

/// Puts the pins in the order of their places. The order in which Windows lists them is the same wherever it was looked at,
/// but nothing promises that. If one of them has no place, they stay as they were listed.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn by_place<T>(mut pins: Vec<(Option<u32>, T)>) -> Vec<T> {
    if pins.iter().all(|(place, _)| place.is_some()) {
        pins.sort_by_key(|(place, _)| *place);
    }
    pins.into_iter().map(|(_, pin)| pin).collect()
}

impl Tally {
    /// For [`OutsidePins::note`].
    pub fn note(&self) -> String {
        let Self {
            items,
            pinned,
            silent,
            folders,
            placed,
        } = self;
        // Not seen so far. A Windows that keeps this in another way would look like one without pins.
        if *items > 0 && silent == items {
            return format!("none of the {items} items in Quick access says whether it is pinned");
        }
        let mut note = format!(
            "Quick access has {items} items: {pinned} pinned, {folders} of them folders; {silent} don't say"
        );
        if placed < folders {
            let without = folders - placed;
            note += &format!("; {without} have no place, so all are in the order of the list");
        }
        note
    }
}

/// The folders in a file of bookmarks as Chromium writes it, with those in the bar first.
///
/// Unknown fields and entries that make no sense are passed over. An error if the whole is not such a file, as when it was
/// cut in the middle. The second is what the file looks like, see [`Reader::shape`].
fn bookmarks(text: &[u8]) -> Result<(Vec<OutsidePin>, String)> {
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
    let value: Value = serde_json::from_str(&String::from_utf8_lossy(text))
        .map_err(|e| Error::other(format!("not a list of bookmarks: {e}")))?;
    let Some(roots) = value.get("roots").and_then(Value::as_object) else {
        return Err(Error::other("not a list of bookmarks: it has no roots"));
    };
    let mut reader = Reader::default();
    if let Some(bar) = roots.get("bookmark_bar") {
        reader.shape.push_str("bar");
        reader.walk(bar, None);
    }
    for (id, root) in roots.iter().filter(|(id, _)| *id != "bookmark_bar") {
        // Beside the folders there can be single values.
        if root.get("children").is_none() {
            continue;
        }
        let known = ["other", "synced"].contains(&id.as_str());
        reader
            .shape
            .push_str(if known { "; " } else { "; unknown" });
        reader.shape.push_str(if known { id } else { "" });
        let name = name_of(root).unwrap_or_else(|| "Other bookmarks".into());
        let group = reader.group(name);
        reader.roots += 1;
        reader.walk(root, Some(&group));
    }
    let shape = reader.shape();
    Ok((reader.found, shape))
}

/// Goes through a file of bookmarks from its start to its end.
#[derive(Default)]
struct Reader {
    found: Vec<OutsidePin>,
    /// Bookmark folders, and the roots other than the bar.
    folders: usize,
    roots: usize,
    /// Bookmarks that are web pages.
    pages: usize,
    /// Other bookmarks that are no folder with a path, such as This PC.
    others: usize,
    shape: String,
}

impl Reader {
    fn group(&mut self, name: String) -> PinGroup {
        self.folders += 1;
        PinGroup {
            name,
            place: self.folders,
        }
    }

    /// The depth is limited by `serde_json`, which refuses to read more than 128 levels.
    fn walk(&mut self, folder: &Value, group: Option<&PinGroup>) {
        let entries = folder.get("children").and_then(Value::as_array);
        // How many of the same kind came one after the other.
        let (mut taken, mut left_out) = (0, 0);
        for entry in entries.into_iter().flatten() {
            if self.found.len() >= MOST_PINS {
                break;
            }
            if entry.get("children").is_some() {
                self.runs(&mut taken, &mut left_out);
                let name = name_of(entry);
                self.shape
                    .push_str(if name.is_some() { " [" } else { " [no name:" });
                let inside = name.map(|name| {
                    self.group(match group {
                        Some(group) => format!("{} \u{203A} {name}", group.name),
                        None => name,
                    })
                });
                self.walk(entry, inside.as_ref().or(group));
                self.shape.push_str(" ]");
            } else if let Some(address) = entry.get("url").and_then(Value::as_str) {
                if let Some(folder) = folder_at(address) {
                    self.runs(&mut 0, &mut left_out);
                    taken += 1;
                    self.found.push(OutsidePin {
                        folder,
                        name: name_of(entry),
                        group: group.cloned(),
                    });
                } else {
                    self.runs(&mut taken, &mut 0);
                    left_out += 1;
                    let scheme = address.trim().split(':').next().unwrap_or_default();
                    let is_page = ["http", "https"]
                        .iter()
                        .any(|web| scheme.eq_ignore_ascii_case(web));
                    *(if is_page {
                        &mut self.pages
                    } else {
                        &mut self.others
                    }) += 1;
                }
            }
        }
        self.runs(&mut taken, &mut left_out);
    }

    /// Writes down how many there were, and starts to count again.
    fn runs(&mut self, taken: &mut usize, left_out: &mut usize) {
        for (count, sign) in [(taken, ""), (left_out, "x")] {
            if *count > 0 {
                self.shape.push_str(&format!(" {sign}{count}"));
                *count = 0;
            }
        }
    }

    /// Only numbers, for the log and "Copy diagnostic info": "bar 1 [ 2 x1 ] 3" is one bookmark, a bookmark folder with two
    /// and one that was left out, and three more. A wrong order can be told from it without the names in the file.
    fn shape(&self) -> String {
        let mut shape: String = self.shape.chars().take(LONGEST_SHAPE).collect();
        if shape.len() < self.shape.len() {
            shape.push('\u{2026}');
        }
        let (folders, pages, others) = (self.folders - self.roots, self.pages, self.others);
        format!(
            "{shape} ({folders} bookmark folders; x: left out, {pages} web pages and {others} others)"
        )
    }
}

fn name_of(entry: &Value) -> Option<String> {
    let name = entry.get("name")?.as_str()?;
    let name: String = name
        .chars()
        // They would show "exe.jpg" for a name that ends in "gpj.exe". Hebrew does not need them.
        .filter(|c| !matches!(c, '\u{202A}'..='\u{202E}'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(LONGEST_NAME)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The path in an address: `file:///C:/a%20b`, `file://server/share`, `file://///server/share`, or the path itself.
///
/// `None` for everything else: web pages, `shell:`, `javascript:`, and places that only the shell knows, such as This PC
/// (`file:///::{20D04FE0-…}`).
fn folder_at(address: &str) -> Option<LocalPath> {
    let address = address.trim();
    let is_file = address
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"));
    if !is_file {
        return LocalPath::parse(address).filter(is_for_windows);
    }
    let path = String::from_utf8(decoded(&address[5..])).ok()?;
    let is_slash = |c| c == '/' || c == '\\';
    let rest = path.trim_start_matches(is_slash);
    let slashes = path.len() - rest.len();
    let rest = match rest.split_once(is_slash) {
        Some((host, rest)) if slashes == 2 && host.eq_ignore_ascii_case("localhost") => {
            rest.trim_start_matches(is_slash)
        }
        _ => rest,
    };
    let bytes = rest.as_bytes();
    if bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':') {
        LocalPath::parse(rest)
    } else if slashes == 2 || slashes > 3 {
        LocalPath::parse(&format!(r"\\{rest}"))
    } else {
        None
    }
}

/// `/a` is a path only for the tests on other systems.
fn is_for_windows(path: &LocalPath) -> bool {
    path.is_unc() || path.drive_letter().is_some()
}

/// Turns `%20` back into what it stands for. A `%` that isn't followed by two digits stays.
fn decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let digit = |at: usize| (*bytes.get(at)? as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'%'
            && let (Some(high), Some(low)) = (digit(at + 1), digit(at + 2))
        {
            out.push((high * 16 + low) as u8);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn both_kinds_of_addresses() {
        let folder = |address: &str| folder_at(address).map(|path| path.to_string());
        for (address, path) in [
            ("file:///C:/Work/a%20b/", r"C:\Work\a b"),
            ("file:///c:/100%", r"C:\100%"),
            ("FILE:///D:\\a\\b", r"D:\a\b"),
            ("file://localhost/C:/a", r"C:\a"),
            ("file:C:/a", r"C:\a"),
            ("file://files01/team/C%23", r"\\files01\team\C#"),
            ("file://///files01/team/", r"\\files01\team"),
            ("file:////files01/team", r"\\files01\team"),
            (
                "file:///Z:/%D7%9E%D7%A1%D7%9E%D7%9B%D7%99%D7%9D/2025",
                "Z:\\\u{5DE}\u{5E1}\u{5DE}\u{5DB}\u{5D9}\u{5DD}\\2025",
            ),
            (r"\\files01\team\", r"\\files01\team"),
            ("//files01/team", r"\\files01\team"),
            (" C:/Work ", r"C:\Work"),
            (r"C:\100%25", r"C:\100%25"), // a path is not encoded
            ("Z:", r"Z:\"),
        ] {
            assert_eq!(folder(address).as_deref(), Some(path), "{address}");
        }
        for address in [
            "",
            "https://example.com/C:/a",
            "http://files01/team",
            "javascript:alert(1)",
            "shell:Downloads",
            "shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "file:///::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "file:///",
            "file://",
            "file:///C:/a%00b",
            "file:///C:/a%3Fb",
            "file:///C:/%FF%FE",
            r"\\.\PhysicalDrive0",
            "file:////./pipe/x",
            r"Work\a",
            "C:a",
            "/usr/bin",
            "chrome://settings",
        ] {
            assert_eq!(folder(address), None, "{address}");
        }
    }

    const FILE: &str = r#"{
       "checksum": "0", "version": 1, "added_later": [1, {}],
       "roots": {
          "bookmark_bar": {"type": "folder", "name": "Bookmarks bar", "date_added": "0", "children": [
             {"type": "url", "name": "Team", "url": "file://files01/team/", "date_added": "13050000000000000"},
             {"type": "url", "name": "News", "url": "https://example.com/"},
             {"type": "folder", "name": "Customers", "children": [
                {"type": "url", "name": "", "url": "file:///Z:/Acme"},
                {"type": "folder", "name": "Old", "children": [
                   {"type": "url", "name": "2019\nand before", "url": "Z:\\Old"}, 7, null, {"url": 5}
                ]}
             ]},
             {"type": "url", "name": "Work", "url": "C:\\Work"}
          ]},
          "other": {"name": "Other", "children": [{"name": "Scans", "url": "file:///D:/Scans"}]},
          "synced": {"children": []}
       }
    }"#;

    #[test]
    fn bookmarks_in_the_order_of_the_bar() {
        let (found, shape) = bookmarks(FILE.as_bytes()).unwrap();
        let lines: Vec<String> = found
            .iter()
            .map(|pin| {
                let group = pin.group.as_ref();
                let group = group.map_or("-".into(), |g| format!("{} {}", g.place, g.name));
                let name = pin.name.as_deref().unwrap_or("-");
                format!("{group} | {name} | {}", pin.folder)
            })
            .collect();
        assert_eq!(
            lines,
            [
                r"- | Team | \\files01\team",
                r"1 Customers | - | Z:\Acme",
                "2 Customers \u{203A} Old | 2019 and before | Z:\\Old",
                r"- | Work | C:\Work",
                r"3 Other | Scans | D:\Scans",
            ]
        );
        assert_eq!(
            shape,
            "bar 1 x1 [ 1 [ 1 ] ] 1; other 1; synced (2 bookmark folders; x: left out, 1 web pages and 0 others)"
        );
        let with_mark = [b"\xEF\xBB\xBF", FILE.as_bytes()].concat();
        assert_eq!(bookmarks(&with_mark).unwrap().0, found);
    }

    #[test]
    fn a_bookmark_folder_has_its_place_in_the_file() {
        let link = |name: &str| serde_json::json!({"name": name, "url": format!("C:\\{name}")});
        let folder = |name: &str, children: Vec<Value>| serde_json::json!({"name": name, "children": children});
        let bar = folder(
            "bar",
            vec![
                folder("Work", vec![folder("Old", vec![link("y")]), link("a")]),
                link("l"),
                folder("", vec![link("n"), serde_json::json!({"url": "shell:x"})]),
                folder("Work", vec![link("b")]),
            ],
        );
        let file = serde_json::json!({"roots": {
            "bookmark_bar": bar, "Secret": folder("Names", vec![]), "sync_transaction_version": "1"
        }});
        let (found, shape) = bookmarks(file.to_string().as_bytes()).unwrap();
        let places: Vec<_> = found
            .iter()
            .map(|pin| pin.group.as_ref().map(|group| (group.place, &*group.name)))
            .collect();
        let old = "Work \u{203A} Old";
        assert_eq!(
            places,
            [
                Some((2, old)),
                Some((1, "Work")),
                None,
                None,
                Some((3, "Work"))
            ]
        );
        assert_eq!(
            shape,
            "bar [ [ 1 ] 1 ] 1 [no name: 1 x1 ] [ 1 ]; unknown (3 bookmark folders; x: left out, 0 web pages and 1 others)"
        );
        let many = folder("bar", vec![folder("a", vec![link("b")]); 200]);
        let file = serde_json::json!({"roots": {"bookmark_bar": many}});
        let (_, shape) = bookmarks(file.to_string().as_bytes()).unwrap();
        assert!(shape.contains("\u{2026} (200 bookmark folders") && shape.len() < 400);
    }

    #[test]
    fn a_damaged_file_is_an_error_and_nothing_else() {
        for end in (1..FILE.trim_end().len() - 1).filter(|end| FILE.is_char_boundary(*end)) {
            assert!(bookmarks(&FILE.as_bytes()[..end]).is_err(), "cut at {end}");
        }
        let deep =
            r#"{"roots": {"bookmark_bar": "#.to_owned() + &r#"{"children": ["#.repeat(100_000);
        for text in ["", "[]", "{}", r#"{"roots": 5}"#, "\0\0\0\0", &deep] {
            assert!(bookmarks(text.as_bytes()).is_err());
        }
        let odd = r#"{"roots": {"bookmark_bar": 5, "other": {"children": {"a": 1}}}}"#;
        assert_eq!(bookmarks(odd.as_bytes()).unwrap().0, []);
    }

    #[test]
    fn a_name_reads_as_it_is_written() {
        let name = |text: &str| name_of(&serde_json::json!({ "name": text }));
        assert_eq!(name("a\u{202E}gpj.exe").as_deref(), Some("agpj.exe"));
        assert_eq!(name("\u{202E}\u{202C}"), None);
        let hebrew = "\u{2067}\u{5DE}\u{5E1}\u{5DE}\u{5DA}\u{2069} 2025";
        assert_eq!(name(hebrew).as_deref(), Some(hebrew));
    }

    #[test]
    fn quick_access_that_says_nothing_about_pins() {
        let mut tally = Tally {
            items: 7,
            silent: 7,
            ..Tally::default()
        };
        assert!(tally.note().starts_with("none of the 7 items"));
        (tally.silent, tally.pinned, tally.folders, tally.placed) = (1, 4, 3, 3);
        assert_eq!(
            tally.note(),
            "Quick access has 7 items: 4 pinned, 3 of them folders; 1 don't say"
        );
        assert!(Tally::default().note().contains("0 items"));
        tally.placed = 1;
        assert!(
            tally
                .note()
                .ends_with("; 2 have no place, so all are in the order of the list")
        );
    }

    #[test]
    fn pins_are_in_the_order_of_their_places() {
        let listed = [
            (Some(10), "d"),
            (Some(2), "b"),
            (Some(0), "a"),
            (Some(9), "c"),
        ];
        assert_eq!(by_place(listed.to_vec()), ["a", "b", "c", "d"]);
        let same = [(Some(1), "c"), (Some(0), "a"), (Some(0), "b")];
        assert_eq!(by_place(same.to_vec()), ["a", "b", "c"]);
        // A Windows that doesn't tell: half an order would be worse than that of the list.
        let unknown = [(Some(2), "x"), (None, "y"), (Some(0), "z")];
        assert_eq!(by_place(unknown.to_vec()), ["x", "y", "z"]);
        assert_eq!(by_place::<&str>(Vec::new()), [""; 0]);
    }

    #[test]
    fn a_long_list_ends_somewhere() {
        let entry = r#"{"name": "a", "url": "file:///C:/a"},"#.repeat(MOST_PINS + 5);
        let text = format!(r#"{{"roots": {{"bookmark_bar": {{"children": [{entry} 0]}}}}}}"#);
        assert_eq!(bookmarks(text.as_bytes()).unwrap().0.len(), MOST_PINS);
    }

    #[test]
    fn the_file_is_read_again_when_it_is_another() {
        let app_data = tempfile::tempdir().unwrap();
        let read = |known| read_clover(app_data.path(), known);
        let not_found = |text: &str| {
            let error = read(None).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::NotFound);
            assert_eq!(error.text(), Some(text));
        };
        not_found(r"%LOCALAPPDATA%\Clover isn't there");
        fs::create_dir(app_data.path().join("Clover")).unwrap();
        not_found(r"%LOCALAPPDATA%\Clover\User Data isn't there");

        let folder = app_data.path().join("Clover").join("User Data");
        fs::create_dir_all(folder.join("Default")).unwrap();
        let empty = read(None).unwrap().unwrap();
        assert_eq!(empty.pins, [], "no bookmarks yet");
        assert_eq!(
            empty.note,
            r"%LOCALAPPDATA%\Clover\User Data\Default\Bookmarks isn't there"
        );

        let file = folder.join("Default").join("Bookmarks");
        fs::write(&file, FILE).unwrap();
        let first = read(None).unwrap().unwrap();
        assert_eq!(first.pins.len(), 5);
        assert!(read(first.version).unwrap().is_none(), "nothing new");
        fs::write(&file, FILE.replace("Scans", "Scanned")).unwrap();
        let second = read(first.version).unwrap().unwrap();
        assert_eq!(second.pins[4].name.as_deref(), Some("Scanned"));

        fs::write(&file, &FILE[..200]).unwrap();
        let error = read(second.version).unwrap_err();
        assert_ne!(error.kind(), ErrorKind::NotFound);
        // Sparse, so it takes no room on the disk.
        File::create(&file).unwrap().set_len(50 << 20).unwrap();
        assert!(read(None).unwrap_err().to_string().contains("too many"));
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(read(None).is_err());
    }
}
