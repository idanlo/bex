//! Spreadsheets as tables: XLSX and XLSB row by row, XLS and ODS whole.
//!
//! The first rows of the first sheet are read and shown. The rest of a sheet follows when somebody asks for it
//! ([`TableDoc::fetch`], [`TableDoc::read_to_end`]), up to 100,000 rows or half of what is left of 64 MB for the whole
//! document: so a sheet can have 32 MB, and those after it still get something. What has been read stays in memory,
//! packed; a sheet can only be read from its start, so reading further passes over the rows that are there.
//!
//! All rows of a long sheet are half a second of work for a processor, so [`TableDoc::read_to_end`] first waits until
//! somebody has looked at the first ones for a while, or scrolls.

mod numfmt;
mod ods;

use std::{
    collections::HashMap,
    ops::Range,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use calamine::{
    Data, DataRef, Reader, SheetType, SheetVisible, Xls, XlsError, XlsOptions, Xlsb, XlsbError,
    Xlsx, XlsxError,
};
use numfmt::{NumberFormat, Region};
use parking_lot::Mutex;

use super::{
    chunk::{COLUMNS, Chunk, ROWS, widest},
    cost, csv,
    file::{self, File, Near, Switch, settled},
    package::{Package, old_container},
    xml::{Node, Xml, io_fail},
};
use crate::{
    api::{ByteSource, Cancel, Content, Cost, Fail, FileKind, Provider, Request, Tier},
    model::{LeftOut, Sheet, TableDoc, TableRow},
};

/// Where reading a sheet stops.
const MOST_ROWS: u64 = 100_000;
/// All sheets of a document together.
const MOST_BYTES: usize = 64 << 20;
/// Old files are read whole, by a reader that needs several times their size.
const LARGEST_XLS: u64 = 64 << 20;
const XLS_CELLS: usize = 8_000_000;
/// Unpacked texts and formats of a workbook, which its reader holds in up to three times as much memory. The texts of a
/// million rows of real data stay below that.
const LARGEST_TEXTS: u64 = 192 << 20;
/// Unpacked texts of a workbook that take a noticeable time to read. The names of the sheets are shown before.
const MANY_TEXTS: u64 = 4 << 20;

/// How long the first rows are looked at before the others are read.
const REST: Duration = Duration::from_secs(1);
/// How much of a sheet's part is read to learn how long its rows are: some hundred of them.
const BEGINNING: u64 = 64 << 10;
/// How far the number of rows that a file states may be from what its size says, as a factor. Longer rows further down and
/// lists behind the cells make some difference; a wrong statement mostly makes a much larger one.
const BELIEVABLE: u64 = 4;

/// Shows XLSX, XLSB, XLS and ODS files.
pub struct SheetProvider;

impl Provider for SheetProvider {
    fn name(&self) -> &'static str {
        "sheet"
    }

    fn handles(&self, kind: FileKind) -> bool {
        matches!(kind, FileKind::Xlsx | FileKind::OtherSheet)
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        (tier == Tier::Full).then(|| cost(req, 4 << 20))
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        settled(load(req, emit), &req.cancel)
    }
}

