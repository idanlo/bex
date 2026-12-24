//! Programs and libraries: the version block and the processor, read from the file itself.
//!
//! Windows could be asked (`GetFileVersionInfoW`), but only for files with a path; this works on a server or inside an
//! archive too, and never runs anything.

use super::{Bytes, Facts};
use crate::api::{ByteSource, Cancel, Fail};

/// The type of the resource that holds the version.
const VERSION: u32 = 16;

/// Version blocks are a few KB. More than this is not one.
const MOST: usize = 256 << 10;

pub fn facts(source: &dyn ByteSource, cancel: &Cancel) -> Result<Facts, Fail> {
    let mut facts = Facts::default();
    let head = source.read_up_to(0, 4096, cancel)?;
    let head = Bytes(&head);
    if !head.0.starts_with(b"MZ") {
        return Err(Fail::Unsupported); // an MSI, or not a program
    }
    // Programs for MS-DOS end here.
    let start = head.u32(0x3C).ok_or(Fail::Unsupported)?;
    let headers = source.read_up_to(start.into(), 8 << 10, cancel)?;
    let headers = Bytes(&headers);
    if !headers.0.starts_with(b"PE\0\0") {
        return Err(Fail::Unsupported);
    }
    let block = version_block(headers, source, cancel)?;
    if let Some(block) = &block {
        let text = strings(Bytes(block));
        let get = |wanted: &str| text.iter().find(|(name, _)| name == wanted).map(|(_, v)| v);
        let description = get("FileDescription");
        facts.add("Description", description);
        facts.add(
            "Product",
            get("ProductName").filter(|p| Some(*p) != description),
        );
        facts.add("Company", get("CompanyName"));
        // The numbers are what installers compare, the text can say anything.
        let version = numbers(Bytes(block));
        facts.add("Version", version.as_ref().or(get("FileVersion")));
        let product = get("ProductVersion");
        facts.add(
            "Product version",
            product.filter(|p| Some(*p) != version.as_ref()),
        );
        facts.add("Copyright", get("LegalCopyright"));
    }
    facts.add("Processor", headers.u16(4).and_then(processor));
    Ok(facts)
}

fn processor(machine: u16) -> Option<&'static str> {
    Some(match machine {
        0x8664 => "x64",
        0x014C => "x86",
        0xAA64 => "Arm64",
        0x01C0 | 0x01C4 => "Arm",
        _ => return None,
    })
}

/// Finds the version resource by the tables in the headers.
fn version_block(
    headers: Bytes,
    source: &dyn ByteSource,
    cancel: &Cancel,
) -> Result<Option<Vec<u8>>, Fail> {
    let found = || {
        let sections = headers.u16(6)?;
        let optional = headers.from(24)?;
        // The tables are further back where addresses have 64 bits.
        let tables = match optional.u16(0)? {
            0x10B => 96,
            0x20B => 112,
            _ => return None,
        };
        let resources = optional.u32(tables + 2 * 8)?;
        let first = 24 + usize::from(headers.u16(20)?);
        let mut sections = (0..usize::from(sections).min(96)).filter_map(|i| {
            let section = headers.part(first + i * 40, 40)?;
            Some((section.u32(12)?, section.u32(16)?, section.u32(20)?))
        });
        // Address in memory, size and place in the file.
        let (address, size, place) = sections.find(|(address, size, _)| {
            (*address..address.saturating_add(*size)).contains(&resources)
        })?;
        Some((
            resources,
            u64::from(place) + u64::from(resources - address),
            size,
        ))
    };
    let Some((address, place, size)) = found() else {
        return Ok(None);
    };
    // The directory is at the start and small. The things it lists can be megabytes: only one of them is read.
    let directory = source.read_up_to(place, (size as usize).min(64 << 10), cancel)?;
    let directory = Bytes(&directory);
    let entry = || {
        let entry = child(directory, 0, Some(VERSION))?;
        let entry = child(directory, entry, None)?;
        let entry = child(directory, entry, None)?;
        let (at, len) = (directory.u32(entry)?, directory.u32(entry + 4)?);
        Some((at.checked_sub(address)?, len as usize))
    };
    let Some((offset, len)) = entry().filter(|(_, len)| *len <= MOST) else {
        return Ok(None);
    };
    Ok(Some(source.read_up_to(
        place + u64::from(offset),
        len,
        cancel,
    )?))
}

/// Where in the resource directory the entry with this number leads, or the first one.
fn child(directory: Bytes, at: usize, wanted: Option<u32>) -> Option<usize> {
    let names = usize::from(directory.u16(at + 12)?);
    let numbers = usize::from(directory.u16(at + 14)?);
    let mut entries = (0..names + numbers).map_while(|i| {
        let entry = at + 16 + i * 8;
        Some((directory.u32(entry)?, directory.u32(entry + 4)?))
    });
    let (_, to) = entries.find(|(number, _)| wanted.is_none_or(|w| w == *number))?;
    Some((to & 0x7FFF_FFFF) as usize)
}

/// A part of a version block: its name, its value, and the parts in it.
struct Part<'a> {
    name: String,
    value: Bytes<'a>,
    rest: Bytes<'a>,
}

fn aligned(at: usize) -> usize {
    at.next_multiple_of(4)
}

