//! CSV and TSV of any size. Rows are found once and remembered by the place of every 256th; what is on screen is read
//! again when it is needed.

use std::{
    borrow::Cow,
    collections::VecDeque,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use memchr::{memchr, memchr3};
use parking_lot::Mutex;

use super::{
    chunk::{Chunk, ROWS, widest},
    encoding,
};
use crate::{
    api::{ByteSource, Cancel, Content, Cost, Fail, FileKind, Provider, Reach, Request, Tier},
    model::{LeftOut, Sheet, TableDoc, TableRow},
    pdf::read_whole,
    source::MemSource,
};

/// Read at a time while looking for rows.
const PIECE: usize = 1 << 20;
/// A row can't be longer. One that seems to be has a quote that nobody closed, or is no row.
const LONGEST: usize = 1 << 20;
/// Read to find out what the file is like.
const SAMPLE: usize = 64 << 10;
/// Rows whose cells are kept for the screen: 16 chunks are 4,096 rows. Fewer when they are long.
const CHUNKS: usize = 16;
const CHUNK_BYTES: usize = 32 << 20;
/// UTF-16 is converted whole, so there is a limit.
const UTF_16_MOST: u64 = 64 << 20;

/// Shows CSV and TSV files as tables.
pub struct CsvProvider;

impl Provider for CsvProvider {
    fn name(&self) -> &'static str {
        "csv"
    }

    fn handles(&self, kind: FileKind) -> bool {
        matches!(kind, FileKind::Csv | FileKind::Tsv)
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        // Only the start is read, however large the file is.
        (tier == Tier::Full).then(|| match req.source.reach() {
            Reach::Local | Reach::Share => Cost::Fast,
            Reach::Remote => Cost::Slow,
            Reach::CloudPlaceholder => Cost::Heavy,
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let tabs = req.kind == FileKind::Tsv;
        let doc = CsvDoc::open(req.source.clone(), &req.name, tabs, &req.cancel)?;
        emit(Content::Table(Arc::new(doc)));
        Ok(())
    }
}

/// An open CSV or TSV file.
pub struct CsvDoc {
    source: Arc<dyn ByteSource>,
    /// What the source holds if it is one of our own: a UTF-16 file as UTF-8.
    converted: usize,
    encoding: &'static Encoding,
    delimiter: u8,
    name: Arc<str>,
    widths: Arc<[u16]>,
    index: Mutex<Index>,
    /// Held by whoever extends the index.
    indexing: Mutex<()>,
    /// Chunks by number, the ones used last at the end.
    chunks: Mutex<VecDeque<(usize, Arc<Chunk>)>>,
}

#[derive(Clone)]
struct Index {
    /// Where rows 0, 256, 512 and so on start.
    starts: Vec<u64>,
    rows: u64,
    /// Where the next row starts.
    next: u64,
    complete: bool,
    /// From here on a quote no longer holds lines together, because one before was never closed.
    plain_from: u64,
    columns: u32,
}

impl CsvDoc {
    /// Opens a file and reads its first rows. Blocks. `tabs`: the name says that columns are separated by tabs.
    pub fn open(
        source: Arc<dyn ByteSource>,
        name: &str,
        tabs: bool,
        cancel: &Cancel,
    ) -> Result<Self, Fail> {
        let head = source.read_up_to(0, SAMPLE, cancel)?;
        let (mut encoding, mark) = encoding::detect(&head);
        let mut start = mark as u64;
        let mut source = source;
        let mut converted = 0;
        let mut head = head;
        if encoding == UTF_16LE || encoding == UTF_16BE {
            if source.len() > UTF_16_MOST {
                return Err(Fail::TooLarge(source.len()));
            }
            let bytes = read_whole(&*source, cancel)?;
            let text = encoding.decode_without_bom_handling(&bytes[mark..]).0;
            converted = text.len();
            source = Arc::new(MemSource::new(text.into_owned().into_bytes()));
            head = source.read_up_to(0, SAMPLE, cancel)?;
            (encoding, start) = (UTF_8, 0);
        }
        let sample = &head[start as usize..];
        let whole = source.len() <= SAMPLE as u64;
        // Excel's way to name the separator in the file.
        let named = match sample {
            [b's', b'e', b'p', b'=', delimiter, rest @ ..]
                if !delimiter.is_ascii_alphanumeric() =>
            {
                let line = if rest.starts_with(b"\r\n") {
                    2
                } else {
                    rest.len().min(1)
                };
                start += 5 + line as u64;
                Some(*delimiter)
            }
            _ => None,
        };
        let delimiter = named.unwrap_or_else(|| delimiter(sample, whole, encoding, tabs));

        let mut doc = Self {
            source,
            converted,
            encoding,
            delimiter,
            name: name.into(),
            widths: Arc::default(),
            index: Mutex::new(Index {
                starts: vec![start],
                rows: 0,
                next: start,
                complete: false,
                plain_from: u64::MAX,
                columns: 0,
            }),
            indexing: Mutex::new(()),
            chunks: Mutex::default(),
        };
        doc.fetch(0, 0..1, cancel)?;
        let first = doc.find(0);
        doc.widths = first.map_or_else(Arc::default, |chunk| chunk.widths().into());
        Ok(doc)
    }

    /// Finds rows until there are `rows` of them, or all. `grown` is told every now and then.
    fn index_to(&self, rows: u64, cancel: &Cancel, grown: &mut dyn FnMut()) -> Result<(), Fail> {
        let enough = || {
            let index = self.index.lock();
            index.complete || index.rows >= rows
        };
        let _indexing = loop {
            if enough() {
                return Ok(());
            }
            cancel.check()?;
            if let Some(held) = self.indexing.try_lock_for(Duration::from_millis(5)) {
                break held;
            }
        };
        let mut index = self.index.lock().clone();
        let mut reader = Rows::new(self, index.next, index.plain_from, cancel);
        let mut told = Instant::now();
        while index.rows < rows {
            let more = reader.next()?.is_some();
            if more {
                index.rows += 1;
                index.next = reader.position();
                if index.rows.is_multiple_of(ROWS as u64) {
                    index.starts.push(index.next);
                }
            } else {
                index.complete = true;
            }
            if index.complete || index.rows == rows || index.rows.is_multiple_of(1 << 14) {
                index.plain_from = reader.plain_from;
                let mut shared = self.index.lock();
                shared.rows = index.rows;
                shared.next = index.next;
                shared.complete = index.complete;
                shared.plain_from = index.plain_from;
                let known = shared.starts.len();
                shared.starts.extend(&index.starts[known..]);
                drop(shared);
                if index.complete {
                    break;
                }
                if told.elapsed() > Duration::from_millis(50) {
                    grown();
                    told = Instant::now();
                }
            }
        }
        grown();
        Ok(())
    }

    /// Reads the cells of a chunk whose rows are known.
    fn read_chunk(&self, number: usize, cancel: &Cancel) -> Result<Chunk, Fail> {
        let (start, rows, plain_from) = {
            let index = self.index.lock();
            let start = index.starts.get(number).copied().ok_or(Fail::Damaged)?;
            let rows = index.rows.saturating_sub((number * ROWS) as u64);
            (start, rows.min(ROWS as u64), index.plain_from)
        };
        let mut chunk = Chunk::default();
        let mut reader = Rows::new(self, start, plain_from, cancel);
        for _ in 0..rows {
            let Some(row) = reader.next()? else { break };
            let (text, _) = self.encoding.decode_without_bom_handling(row);
            fields(&text, self.delimiter.into(), |field| {
                chunk.cell(&field, is_number(&field));
            });
            chunk.end_row();
        }
        chunk.finish();
        Ok(chunk)
    }

    fn find(&self, number: usize) -> Option<Arc<Chunk>> {
        let mut chunks = self.chunks.lock();
        let at = chunks.iter().position(|(i, _)| *i == number)?;
        let entry = chunks.remove(at)?;
        let chunk = entry.1.clone();
        chunks.push_back(entry);
        Some(chunk)
    }
}

impl TableDoc for CsvDoc {
    fn sheets(&self) -> Arc<[Sheet]> {
        let index = self.index.lock();
        Arc::new([Sheet {
            name: self.name.clone(),
            rows: index.rows,
            columns: index.columns,
            complete: index.complete,
            highest: index.rows,
            capped: false,
            widths: self.widths.clone(),
            left_out: LeftOut::default(),
            right_to_left: false,
        }])
    }

    fn rows(&self, sheet: usize, range: Range<u64>) -> Option<Arc<[TableRow]>> {
        if sheet != 0 {
            return None;
        }
        let rows = self.index.lock().rows;
        if range.end > rows {
            return None;
        }
        gather(range, |number| self.find(number))
    }

    fn widths(&self, sheet: usize, range: Range<u64>) -> Option<Vec<u16>> {
        (sheet == 0).then_some(())?;
        widest(chunks_of(range).map(|number| self.find(number)))
    }

    fn fetch(&self, sheet: usize, range: Range<u64>, cancel: &Cancel) -> Result<(), Fail> {
        if sheet != 0 {
            return Err(Fail::Damaged);
        }
        // Whole chunks, so that the next few rows are there too.
        self.index_to(range.end.next_multiple_of(ROWS as u64), cancel, &mut || {})?;
        let rows = self.index.lock().rows;
        let end = range.end.min(rows);
        let wanted = chunks_of(range.start.min(end)..end);
        for number in wanted.clone() {
            if self.find(number).is_some() {
                continue;
            }
            let chunk = self.read_chunk(number, cancel)?;
            let columns = chunk.columns();
            {
                let mut index = self.index.lock();
                index.columns = index.columns.max(columns);
            }
            let mut chunks = self.chunks.lock();
            if chunks.iter().all(|(i, _)| *i != number) {
                chunks.push_back((number, Arc::new(chunk)));
            }
            let mut held: usize = chunks.iter().map(|(_, chunk)| chunk.byte_len()).sum();
            while chunks.len() > wanted.len() && (chunks.len() > CHUNKS || held > CHUNK_BYTES) {
                held -= chunks.pop_front().map_or(0, |(_, chunk)| chunk.byte_len());
            }
        }
        Ok(())
    }

    fn read_to_end(
        &self,
        sheet: usize,
        cancel: &Cancel,
        grown: &mut dyn FnMut(),
    ) -> Result<(), Fail> {
        match sheet {
            // Out of an archive it would all stay in memory, so a large one is read as far as somebody scrolls.
            0 if !self.source.may_be_read_whole() => Ok(()),
            0 => self.index_to(u64::MAX, cancel, grown),
            _ => Err(Fail::Damaged),
        }
    }

    fn byte_len(&self) -> usize {
        let chunks: usize = self
            .chunks
            .lock()
            .iter()
            .map(|(_, chunk)| chunk.byte_len())
            .sum();
        chunks + self.index.lock().starts.capacity() * size_of::<u64>() + self.converted
    }
}

/// Where the rows of a whole file start in its text, as they are counted in the table: a row can be several lines. `tabs`:
/// the name says that columns are separated by tabs.
pub fn row_starts(text: &str, tabs: bool) -> Vec<usize> {
    let cancel = Cancel::new();
    let source = Arc::new(MemSource::new(text.as_bytes().to_vec()));
    let Ok(doc) = CsvDoc::open(source, "", tabs, &cancel) else {
        return Vec::new();
    };
    let start = doc.index.lock().starts[0];
    let mut reader = Rows::new(&doc, start, u64::MAX, &cancel);
    let mut starts = Vec::new();
    loop {
        let at = reader.position() as usize;
        match reader.next() {
            Ok(Some(_)) => starts.push(at),
            _ => return starts,
        }
    }
}

/// The numbers of the chunks that have these rows.
pub fn chunks_of(range: Range<u64>) -> Range<usize> {
    (range.start / ROWS as u64) as usize..range.end.div_ceil(ROWS as u64) as usize
}

/// The rows of a range from the chunks that have them. `None` if one is missing.
pub fn gather(
    range: Range<u64>,
    mut chunk: impl FnMut(usize) -> Option<Arc<Chunk>>,
) -> Option<Arc<[TableRow]>> {
    let mut rows = Vec::with_capacity(range.clone().count());
    let mut current: Option<(usize, Arc<Chunk>)> = None;
    for row in range {
        let (number, at) = ((row / ROWS as u64) as usize, (row % ROWS as u64) as usize);
        if current.as_ref().is_none_or(|(i, _)| *i != number) {
            current = Some((number, chunk(number)?));
        }
        rows.extend(current.as_ref().map(|(_, chunk)| chunk.row(at)));
    }
    Some(rows.into())
}

/// Reads rows one after another, as bytes.
struct Rows<'a> {
    source: &'a dyn ByteSource,
    cancel: &'a Cancel,
    delimiter: u8,
    buffer: Vec<u8>,
    /// Where the buffer starts in the file, and how much of it has been taken.
    start: u64,
    taken: usize,
    at_end: bool,
    plain_from: u64,
}

impl<'a> Rows<'a> {
    fn new(doc: &'a CsvDoc, start: u64, plain_from: u64, cancel: &'a Cancel) -> Self {
        Self {
            source: &*doc.source,
            cancel,
            delimiter: doc.delimiter,
            buffer: Vec::new(),
            start,
            taken: 0,
            at_end: false,
            plain_from,
        }
    }

    /// Where the next row starts.
    fn position(&self) -> u64 {
        self.start + self.taken as u64
    }

    fn next(&mut self) -> Result<Option<&[u8]>, Fail> {
        let (len, step) = loop {
            let rest = &self.buffer[self.taken..];
            if rest.is_empty() && self.at_end {
                return Ok(None);
            }
            let quotes = self.position() < self.plain_from;
            if let Some(found) = row_end(rest, self.delimiter, quotes, self.at_end) {
                break found;
            }
            if !self.at_end && rest.len() < LONGEST {
                self.fill()?;
            } else if quotes {
                self.plain_from = self.position();
            } else {
                let len = rest.len().min(LONGEST);
                break (len, len);
            }
        };
        let row = self.taken..self.taken + len;
        self.taken += step;
        Ok(Some(&self.buffer[row]))
    }

    fn fill(&mut self) -> Result<(), Fail> {
        self.buffer.drain(..self.taken);
        self.start += self.taken as u64;
        self.taken = 0;
        // The first read is small, because often a few rows are all that is wanted.
        let piece = if self.buffer.is_empty() && self.start == 0 {
            SAMPLE
        } else {
            PIECE
        };
        let at = self.start + self.buffer.len() as u64;
        let more = self.source.read_up_to(at, piece, self.cancel)?;
        // The size is the one from when the file was opened. It may have become shorter since.
        self.at_end = more.len() < piece || at + more.len() as u64 >= self.source.len();
        self.buffer.extend_from_slice(&more);
        Ok(())
    }
}

/// The length of the first row, and where the next starts. `None` if the row goes on past these bytes.
///
/// A quote counts only at the start of a field, so that `5" pipe` is no trouble.
fn row_end(bytes: &[u8], delimiter: u8, quotes: bool, at_end: bool) -> Option<(usize, usize)> {
    let mut at = 0;
    loop {
        let i = match memchr3(b'\n', b'\r', b'"', &bytes[at..]) {
            Some(i) => at + i,
            None => return at_end.then_some((bytes.len(), bytes.len())),
        };
        match bytes[i] {
            b'\n' => return Some((i, i + 1)),
            b'\r' => match bytes.get(i + 1) {
                Some(b'\n') => return Some((i, i + 2)),
                None if !at_end => return None,
                _ => return Some((i, i + 1)),
            },
            _ if quotes && (i == 0 || bytes[i - 1] == delimiter) => {
                let mut close = i + 1;
                loop {
                    close += memchr(b'"', &bytes[close..])?;
                    match bytes.get(close + 1) {
                        Some(b'"') => close += 2,
                        None if !at_end => return None,
                        _ => break,
                    }
                }
                at = close + 1;
            }
            _ => at = i + 1,
        }
    }
}

/// Splits a row. Quotes around a field are taken off, and doubled ones inside are one.
fn fields<'a>(row: &'a str, delimiter: char, mut each: impl FnMut(Cow<'a, str>)) {
    let mut rest = row;
    loop {
        let quoted = rest.strip_prefix('"').and_then(|inner| {
            let mut at = 0;
            loop {
                at += inner[at..].find('"')?;
                if inner[at + 1..].starts_with('"') {
                    at += 2;
                } else {
                    return Some((&inner[..at], &inner[at + 1..]));
                }
            }
        });
        let (field, after): (Cow<str>, &str) = match quoted {
            Some((inner, after)) => {
                let end = after.find(delimiter).unwrap_or(after.len());
                let mut field: Cow<str> = if inner.contains('"') {
                    inner.replace("\"\"", "\"").into()
                } else {
                    inner.into()
                };
                if !after[..end].trim().is_empty() {
                    field.to_mut().push_str(&after[..end]);
                }
                (field, &after[end..])
            }
            None => {
                let end = rest.find(delimiter).unwrap_or(rest.len());
                (rest[..end].into(), &rest[end..])
            }
        };
        each(field);
        match after.strip_prefix(delimiter) {
            Some(after) => rest = after,
            None => return,
        }
    }
}

/// What separates the columns: whatever splits the first rows into the same number of fields.
fn delimiter(sample: &[u8], whole: bool, encoding: &'static Encoding, tabs: bool) -> u8 {
    // A tie goes to the first. Commas are in numbers and sentences too, so they come last.
    let all = *b"\t;|,";
    let mut best = (0, if tabs { b'\t' } else { b',' });
    for delimiter in all {
        let (mut at, mut counts) = (0, Vec::new());
        while counts.len() < 20 && at < sample.len() {
            let rest = &sample[at..];
            let found = row_end(rest, delimiter, true, whole)
                .or_else(|| row_end(rest, delimiter, false, whole));
            let Some((len, step)) = found else { break };
            if len > 0 {
                let mut count = 0;
                let text = encoding.decode_without_bom_handling(&rest[..len]).0;
                fields(&text, delimiter.into(), |_| count += 1);
                counts.push(count);
            }
            at += step;
        }
        let same = |n: &i32| counts.iter().filter(|count| *count == n).count();
        let usual = counts.iter().max_by_key(|n| same(n)).copied().unwrap_or(1);
        if usual < 2 {
            continue;
        }
        let score = same(&usual) * 100 / counts.len();
        if tabs && delimiter == b'\t' {
            return delimiter;
        }
        if score > best.0 {
            best = (score, delimiter);
        }
    }
    best.1
}

/// Whether a field looks like a number, an amount, a date or a time.
fn is_number(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.len() > 32 {
        return false;
    }
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    let sign = |c: char| {
        matches!(
            c,
            '.' | ','
                | ' '
                | '\''
                | '-'
                | '+'
                | '/'
                | ':'
                | '%'
                | '('
                | ')'
                | '\u{A0}'
                | '\u{202F}'
        )
    };
    let currency = |c: char| matches!(c, '$' | '€' | '£' | '₪' | '¥');
    // The letters of `2026-12-24T10:15:00Z` and `1.5e-7`.
    let letter = |c: char| matches!(c, 'T' | 'Z' | 'e' | 'E');
    let starts = text.starts_with(|c: char| {
        c.is_ascii_digit() || currency(c) || matches!(c, '-' | '+' | '(' | '.')
    });
    digits > 0
        && starts
        && text.chars().filter(|c| letter(*c)).count() <= 2
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || sign(c) || currency(c) || letter(c))
}

