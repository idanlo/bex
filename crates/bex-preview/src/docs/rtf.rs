//! RTF as blocks: paragraphs, headings, lists and simple tables, with bold, colours, links and direction. Pictures are
//! only named, and headers and notes are left out. Nothing in a file is fetched or run: embedded objects are passed over.

use std::{collections::HashMap, sync::Arc};

use encoding_rs::{Encoding, MACINTOSH, UTF_8, WINDOWS_1252};

use super::{
    cost,
    docx::{link_of, symbol},
    parts::apart,
    rich::starts_rtl,
};
use crate::{
    api::{ByteSource, Cancel, Content, Cost, Fail, FileKind, Provider, Request, Tier},
    model::{Align, Block, Marker, Rich, RunStyle},
};

/// Read at a time.
const PIECE: usize = 256 << 10;
/// Groups in groups. What is deeper changes nothing about the text around it.
const DEEPEST: usize = 1000;
/// What the text of a document may take in memory.
const MOST: usize = 32 << 20;
/// What a paragraph, a cell or a change of the look takes besides its text.
const PIECE_OF_TEXT: usize = 64;

/// Shows RTF files.
pub struct RtfProvider;

impl Provider for RtfProvider {
    fn name(&self) -> &'static str {
        "rtf"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Rtf
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        (tier == Tier::Full).then(|| cost(req, 1 << 20))
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        emit(Content::Blocks(apart(read(&*req.source, &req.cancel)?)));
        Ok(())
    }
}

/// The bytes of the file, one after the other.
struct Input<'a> {
    source: &'a dyn ByteSource,
    cancel: &'a Cancel,
    buffer: Vec<u8>,
    /// Where the buffer starts in the file, and how much of it has been taken.
    start: u64,
    taken: usize,
}

impl Input<'_> {
    fn peek(&mut self) -> Result<Option<u8>, Fail> {
        if self.taken >= self.buffer.len() {
            self.start += self.taken as u64;
            self.taken = 0;
            self.buffer = self.source.read_up_to(self.start, PIECE, self.cancel)?;
        }
        Ok(self.buffer.get(self.taken).copied())
    }

    fn next(&mut self) -> Result<Option<u8>, Fail> {
        let byte = self.peek()?;
        self.taken += usize::from(byte.is_some());
        Ok(byte)
    }

    /// Passes over bytes that are no text.
    fn pass(&mut self, count: usize) {
        self.taken += count;
    }

    /// `b0` in `\b0`, after the backslash: the word, its number, and the space that ends it.
    fn word(&mut self) -> Result<(String, Option<i32>), Fail> {
        let mut word = String::new();
        while let Some(letter) = self.peek()?.filter(u8::is_ascii_alphabetic) {
            if word.len() < 32 {
                word.push(letter.into());
            }
            self.taken += 1;
        }
        let negative = self.peek()? == Some(b'-');
        self.taken += usize::from(negative);
        let mut number = None;
        while let Some(digit) = self.peek()?.filter(u8::is_ascii_digit) {
            let digit = i32::from(digit - b'0');
            let before: i32 = number.unwrap_or(0);
            number = Some(before.saturating_mul(10).saturating_add(digit));
            self.taken += 1;
        }
        if self.peek()? == Some(b' ') {
            self.taken += 1;
        }
        Ok((word, number.map(|n| if negative { -n } else { n })))
    }
}

/// What the text of a group is.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Text,
    /// What stands before an item of a list, written out for programs that don't know lists.
    Marker,
    /// What a field does: `HYPERLINK "https://example.com"`.
    Instruction,
    Fonts,
    Colors,
    Styles,
    Skipped,
}

#[derive(Clone, Copy)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    hidden: bool,
    shift: i8,
    color: usize,
    font: i32,
    /// In half points.
    size: u32,
}

#[derive(Clone, Copy, Default)]
struct Layout {
    /// As it is on the page. `Start` is left, whatever the direction.
    align: Option<Align>,
    rtl: Option<bool>,
    level: Option<u8>,
    in_table: bool,
    depth: u8,
}

