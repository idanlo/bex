//! OpenDocument spreadsheets. They keep the text of every cell as it was shown, so there is nothing to format, and all
//! sheets in one part, so they are read in one go.

use std::{io::BufRead, ops::Range, sync::Arc};

use memchr::memmem;

use super::{Filler, SheetDoc, numfmt::Region};
use crate::{
    api::{Content, Fail},
    docs::{
        chunk::{COLUMNS, LONGEST},
        package::Package,
        xml::{Node, Xml},
    },
};

/// Sheets that are read. More than this is an attack on the tab bar.
const SHEETS: usize = 1000;

pub fn load(
    package: &mut Package,
    region: Region,
    emit: &mut dyn FnMut(Content),
) -> Result<(), Fail> {
    let manifest = package.bytes("META-INF/manifest.xml")?.unwrap_or_default();
    if memmem::find(&manifest, b"encryption-data").is_some() {
        return Err(Fail::Encrypted);
    }
    let mut xml = package.main_xml("content.xml")?.ok_or(Fail::Damaged)?;
    let doc = Arc::new(SheetDoc::new(Vec::new(), region, None, 0));
    // Whoever asks for a sheet that isn't here yet waits for this.
    let reading = doc.book.lock();
    let mut sheets = 0;
    loop {
        match xml.next() {
            Ok(Node::Start) => match xml.name() {
                "document-content" | "body" | "spreadsheet" => {}
                "table" if sheets < SHEETS => {
                    doc.add_sheet(xml.attr("name").unwrap_or_default());
                    let read = table(&mut xml, &doc, sheets);
                    sheets += 1;
                    match read {
                        Ok(()) => {}
                        Err(Fail::Damaged) => break,
                        Err(fail) => return Err(fail),
                    }
                    // The first is what people see first.
                    if sheets == 1 {
                        emit(Content::Table(doc.clone()));
                    }
                }
                _ => xml.skip()?,
            },
            Ok(Node::Eof) => break,
            Ok(_) => {}
            // What was read before the damage is shown.
            Err(Fail::Damaged) if sheets > 0 => break,
            Err(fail) => return Err(fail),
        }
    }
    if sheets == 0 {
        // A text document or a drawing under the wrong name.
        return Err(Fail::Unsupported);
    }
    drop(reading);
    emit(Content::Table(doc));
    Ok(())
}

fn table(xml: &mut Xml<impl BufRead>, doc: &SheetDoc, sheet: usize) -> Result<(), Fail> {
    let mut rows = Filler::new(doc, sheet, u64::MAX);
    let result = read_rows(xml, &mut rows);
    // Also after damage: the sheet has no more rows.
    rows.finish();
    result
}

fn read_rows(xml: &mut Xml<impl BufRead>, rows: &mut Filler) -> Result<(), Fail> {
    let (mut open, mut at, mut more) = (1, 0u64, true);
    let mut cells = Vec::new();
    while open > 0 {
        match xml.next()? {
            Node::Start => match xml.name() {
                "table-row" if more => {
                    let repeated: u64 = xml.number("number-rows-repeated").unwrap_or(1).max(1);
                    read_cells(xml, &mut cells)?;
                    if !cells.is_empty() {
                        'copies: for row in at..at.saturating_add(repeated) {
                            for (columns, text, numeric) in &cells {
                                for column in columns.clone() {
                                    more = rows.cell(row, column, text, *numeric);
                                    if !more {
                                        break 'copies;
                                    }
                                }
                            }
                        }
                    }
                    at = at.saturating_add(repeated);
                }
                "table-rows" | "table-header-rows" | "table-row-group" => open += 1,
                _ => xml.skip()?,
            },
            Node::End => open -= 1,
            Node::Text => {}
            Node::Eof => return Err(Fail::Damaged),
        }
    }
    Ok(())
}

/// The cells of a row that aren't empty: the columns in which each stands, its text, and whether it is a number.
fn read_cells(
    xml: &mut Xml<impl BufRead>,
    cells: &mut Vec<(Range<usize>, String, bool)>,
) -> Result<(), Fail> {
    cells.clear();
    let mut column = 0usize;
    loop {
        match xml.next()? {
            Node::Start if matches!(xml.name(), "table-cell" | "covered-table-cell") => {
                let repeated: usize = xml.number("number-columns-repeated").unwrap_or(1).max(1);
                let kind = xml.attr("value-type").unwrap_or_default();
                let numeric = matches!(kind, "float" | "percentage" | "currency" | "date" | "time");
                let value = xml.attr("value").or_else(|| xml.attr("date-value"));
                let value = value.unwrap_or_default().to_string();
                let mut text = cell_text(xml)?;
                if text.is_empty() {
                    text = value;
                }
                let end = column.saturating_add(repeated).min(COLUMNS);
                if !text.is_empty() && column < end {
                    cells.push((column..end, text, numeric));
                }
                column = column.saturating_add(repeated);
            }
            Node::Start => xml.skip()?,
            Node::End => return Ok(()),
            Node::Text => {}
            Node::Eof => return Err(Fail::Damaged),
        }
    }
}

fn cell_text(xml: &mut Xml<impl BufRead>) -> Result<String, Fail> {
    let (mut open, mut text) = (1, String::new());
    // White space between elements is nobody's text.
    let mut paragraphs = 0;
    let mut depth_of_paragraph = 0;
    while open > 0 {
        match xml.next()? {
            Node::Start => {
                match xml.name() {
                    // A comment beside the cell, or a picture on it.
                    "annotation" | "frame" | "shapes" => {
                        xml.skip()?;
                        continue;
                    }
                    "p" => {
                        if paragraphs > 0 {
                            text.push(' ');
                        }
                        paragraphs += 1;
                        depth_of_paragraph = open + 1;
                    }
                    "s" => {
                        let count = xml.number::<usize>("c").unwrap_or(1).min(100);
                        text.extend(std::iter::repeat_n(' ', count));
                    }
                    "tab" | "line-break" => text.push(' '),
                    _ => {}
                }
                open += 1;
            }
            Node::End => {
                if open == depth_of_paragraph {
                    depth_of_paragraph = 0;
                }
                open -= 1;
            }
            // A character has up to four bytes. The cell is cut to its characters when it is kept.
            Node::Text if depth_of_paragraph > 0 && text.len() <= LONGEST * 4 => {
                text.push_str(xml.text());
            }
            Node::Text => {}
            Node::Eof => return Err(Fail::Damaged),
        }
    }
    Ok(text)
}