#[cfg(test)]
mod tests {
    use encoding_rs::WINDOWS_1255;

    use super::*;

    fn open(bytes: impl Into<Vec<u8>>) -> CsvDoc {
        let source = Arc::new(MemSource::new(bytes.into()));
        CsvDoc::open(source, "a.csv", false, &Cancel::new()).unwrap()
    }

    #[test]
    fn where_rows_start() {
        let text = "a,b\r\n1,\"two\nlines\"\r\n5\" pipe,x\n\nend";
        let starts = row_starts(text, false);
        let rows: Vec<_> = starts.iter().map(|at| &text[*at..][..1]).collect();
        assert_eq!(rows, ["a", "1", "5", "\n", "e"]);
        assert_eq!(starts.len(), all(&open(text)).len());
        // The line that names the separator is no row.
        assert_eq!(row_starts("sep=;\r\na;b\r\n1;2", false), [7, 12]);
        assert_eq!(row_starts("a\tb\n1\t2\n", true), [0, 4]);
        assert!(row_starts("", false).len() <= 1);
        // A quote that nobody closed.
        assert_eq!(row_starts("a,b\n\"1,2\n3,4\n", false), [0, 4, 9]);
    }

    fn all(doc: &CsvDoc) -> Vec<Vec<String>> {
        let cancel = Cancel::new();
        doc.read_to_end(0, &cancel, &mut || {}).unwrap();
        let rows = doc.sheets()[0].rows;
        doc.fetch(0, 0..rows, &cancel).unwrap();
        let rows = doc.rows(0, 0..rows).unwrap();
        rows.iter()
            .map(|row| row.iter().map(|cell| cell.text.to_string()).collect())
            .collect()
    }