fn load(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    let region = Region::new(&*bex_platform::Services::new().format);
    let cancel = &req.cancel;
    let near = Near::new(&req.source);
    let source: &Arc<dyn ByteSource> = &match &near {
        Some(near) => near.clone(),
        None => req.source.clone(),
    };
    let near = near.as_ref().map(Arc::downgrade).unwrap_or_default();
    let head = source.read_up_to(0, 512, cancel)?;
    if !head.starts_with(b"PK") {
        return match old_container(&**source, cancel)? {
            Some(Fail::Unsupported) => old_workbook(req, source, region, emit),
            Some(fail) => Err(fail),
            // Many programs that export "Excel" write text or HTML under that name.
            None if head.trim_ascii_start().starts_with(b"<") || head.contains(&0) => {
                Err(Fail::Unsupported)
            }
            None => {
                let doc = csv::CsvDoc::open(req.source.clone(), &req.name, true, cancel)?;
                emit(Content::Table(Arc::new(doc)));
                Ok(())
            }
        };
    }
    let mut package = Package::open(source.clone(), cancel)?;
    if package.has("content.xml") {
        return ods::load(&mut package, region, emit);
    }
    let texts = ["sharedStrings", "styles"]
        .iter()
        .flat_map(|name| [format!("xl/{name}.xml"), format!("xl/{name}.bin")])
        .map(|name| package.size(&name))
        .fold(0, u64::saturating_add);
    if texts > LARGEST_TEXTS {
        return Err(Fail::Blocked("limit"));
    }
    if package.has("xl/workbook.bin") {
        let book = Book::Binary(source.clone());
        let doc = Arc::new(SheetDoc::new(Vec::new(), region, Some(book), texts).with(near));
        doc.open_book(cancel)?;
        doc.fetch(0, 0..1, cancel)?;
        emit(Content::Table(doc));
        return Ok(());
    }
    let List { sheets, charts } = sheet_list(&mut package)?;
    let (names, parts): (Vec<_>, Vec<_>) = sheets.into_iter().unzip();
    let book = Book::Closed(source.clone());
    let doc = Arc::new(SheetDoc::new(names, region, Some(book), texts).with(near));
    let mut look = |sheets: Range<usize>| -> Result<bool, Fail> {
        let mut found = false;
        for at in sheets {
            let mut what = match left_out(&mut package, &parts[at]) {
                Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                // Whether something is missing is not worth a sheet that can be read.
                Err(_) => LeftOut::default(),
                Ok(what) => what,
            };
            what.charts |= charts;
            let start = match beginning(&mut package, &parts[at], cancel) {
                Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                other => other.unwrap_or_default(),
            };
            let mirrored = start.right_to_left;
            found |= mirrored || what != LeftOut::default();
            let expected = start.expected(package.size(&parts[at]));
            let sheet = &mut doc.sheets.lock()[at];
            (sheet.left_out, sheet.right_to_left) = (what, mirrored);
            sheet.expected.get_or_insert(expected);
        }
        Ok(found)
    };
    look(0..1)?;
    if texts > MANY_TEXTS {
        emit(Content::Table(doc.clone()));
    }
    doc.fetch(0, 0..1, cancel)?;
    emit(Content::Table(doc.clone()));
    // A few small reads for each sheet, which on a slow share the first does not wait for.
    if look(1..parts.len())? {
        emit(Content::Table(doc.clone()));
    }
    Ok(())
}

/// What the workbook says about its sheets.
struct List {
    /// The ones that people see, in order: the name, and the part with the cells.
    sheets: Vec<(String, String)>,
    /// There are charts on sheets of their own.
    charts: bool,
}

fn sheet_list(package: &mut Package) -> Result<List, Fail> {
    let main = package.main_part("xl/workbook.xml")?;
    let relations = package.relations(&main)?;
    let mut xml = package.xml(&main)?.ok_or(Fail::Damaged)?;
    let (mut shown, mut all, mut charts) = (Vec::new(), Vec::new(), false);
    loop {
        match xml.next()? {
            Node::Start if xml.name() == "sheet" => {
                let visible = !matches!(xml.attr("state"), Some("hidden" | "veryHidden"));
                let relation = xml.relation("id").and_then(|id| relations.get(id));
                if let Some(other) = relation.filter(|relation| relation.kind != "worksheet") {
                    charts |= visible && other.kind == "chartsheet";
                    continue;
                }
                let name = xml.attr("name").unwrap_or_default().to_string();
                let part = relation.map(|relation| relation.target.clone());
                let sheet = (name, part.unwrap_or_default());
                if visible {
                    shown.push(sheet.clone());
                }
                all.push(sheet);
            }
            Node::Eof => break,
            _ => {}
        }
    }
    let sheets = if shown.is_empty() { all } else { shown };
    if sheets.is_empty() {
        Err(Fail::Damaged)
    } else {
        Ok(List { sheets, charts })
    }
}

