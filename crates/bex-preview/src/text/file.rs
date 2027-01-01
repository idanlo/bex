//! Text of any size, line by line, with only the visible part in memory.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};

use encoding_rs::WINDOWS_1252;
use parking_lot::Mutex;

use super::{
    colour::{Colours, Syntax},
    encoding::{self, Charset},
};
use crate::{
    api::{ByteSource, Cancel, Fail, Reach},
    model::{Cut, TextDoc, TextLine},
};

/// Lines are kept and dropped in groups of this many.
const PAGE: u64 = 64;

/// The index has one number for each stretch of this many bytes: 2 GB of text need 256 KB of index, whether its lines
/// are long or short.
const BLOCK: usize = 64 << 10;

/// Longer lines are cut: laying one out takes time that grows with its length.
const MOST_CHARS: usize = 2000;

/// Bytes to look at for one line. Four per letter is the most any encoding takes.
const MOST_BYTES: usize = MOST_CHARS * 4 + 8;

/// What is read at once while counting lines.
const STEP: usize = 1 << 20;

/// What is counted of a file on this PC before anybody scrolls. A quarter of a second on a slow disk, and nearly every
/// text is smaller.
pub const COUNTED_AT_FIRST: u64 = 16 << 20;

/// How much more of a file can be scrolled to at a time where every byte costs: one in the cloud, or one that stays in
/// memory as far as it is read.
const FARTHER: u64 = 4 << 20;

/// What is counted before anybody scrolls where that would be too much: until there are so many lines as fill a tall
/// view, in so many bytes.
const FILLS: (u64, u64) = (100, 1 << 20);

/// As long as there may be more, a view makes room for so many lines: more than it can have on the screen, so that one can
/// scroll and get to what comes after a very long line.
const ROOM: u64 = 500;

/// Fewer lines say nothing about how many there are.
const FEW: u64 = 10;

/// Decoded lines in memory, at most.
const KEPT: usize = 8 << 20;

/// What a parser remembers for each page that it has coloured, about.
const PARSED: usize = 1 << 10;

/// Larger files are not coloured: it would take seconds.
pub const MOST_COLOURED: u64 = 1 << 20;

/// How lines end.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
    /// With this byte: a line feed, or a carriage return in files of old Macs.
    Byte(u8),
    /// With a line feed of two bytes, the zero first or last.
    Wide { zero_first: bool },
}

impl Ends {
    fn of(encoding: Charset, head: &[u8]) -> Self {
        if let Some(zero_first) = encoding.wide() {
            return Self::Wide { zero_first };
        }
        let has = |b| memchr::memchr(b, head).is_some();
        Self::Byte(if has(b'\r') && !has(b'\n') {
            b'\r'
        } else {
            b'\n'
        })
    }

    /// Calls back with the position after each line end in `bytes`, which start at an even offset of the file.
    /// Stops when that says so.
    fn each(self, bytes: &[u8], mut found: impl FnMut(usize) -> bool) {
        match self {
            Self::Byte(end) => {
                for at in memchr::memchr_iter(end, bytes) {
                    if !found(at + 1) {
                        return;
                    }
                }
            }
            Self::Wide { zero_first } => {
                for at in memchr::memchr_iter(b'\n', bytes) {
                    let start = if zero_first { at.wrapping_sub(1) } else { at };
                    let other = if zero_first { start } else { at + 1 };
                    if start % 2 == 0 && bytes.get(other) == Some(&0) && !found(start + 2) {
                        return;
                    }
                }
            }
        }
    }

    fn count(self, bytes: &[u8]) -> u64 {
        match self {
            Self::Byte(end) => memchr::memchr_iter(end, bytes).count() as u64,
            Self::Wide { .. } => {
                let mut count = 0;
                self.each(bytes, |_| {
                    count += 1;
                    true
                });
                count
            }
        }
    }
}

/// A text file. Opening it reads the first 64 KiB; the rest is counted and decoded when it is asked for.
pub struct TextFile {
    source: Arc<dyn ByteSource>,
    /// What is shown is not what is in the file.
    made_up: bool,
    state: Mutex<State>,
    /// Held while one more stretch of the file is being counted, so that two threads don't count the same.
    counting: Mutex<()>,
    /// Counting on has failed, and was not tried again.
    failed: AtomicBool,
    /// Comes after the first lines have been shown: loading a grammar takes longer than they do.
    colours: OnceLock<Colouring>,
}

struct Colouring {
    syntax: Syntax,
    /// Held while lines are being coloured, which can take long: not for the main thread.
    done: Mutex<Option<Colours>>,
    /// Pages from the top that have been parsed, for whoever can't wait for that.
    pages: AtomicUsize,
}

/// Where the lines are, as far as the file has been counted.
#[derive(Clone, Copy)]
struct Index {
    encoding: Charset,
    /// Nothing but ASCII was seen yet, so the encoding is not settled.
    open: bool,
    /// Nothing was guessed about it.
    exact: bool,
    /// Bytes of the byte order mark.
    mark: usize,
    ends: Ends,
    /// Bytes counted so far. All, or a multiple of [`BLOCK`].
    counted: u64,
    /// Lines that end in them.
    lines: u64,
    /// Bytes after the last line end.
    rest: u64,
    complete: bool,
}

struct State {
    index: Index,
    /// How many lines end before each block, for the blocks counted so far.
    before: Vec<u64>,
    pages: HashMap<u64, Page>,
    bytes: usize,
    tick: u64,
}

