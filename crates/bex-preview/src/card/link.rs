//! Shortcuts. Only what is written in them is shown: nothing is looked up, and no target is ever opened.
//!
//! The format is [MS-SHLLINK]. Windows' own reader is not used because it can go looking for a target that moved.

use super::{Bytes, Facts};
use crate::{
    api::{ByteSource, Cancel, Fail},
    text::decode_unmarked,
};

/// Real shortcuts are 1 to 4 KB.
const MOST: usize = 256 << 10;

pub fn shortcut(source: &dyn ByteSource, cancel: &Cancel) -> Result<Facts, Fail> {
    let bytes = source.read_up_to(0, MOST, cancel)?;
    let link = parse(Bytes(&bytes)).ok_or(Fail::Damaged)?;
    let mut facts = Facts::default();
    facts.add("Target", link.target.or(link.relative));
    facts.add("Arguments", link.arguments);
    facts.add("Start in", link.folder);
    facts.add("Comment", link.comment);
    Ok(facts)
}

#[derive(Default)]
struct Link {
    target: Option<String>,
    relative: Option<String>,
    arguments: Option<String>,
    folder: Option<String>,
    comment: Option<String>,
}

fn parse(bytes: Bytes) -> Option<Link> {
    const CLASS: &[u8] = b"\x01\x14\x02\0\0\0\0\0\xC0\0\0\0\0\0\0\x46";
    if bytes.u32(0)? != 0x4C || bytes.part(4, 16)?.0 != CLASS {
        return None;
    }
    let flags = bytes.u32(20)?;
    let has = |bit: u32| flags & 1 << bit != 0;
    let mut link = Link::default();
    let mut at = 0x4C;
    if has(0) {
        at += 2 + usize::from(bytes.u16(at)?); // the target as the shell knows it, in a form only it can read
    }
    if has(1) {
        let len = bytes.u32(at)? as usize;
        link.target = bytes.part(at, len).and_then(place);
        at += len;
    }
    let mut text = |wanted: bool| {
        if !wanted {
            return None;
        }
        let count = usize::from(bytes.u16(at)?);
        at += 2;
        let len = count * if has(7) { 2 } else { 1 };
        let part = bytes.part(at, len)?;
        at += len;
        Some(if has(7) {
            part.wide(0)?.0
        } else {
            decode_unmarked(part.0)
        })
    };
    link.comment = text(has(2));
    link.relative = text(has(3));
    link.folder = text(has(4));
    link.arguments = text(has(5));
    text(has(6)); // where the icon is
    // More blocks follow. One has the target with variables like %ProgramFiles%, which says more than the path.
    while let Some(len) = bytes.u32(at).filter(|len| *len >= 8) {
        if bytes.u32(at + 4) == Some(0xA000_0001) {
            let (with_variables, _) = bytes.part(at + 8 + 260, 520)?.wide(0)?;
            if !with_variables.is_empty() {
                link.target = Some(with_variables);
            }
        }
        at = at.checked_add(len as usize)?;
    }
    Some(link)
}

/// The target from the part that says which disk or share it was on.
fn place(info: Bytes) -> Option<String> {
    let flags = info.u32(8)?;
    let wide = info.u32(4)? >= 0x24;
    let narrow_at = |at: u32| {
        let text = info.from(at as usize)?.0;
        Some(decode_unmarked(text.split(|b| *b == 0).next()?))
    };
    let text = |at: usize, wide_at: usize| {
        let better = wide
            .then(|| info.u32(wide_at))
            .flatten()
            .filter(|at| *at > 0);
        match better {
            Some(at) => Some(info.wide(at as usize)?.0),
            None => narrow_at(info.u32(at)?),
        }
    };
    let rest = text(24, 32).unwrap_or_default();
    if flags & 1 != 0 {
        return Some(text(16, 28)? + &rest);
    }
    if flags & 2 != 0 {
        let net = info.from(info.u32(20)? as usize)?;
        let name = net.u32(8)?;
        let share = if name > 0x14 {
            net.wide(net.u32(20)? as usize)?.0
        } else {
            let text = net.from(name as usize)?.0;
            decode_unmarked(text.split(|b| *b == 0).next()?)
        };
        return Some(if rest.is_empty() {
            share
        } else {
            format!("{share}\\{rest}")
        });
    }
    None
}