/// What lies over the cells of a sheet: a drawing, which refers to what is in it.
fn left_out(package: &mut Package, sheet: &str) -> Result<LeftOut, Fail> {
    let mut what = LeftOut::default();
    let relations = package.relations(sheet)?;
    for drawing in relations.values().filter(|to| to.kind == "drawing") {
        for shape in package.relations(&drawing.target)?.values() {
            what.charts |= matches!(shape.kind.as_str(), "chart" | "chartEx");
            what.pictures |= shape.kind == "image";
        }
    }
    Ok(what)
}

/// What the start of a sheet's part says about all of it.
#[derive(Debug, Default)]
struct Beginning {
    /// It is saved with column A at the right.
    right_to_left: bool,
    /// The last row of what the file says is in use. 0 if it doesn't.
    stated: u64,
    /// The first row that is there and the last one that has been seen, by their numbers and by where they start.
    first: Option<(u64, u64)>,
    last: (u64, u64),
}

impl Beginning {
    /// The number of the last row of a part of `size` bytes, or about that. Some programs state that a sheet has one row, or
    /// all that there can be, or what it had when they began to write; so the size has its say too.
    fn expected(&self, size: u64) -> u64 {
        let Some((first, from)) = self.first else {
            return 0;
        };
        let (last, to) = self.last;
        // As many bytes for each number as until here. With a single row that is so long, its length is all there is to go by.
        let (rows, bytes) = match last - first {
            0 => (1, BEGINNING),
            rows => (rows, to - from),
        };
        let rest =
            u128::from(size.saturating_sub(to)) * u128::from(rows) / u128::from(bytes.max(1));
        // The bytes of the last row that was seen are its own.
        let guess = u64::try_from(rest)
            .unwrap_or(u64::MAX)
            .max(1)
            .saturating_add(last - 1);
        let near = guess / BELIEVABLE..=guess.saturating_mul(BELIEVABLE);
        let rows = if self.stated > 0 && near.contains(&self.stated) {
            self.stated
        } else {
            guess
        };
        rows.min(MOST_ROWS)
    }
}

/// Reads the start of a sheet's part, up to a few hundred rows.
fn beginning(package: &mut Package, sheet: &str, cancel: &Cancel) -> Result<Beginning, Fail> {
    let bytes = package.beginning(sheet, BEGINNING)?;
    let mut xml = Xml::new(&bytes[..], cancel);
    let mut all = Beginning::default();
    let mut rows = 0;
    loop {
        let at = xml.position();
        match xml.next() {
            Ok(Node::Start) => match xml.name() {
                "dimension" => {
                    // `B2:F60000`, or a single cell.
                    let end = xml.attr("ref").unwrap_or_default().rsplit(':').next();
                    let end = end
                        .unwrap_or_default()
                        .trim_start_matches(|c| !char::is_ascii_digit(&c));
                    all.stated = end.parse().unwrap_or_default();
                }
                "sheetView" => {
                    all.right_to_left = matches!(xml.attr("rightToLeft"), Some("1" | "true"));
                }
                "row" => {
                    // Without a number, or with an odd one, it is the one after the last.
                    let number = xml.attr("r").and_then(|number| number.parse().ok());
                    let number = number.filter(|number| (rows + 1..=1 << 20).contains(number));
                    rows = number.unwrap_or(rows + 1);
                    all.first.get_or_insert((rows, at));
                    all.last = (rows, at);
                }
                _ => {}
            },
            Err(Fail::Cancelled) => return Err(Fail::Cancelled),
            // It mostly ends in the middle.
            Ok(Node::Eof) | Err(_) => return Ok(all),
            Ok(_) => {}
        }
    }
}