struct Page {
    lines: Vec<TextLine>,
    coloured: bool,
    /// All its lines are there and ended. The last one of an unfinished file may still grow.
    whole: bool,
    bytes: usize,
    used: u64,
}

impl Index {
    fn new(guess: encoding::Guess, ends: Ends) -> Self {
        Self {
            encoding: guess.encoding,
            open: guess.open,
            exact: guess.exact,
            mark: guess.mark,
            ends,
            counted: 0,
            lines: 0,
            rest: 0,
            complete: false,
        }
    }

    /// Takes in the next stretch of the file. Returns how many lines end before each of its blocks.
    fn count(&mut self, chunk: &[u8], len: u64) -> Vec<u64> {
        let mut before = Vec::with_capacity(chunk.len().div_ceil(BLOCK));
        if self.open && !chunk.is_ascii() {
            // The start was plain ASCII, so the lines that were decoded already are right in any encoding.
            let from = chunk.iter().position(|b| !b.is_ascii()).unwrap_or(0);
            let sample = &chunk[from..chunk.len().min(from + BLOCK)];
            let guess = encoding::guess(sample, false);
            (self.encoding, self.exact) = (guess.encoding, guess.exact);
            if matches!(self.ends, Ends::Byte(_)) && self.encoding.wide().is_some() {
                self.encoding = Charset::Web(WINDOWS_1252); // it can't change its width half way
            }
            self.open = false;
        }
        for block in chunk.chunks(BLOCK) {
            before.push(self.lines);
            let mut last = None;
            let mut lines = 0;
            match self.ends {
                Ends::Byte(end) => {
                    lines = self.ends.count(block);
                    last = memchr::memrchr(end, block).map(|at| at + 1);
                }
                Ends::Wide { .. } => self.ends.each(block, |after| {
                    lines += 1;
                    last = Some(after);
                    true
                }),
            }
            self.lines += lines;
            self.rest = match last {
                Some(after) => (block.len() - after) as u64,
                None => self.rest + block.len() as u64,
            };
            self.counted += block.len() as u64;
        }
        if self.counted >= len || chunk.is_empty() {
            self.complete = true;
        }
        before
    }

    /// Lines that can be shown.
    fn known(&self) -> u64 {
        // The rest is a line if the file ends there, or if it is so long that nothing after it would be shown anyway.
        let only_mark = self.lines == 0 && self.rest <= self.mark as u64;
        let last = if self.complete {
            self.rest > 0 && !only_mark
        } else {
            self.rest >= MOST_BYTES as u64 + self.mark as u64
        };
        self.lines + u64::from(last)
    }

    /// Lines that can be shown once `more` bytes after the counted ones are counted too, if they are as long as those.
    fn after(&self, more: u64) -> u64 {
        if self.complete || self.lines == 0 {
            // Without a single line end nothing says how long a line is.
            return self.known();
        }
        let more = u128::from(more) * u128::from(self.lines) / u128::from(self.counted.max(1));
        self.known()
            .saturating_add(u64::try_from(more).unwrap_or(u64::MAX))
    }
}

/// The stretch of the file that was read last, while one page after the other is loaded. Several pages are in one block, and
/// each would read it again. Gone when that is done.
#[derive(Default)]
struct LastBlock {
    offset: u64,
    bytes: Vec<u8>,
}

impl LastBlock {
    /// The block that starts at `offset`. Empty past the end.
    fn read(
        &mut self,
        source: &dyn ByteSource,
        offset: u64,
        cancel: &Cancel,
    ) -> Result<&[u8], Fail> {
        if self.offset != offset || self.bytes.is_empty() {
            self.bytes = source.read_up_to(offset, BLOCK, cancel)?;
            self.offset = offset;
        }
        Ok(&self.bytes)
    }
}

impl State {
    fn new(index: Index, before: Vec<u64>) -> Self {
        Self {
            index,
            before,
            pages: HashMap::new(),
            bytes: 0,
            tick: 0,
        }
    }

    fn touch(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    fn keep(&mut self, at: u64, mut page: Page) {
        page.used = self.touch();
        self.bytes += page.bytes;
        let now = page.used;
        if let Some(old) = self.pages.insert(at, page) {
            self.bytes -= old.bytes;
        }
        while self.bytes > KEPT {
            let oldest = self
                .pages
                .iter()
                .filter(|(_, page)| page.used != now)
                .min_by_key(|(_, page)| page.used);
            let Some(oldest) = oldest.map(|(at, _)| *at) else {
                break;
            };
            if let Some(old) = self.pages.remove(&oldest) {
                self.bytes -= old.bytes;
            }
        }
    }
}

fn weight(lines: &[TextLine]) -> usize {
    let line = |l: &TextLine| size_of::<TextLine>() + 32 + l.text.len() + size_of_val(&*l.spans);
    lines.iter().map(line).sum()
}

impl TextFile {
    /// Opens a source whose first bytes are `head`, at least 64 KiB of them or all there are.
    pub fn new(source: Arc<dyn ByteSource>, head: &[u8], syntax: Option<Syntax>) -> Self {
        let len = source.len();
        let guess = encoding::guess(head, head.len() as u64 >= len);
        Self::with(source, head, guess, syntax)
    }