/// What a group inherits, and what is as it was before when it ends.
#[derive(Clone)]
struct State {
    place: Place,
    look: Look,
    layout: Layout,
    link: Option<Arc<str>>,
    /// How many characters stand after a `\u` for programs that don't know it.
    stand_ins: u32,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<Rich>>,
    row: Vec<Rich>,
    headers: u8,
    rtl: bool,
}

struct Reader {
    now: State,
    outer: Vec<State>,
    /// Groups that are open but not in `outer`, because there are too many.
    deeper: usize,
    /// `\*` was there: a word that we don't know starts something that isn't text.
    starred: bool,

    encoding: &'static Encoding,
    default_font: i32,
    /// `None` for fonts of signs, which have no encoding.
    fonts: HashMap<i32, Option<&'static Encoding>>,
    colors: Vec<Option<[u8; 3]>>,
    color: Option<[u8; 3]>,
    /// The styles that make headings, and their levels.
    headings: HashMap<i32, u8>,
    style: (i32, Option<u8>, String),
    instruction: String,

    /// Text that isn't decoded yet: a letter can take two bytes.
    bytes: Vec<u8>,
    /// The first half of a letter that takes two numbers.
    half: Option<u16>,
    /// Characters to leave out, because they stand in for one that was there.
    stand_ins: u32,

    text: Rich,
    /// The size of its smallest letters.
    size: u32,
    marker: Option<String>,
    pictures: usize,
    table: Table,
    blocks: Vec<Block>,
    /// Paragraphs and their sizes, and how many letters have which size: tells headings that nobody has marked.
    sizes: Vec<(usize, u32)>,
    letters: HashMap<u32, usize>,
    left: usize,
}

fn read(source: &dyn ByteSource, cancel: &Cancel) -> Result<Vec<Block>, Fail> {
    let mut input = Input {
        source,
        cancel,
        buffer: source.read_up_to(0, PIECE, cancel)?,
        start: 0,
        taken: 0,
    };
    if !input.buffer.starts_with(b"{\\rtf") {
        return Err(Fail::Unsupported);
    }
    let mut reader = Reader::new();
    while let Some(byte) = input.next()? {
        match byte {
            b'{' => reader.open(),
            b'}' => {
                reader.close();
                if reader.outer.is_empty() {
                    break; // whatever comes after the document is no part of it
                }
            }
            b'\\' => reader.control(&mut input)?,
            b'\r' | b'\n' | 0 => {}
            _ => reader.byte(byte),
        }
        if reader.left == 0 {
            return Err(Fail::Blocked("limit"));
        }
    }
    Ok(reader.finish())
}

impl Reader {
    fn new() -> Self {
        Self {
            now: State {
                place: Place::Text,
                look: Look::plain(0),
                layout: Layout::default(),
                link: None,
                stand_ins: 1,
            },
            outer: Vec::new(),
            deeper: 0,
            starred: false,
            encoding: WINDOWS_1252,
            default_font: 0,
            fonts: HashMap::new(),
            colors: Vec::new(),
            color: None,
            headings: HashMap::new(),
            style: Default::default(),
            instruction: String::new(),
            bytes: Vec::new(),
            half: None,
            stand_ins: 0,
            text: Rich::default(),
            size: u32::MAX,
            marker: None,
            pictures: 0,
            table: Table::default(),
            blocks: Vec::new(),
            sizes: Vec::new(),
            letters: HashMap::new(),
            left: MOST,
        }
    }

    fn open(&mut self) {
        self.decode();
        (self.stand_ins, self.starred) = (0, false);
        if self.outer.len() >= DEEPEST {
            self.deeper += 1;
            return;
        }
        self.outer.push(self.now.clone());
        if self.now.place == Place::Styles {
            self.style = Default::default();
        }
    }