    #[test]
    fn quotes_and_line_ends() {
        let doc = open(
            "id,name,note\r\n1,\"Smith, Jo\",\"said \"\"hi\"\"\r\nand left\"\r\n\r\n2,5\" pipe,x\n3,\"\",\"a\" b\r4,z",
        );
        assert_eq!(
            all(&doc),
            [
                vec!["id", "name", "note"],
                vec!["1", "Smith, Jo", "said \"hi\" and left"],
                vec![],
                vec!["2", "5\" pipe", "x"],
                vec!["3", "", "a b"],
                vec!["4", "z"],
            ]
        );
        let sheet = &doc.sheets()[0];
        assert!(sheet.complete && sheet.columns == 3 && !sheet.capped);
        assert_eq!(&*sheet.widths, [2, 9, 18]);
        assert!(all(&open("")).is_empty());
        assert_eq!(all(&open("one")), [["one"]]);
        assert_eq!(all(&open("a,b\n")), [["a", "b"]]);
    }

    #[test]
    fn finds_the_delimiter() {
        for (text, delimiter) in [
            ("a,b\n1,2\n", b','),
            ("a;b\n1,5;2,5\n3,5;4,5\n", b';'),
            ("a\tb\nx, y\tz\n", b'\t'),
            ("a|b|c\n1|2|3\n", b'|'),
            ("sep=;\r\na,x;b\n", b';'),
            ("just text\nmore text\n", b','),
            ("\"a;b\",c\n\"d;e\",f\n", b','),
        ] {
            assert_eq!(open(text).delimiter, delimiter, "{text:?}");
        }
        assert_eq!(all(&open("sep=;\r\na,x;b\n")), [["a,x", "b"]]);
    }