    fn with(
        source: Arc<dyn ByteSource>,
        head: &[u8],
        guess: encoding::Guess,
        syntax: Option<Syntax>,
    ) -> Self {
        let ends = Ends::of(guess.encoding, head);
        let mut index = Index::new(guess, ends);
        let whole = head.len() as u64 >= source.len();
        // Without the last, incomplete block, unless the file ends in it.
        let usable = if whole {
            head.len()
        } else {
            head.len() / BLOCK * BLOCK
        };
        let before = index.count(&head[..usable], source.len());
        let file = Self {
            colours: OnceLock::new(),
            source,
            made_up: false,
            state: Mutex::new(State::new(index, before)),
            counting: Mutex::new(()),
            failed: AtomicBool::new(false),
        };
        // The first lines come from what was read anyway.
        file.decode_from(head, usable);
        if let Some(syntax) = syntax {
            file.set_syntax(syntax);
        }
        file
    }

    /// Says that the source is not the file but something that was made from it.
    pub(super) fn made_up(mut self) -> Self {
        self.made_up = true;
        self
    }

    /// Colours the text as this language from now on, unless it is too large for that or has one already.
    pub fn set_syntax(&self, syntax: Syntax) {
        if self.source.len() <= MOST_COLOURED {
            let _ = self.colours.set(Colouring {
                syntax,
                done: Mutex::default(),
                pages: AtomicUsize::new(0),
            });
        }
    }

    /// Decodes the pages at the start from bytes in memory.
    fn decode_from(&self, head: &[u8], usable: usize) {
        let mut state = self.state.lock();
        let Index {
            ends,
            encoding,
            mark,
            complete,
            ..
        } = state.index;
        let known = state.index.known().min(PAGE * 8);
        let mut lines = Vec::new();
        let mut start = mark.min(usable);
        ends.each(&head[..usable], |after| {
            if after > start {
                lines.push(line(&head[start..after], encoding, false));
                start = after;
            }
            (lines.len() as u64) < known
        });
        if (lines.len() as u64) < known && start < usable {
            lines.push(line(&head[start..usable], encoding, !complete));
        }
        lines.truncate(known as usize);
        for (at, chunk) in lines.chunks(PAGE as usize).enumerate() {
            let page = Page {
                bytes: weight(chunk),
                lines: chunk.to_vec(),
                coloured: false,
                whole: complete || chunk.len() == PAGE as usize,
                used: 0,
            };
            state.keep(at as u64, page);
        }
    }

    /// Whether the whole file has been counted.
    pub fn is_complete(&self) -> bool {
        self.state.lock().index.complete
    }

    /// Counts what may be counted before anybody scrolls, and calls back after each stretch.
    ///
    /// Of a file on this PC that is all, or the first [`COUNTED_AT_FIRST`] bytes. Over a network it would be a transfer
    /// that nobody asked for, and out of an archive all of it in memory: there it is what [fills](FILLS) a view, and the
    /// rest is counted as far as somebody scrolls.
    pub fn count_first(&self, cancel: &Cancel, mut counted: impl FnMut()) -> Result<(), Fail> {
        while self.counts_on() && self.count_more(cancel)? {
            counted();
        }
        Ok(())
    }

    /// Whether [`count_first`](Self::count_first) has not come to its end.
    fn counts_on(&self) -> bool {
        let index = self.state.lock().index;
        if self.source.reach() == Reach::Local && !self.source.keeps_what_it_reads() {
            return !index.complete && index.counted < COUNTED_AT_FIRST;
        }
        !index.complete && index.known() < FILLS.0 && index.counted < FILLS.1
    }

    /// Bytes that were not counted yet.
    fn left(&self, index: &Index) -> u64 {
        self.source.len().saturating_sub(index.counted)
    }

    /// How much of them can be scrolled to.
    fn farther(&self) -> u64 {
        if self.source.reach() == Reach::Remote || self.source.keeps_what_it_reads() {
            FARTHER
        } else {
            u64::MAX
        }
    }

    /// Whether there is a colouring for this file.
    pub fn is_coloured(&self) -> bool {
        self.colours.get().is_some()
    }

    /// Counts the next stretch of the file. `false` when there is no more.
    pub fn count_more(&self, cancel: &Cancel) -> Result<bool, Fail> {
        let _one_at_a_time = self.counting.lock();
        // Counted apart, because the window asks for lines meanwhile. Nobody else changes it.
        let mut index = self.state.lock().index;
        if index.complete {
            return Ok(false);
        }
        let step = match self.source.reach() {
            Reach::Local | Reach::CloudPlaceholder => STEP,
            Reach::Share => STEP / 4,
            Reach::Remote => BLOCK,
        };
        // Nothing is left over that is smaller than a step: nobody would know that there are lines in it.
        let left = self.source.len().saturating_sub(index.counted);
        let step = if left < 2 * step as u64 {
            2 * step
        } else {
            step
        };
        let chunk = self
            .source
            .read_up_to(index.counted, step, cancel)
            .inspect_err(|_| self.failed.store(!cancel.is_cancelled(), Relaxed))?;
        self.failed.store(false, Relaxed);
        let before = index.count(&chunk, self.source.len());
        let mut state = self.state.lock();
        state.index = index;
        state.before.extend(before);
        // What was the unfinished last line has to be read again.
        let unfinished: Vec<u64> = state
            .pages
            .iter()
            .filter(|(_, page)| !page.whole)
            .map(|(at, _)| *at)
            .collect();
        for at in unfinished {
            if let Some(page) = state.pages.remove(&at) {
                state.bytes -= page.bytes;
            }
        }
        Ok(!index.complete)
    }