fn old_workbook(
    req: &Request,
    source: &Arc<dyn ByteSource>,
    region: Region,
    emit: &mut dyn FnMut(Content),
) -> Result<(), Fail> {
    if req.source.len() > LARGEST_XLS {
        return Err(Fail::TooLarge(req.source.len()));
    }
    let cancel = &req.cancel;
    let mut options = XlsOptions::default();
    options.max_cells = XLS_CELLS;
    let (file, _) = file::open(source.clone(), cancel);
    let mut book = Xls::new_with_options(file, options).map_err(|error| match error {
        XlsError::Io(error) => io_fail(&error),
        XlsError::Password => Fail::Encrypted,
        XlsError::CellLimitExceeded { .. } => Fail::Blocked("limit"),
        error => {
            log::info!("sheet: {error}");
            Fail::Damaged
        }
    })?;
    let names = visible(book.sheets_metadata());
    let since_1904 = book.has_1904_epoch();
    let doc = Arc::new(SheetDoc::new(names.clone(), region, None, 0));
    let formats = Formats::new(&doc.region);
    // Whoever asks for a sheet that isn't here yet waits for this.
    let reading = doc.book.lock();
    for (at, name) in names.iter().enumerate() {
        let mut rows = Filler::new(&doc, at, u64::MAX);
        if let Ok(range) = book.worksheet_range(name) {
            let (top, left) = range.start().unwrap_or_default();
            for (row, column, value) in range.used_cells() {
                if row % 1024 == 0 {
                    cancel.check()?;
                }
                let at = (top as usize + row, left as usize + column);
                let (text, numeric) = formats.write(&borrowed(value), None, since_1904);
                if !rows.cell(at.0 as u64, at.1, &text, numeric) {
                    break;
                }
            }
        }
        rows.finish();
        if at == 0 && names.len() > 1 {
            emit(Content::Table(doc.clone()));
        }
    }
    drop(reading);
    emit(Content::Table(doc));
    Ok(())
}

fn borrowed(value: &Data) -> DataRef<'_> {
    match value {
        Data::Int(value) => DataRef::Int(*value),
        Data::Float(value) => DataRef::Float(*value),
        Data::String(text) => DataRef::SharedString(text),
        Data::Bool(value) => DataRef::Bool(*value),
        Data::DateTime(value) => DataRef::DateTime(*value),
        Data::DateTimeIso(text) => DataRef::DateTimeIso(text.clone()),
        Data::DurationIso(text) => DataRef::DurationIso(text.clone()),
        Data::Error(error) => DataRef::Error(error.clone()),
        Data::Empty => DataRef::Empty,
    }
}

fn visible(sheets: &[calamine::Sheet]) -> Vec<String> {
    let names = |hidden: bool| -> Vec<String> {
        sheets
            .iter()
            .filter(|sheet| matches!(sheet.typ, SheetType::WorkSheet | SheetType::MacroSheet))
            .filter(|sheet| hidden || sheet.visible == SheetVisible::Visible)
            .map(|sheet| sheet.name.clone())
            .collect()
    };
    let shown = names(false);
    if shown.is_empty() { names(true) } else { shown }
}

/// The file, and what the reader keeps of it: names, texts, formats.
enum Book {
    /// Not opened yet: opening reads every text in the workbook.
    Closed(Arc<dyn ByteSource>),
    Binary(Arc<dyn ByteSource>),
    Xlsx(Box<Xlsx<File>>, Switch),
    Xlsb(Box<Xlsb<File>>, Switch),
}

/// An open spreadsheet.
pub struct SheetDoc {
    region: Region,
    sheets: Mutex<Vec<State>>,
    /// Held by whoever reads. `None` when everything has been read.
    book: Mutex<Option<Book>>,
    /// What the texts of the workbook take when it is open, as far as we can tell: their size in the file.
    texts: usize,
    /// The workbook is open. To know that without waiting for whoever reads it.
    open: AtomicBool,
    /// How many are waiting to read: whoever reads to the end lets them go first.
    waiting: AtomicUsize,
    /// What the reader keeps of the file itself, for as long as there is a reader.
    near: Weak<Near>,
    /// Somebody has the first rows on the screen.
    seen: AtomicBool,
    /// Somebody has looked further than that.
    moved: AtomicBool,
}

#[derive(Default)]
struct State {
    name: Arc<str>,
    chunks: Vec<Arc<Chunk>>,
    rows: u64,
    /// The number of the last row, as far as it can be told before it has been read. Set once, so that what depends on it
    /// stays as it is.
    expected: Option<u64>,
    columns: u32,
    bytes: usize,
    complete: bool,
    capped: bool,
    widths: Arc<[u16]>,
    left_out: LeftOut,
    right_to_left: bool,
}