/// The parts that follow each other in `bytes`.
fn parts(bytes: Bytes<'_>) -> impl Iterator<Item = Part<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let len = usize::from(bytes.u16(at)?);
        if len < 6 {
            return None;
        }
        let part = Bytes(bytes.0.get(at..(at + len).min(bytes.0.len()))?);
        at = aligned(at + len);
        let is_text = part.u16(4)? == 1;
        let value_len = usize::from(part.u16(2)?) * if is_text { 2 } else { 1 };
        let (name, taken) = part.wide(6)?;
        let value = aligned(6 + taken).min(part.0.len());
        let end = (value + value_len).min(part.0.len());
        Some(Part {
            name,
            value: Bytes(&part.0[value..end]),
            rest: Bytes(part.0.get(aligned(end)..).unwrap_or(&[])),
        })
    })
}

/// The labelled texts of the first language.
fn strings(block: Bytes) -> Vec<(String, String)> {
    let mut all = Vec::new();
    for root in parts(block).take(1) {
        for info in parts(root.rest).filter(|p| p.name == "StringFileInfo") {
            for table in parts(info.rest).take(1) {
                let text = parts(table.rest).take(100);
                all.extend(text.filter_map(|p| Some((p.name, p.value.wide(0)?.0))));
            }
        }
    }
    all
}

/// The four numbers of the file version.
fn numbers(block: Bytes) -> Option<String> {
    let value = parts(block).next()?.value;
    if value.u32(0)? != 0xFEEF_04BD {
        return None;
    }
    let (high, low) = (value.u32(8)?, value.u32(12)?);
    let version = [high >> 16, high & 0xFFFF, low >> 16, low & 0xFFFF];
    (version != [0; 4]).then(|| version.map(|n| n.to_string()).join("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;

    /// Puts together a part of a version block.
    fn part(name: &str, value: &[u8], text: bool, inner: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0; 6];
        out.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        out.resize(aligned(out.len()), 0);
        out.extend_from_slice(value);
        for inner in inner {
            out.resize(aligned(out.len()), 0);
            out.extend_from_slice(inner);
        }
        let len = out.len() as u16;
        out[0..2].copy_from_slice(&len.to_le_bytes());
        let value = value.len() as u16 / if text { 2 } else { 1 };
        out[2..4].copy_from_slice(&value.to_le_bytes());
        out[4..6].copy_from_slice(&u16::from(text).to_le_bytes());
        out
    }

    fn text(name: &str, value: &str) -> Vec<u8> {
        let value: Vec<u8> = value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        part(name, &value, true, &[])
    }

    fn sample() -> Vec<u8> {
        let fixed: Vec<u8> = [0xFEEF_04BDu32, 0x1_0000, 10 << 16, 26100 << 16 | 1]
            .iter()
            .flat_map(|n| n.to_le_bytes())
            .collect();
        let table = part(
            "040904B0",
            &[],
            true,
            &[
                text("CompanyName", "Acme"),
                text("FileDescription", "עורך"),
                text("FileVersion", "ten"),
            ],
        );
        let block = part(
            "VS_VERSION_INFO",
            &fixed,
            false,
            &[part("StringFileInfo", &[], true, &[table])],
        );
        // MZ, the headers at 0x40, one section at 0x400 that is at 0x1000 in memory.
        let mut exe = vec![0; 0x400];
        let mut put = |at: usize, bytes: &[u8]| exe[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(0x3C, &[0x40]);
        put(0x40, b"PE\0\0\x64\x86\x01\0");
        put(0x40 + 20, &240u16.to_le_bytes());
        put(0x40 + 24, &0x20Bu16.to_le_bytes());
        put(0x40 + 24 + 112 + 16, &0x1000u32.to_le_bytes());
        let section = 0x40 + 24 + 240;
        for (at, n) in [(12, 0x1000u32), (16, 0x1000), (20, 0x400)] {
            put(section + at, &n.to_le_bytes());
        }
        // Three directories with one entry each, then where the block is.
        for (at, number, to) in [
            (0, 16u32, 0x8000_0020u32),
            (0x20, 1, 0x8000_0040),
            (0x40, 1033, 0x60),
        ] {
            let mut directory = vec![0; 14];
            directory.extend(1u16.to_le_bytes());
            directory.extend(number.to_le_bytes());
            directory.extend(to.to_le_bytes());
            directory.resize(0x20, 0);
            assert_eq!(exe.len(), 0x400 + at);
            exe.extend(directory);
        }
        exe.extend(0x1080u32.to_le_bytes());
        exe.extend((block.len() as u32).to_le_bytes());
        exe.resize(0x480, 0);
        exe.extend(block);
        exe
    }

    fn read(bytes: Vec<u8>) -> Result<Vec<(String, String)>, Fail> {
        let facts = facts(&MemSource::new(bytes), &Cancel::new())?.0;
        let plain =
            |(a, b): (std::sync::Arc<str>, std::sync::Arc<str>)| (a.to_string(), b.to_string());
        Ok(facts.into_iter().map(plain).collect())
    }

    #[test]
    fn a_program() {
        let facts = read(sample()).unwrap();
        let expected = [
            ("Description", "עורך"),
            ("Company", "Acme"),
            ("Version", "10.0.26100.1"),
            ("Processor", "x64"),
        ];
        let expected = expected.map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(facts, expected);
    }

    #[test]
    fn any_damage_is_harmless() {
        let whole = sample();
        for end in 0..whole.len() {
            let _ = read(whole[..end].to_vec());
        }
        for at in 0..whole.len() {
            for value in [0xFF, 0x80, 0] {
                let mut bytes = whole.clone();
                bytes[at] = value;
                let _ = read(bytes);
            }
        }
    }
}