    /// Reads and decodes one page. `None` when it is past the end.
    fn load(
        &self,
        at: u64,
        last: &mut LastBlock,
        cancel: &Cancel,
    ) -> Result<Option<Vec<TextLine>>, Fail> {
        let first = at * PAGE;
        let (ends, encoding, mark, known, block, skip) = {
            let state = self.state.lock();
            let known = state.index.known();
            if first >= known {
                return Ok(None);
            }
            // Line n starts after the nth line end, which is in the last block that has fewer than n before it.
            let block = state
                .before
                .partition_point(|&n| n < first)
                .saturating_sub(1);
            let skip = first - state.before.get(block).copied().unwrap_or(0);
            let index = &state.index;
            (index.ends, index.encoding, index.mark, known, block, skip)
        };
        let want = (known - first).min(PAGE) as usize;
        let mut lines = Vec::with_capacity(want);
        let mut offset = block as u64 * BLOCK as u64;
        let mut skip = skip;
        let mut current: Vec<u8> = Vec::new();
        let mut started = first == 0;
        if started {
            offset = 0;
        }
        while lines.len() < want {
            cancel.check()?;
            let chunk = last.read(&*self.source, offset, cancel)?;
            if chunk.is_empty() {
                break;
            }
            let base = offset;
            offset += chunk.len() as u64;
            let mut start = 0;
            if base == 0 && mark > 0 {
                start = mark.min(chunk.len());
            }
            ends.each(chunk, |after| {
                if !started {
                    skip -= 1;
                    start = after;
                    started = skip == 0;
                    return true;
                }
                if after <= start {
                    return true;
                }
                add(&mut current, &chunk[start..after]);
                lines.push(line(&current, encoding, false));
                current.clear();
                start = after;
                lines.len() < want
            });
            if started && lines.len() < want {
                add(&mut current, &chunk[start..]);
                if current.len() >= MOST_BYTES {
                    // The rest of this line is not shown: go on with the block that has its end.
                    let state = self.state.lock();
                    let next = (offset / BLOCK as u64) as usize;
                    let done = first + lines.len() as u64;
                    let to = state.before.partition_point(|&n| n <= done);
                    // `to` is the first block with more line ends before it, so the end is in the one before that.
                    if to > next + 1 {
                        offset = (to - 1) as u64 * BLOCK as u64;
                    } else if to >= state.before.len() && state.index.lines <= done {
                        break; // it never ends
                    }
                }
            }
        }
        if lines.len() < want && !current.is_empty() {
            let more = offset < self.source.len();
            lines.push(line(&current, encoding, more));
        }
        Ok(Some(lines))
    }

    /// Reads one line to its end, or `most` bytes of it.
    fn read_line(&self, line: u64, most: usize, cancel: &Cancel) -> Result<String, Fail> {
        let (ends, encoding, mark, block, mut skip) = {
            let state = self.state.lock();
            // As in `load`.
            let block = state
                .before
                .partition_point(|&n| n < line)
                .saturating_sub(1);
            let skip = line - state.before.get(block).copied().unwrap_or(0);
            let index = &state.index;
            (index.ends, index.encoding, index.mark, block, skip)
        };
        let mut offset = block as u64 * BLOCK as u64;
        let mut started = line == 0;
        let mut bytes: Vec<u8> = Vec::new();
        while bytes.len() < most {
            cancel.check()?;
            let chunk = self.source.read_up_to(offset, BLOCK, cancel)?;
            if chunk.is_empty() {
                break;
            }
            let mut start = if offset == 0 {
                mark.min(chunk.len())
            } else {
                0
            };
            offset += chunk.len() as u64;
            let mut end = None;
            ends.each(&chunk, |after| {
                if !started {
                    skip -= 1;
                    start = after;
                    started = skip == 0;
                } else if after > start {
                    end = Some(after);
                }
                end.is_none()
            });
            if started {
                bytes.extend_from_slice(&chunk[start..end.unwrap_or(chunk.len())]);
            }
            if end.is_some() {
                break;
            }
        }
        bytes.truncate(most);
        let text = encoding.decode(&bytes);
        Ok(text.trim_end_matches(['\r', '\n']).to_owned())
    }

    /// Loads the pages of a range that are missing.
    fn load_missing(
        &self,
        range: Range<u64>,
        last: &mut LastBlock,
        cancel: &Cancel,
    ) -> Result<(), Fail> {
        for at in range.start / PAGE..range.end.div_ceil(PAGE) {
            if self.state.lock().pages.contains_key(&at) {
                continue;
            }
            let Some(lines) = self.load(at, last, cancel)? else {
                break;
            };
            let mut state = self.state.lock();
            let page = Page {
                bytes: weight(&lines),
                whole: state.index.complete || lines.len() == PAGE as usize,
                lines,
                coloured: false,
                used: 0,
            };
            state.keep(at, page);
        }
        Ok(())
    }