impl State {
    /// See [`Sheet::highest`]. It never gets less once there is something to see, and grows once at most: when the last row
    /// is known.
    fn highest(&self) -> u64 {
        if self.complete && self.rows <= ROWS as u64 {
            return self.rows; // all of it came at once
        }
        let known = match self.complete {
            true => self.rows,
            false => self.rows.min(ROWS as u64),
        };
        known.max(self.expected.unwrap_or_default())
    }
}

impl SheetDoc {
    fn new(names: Vec<String>, region: Region, book: Option<Book>, texts: u64) -> Self {
        let doc = Self {
            region,
            sheets: Mutex::default(),
            book: Mutex::new(book),
            texts: usize::try_from(texts).unwrap_or(usize::MAX),
            open: AtomicBool::new(false),
            waiting: AtomicUsize::new(0),
            near: Weak::new(),
            seen: AtomicBool::new(false),
            moved: AtomicBool::new(false),
        };
        names.iter().for_each(|name| doc.add_sheet(name));
        doc
    }

    fn with(self, near: Weak<Near>) -> Self {
        Self { near, ..self }
    }

    /// Whoever draws the rows asks for those on the screen.
    fn looked_at(&self, sheet: usize, range: &Range<u64>) {
        self.seen.store(true, Relaxed);
        if sheet > 0 || range.start > 0 {
            self.moved.store(true, Relaxed);
        }
    }