    #[test]
    fn encodings() {
        let hebrew = "שם,עיר,הערה\nדנה,חיפה,לקוח ותיק\nיוסי,תל אביב,חדש\n";
        let rows = all(&open(hebrew));
        assert_eq!(rows[1], ["דנה", "חיפה", "לקוח ותיק"]);
        assert_eq!(all(&open(WINDOWS_1255.encode(hebrew).0)), rows);
        let mut wide = vec![0xFF, 0xFE];
        wide.extend(hebrew.encode_utf16().flat_map(u16::to_le_bytes));
        let wide = open(wide);
        assert_eq!(all(&wide), rows);
        assert_eq!(
            wide.converted,
            hebrew.len(),
            "held twice, as it is and as UTF-8"
        );
        assert_eq!(all(&open(format!("\u{FEFF}{hebrew}"))), rows);
    }

    #[test]
    fn a_quote_that_is_never_closed() {
        let mut text = String::from("a,b\n1,\"open\n");
        for i in 0..200_000 {
            text += &format!("{i},x\n");
        }
        let doc = open(text);
        let rows = all(&doc);
        assert_eq!(rows.len(), 200_002);
        assert_eq!(rows[1], ["1", "\"open"]);
        assert_eq!(rows[200_001], ["199999", "x"]);
        // The same without a single line end.
        let rows = all(&open(vec![b'x'; 3 << 20]));
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn far_rows_without_the_rows_between() {
        let mut text = String::from("n,square\n");
        for i in 1..=50_000u64 {
            text += &format!("{i},{}\n", i * i);
        }
        let doc = open(text);
        let cancel = Cancel::new();
        assert!(!doc.sheets()[0].complete, "opening doesn't read it all");
        assert!(doc.rows(0, 0..200).is_some());
        assert!(doc.rows(0, 40_000..40_001).is_none());
        let mut told = 0;
        doc.read_to_end(0, &cancel, &mut || told += 1).unwrap();
        assert!(told > 0 && doc.sheets()[0].rows == 50_001);
        assert!(doc.rows(0, 40_000..40_001).is_none(), "known, not loaded");
        for start in (0..50_000).step_by(700) {
            doc.fetch(0, start..start + 60, &cancel).unwrap();
            let rows = doc.rows(0, start..start + 60).unwrap();
            assert_eq!(rows[59][0].text.parse(), Ok(start + 59));
            assert!(rows[59][1].numeric);
        }
        assert!(doc.byte_len() < 1 << 20);
        cancel.cancel();
        assert!(matches!(doc.fetch(0, 0..9, &cancel), Err(Fail::Cancelled)));
    }

    #[test]
    fn rows_further_down_say_what_they_need() {
        let mut text = String::from("id,amount,customer\n");
        for i in 1..=400 {
            let amount = if i > 300 { "12346078.00" } else { "5.00" };
            text += &format!("{i},{amount},Customer {i}\n");
        }
        let doc = open(text);
        let cancel = Cancel::new();
        assert_eq!(&*doc.sheets()[0].widths, [3, 7, 12]);
        assert_eq!(doc.widths(0, 0..40), Some(vec![3, 7, 12]));
        assert_eq!(doc.widths(0, 240..280), None, "not read yet");
        doc.fetch(0, 240..280, &cancel).unwrap();
        // With all that was read together with them, also where they themselves are narrow.
        assert_eq!(doc.widths(0, 256..257), Some(vec![3, 11, 12]));
        assert_eq!(doc.widths(0, 240..280), Some(vec![3, 11, 12]));
        // The start is as it was: a table that is open does not change by itself.
        assert_eq!(&*doc.sheets()[0].widths, [3, 7, 12]);
        assert_eq!(doc.widths(0, 0..0), Some(vec![]));
        assert_eq!(doc.widths(1, 0..1), None);
    }

    /// Keeps all that was read, like a file in an archive.
    struct Unpacked(MemSource);

    impl ByteSource for Unpacked {
        fn len(&self) -> u64 {
            self.0.len()
        }

        fn local_path(&self) -> Option<&std::path::Path> {
            None
        }

        fn read_at(&self, at: u64, buf: &mut [u8], cancel: &Cancel) -> std::io::Result<usize> {
            self.0.read_at(at, buf, cancel)
        }

        fn reach(&self) -> Reach {
            Reach::Local
        }

        fn keeps_what_it_reads(&self) -> bool {
            true
        }
    }

    #[test]
    fn in_an_archive_only_a_small_one_is_read_to_its_end() {
        let rows = |count: usize| {
            let text = "0123456789,x\n".repeat(count);
            let source = Arc::new(Unpacked(MemSource::new(text.into_bytes())));
            let cancel = Cancel::new();
            let doc = CsvDoc::open(source, "a.csv", false, &cancel).unwrap();
            assert_eq!(doc.sheets()[0].rows, 256);
            doc.read_to_end(0, &cancel, &mut || {}).unwrap();
            let sheet = &doc.sheets()[0];
            (sheet.rows, sheet.complete)
        };
        assert_eq!(rows(5_001), (5_001, true));
        assert_eq!(rows(1_300_000), (256, false));
    }

    /// Says that it has more bytes than can be read, like a file that was cut after it was opened.
    struct Cut {
        bytes: MemSource,
        len: std::sync::atomic::AtomicU64,
    }

    impl ByteSource for Cut {
        fn len(&self) -> u64 {
            1 << 30
        }

        fn local_path(&self) -> Option<&std::path::Path> {
            None
        }

        fn read_at(&self, at: u64, buf: &mut [u8], cancel: &Cancel) -> std::io::Result<usize> {
            let len = self.len.load(std::sync::atomic::Ordering::Relaxed);
            let left = usize::try_from(len.saturating_sub(at)).unwrap();
            let most = buf.len().min(left);
            self.bytes.read_at(at, &mut buf[..most], cancel)
        }

        fn reach(&self) -> Reach {
            Reach::Local
        }
    }

    #[test]
    fn a_file_that_gets_shorter() {
        let text: String = (0..100_000).map(|i| format!("{i},x\n")).collect();
        let source = Arc::new(Cut {
            len: (text.len() as u64).into(),
            bytes: MemSource::new(text.into_bytes()),
        });
        let open = || CsvDoc::open(source.clone(), "a.csv", false, &Cancel::new()).unwrap();
        // It ends before its size says.
        let cancel = Cancel::new();
        let doc = open();
        doc.read_to_end(0, &cancel, &mut || {}).unwrap();
        assert_eq!(doc.sheets()[0].rows, 100_000);
        assert!(doc.sheets()[0].complete);
        // It is cut after rows were found: they are empty now, and what was not found yet isn't there.
        let early = open();
        source.len.store(10, std::sync::atomic::Ordering::Relaxed);
        doc.fetch(0, 90_000..90_010, &cancel).unwrap();
        assert!(doc.rows(0, 90_000..90_010).unwrap()[9].is_empty());
        early.read_to_end(0, &cancel, &mut || {}).unwrap();
        assert!(early.sheets()[0].complete && early.sheets()[0].rows < 100_000);
    }

    #[test]
    fn numbers() {
        for text in [
            "1",
            "-1.5",
            "1,234.50",
            "12 %",
            "€ 5",
            "(12)",
            "2026-12-24",
            "24/12/2026 10:15",
            "1e-7",
            "2026-12-24T10:15:00Z",
        ] {
            assert!(is_number(text), "{text}");
        }
        for text in ["", "a1", "INV-1", "-", "12 pcs", "1 Main St", "N/A", "TEE"] {
            assert!(!is_number(text), "{text}");
        }
    }
}