    /// Colours the lines of a range, and everything before it that hasn't been. Stops when `enough` says so.
    ///
    /// Returns whether it got to the end of the range.
    pub fn colour(
        &self,
        range: Range<u64>,
        cancel: &Cancel,
        mut enough: impl FnMut() -> bool,
    ) -> Result<bool, Fail> {
        let Some(colours) = self.colours.get() else {
            return Ok(true);
        };
        let parsed = &colours.pages;
        let mut done = colours.done.lock();
        let colours = done.get_or_insert_with(|| Colours::new(colours.syntax.clone()));
        let known = self.state.lock().index.known();
        let last = range.end.min(known).div_ceil(PAGE);
        // What a line looks like depends on everything above it, so begin where the parser has been.
        let first = (range.start / PAGE).min(colours.pages() as u64);
        let mut block = LastBlock::default();
        for at in first..last {
            if self.state.lock().pages.get(&at).is_some_and(|p| p.coloured) {
                continue;
            }
            if enough() {
                return Ok(false);
            }
            cancel.check()?;
            self.load_missing(at * PAGE..(at + 1) * PAGE, &mut block, cancel)?;
            let lines = match self.state.lock().pages.get(&at) {
                Some(page) if page.whole => page.lines.clone(),
                _ => return Ok(false),
            };
            let spans = colours.page(at as usize, &lines);
            parsed.store(colours.pages(), Relaxed);
            let mut state = self.state.lock();
            let tick = state.touch();
            let mut change = 0;
            if let Some(page) = state.pages.get_mut(&at) {
                for (line, spans) in page.lines.iter_mut().zip(spans) {
                    line.spans = spans.into();
                }
                page.coloured = true;
                page.used = tick;
                let bytes = weight(&page.lines);
                change = bytes - page.bytes;
                page.bytes = bytes;
            }
            state.bytes += change;
        }
        Ok(true)
    }
}

/// Adds to a line that is being put together, up to what will be shown of it.
fn add(line: &mut Vec<u8>, more: &[u8]) {
    let room = MOST_BYTES.saturating_sub(line.len());
    line.extend_from_slice(&more[..room.min(more.len())]);
}

/// Decodes one line. `goes_on` says that the file has more of it than `bytes`.
fn line(bytes: &[u8], encoding: Charset, goes_on: bool) -> TextLine {
    let part = &bytes[..bytes.len().min(MOST_BYTES)];
    let text = encoding.decode(part);
    let body = text.trim_end_matches(['\r', '\n']);
    let mut cut = goes_on || part.len() < bytes.len() || (part.len() == MOST_BYTES);
    let end = match body.char_indices().nth(MOST_CHARS) {
        Some((end, _)) => {
            cut = true;
            end
        }
        None => body.len(),
    };
    let body = &body[..end];
    let odd = |c: char| c.is_ascii_control() && c != '\t';
    let text: Arc<str> = if body.contains(odd) {
        // Escape sequences in logs and the like, as visible signs: a text layout would drop or misplace them.
        body.chars()
            .map(|c| match c {
                c if !odd(c) => c,
                '\x7F' => '\u{2421}',
                c => char::from_u32(0x2400 + c as u32).unwrap_or(char::REPLACEMENT_CHARACTER),
            })
            .collect::<String>()
            .into()
    } else {
        body.into()
    };
    TextLine {
        rtl: is_rtl(&text),
        text,
        spans: Arc::default(),
        cut,
    }
}

/// Whether the first letter that has a direction is Hebrew, Arabic or another script written from right to left.
pub fn is_rtl(text: &str) -> bool {
    if text.is_ascii() {
        return false;
    }
    for c in text.chars() {
        match c as u32 {
            0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC | 0x1_0800..=0x1_0FFF => {
                if c.is_alphabetic() {
                    return true;
                }
            }
            0x200F => return true,  // right-to-left mark
            0x200E => return false, // left-to-right mark
            _ if c.is_alphabetic() => return false,
            _ => {}
        }
    }
    false
}

impl TextDoc for TextFile {
    fn line_count(&self) -> (u64, bool) {
        let state = self.state.lock();
        (state.index.known(), state.index.complete)
    }

    fn about_lines(&self) -> Option<u64> {
        let index = self.state.lock().index;
        if index.complete || index.lines < FEW || self.counts_on() {
            return None;
        }
        Some(index.after(self.left(&index)))
    }

    fn lines_to_scroll(&self) -> u64 {
        let index = self.state.lock().index;
        let lines = index.after(self.left(&index).min(self.farther()));
        if index.complete || self.failed.load(Relaxed) || self.counts_on() {
            return lines;
        }
        // Always more than are known, however few the lines so far promise: who gets there asks for them, and only then are
        // they looked for.
        lines.max(index.known() + 1).max(ROOM)
    }

    fn scrolls_to_end(&self) -> bool {
        let index = self.state.lock().index;
        index.complete || self.left(&index) <= self.farther()
    }

    fn may_come(&self, line: u64) -> bool {
        let index = self.state.lock().index;
        !index.complete && line >= index.known() && !self.failed.load(Relaxed)
    }

    fn lines(&self, range: Range<u64>) -> Vec<Option<TextLine>> {
        let mut state = self.state.lock();
        let now = state.touch();
        let range = range.start..range.end.min(state.index.known()).max(range.start);
        range
            .map(|n| {
                let page = state.pages.get_mut(&(n / PAGE))?;
                page.used = now;
                page.lines.get((n % PAGE) as usize).cloned()
            })
            .collect()
    }

