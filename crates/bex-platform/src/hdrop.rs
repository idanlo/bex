//! The `CF_HDROP` format: how Windows passes a list of files between programs, on the clipboard and while dragging.
//!
//! Read and written by hand, not with `DragQueryFileW`. That function walks the list from the start for every item, so
//! pasting 100,000 files would take minutes.
//!
//! ```text
//! u32 where the names start (20) │ i32 x │ i32 y │ i32 outside the client area │ i32 names are UTF-16
//! name, 0, name, 0, …, 0
//! ```

use bex_core::path::LocalPath;

const HEADER: usize = 20;
const NAMES_START: usize = 0;
const NAMES_ARE_WIDE: usize = 16;

/// The bytes for these files, in the form every program understands: without `\\?\`.
pub fn encode(paths: &[LocalPath]) -> Vec<u8> {
    let length: usize = paths.iter().map(|path| path.utf16_len() + 1).sum();
    let mut out = Vec::with_capacity(HEADER + (length + 1) * 2);
    out.extend((HEADER as u32).to_le_bytes());
    out.extend([0; 12]); // the point and what it is relative to: nobody reads them
    out.extend(1i32.to_le_bytes());
    for path in paths {
        out.extend(path.to_shell().iter().flat_map(|unit| unit.to_le_bytes()));
    }
    out.extend([0, 0]);
    out
}

/// The files in such bytes. What isn't an absolute path is left out, and damaged data gives what can be read.
///
/// `from_ansi` converts names of programs that don't use UTF-16. There are hardly any left.
pub fn decode(bytes: &[u8], from_ansi: impl Fn(&[u8]) -> Vec<u16>) -> Vec<LocalPath> {
    let number = |at: usize| {
        let four = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
    };
    let (Some(start), Some(wide)) = (number(NAMES_START), number(NAMES_ARE_WIDE)) else {
        return Vec::new();
    };
    let names = bytes.get(start as usize..).unwrap_or_default();
    let units: Vec<u16> = if wide != 0 {
        let pairs = names.as_chunks().0.iter();
        pairs.map(|&unit| u16::from_le_bytes(unit)).collect()
    } else {
        let end = names.windows(2).position(|pair| pair == [0, 0]);
        from_ansi(&names[..end.map_or(names.len(), |end| end + 1)])
    };
    let names = units.split(|&unit| unit == 0);
    names
        .take_while(|name| !name.is_empty())
        .filter_map(LocalPath::from_utf16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn paths(all: &[&str]) -> Vec<LocalPath> {
        all.iter().map(|p| LocalPath::parse(p).unwrap()).collect()
    }

    fn no_ansi(_: &[u8]) -> Vec<u16> {
        panic!("should be UTF-16")
    }

    #[test]
    fn as_explorer_writes_it() {
        let bytes = encode(&paths(&[r"C:\a", r"\\s\h\ü"]));
        let text = "C:\\a\0\\\\s\\h\\ü\0\0";
        let mut expected = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        expected.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(bytes, expected);
    }

    #[test]
    fn there_and_back() {
        let long = format!(r"C:\{}\end", "folder\\".repeat(60));
        let all = paths(&[r"C:\", r"D:\a b\c.txt", r"\\server\share\x", &long]);
        assert_eq!(decode(&encode(&all), no_ansi), all);
        // A name with an unpaired surrogate, which has no text form.
        let odd = LocalPath::from_utf16(&[67, 58, 92, 0xD800, 97]).unwrap();
        let odd = [odd];
        assert_eq!(decode(&encode(&odd), no_ansi), odd);
    }

    #[test]
    fn old_programs() {
        let mut bytes = vec![0; 20];
        bytes[0] = 20;
        bytes.extend(b"C:\\old\0D:\\x\0\0rubbish");
        let decoded = decode(&bytes, |b| b.iter().map(|&b| b as u16).collect());
        assert_eq!(decoded, paths(&[r"C:\old", r"D:\x"]));
    }

    #[test]
    fn many_files_are_quick() {
        let all: Vec<_> = (0..100_000)
            .map(|i| LocalPath::parse(&format!(r"C:\folder\Document {i:05}.txt")).unwrap())
            .collect();
        let start = std::time::Instant::now();
        assert_eq!(decode(&encode(&all), no_ansi).len(), all.len());
        assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
    }

    proptest! {
        #[test]
        fn never_panics(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
            decode(&bytes, |b| b.iter().map(|&b| b as u16).collect());
        }
    }
}