    /// Waits until the first rows have been on the screen for a while, or somebody wants to see more. It ends within a
    /// second. If nobody draws the rows, whoever asks for the end has a use for it.
    fn rest(&self, cancel: &Cancel) -> Result<(), Fail> {
        let start = Instant::now();
        while self.seen.load(Relaxed) && !self.moved.load(Relaxed) && start.elapsed() < REST {
            cancel.check()?;
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(cancel.check()?)
    }

    fn add_sheet(&self, name: &str) {
        self.sheets.lock().push(State {
            name: name.into(),
            ..Default::default()
        });
    }

    /// Opens the workbook if that hasn't happened, for the names of its sheets.
    fn open_book(&self, cancel: &Cancel) -> Result<(), Fail> {
        let mut book = self.book.lock();
        let book = book.as_mut().ok_or(Fail::Damaged)?;
        self.open(book, cancel)?;
        if let Book::Xlsb(book, _) = book {
            let names = visible(book.sheets_metadata());
            names.iter().for_each(|name| self.add_sheet(name));
        }
        Ok(())
    }

    /// Opens a workbook that isn't yet. It stays as it is if that fails or is cancelled, for the next to try.
    fn open(&self, book: &mut Book, cancel: &Cancel) -> Result<(), Fail> {
        match book {
            Book::Closed(source) => {
                let (file, switch) = file::open(source.clone(), cancel);
                *book = Book::Xlsx(Box::new(Xlsx::new(file).map_err(xlsx_fail)?), switch);
            }
            Book::Binary(source) => {
                let (file, switch) = file::open(source.clone(), cancel);
                *book = Book::Xlsb(Box::new(Xlsb::new(file).map_err(xlsb_fail)?), switch);
            }
            Book::Xlsx(..) | Book::Xlsb(..) => {}
        }
        self.open.store(true, Relaxed);
        Ok(())
    }

    /// Whether the sheet has these rows, or has no more.
    fn has(&self, sheet: usize, rows: u64) -> Result<bool, Fail> {
        let sheets = self.sheets.lock();
        let sheet = sheets.get(sheet).ok_or(Fail::Damaged)?;
        Ok(sheet.complete || sheet.rows >= rows)
    }

    /// Reads on until the sheet has `rows` rows. `false` if somebody else is waiting to read, and has to be let in.
    fn read(
        &self,
        sheet: usize,
        rows: u64,
        yields: bool,
        cancel: &Cancel,
        grown: &mut dyn FnMut(),
    ) -> Result<bool, Fail> {
        self.waiting.fetch_add(1, Relaxed);
        let lock = loop {
            let lock = self.book.try_lock_for(Duration::from_millis(5));
            if lock.is_some() || cancel.is_cancelled() {
                break lock;
            }
        };
        self.waiting.fetch_sub(1, Relaxed);
        let Some(mut lock) = lock else {
            return Err(Fail::Cancelled);
        };
        if self.has(sheet, rows)? {
            return Ok(true);
        }
        // Old and open formats are read in one go. A sheet that isn't here after that never will be.
        let book = lock.as_mut().ok_or(Fail::Damaged)?;
        self.open(book, cancel)?;
        let name = self.sheets.lock()[sheet].name.clone();
        let formats = Formats::new(&self.region);
        let mut filler = Filler::new(self, sheet, rows);
        let mut told = Instant::now();
        let mut row_before = u32::MAX;
        let mut each =
            |row: u32, column: u32, value: &DataRef, format: Option<&NumberFormat>, since_1904| {
                if row != row_before {
                    row_before = row;
                    cancel.check()?;
                    if told.elapsed() > Duration::from_millis(50) {
                        grown();
                        told = Instant::now();
                    }
                }
                if u64::from(row) < filler.skip || matches!(value, DataRef::Empty) {
                    return Ok(true);
                }
                let (text, numeric) = formats.write(value, format, since_1904);
                let more = filler.cell(row.into(), column as usize, &text, numeric);
                // Whoever waits is let in once this turn has brought something: a chunk that isn't full is read again.
                Ok::<bool, Fail>(more && !(yields && filler.kept && self.waiting.load(Relaxed) > 0))
            };
        let stated = |end: (u32, u32)| {
            // Of XLSX files more is known already.
            let rows = (u64::from(end.0) + 1).min(MOST_ROWS);
            self.sheets.lock()[sheet].expected.get_or_insert(rows);
        };
        let mut at_end = true;
        match book {
            Book::Xlsx(book, switch) => {
                switch.set(cancel);
                let since_1904 = book.has_1904_epoch();
                let mut cells = book.worksheet_cells_reader(&name).map_err(xlsx_fail)?;
                stated(cells.dimensions().end);
                let mut styles: HashMap<usize, Option<NumberFormat>> = HashMap::new();
                while let Some((cell, style)) =
                    cells.next_cell_with_style_id().map_err(xlsx_fail)?
                {
                    let format = styles.entry(style).or_insert_with(|| {
                        let format = cells.styles().get(style)?.number_format.as_ref()?;
                        (format.format_code != "General")
                            .then(|| NumberFormat::new(&format.format_code, &self.region))
                    });
                    let (row, column) = cell.get_position();
                    if !each(row, column, cell.get_value(), format.as_ref(), since_1904)? {
                        at_end = false;
                        break;
                    }
                }
            }
            Book::Xlsb(book, switch) => {
                switch.set(cancel);
                let since_1904 = book.has_1904_epoch();
                let mut cells = book.worksheet_cells_reader(&name).map_err(xlsb_fail)?;
                stated(cells.dimensions().end);
                while let Some(cell) = cells.next_cell().map_err(xlsb_fail)? {
                    let (row, column) = cell.get_position();
                    if !each(row, column, cell.get_value(), None, since_1904)? {
                        at_end = false;
                        break;
                    }
                }
            }
            Book::Closed(_) | Book::Binary(_) => {}
        }
        if at_end {
            filler.finish();
        }
        if let Some(near) = self.near.upgrade() {
            near.rest();
        }
        if self.sheets.lock().iter().all(|sheet| sheet.complete) {
            // Its texts are in the rows now.
            *lock = None;
            self.open.store(false, Relaxed);
        }
        self.has(sheet, rows)
    }
}

impl TableDoc for SheetDoc {
    fn sheets(&self) -> Arc<[Sheet]> {
        self.sheets
            .lock()
            .iter()
            .map(|sheet| Sheet {
                name: sheet.name.clone(),
                rows: sheet.rows,
                columns: sheet.columns,
                complete: sheet.complete,
                highest: sheet.highest(),
                capped: sheet.capped,
                widths: sheet.widths.clone(),
                left_out: sheet.left_out,
                right_to_left: sheet.right_to_left,
            })
            .collect()
    }