    fn fetch(&self, range: Range<u64>, cancel: &Cancel) -> Result<(), Fail> {
        while self.state.lock().index.known() < range.end && self.count_more(cancel)? {}
        self.load_missing(range.clone(), &mut LastBlock::default(), cancel)?;
        // Coloured before it is shown, if that is quick. Otherwise as far as it got, and the rest the next time.
        let start = std::time::Instant::now();
        self.colour(range, cancel, || start.elapsed() > super::COLOUR_BUDGET)?;
        Ok(())
    }

    fn whole_line(&self, line: u64, most: usize, cancel: &Cancel) -> Result<Option<String>, Fail> {
        self.read_line(line, most, cancel).map(Some)
    }

    fn wants(&self, range: Range<u64>) -> bool {
        let state = self.state.lock();
        if !state.index.complete && state.index.known() < range.end {
            return true;
        }
        let end = range.end.min(state.index.known());
        let mut pages = range.start / PAGE..end.div_ceil(PAGE);
        pages.any(|at| match state.pages.get(&at) {
            Some(page) => self.colours.get().is_some() && !page.coloured && page.whole,
            None => true,
        })
    }

    fn reopen_as(&self, label: &str) -> Option<Arc<dyn TextDoc>> {
        let encoding = Charset::for_label(label)?;
        let state = self.state.lock();
        let ends = if encoding.wide().is_some() {
            Ends::of(encoding, &[])
        } else {
            match state.index.ends {
                Ends::Byte(b) => Ends::Byte(b),
                Ends::Wide { .. } => Ends::Byte(b'\n'),
            }
        };
        let guess = encoding::Guess {
            encoding,
            mark: state.index.mark,
            open: false,
            exact: false,
        };
        // The lines are where they were, unless the letters have another width now.
        let new = if ends == state.index.ends {
            let index = Index {
                encoding,
                open: false,
                exact: false,
                ..state.index
            };
            State::new(index, state.before.clone())
        } else {
            State::new(Index::new(guess, ends), Vec::new())
        };
        let new = Self {
            source: self.source.clone(),
            made_up: self.made_up,
            state: Mutex::new(new),
            counting: Mutex::new(()),
            failed: AtomicBool::new(false),
            colours: OnceLock::new(),
        };
        if let Some(colours) = self.colours.get() {
            new.set_syntax(colours.syntax.clone());
        }
        Some(Arc::new(new))
    }

    fn cut(&self) -> Option<Cut> {
        self.source.cut()
    }

    fn is_editable(&self) -> bool {
        !self.made_up
            && self.source.len() <= super::LARGEST_EDITED
            && self.source.cut().is_none()
            && self.state.lock().index.exact
    }

    fn encoding(&self) -> Arc<str> {
        self.state.lock().index.encoding.name().into()
    }

    fn byte_len(&self) -> usize {
        let colours = self.colours.get();
        let parsed = colours.map_or(0, |c| c.pages.load(Relaxed)) * PARSED;
        let state = self.state.lock();
        state.bytes + state.before.len() * 8 + parsed + self.source.held_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;
    use encoding_rs::{UTF_8, WINDOWS_1255};
    use std::{io, path::Path, sync::atomic::AtomicU64};

    fn open(bytes: &[u8]) -> TextFile {
        let source: Arc<dyn ByteSource> = Arc::new(MemSource::new(bytes));
        let head = source.read_up_to(0, BLOCK, &Cancel::new()).unwrap();
        TextFile::new(source, &head, None)
    }

    fn all(file: &TextFile) -> Vec<String> {
        let cancel = Cancel::new();
        while file.count_more(&cancel).unwrap() {}
        let count = file.line_count().0;
        let mut out = Vec::new();
        for start in (0..count).step_by(100) {
            let range = start..(start + 100).min(count);
            file.fetch(range.clone(), &cancel).unwrap();
            assert!(!file.wants(range.clone()));
            for line in file.lines(range) {
                out.push(line.unwrap().text.to_string());
            }
        }
        out
    }

    #[test]
    fn line_ends() {
        for (text, lines) in [
            ("", vec![]),
            ("a", vec!["a"]),
            ("a\n", vec!["a"]),
            ("a\r\nb", vec!["a", "b"]),
            ("\n\n", vec!["", ""]),
            ("a\rb\rc", vec!["a", "b", "c"]),
            ("\u{FEFF}first\nשורה", vec!["first", "שורה"]),
            ("\u{FEFF}", vec![]),
        ] {
            assert_eq!(all(&open(text.as_bytes())), lines, "{text:?}");
        }
    }

    #[test]
    fn like_the_simple_way() {
        // Lines of all lengths, so that they start and end everywhere in the blocks.
        let mut text = String::new();
        let mut seed = 7u64;
        for n in 0..40_000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = (seed >> 40) % 60;
            text += &format!("{n}");
            text.extend(std::iter::repeat_n('é', len as usize));
            text.push('\n');
        }
        let expected: Vec<&str> = text.lines().collect();
        assert!(all(&open(text.as_bytes())) == expected);
        for big in [false, true] {
            let wide: Vec<u8> = text
                .encode_utf16()
                .flat_map(|u| {
                    if big {
                        u.to_be_bytes()
                    } else {
                        u.to_le_bytes()
                    }
                })
                .collect();
            let file = open(&wide);
            assert_eq!(&*file.encoding(), if big { "UTF-16BE" } else { "UTF-16LE" });
            assert!(all(&file) == expected);
        }
    }