    fn close(&mut self) {
        self.decode();
        (self.stand_ins, self.starred) = (0, false);
        if self.deeper > 0 {
            self.deeper -= 1;
        } else if let Some(outer) = self.outer.pop() {
            self.now = outer;
        }
    }

    fn byte(&mut self, byte: u8) {
        if self.stand_ins > 0 {
            self.stand_ins -= 1;
            return;
        }
        match self.now.place {
            Place::Text | Place::Marker => {
                self.bytes.push(byte);
                if self.bytes.len() > PIECE && byte.is_ascii() {
                    self.decode();
                }
            }
            Place::Instruction if self.instruction.len() < 4096 && byte.is_ascii() => {
                self.instruction.push(byte.into());
            }
            Place::Colors if byte == b';' => {
                // The first is empty: the colour that text has anyway. Near black and white are the same to us, or
                // they could not be read on a dark or a light background.
                let color = self.color.take().filter(|color| {
                    !color.iter().all(|c| *c < 0x48) && !color.iter().all(|c| *c > 0xE8)
                });
                if self.colors.len() < 4096 {
                    self.colors.push(color);
                }
            }
            Place::Styles if byte == b';' => {
                let (number, level, name) = std::mem::take(&mut self.style);
                let name = name.trim().to_ascii_lowercase();
                let named = match name.strip_prefix("heading ") {
                    Some(level) => level.parse().ok(),
                    None => (name == "title").then_some(1),
                };
                if let Some(level) = named.or(level)
                    && number >= 0
                {
                    self.headings.insert(number, level);
                }
            }
            Place::Styles if self.style.2.len() < 64 => self.style.2.push(byte.into()),
            _ => {}
        }
    }

