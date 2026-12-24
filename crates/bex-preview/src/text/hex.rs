//! Bytes as hex, for files that are not text.

use std::{collections::HashMap, ops::Range, sync::Arc};

use parking_lot::Mutex;

use crate::{
    api::{ByteSource, Cancel, Fail},
    model::{TextDoc, TextLine, Tone},
};

const ROW: u64 = 16;
const BLOCK: u64 = 16 << 10;

/// Blocks in memory, at most: 1 MB.
const KEPT: usize = 64;

/// Any file, 16 bytes to a line: `00000010  48 65 6C 6C 6F 20 57 6F  72 6C 64 21              Hello World!`.
pub struct HexFile {
    source: Arc<dyn ByteSource>,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    /// By their number, with when they were used last.
    blocks: HashMap<u64, (Vec<u8>, u64)>,
    tick: u64,
}

impl HexFile {
    /// Reads nothing yet.
    pub fn new(source: Arc<dyn ByteSource>) -> Self {
        Self {
            source,
            kept: Mutex::default(),
        }
    }
}

fn row(offset: u64, bytes: &[u8]) -> TextLine {
    use std::fmt::Write;
    let mut text = String::with_capacity(80);
    let _ = write!(text, "{offset:08X}");
    let digits = text.len() as u32;
    for i in 0..ROW as usize {
        text.push_str(if i % 8 == 0 { "  " } else { " " });
        let _ = match bytes.get(i) {
            Some(b) => write!(text, "{b:02X}"),
            None => write!(text, "  "),
        };
    }
    text.push_str("  ");
    text.extend(bytes.iter().map(|b| match b {
        b' '..=b'~' => *b as char,
        _ => '.',
    }));
    TextLine {
        text: text.into(),
        spans: [(0..digits, Tone::Offset)].into(),
        rtl: false,
        cut: false,
    }
}

impl TextDoc for HexFile {
    fn line_count(&self) -> (u64, bool) {
        (self.source.len().div_ceil(ROW), true)
    }

    fn lines(&self, range: Range<u64>) -> Vec<Option<TextLine>> {
        let mut kept = self.kept.lock();
        kept.tick += 1;
        let now = kept.tick;
        let range = range.start..range.end.min(self.source.len().div_ceil(ROW));
        range
            .map(|n| {
                let offset = n * ROW;
                let (bytes, used) = kept.blocks.get_mut(&(offset / BLOCK))?;
                *used = now;
                let from = (offset % BLOCK) as usize;
                let to = (from + ROW as usize).min(bytes.len());
                Some(row(offset, bytes.get(from..to)?))
            })
            .collect()
    }

    fn fetch(&self, range: Range<u64>, cancel: &Cancel) -> Result<(), Fail> {
        let rows = BLOCK / ROW;
        // Never more than fits: a view shows a hundred lines, not a million.
        let first = range.start / rows;
        let last = range.end.div_ceil(rows).min(first + KEPT as u64 / 2);
        for at in first..last {
            if at * BLOCK >= self.source.len() {
                break;
            }
            if self.kept.lock().blocks.contains_key(&at) {
                continue;
            }
            let bytes = self.source.read_up_to(at * BLOCK, BLOCK as usize, cancel)?;
            let mut kept = self.kept.lock();
            kept.tick += 1;
            let now = kept.tick;
            kept.blocks.insert(at, (bytes, now));
            if kept.blocks.len() > KEPT {
                let oldest = kept.blocks.iter().min_by_key(|(_, (_, used))| *used);
                if let Some(oldest) = oldest.map(|(at, _)| *at) {
                    kept.blocks.remove(&oldest);
                }
            }
        }
        Ok(())
    }

    fn encoding(&self) -> Arc<str> {
        "Hex".into()
    }

    fn byte_len(&self) -> usize {
        let shown: usize = self.kept.lock().blocks.values().map(|(b, _)| b.len()).sum();
        shown + self.source.held_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;

    #[test]
    fn rows() {
        let bytes: Vec<u8> = (0..40_010u32).map(|i| i as u8).collect();
        let file = HexFile::new(Arc::new(MemSource::new(bytes)));
        assert_eq!(file.line_count(), (2501, true));
        assert_eq!(file.lines(0..1), [None]);
        file.fetch(0..10, &Cancel::new()).unwrap();
        let line = file.lines(2..3)[0].clone().unwrap();
        assert_eq!(
            &*line.text,
            "00000020  20 21 22 23 24 25 26 27  28 29 2A 2B 2C 2D 2E 2F   !\"#$%&'()*+,-./"
        );
        assert_eq!(&line.text[..line.spans[0].0.end as usize], "00000020");
        file.fetch(2490..2600, &Cancel::new()).unwrap();
        let last = file.lines(2500..2600);
        assert_eq!(last.len(), 1);
        let text = last[0].as_ref().unwrap().text.clone();
        assert!(text.starts_with("00009C40  40 41"));
        assert!(text.ends_with("  @ABCDEFGHI"), "{text}");
    }
}