    #[test]
    fn jumps_anywhere() {
        let text: String = (0..200_000).map(|n| format!("line {n}\n")).collect();
        let file = open(text.as_bytes());
        let cancel = Cancel::new();
        assert!(!file.line_count().1);
        for at in [150_000u64, 3, 199_990, 77_777] {
            file.fetch(at..at + 10, &cancel).unwrap();
            let lines = file.lines(at..at + 10);
            assert_eq!(&*lines[0].as_ref().unwrap().text, format!("line {at}"));
            assert_eq!(
                &*lines[9].as_ref().unwrap().text,
                format!("line {}", at + 9)
            );
        }
        assert_eq!(file.line_count(), (200_000, true));
        // With the text itself, which is in memory here.
        assert_eq!(
            (file.lines_to_scroll(), file.about_lines()),
            (200_000, None)
        );
        let held = file.byte_len() - text.len();
        assert!(held < KEPT + (1 << 20), "{held}");
        assert!(file.lines(199_999..200_005).len() == 1);
    }

    #[test]
    fn endless_lines_are_cut() {
        let long = "x".repeat(700_000);
        let text = format!("first\n{long}\nsecond\n{long}");
        let file = open(text.as_bytes());
        // It can be shown before the line's end was found.
        assert_eq!(file.line_count(), (2, false));
        assert!(file.lines(1..2)[0].as_ref().unwrap().cut);
        let lines = all(&file);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[2], "second");
        assert_eq!((lines[1].len(), lines[3].len()), (MOST_CHARS, MOST_CHARS));
        assert!(file.lines(3..4)[0].as_ref().unwrap().cut);
        assert!(!file.lines(2..3)[0].as_ref().unwrap().cut);

        // All of it is there for whoever copies it.
        let whole = |line, most| {
            file.whole_line(line, most, &Cancel::new())
                .unwrap()
                .unwrap()
        };
        assert_eq!(whole(1, usize::MAX), long);
        assert_eq!(whole(3, usize::MAX), long);
        assert_eq!(whole(0, usize::MAX), "first");
        assert_eq!(whole(2, usize::MAX), "second");
        assert_eq!(whole(1, 100_000).len(), 100_000);
    }

    #[test]
    fn whole_lines_of_wide_text() {
        let long = "\u{5d0}b".repeat(40_000);
        let text = format!("\u{feff}{long}\r\nx\r\n");
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let file = open(&bytes);
        assert!(file.lines(0..1)[0].as_ref().unwrap().cut);
        let whole = file.whole_line(0, usize::MAX, &Cancel::new()).unwrap();
        assert_eq!(whole.as_deref(), Some(long.as_str()));
    }

    /// Pretends to be 3 GB of the same line, and counts what is read. Fails while the last number isn't zero.
    struct Huge(AtomicU64, Reach, AtomicU64);
    const LINE: &[u8] = b"2026-12-24 08:00:00 INFO the same line again and again, 64 bytes\n";