    /// Makes letters of the bytes that were collected.
    fn decode(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.bytes);
        let font = self.fonts.get(&self.now.look.font);
        match font.copied().unwrap_or(Some(self.encoding)) {
            Some(encoding) => self.write(&encoding.decode_without_bom_handling(&bytes).0),
            None => {
                let signs = bytes.iter().map(|byte| 0xF000 + u32::from(*byte));
                let signs: String = signs.filter_map(char::from_u32).collect();
                self.write(&signs);
            }
        }
    }

    fn write(&mut self, text: &str) {
        let Look {
            bold,
            italic,
            underline,
            strike,
            hidden,
            shift,
            color,
            size,
            ..
        } = self.now.look;
        if hidden {
            return;
        }
        let shown: String = text.chars().filter_map(symbol).collect();
        self.left = self.left.saturating_sub(shown.len() + PIECE_OF_TEXT);
        match self.now.place {
            Place::Marker => self.marker.get_or_insert_default().push_str(&shown),
            Place::Text => {
                // A cell has only text, so what stands before an item is a part of it.
                if self.now.layout.in_table
                    && let Some(marker) = self.marker.take()
                {
                    let sign = match marker_of(&marker) {
                        Marker::Number(number) => format!("{number} "),
                        _ => "• ".into(),
                    };
                    self.text.push(&sign, &RunStyle::default());
                }
                let link = self.now.link.clone();
                // Links have our look, not the document's blue.
                let color = self.colors.get(color).copied().flatten();
                let style = RunStyle {
                    bold,
                    italic,
                    underline: underline && link.is_none(),
                    strike,
                    shift,
                    color: color.filter(|_| link.is_none()),
                    link,
                    ..RunStyle::default()
                };
                self.text.push(&shown, &style);
                let letters = shown.chars().filter(|c| !c.is_whitespace()).count();
                if letters > 0 {
                    self.size = self.size.min(size);
                    *self.letters.entry(size).or_default() += letters;
                }
            }
            _ => {}
        }
    }

    /// What follows a backslash.
    fn control(&mut self, input: &mut Input) -> Result<(), Fail> {
        let Some(byte) = input.peek()? else {
            return Ok(());
        };
        if byte.is_ascii_alphabetic() {
            let (word, number) = input.word()?;
            if word == "bin" {
                input.pass(usize::try_from(number.unwrap_or(0)).unwrap_or(0));
                return Ok(());
            }
            self.decode();
            self.stand_ins = 0;
            if self.now.place != Place::Skipped {
                self.word(&word, number);
            }
            return Ok(());
        }
        input.pass(1);
        match byte {
            b'\'' => {
                let mut value = 0;
                for _ in 0..2 {
                    let digit = input.peek()?.and_then(|c| char::from(c).to_digit(16));
                    let Some(digit) = digit else { return Ok(()) };
                    value = value * 16 + digit as u8;
                    input.pass(1);
                }
                self.byte(value);
            }
            b'\\' | b'{' | b'}' => self.byte(byte),
            b'*' => self.starred = true,
            b'\r' | b'\n' => self.word_alone("par"),
            b'\t' => self.word_alone("tab"),
            b'~' => self.sign("\u{A0}"),
            b'-' => self.sign("\u{AD}"),
            b'_' => self.sign("\u{2011}"),
            _ => {}
        }
        Ok(())
    }

    fn word_alone(&mut self, word: &str) {
        self.decode();
        if self.now.place != Place::Skipped {
            self.word(word, None);
        }
    }

    /// Text that has a word of its own.
    fn sign(&mut self, sign: &str) {
        self.decode();
        if self.stand_ins > 0 {
            self.stand_ins -= 1;
        } else {
            self.write(sign);
        }
    }

    fn word(&mut self, word: &str, number: Option<i32>) {
        let on = number != Some(0);
        let n = number.unwrap_or(0);
        if std::mem::take(&mut self.starred) && !matches!(word, "fldinst" | "shppict") {
            self.now.place = Place::Skipped;
            return;
        }
        match self.now.place {
            Place::Fonts => {
                match word {
                    "f" => self.style.0 = n,
                    "fcharset" => {
                        let encoding = match n {
                            1 => Some(self.encoding),
                            2 => None,
                            _ => Some(charset(n)),
                        };
                        self.fonts.insert(self.style.0, encoding);
                    }
                    _ => {}
                }
                return;
            }
            Place::Colors => {
                let part = match word {
                    "red" => 0,
                    "green" => 1,
                    "blue" => 2,
                    _ => return,
                };
                self.color.get_or_insert_default()[part] = n.clamp(0, 255) as u8;
                return;
            }
            Place::Styles => {
                match word {
                    "s" => self.style.0 = n,
                    // Styles of letters, tables and sections have numbers of their own.
                    "cs" | "ts" | "ds" => self.style.0 = -1,
                    "outlinelevel" => self.style.1 = level(n),
                    _ => {}
                }
                return;
            }
            _ => {}
        }
        let Self { now, .. } = self;
        let (look, layout) = (&mut now.look, &mut now.layout);
        match word {
            "ansi" => self.encoding = WINDOWS_1252,
            "mac" => self.encoding = MACINTOSH,
            "ansicpg" => self.encoding = codepage(n),
            "deff" => (self.default_font, look.font) = (n, n),

            "fonttbl" => now.place = Place::Fonts,
            "colortbl" => now.place = Place::Colors,
            "stylesheet" => now.place = Place::Styles,
            "pict" => {
                self.pictures += usize::from(now.place == Place::Text && !look.hidden);
                now.place = Place::Skipped;
            }
            "info" | "nonshppict" | "header" | "headerl" | "headerr" | "headerf" | "footer"
            | "footerl" | "footerr" | "footerf" | "footnote" | "filetbl" | "revtbl"
            | "nonesttables" | "xe" | "tc" => now.place = Place::Skipped,
            "listtext" | "pntext" => {
                now.place = Place::Marker;
                self.marker = Some(String::new());
            }
            "fldinst" => {
                now.place = Place::Instruction;
                self.instruction.clear();
            }
            "fldrslt" => {
                if let Some(link) = link_of(&std::mem::take(&mut self.instruction)) {
                    now.link = Some(link);
                }
            }

            "plain" => *look = Look::plain(self.default_font),
            "b" => look.bold = on,
            "i" => look.italic = on,
            "ulnone" => look.underline = false,
            "ul" | "uld" | "uldash" | "uldashd" | "uldashdd" | "uldb" | "ulth" | "ulw"
            | "ulwave" => look.underline = on,
            "strike" | "striked" => look.strike = on,
            "v" | "deleted" => look.hidden = on,
            "super" => look.shift = i8::from(on),
            "sub" => look.shift = -i8::from(on),
            "nosupersub" => look.shift = 0,
            "cf" => look.color = usize::try_from(n).unwrap_or(0),
            "f" => look.font = n,
            "fs" => look.size = number.and_then(|n| n.try_into().ok()).unwrap_or(24),

            "pard" => *layout = Layout::default(),
            "s" => layout.level = self.headings.get(&n).copied(),
            "outlinelevel" => layout.level = level(n),
            "ilvl" => layout.depth = n.clamp(0, 8) as u8,
            "intbl" => layout.in_table = on,
            "ql" => layout.align = Some(Align::Start),
            "qr" => layout.align = Some(Align::End),
            "qc" => layout.align = Some(Align::Center),
            "qj" => layout.align = Some(Align::Justify),
            "rtlpar" => layout.rtl = Some(true),
            "ltrpar" => layout.rtl = Some(false),

            "par" | "sect" | "nestrow" => self.paragraph(),
            "page" => {
                self.paragraph();
                if !self.now.layout.in_table {
                    self.end_table();
                    self.add(Block::PageBreak);
                }
            }
            "cell" => {
                let cell = self.line();
                self.table.row.push(cell);
                self.pictures = 0;
            }
            "trowd" => self.table.rtl = false,
            "rtlrow" => self.table.rtl = true,
            "trhdr" if self.table.headers as usize == self.table.rows.len() => {
                self.table.headers = self.table.headers.saturating_add(1);
            }
            "row" => {
                let row = std::mem::take(&mut self.table.row);
                self.table.rows.push(row);
                self.left = self.left.saturating_sub(PIECE_OF_TEXT);
            }

            "u" => {
                // Numbers above 32,767 are written as negative ones.
                self.letter(n as u16);
                self.stand_ins = self.now.stand_ins;
            }
            "uc" => now.stand_ins = n.clamp(0, 100) as u32,
            "line" | "lbr" => self.write("\n"),
            "tab" | "nestcell" => self.write("\t"),
            "emdash" => self.write("—"),
            "endash" => self.write("–"),
            "bullet" => self.write("•"),
            "lquote" => self.write("‘"),
            "rquote" => self.write("’"),
            "ldblquote" => self.write("“"),
            "rdblquote" => self.write("”"),
            "emspace" => self.write("\u{2003}"),
            "enspace" => self.write("\u{2002}"),
            "zwj" => self.write("\u{200D}"),
            "zwnj" => self.write("\u{200C}"),
            "ltrmark" => self.write("\u{200E}"),
            "rtlmark" => self.write("\u{200F}"),
            _ => {}
        }
    }

    /// One number of UTF-16.
    fn letter(&mut self, unit: u16) {
        let first = self.half.take();
        if (0xD800..0xDC00).contains(&unit) {
            self.half = Some(unit);
            return;
        }
        let units = first.into_iter().chain([unit]);
        let text: String = char::decode_utf16(units).filter_map(Result::ok).collect();
        self.write(&text);
    }

    /// The text since the last paragraph or cell.
    fn line(&mut self) -> Rich {
        let mut text = std::mem::take(&mut self.text);
        text.trim();
        let Layout { align, rtl, .. } = self.now.layout;
        text.rtl = rtl.unwrap_or_else(|| starts_rtl(&text.text));
        text.align = match (align, text.rtl) {
            (Some(Align::End), true) | (None, _) => Align::Start,
            // Without a direction it isn't said which side was meant for a text that runs from the right.
            (Some(Align::Start), true) if rtl.is_some() => Align::End,
            (Some(align), _) => align,
        };
        (self.marker, self.size) = (None, u32::MAX);
        self.left = self.left.saturating_sub(PIECE_OF_TEXT);
        text
    }

    fn paragraph(&mut self) {
        if self.now.layout.in_table {
            if !self.text.text.is_empty() {
                self.text.push("\n", &RunStyle::default());
            }
            self.marker = None;
            return;
        }
        let (marker, size) = (self.marker.take(), self.size);
        let text = self.line();
        let Layout { level, depth, .. } = self.now.layout;
        if !text.text.is_empty() {
            self.end_table();
            let block = match (level, marker) {
                (Some(level), _) => Block::Heading(level.clamp(1, 6), text),
                (None, Some(marker)) => Block::ListItem {
                    depth,
                    marker: marker_of(&marker),
                    text,
                },
                (None, None) => {
                    self.sizes.push((self.blocks.len(), size));
                    Block::Paragraph(text)
                }
            };
            self.add(block);
        }
        for _ in 0..std::mem::take(&mut self.pictures) {
            self.end_table();
            self.add(Block::PictureMissing("not shown in this preview".into()));
        }
    }

    fn add(&mut self, block: Block) {
        self.left = self.left.saturating_sub(size_of::<Block>());
        self.blocks.push(block);
    }

    fn end_table(&mut self) {
        let mut table = std::mem::take(&mut self.table);
        if !table.row.is_empty() {
            table.rows.push(table.row);
        }
        table.rows.retain(|row| !row.is_empty());
        let widest = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if widest == 0 {
            return;
        }
        let empty = size_of::<Rich>() * widest * table.rows.len();
        self.left = self.left.saturating_sub(empty);
        if self.left == 0 {
            return;
        }
        for row in &mut table.rows {
            row.resize(widest, Rich::default());
        }
        // A table that is all header says nothing.
        let headers = Some(table.headers).filter(|n| usize::from(*n) < table.rows.len());
        self.add(Block::Table {
            rows: table.rows,
            header_rows: headers.unwrap_or(0),
            rtl: table.rtl,
        });
    }

    fn finish(mut self) -> Vec<Block> {
        self.decode();
        self.now.layout.in_table = false;
        self.paragraph();
        self.end_table();
        // Programs without styles, WordPad for one, make a heading by making it large.
        let usual = self.letters.iter().max_by_key(|(_, letters)| **letters);
        let usual = usual.map_or(24, |(size, _)| *size);
        for (at, size) in self.sizes {
            let Some(Block::Paragraph(text)) = self.blocks.get_mut(at) else {
                continue;
            };
            let larger = |tenths: u32| size.saturating_mul(10) >= usual.saturating_mul(tenths);
            if size < u32::MAX && larger(13) && text.text.chars().count() <= 200 {
                let level = if larger(16) { 1 } else { 2 };
                self.blocks[at] = Block::Heading(level, std::mem::take(text));
            }
        }
        self.blocks
    }
}