    fn rows(&self, sheet: usize, range: Range<u64>) -> Option<Arc<[TableRow]>> {
        self.looked_at(sheet, &range);
        let sheets = self.sheets.lock();
        let sheet = sheets.get(sheet).filter(|sheet| range.end <= sheet.rows)?;
        csv::gather(range, |number| sheet.chunks.get(number).cloned())
    }

    fn widths(&self, sheet: usize, range: Range<u64>) -> Option<Vec<u16>> {
        self.looked_at(sheet, &range);
        let sheets = self.sheets.lock();
        let sheet = sheets.get(sheet)?;
        widest(csv::chunks_of(range).map(|number| sheet.chunks.get(number).cloned()))
    }

    fn fetch(&self, sheet: usize, range: Range<u64>, cancel: &Cancel) -> Result<(), Fail> {
        while !self.has(sheet, range.end)? {
            // Every call starts at the top of the sheet, so each goes twice as far as the one before.
            let rows = self.sheets.lock().get(sheet).map_or(0, |sheet| sheet.rows);
            let target = range.end.max(rows * 2).next_multiple_of(ROWS as u64);
            let done = self.read(sheet, target, false, cancel, &mut || {});
            if settled(done, cancel)? {
                break;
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
        if !self.has(sheet, u64::MAX)? {
            self.rest(cancel)?;
        }
        while !self.has(sheet, u64::MAX)? {
            let done = settled(self.read(sheet, u64::MAX, true, cancel, grown), cancel)?;
            grown();
            if done {
                break;
            }
            // Whoever waits needs a moment to get in.
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn byte_len(&self) -> usize {
        let sheets: usize = self.sheets.lock().iter().map(|sheet| sheet.bytes).sum();
        let texts = if self.open.load(Relaxed) {
            self.texts
        } else {
            0
        };
        let file = self.near.upgrade().map_or(0, |near| near.own_bytes());
        sheets.saturating_add(texts).saturating_add(file)
    }
}

fn xlsx_fail(error: XlsxError) -> Fail {
    match error {
        XlsxError::Io(error) => io_fail(&error),
        XlsxError::Password => Fail::Encrypted,
        error => {
            log::info!("sheet: {error}");
            Fail::Damaged
        }
    }
}

fn xlsb_fail(error: XlsbError) -> Fail {
    match error {
        XlsbError::Io(error) => io_fail(&error),
        XlsbError::Password => Fail::Encrypted,
        error => {
            log::info!("sheet: {error}");
            Fail::Damaged
        }
    }
}

/// Puts cells into a sheet, chunk by chunk.
struct Filler<'a> {
    doc: &'a SheetDoc,
    sheet: usize,
    /// Rows that are there already.
    skip: u64,
    /// Rows at which to stop.
    until: u64,
    /// Bytes that the sheet may still take.
    left: usize,
    chunk: Chunk,
    /// The row that is being filled.
    row: u64,
    full: bool,
    /// At least one chunk went to the document.
    kept: bool,
}

impl<'a> Filler<'a> {
    fn new(doc: &'a SheetDoc, sheet: usize, until: u64) -> Self {
        let sheets = doc.sheets.lock();
        let (rows, own) = sheets.get(sheet).map_or((0, 0), |s| (s.rows, s.bytes));
        let all: usize = sheets.iter().map(|sheet| sheet.bytes).sum();
        let most = MOST_BYTES.saturating_sub(all - own) / 2;
        Self {
            doc,
            sheet,
            skip: rows,
            until,
            left: most.saturating_sub(own),
            chunk: Chunk::default(),
            row: rows,
            full: false,
            kept: false,
        }
    }

    /// Adds a cell. Cells come row by row and from the left. `false` when there are enough rows.
    fn cell(&mut self, row: u64, column: usize, text: &str, numeric: bool) -> bool {
        if self.full {
            return false;
        }
        if row < self.row || text.is_empty() || column >= COLUMNS {
            return true;
        }
        while self.row < row {
            self.end_row(true);
            if self.full || self.row >= self.until {
                return false;
            }
        }
        while self.chunk.open_cells() < column {
            self.chunk.cell("", false);
        }
        if self.chunk.open_cells() == column {
            self.chunk.cell(text, numeric);
        }
        if self.chunk.used() > self.left {
            // A row that fits only in part would look as if it had no more cells.
            self.chunk.drop_open_row();
            self.left = 0;
            self.keep(true);
            return false;
        }
        true
    }

    /// `more` when there is something below the row: only then does a limit cut anything off.
    fn end_row(&mut self, more: bool) {
        self.chunk.end_row();
        self.row += 1;
        if self.chunk.len() == ROWS || self.row >= MOST_ROWS {
            self.keep(more);
        }
    }

    /// Hands the chunk over to the document.
    fn keep(&mut self, more: bool) {
        self.kept = true;
        let mut chunk = std::mem::take(&mut self.chunk);
        chunk.finish();
        let mut sheets = self.doc.sheets.lock();
        let Some(sheet) = sheets.get_mut(self.sheet) else {
            return;
        };
        sheet.bytes += chunk.byte_len();
        self.left = self.left.saturating_sub(chunk.byte_len());
        sheet.columns = sheet.columns.max(chunk.columns());
        if sheet.chunks.is_empty() {
            sheet.widths = chunk.widths().into();
        }
        sheet.rows += chunk.len() as u64;
        if chunk.len() > 0 {
            sheet.chunks.push(Arc::new(chunk));
        }
        if more && (self.row >= MOST_ROWS || self.left == 0) {
            (sheet.capped, sheet.complete) = (true, true);
            self.full = true;
        }
    }

    /// The sheet has no more cells.
    fn finish(mut self) {
        if self.full {
            return;
        }
        if self.chunk.open_cells() > 0 {
            self.end_row(false);
        }
        self.keep(false);
        if let Some(sheet) = self.doc.sheets.lock().get_mut(self.sheet) {
            sheet.complete = true;
        }
    }
}

/// How values are written that have no format, or none that we can learn.
struct Formats<'a> {
    region: &'a Region,
    general: NumberFormat,
    date: NumberFormat,
    date_time: NumberFormat,
    time: NumberFormat,
}

impl<'a> Formats<'a> {
    fn new(region: &'a Region) -> Self {
        Self {
            region,
            general: NumberFormat::general(),
            date: NumberFormat::date_time(region, false),
            date_time: NumberFormat::date_time(region, true),
            time: NumberFormat::new("h:mm:ss", region),
        }
    }

    /// A cell's text, and whether it is a number.
    fn write(
        &self,
        value: &DataRef,
        format: Option<&NumberFormat>,
        since_1904: bool,
    ) -> (String, bool) {
        let number = |number: f64, usual: &NumberFormat| {
            (
                format
                    .unwrap_or(usual)
                    .number(number, since_1904, self.region),
                true,
            )
        };
        match value {
            DataRef::Int(value) => number(*value as f64, &self.general),
            DataRef::Float(value) => number(*value, &self.general),
            DataRef::DateTime(value) => {
                let value = value.as_f64();
                let usual = match value {
                    value if value.fract() == 0.0 => &self.date,
                    value if value < 1.0 => &self.time,
                    _ => &self.date_time,
                };
                number(value, usual)
            }
            DataRef::String(text) => (self.text(text, format), false),
            DataRef::SharedString(text) => (self.text(text, format), false),
            DataRef::Bool(true) => ("TRUE".into(), false),
            DataRef::Bool(false) => ("FALSE".into(), false),
            DataRef::DateTimeIso(text) | DataRef::DurationIso(text) => (text.clone(), true),
            DataRef::Error(error) => (error.to_string(), false),
            DataRef::Empty => (String::new(), false),
        }
    }

    fn text(&self, text: &str, format: Option<&NumberFormat>) -> String {
        format
            .map_or(text.into(), |format| format.text(text))
            .into_owned()
    }
}

#[cfg(test)]
pub(crate) mod tests;