    impl ByteSource for Huge {
        fn len(&self) -> u64 {
            LINE.len() as u64 * 50_000_000
        }
        fn local_path(&self) -> Option<&Path> {
            None
        }
        fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
            if cancel.is_cancelled() || self.2.load(Relaxed) > 0 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let count = (buf.len() as u64).min(self.len() - offset) as usize;
            for (i, b) in buf[..count].iter_mut().enumerate() {
                *b = LINE[((offset + i as u64) % LINE.len() as u64) as usize];
            }
            self.0.fetch_add(count as u64, Relaxed);
            Ok(count)
        }
        fn reach(&self) -> Reach {
            self.1
        }
    }

    #[test]
    fn huge_files_open_at_once() {
        let source = Arc::new(Huge(AtomicU64::new(0), Reach::Local, AtomicU64::new(0)));
        let head = source.read_up_to(0, BLOCK, &Cancel::new()).unwrap();
        let file = TextFile::new(source.clone(), &head, None);
        assert!(file.line_count().0 > 900);
        assert!(file.lines(0..50).iter().all(Option::is_some));
        assert_eq!(source.0.load(Relaxed), BLOCK as u64);
        file.fetch(100_000..100_050, &Cancel::new()).unwrap();
        assert!(source.0.load(Relaxed) < 10 << 20);
    }

    /// Selecting it reads the first part, and scrolling as far as somebody scrolls.
    #[test]
    fn huge_files_are_counted_as_far_as_they_are_scrolled() {
        let source = Arc::new(Huge(AtomicU64::new(0), Reach::Local, AtomicU64::new(0)));
        let read = || source.0.load(Relaxed);
        let head = source.read_up_to(0, BLOCK, &Cancel::new()).unwrap();
        let file = TextFile::new(source.clone(), &head, None);
        assert_eq!(file.about_lines(), None, "in a moment it is known better");
        file.count_first(&Cancel::new(), || {}).unwrap();
        assert!(read() < COUNTED_AT_FIRST + (2 << 20), "{}", read());
        let near = |lines: u64, all: u64| lines.abs_diff(all) < all / 100;
        assert!(near(file.lines_to_scroll(), 50_000_000));
        assert!(near(file.about_lines().unwrap(), 50_000_000));
        assert!(!file.line_count().1);

        // Far away: it may come, is asked for, and is there. Not more is read for it than there is before it.
        let far = 1_000_000;
        assert!(file.may_come(far) && file.wants(far..far + 50) && !file.may_come(5));
        file.fetch(far..far + 50, &Cancel::new()).unwrap();
        assert!(file.lines(far..far + 50).iter().all(Option::is_some));
        assert!(!file.may_come(far));
        assert!(read() < (far + 50) * LINE.len() as u64 + (4 << 20));

        // Nobody waits for ever for what can't be read.
        source.2.store(1, Relaxed);
        assert!(file.fetch(2_000_000..2_000_010, &Cancel::new()).is_err());
        assert!(!file.may_come(2_000_000));
        let gone = Cancel::new();
        gone.cancel();
        source.2.store(0, Relaxed);
        file.fetch(1_100_000..1_100_010, &Cancel::new()).unwrap();
        assert!(file.may_come(2_000_000));
        assert!(file.fetch(2_000_000..2_000_010, &gone).is_err());
        assert!(file.may_come(2_000_000), "somebody scrolled on");
    }

    /// Where each byte is a request, or stays in memory, the bar grows a part at a time.
    #[test]
    fn little_of_a_far_file_can_be_jumped_to() {
        for (reach, bar) in [
            (Reach::Share, 50_000_000),
            (Reach::Remote, (FARTHER + BLOCK as u64) / 65),
        ] {
            let source = Arc::new(Huge(AtomicU64::new(0), reach, AtomicU64::new(0)));
            let head = source.read_up_to(0, BLOCK, &Cancel::new()).unwrap();
            let file = TextFile::new(source.clone(), &head, None);
            file.count_first(&Cancel::new(), || {}).unwrap();
            assert_eq!(
                source.0.load(Relaxed),
                BLOCK as u64,
                "nobody asked for more"
            );
            let lines = file.lines_to_scroll();
            assert!(lines.abs_diff(bar) < bar / 100, "{lines} {bar}");
            assert!(file.about_lines().unwrap() > 49_000_000);
        }
        // One endless line: nothing says how many there are.
        let file = open("x".repeat(BLOCK * 3).as_bytes());
        assert_eq!((file.lines_to_scroll(), file.about_lines()), (1, None));
    }

    /// The colours need every line, and there are many pages in a block.
    #[test]
    fn a_block_is_read_once_for_its_pages() {
        let source = Arc::new(Huge(AtomicU64::new(0), Reach::Local, AtomicU64::new(0)));
        let head = source.read_up_to(0, BLOCK, &Cancel::new()).unwrap();
        let file = TextFile::new(source.clone(), &head, None);
        while file.line_count().0 < 9000 {
            file.count_more(&Cancel::new()).unwrap();
        }
        let before = source.0.load(Relaxed);
        file.fetch(1000..9000, &Cancel::new()).unwrap();
        // 125 pages in 8 blocks. Where two meet, the page takes both.
        assert!(source.0.load(Relaxed) - before < 26 * BLOCK as u64);
    }

    #[test]
    fn code_pages() {
        let hebrew = "שלום, זו רשימת ציוד\nמדפסת, מחשב נייד, כיסא\n";
        let (bytes, _, _) = WINDOWS_1255.encode(hebrew);
        let file = open(&bytes);
        assert_eq!(all(&file), hebrew.lines().collect::<Vec<_>>());
        assert!(file.lines(0..1)[0].as_ref().unwrap().rtl);

        // Other letters turn up only after a long stretch of ASCII.
        let mut late = "plain ascii line\n".repeat(20_000).into_bytes();
        late.extend_from_slice(&bytes);
        let file = open(&late);
        assert_eq!(&*file.encoding(), "UTF-8");
        let lines = all(&file);
        assert_eq!(lines[20_000], "שלום, זו רשימת ציוד");
        assert_ne!(&*file.encoding(), "UTF-8");

        // A stray byte in it doesn't turn all the rest into nonsense.
        let mut late = "plain ascii line\n".repeat(20_000).into_bytes();
        late.extend_from_slice(b"\xFF ");
        late.extend_from_slice(hebrew.as_bytes());
        let lines = all(&open(&late));
        assert_eq!(lines[20_000], "\u{FFFD} שלום, זו רשימת ציוד");
        let file = open(&[b"plain ascii line\n".repeat(20_000), bytes.to_vec()].concat());
        let lines = all(&file);

        // The person knows better.
        let greek = file.reopen_as("windows-1253").unwrap();
        assert_eq!(&*greek.encoding(), "Windows-1253");
        greek.fetch(20_000..20_001, &Cancel::new()).unwrap();
        assert_ne!(
            greek.lines(20_000..20_001)[0].as_ref().unwrap().text,
            lines[20_000].as_str().into()
        );
        assert_eq!(greek.line_count(), file.line_count());
        assert!(file.reopen_as("no-such-encoding").is_none());
        for name in crate::model::ENCODINGS {
            let as_shown = file.reopen_as(name).unwrap().encoding();
            assert!(as_shown.eq_ignore_ascii_case(name), "{as_shown}");
        }
        assert_eq!(UTF_8.name(), "UTF-8");
    }

    #[test]
    fn directions_and_control_characters() {
        assert!(is_rtl("  123 שלום hello"));
        assert!(!is_rtl("hello שלום"));
        assert!(!is_rtl("123 — 456"));
        assert!(is_rtl("مرحبا"));
        assert_eq!(all(&open(b"a\x1B[31mb\tc")), ["a\u{241B}[31mb\tc"]);
    }
}