impl Look {
    fn plain(font: i32) -> Self {
        Self {
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            hidden: false,
            shift: 0,
            color: 0,
            font,
            size: 24,
        }
    }
}

/// From `\outlinelevel`, which counts from 0 and has 9 for text.
fn level(outline: i32) -> Option<u8> {
    let level = u8::try_from(outline).ok().filter(|level| *level < 9)?;
    Some(level + 1)
}

fn marker_of(text: &str) -> Marker {
    let text = text.trim();
    // The o of a typewriter font is a bullet too.
    if text == "o" || !text.contains(char::is_alphanumeric) {
        Marker::Bullet
    } else {
        Marker::Number(text.into())
    }
}

fn codepage(number: i32) -> &'static Encoding {
    let name = match number {
        932 => "shift_jis".into(),
        936 => "gbk".into(),
        949 => "euc-kr".into(),
        950 => "big5".into(),
        10_000 => "macintosh".into(),
        65_001 => return UTF_8,
        866 => "ibm866".into(),
        _ => format!("windows-{number}"),
    };
    Encoding::for_label(name.as_bytes()).unwrap_or(WINDOWS_1252)
}

/// The encoding of the fonts that Windows made for a script.
fn charset(number: i32) -> &'static Encoding {
    codepage(match number {
        77 => 10_000,
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        _ => 1252,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{source::MemSource, testing::request};

    fn blocks(rtf: &str) -> Vec<Block> {
        read(&MemSource::new(rtf.as_bytes().to_vec()), &Cancel::new()).unwrap()
    }

    fn text(block: &Block) -> &Rich {
        match block {
            Block::Heading(_, text) | Block::Paragraph(text) => text,
            Block::ListItem { text, .. } => text,
            other => panic!("{other:?}"),
        }
    }

    fn texts(blocks: &[Block]) -> Vec<&str> {
        blocks.iter().map(|block| &*text(block).text).collect()
    }

    #[test]
    fn a_large_line_is_a_heading() {
        let all = blocks(
            "{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Segoe UI;}}{\\colortbl;\\red31\\green95\\blue191;\\red0\\green0\\blue0;}\
             \\f0\\fs40\\cf1\\b Return Policy\\b0\\par\\cf0\\fs22 Send it \\cf2 back\\cf0  in \\i thirty\\i0  days.\\par\
             \\par\n\n\\fs30 Exceptions\\par\\fs22 None at all.}garbage",
        );
        assert_eq!(
            texts(&all),
            [
                "Return Policy",
                "Send it back in thirty days.",
                "Exceptions",
                "None at all."
            ]
        );
        let Block::Heading(1, title) = &all[0] else {
            panic!("{:?}", all[0])
        };
        assert_eq!(title.runs.len(), 1);
        assert!(title.runs[0].1.bold && title.runs[0].1.color == Some([31, 95, 191]));
        assert!(matches!(&all[1], Block::Paragraph(text)
            if text.runs.len() == 1 && text.runs[0].0 == (16..22) && text.runs[0].1.italic));
        assert!(matches!(&all[2], Block::Heading(2, _)));
        assert!(matches!(&all[3], Block::Paragraph(_)));
        // All of it is large, so nothing stands out.
        assert!(matches!(
            &blocks("{\\rtf1\\fs60 Hello}")[..],
            [Block::Paragraph(_)]
        ));
    }

    #[test]
    fn letters_of_all_kinds() {
        let hebrew = "{\\rtf1\\ansi\\ansicpg1252\\deff0{\\fonttbl{\\f0\\fnil\\fcharset177 Arial;}{\\f1\\fcharset2 Symbol;}\
             {\\f2\\fcharset128 MS Gothic;}}\\pard\\rtlpar\\qr\\f0 \\'f9\\'ec\\'e5\\'ed 5\\par\
             \\pard\\ltrpar\\qr{\\f1\\'b7}\\f2\\'93\\'fa\\'96\\'7b{\\uc2\\u-10179 xx\\u-8704 \\'3f?!}\\u233?\\u233 \\b e\\par}";
        let all = blocks(hebrew);
        let (first, second) = (text(&all[0]), text(&all[1]));
        assert_eq!(
            (&*first.text, first.rtl, first.align),
            ("שלום 5", true, Align::Start)
        );
        assert_eq!((second.rtl, second.align), (false, Align::End));
        assert!(second.text.starts_with("•日本"), "{}", second.text);
        assert!(second.text.ends_with("\u{1F600}!éée"), "{}", second.text);
        let signs = blocks(
            "{\\rtf1 a\\~b\\_c\\emdash d\\{\\\\\\}\\line e\\tab f\\\ng{\\v hidden}{\\*\\unknown x}{\\info y}}",
        );
        assert_eq!(texts(&signs), ["a\u{A0}b\u{2011}c—d{\\}\ne\tf", "g"]);
    }

    #[test]
    fn lists_tables_links_and_styles() {
        let all = blocks(
            "{\\rtf1{\\stylesheet{\\ql Normal;}{\\s1\\b heading 1;}{\\s7\\outlinelevel1 Mine;}{\\*\\cs3 Strong;}}\
             \\pard\\s1 One\\par\\pard\\s7 Two\\par\\pard\\s3 Text\\par\
             {\\pntext\\f1\\'B7\\tab}{\\*\\pn\\pnlvlblt{\\pntxtb\\'B7}}bullet\\par\
             {\\listtext\\pard\\plain 2.\\tab}\\ls1\\ilvl1 number\\par\
             \\pard\\trowd\\trhdr\\cellx100\\cellx200\\pard\\intbl a\\cell b\\cell\\row\
             \\trowd\\cellx100 c\\par d\\cell\\row\\pard\
             {\\field{\\*\\fldinst{HYPERLINK \"https://example.com/a\"}}{\\fldrslt{\\ul here}}} and there\\par\
             {\\*\\shppict{\\pict\\pngblip 8950\\bin3 }}}}}{\\nonshppict{\\pict 00}}\\par}",
        );
        assert!(matches!(&all[0], Block::Heading(1, _)));
        assert!(matches!(&all[1], Block::Heading(2, _)));
        assert!(matches!(&all[2], Block::Paragraph(_)));
        assert!(matches!(
            &all[3],
            Block::ListItem {
                depth: 0,
                marker: Marker::Bullet,
                ..
            }
        ));
        assert!(
            matches!(&all[4], Block::ListItem { depth: 1, marker: Marker::Number(n), text }
            if &**n == "2." && text.text == "number")
        );
        let Block::Table {
            rows,
            header_rows: 1,
            rtl: false,
        } = &all[5]
        else {
            panic!("{:?}", all[5])
        };
        let cells = |row: usize| rows[row].iter().map(|c| &*c.text).collect::<Vec<_>>();
        assert_eq!((cells(0), cells(1)), (vec!["a", "b"], vec!["c\nd", ""]));
        let link = text(&all[6]);
        assert_eq!(link.text, "here and there");
        assert_eq!(
            link.runs[0].1.link.as_deref(),
            Some("https://example.com/a")
        );
        assert!(
            matches!(&all[7..], [Block::PictureMissing(_)]),
            "{:?}",
            &all[7..]
        );
    }

    #[test]
    fn odd_files() {
        // Cut off anywhere, or broken anywhere, it is read as far as it goes.
        let whole = b"{\\rtf1{\\fonttbl{\\f0\\fcharset2 S;}}\\trowd a\\cell{\\pict\\bin9999999 x}\\u-10179?\\'f}}";
        for cut in 5..whole.len() {
            read(&MemSource::new(whole[..cut].to_vec()), &Cancel::new()).unwrap();
        }
        let deep = format!(
            "{{\\rtf1 {}deep{} end}}",
            "{".repeat(200_000),
            "}".repeat(200_000)
        );
        assert_eq!(texts(&blocks(&deep)), ["deep end"]);
        let rows = format!("{{\\rtf1 {}}}", "\\cell\\row".repeat(2_000_000));
        let source = MemSource::new(rows.into_bytes());
        assert!(matches!(
            read(&source, &Cancel::new()),
            Err(Fail::Blocked("limit"))
        ));
        // Only the name says that it is one: it is shown as what it is.
        let req = request(*b"just text", "a.rtf", (1, 1));
        assert_eq!(req.kind, FileKind::Rtf);
        let result = RtfProvider.load(Tier::Full, &req, &mut |_| panic!());
        assert!(matches!(result, Err(Fail::Unsupported)));
        assert_eq!(FileKind::of("old.doc", b"{\\rtf1\\ansi"), FileKind::Rtf);
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(matches!(
            read(&MemSource::new(*b"{\\rtf1 x}"), &cancel),
            Err(Fail::Cancelled)
        ));
    }
}