pub fn internet(source: &dyn ByteSource, cancel: &Cancel) -> Result<Facts, Fail> {
    let bytes = source.read_up_to(0, MOST, cancel)?;
    let text = decode_unmarked(&bytes);
    let mut facts = Facts::default();
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line.eq_ignore_ascii_case("[InternetShortcut]");
        } else if inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim().eq_ignore_ascii_case("URL")
        {
            facts.add("Address", Some(value));
            return Ok(facts);
        }
    }
    Err(Fail::Damaged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn header(flags: u32) -> Vec<u8> {
        let mut out = vec![0x4C, 0, 0, 0];
        out.extend(b"\x01\x14\x02\0\0\0\0\0\xC0\0\0\0\0\0\0\x46");
        out.extend(flags.to_le_bytes());
        out.resize(0x4C, 0);
        out
    }

    fn sample() -> Vec<u8> {
        // An item list, a place, a comment, a folder and arguments, in UTF-16.
        let mut out = header(1 | 2 | 4 | 0x10 | 0x20 | 0x80);
        out.extend([3, 0, 9, 9, 9]);
        let mut info = Vec::new();
        for n in [0u32, 0x1C, 1, 0, 0x1C, 0, 0x1C + 13] {
            info.extend(n.to_le_bytes());
        }
        info.extend(b"C:\\Tools\\App\0x.exe\0");
        let len = info.len() as u32;
        info[..4].copy_from_slice(&len.to_le_bytes());
        out.extend(info);
        for text in ["הערה", r"C:\Tools", "/quiet \"a b\""] {
            out.extend((text.encode_utf16().count() as u16).to_le_bytes());
            out.extend(wide(text));
        }
        out
    }

    fn read(bytes: Vec<u8>) -> Result<Vec<String>, Fail> {
        let facts = shortcut(&MemSource::new(bytes), &Cancel::new())?.0;
        Ok(facts.iter().map(|(a, b)| format!("{a}: {b}")).collect())
    }

    #[test]
    fn a_shortcut() {
        let mut link = sample();
        let facts = read(link.clone()).unwrap();
        assert_eq!(
            facts,
            [
                r"Target: C:\Tools\Appx.exe",
                "Arguments: /quiet \"a b\"",
                r"Start in: C:\Tools",
                "Comment: הערה"
            ]
        );
        // The target with variables wins.
        link.extend(788u32.to_le_bytes());
        link.extend(0xA000_0001u32.to_le_bytes());
        link.extend([0; 260]);
        let target = wide(r"%ProgramFiles%\App.exe");
        link.extend(&target);
        link.resize(link.len() + 520 - target.len(), 0);
        assert_eq!(read(link).unwrap()[0], r"Target: %ProgramFiles%\App.exe");
    }

    #[test]
    fn on_a_server() {
        let mut out = header(2);
        let mut info = Vec::new();
        for n in [0u32, 0x1C, 2, 0, 0, 0x1C, 0x1C + 0x14 + 9] {
            info.extend(n.to_le_bytes());
        }
        for n in [0x14 + 9u32, 0, 0x14, 0, 0] {
            info.extend(n.to_le_bytes());
        }
        info.extend(b"\\\\nas\\pub\0dir\\a.txt\0");
        // The name above is ten bytes long with its zero.
        info[24..28].copy_from_slice(&(0x1Cu32 + 0x14 + 10).to_le_bytes());
        let len = info.len() as u32;
        info[..4].copy_from_slice(&len.to_le_bytes());
        out.extend(info);
        assert_eq!(read(out).unwrap(), [r"Target: \\nas\pub\dir\a.txt"]);
    }

    #[test]
    fn any_damage_is_harmless() {
        let whole = sample();
        for end in 0..whole.len() {
            let _ = read(whole[..end].to_vec());
        }
        for at in 0..whole.len() {
            for value in [0xFF, 0] {
                let mut bytes = whole.clone();
                bytes[at] = value;
                let _ = read(bytes);
            }
        }
    }

    #[test]
    fn addresses() {
        let text = "[{000214A0}]\r\nProp3=19\r\n[InternetShortcut]\r\nIDList=\r\nURL=https://example.com/?a=b\r\n";
        let facts = internet(&MemSource::new(text.as_bytes()), &Cancel::new()).unwrap();
        assert_eq!(&*facts.0[0].1, "https://example.com/?a=b");
    }
}
