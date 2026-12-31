//! Documents that are read, not drawn: Word files and Markdown as blocks, spreadsheets and CSV as tables.
//!
//! | Module | Holds |
//! | --- | --- |
//! | [`docx`] | Word documents, as one flow of blocks |
//! | [`sheet`] | XLSX, XLSB, XLS and ODS, with numbers written as their formats say |
//! | [`csv`] | CSV and TSV of any size |
//! | [`markdown`] | Markdown, as the same blocks |
//! | [`rtf`] | RTF, as the same blocks |
//! | `file`, `package`, `xml` | Office's zip container and the XML in it |
//! | `parts` | Takes long blocks apart, so that they are quick to draw |
//! | `encoding`, `picture`, `rich`, `chunk` | What several of these need |

mod chunk;
pub mod csv;
pub mod docx;
mod encoding;
mod file;
pub mod markdown;
mod package;
mod parts;
mod picture;
mod rich;
pub mod rtf;
pub mod sheet;
mod xml;

pub(crate) use picture::Picture;
#[cfg(test)]
pub(crate) use {docx::tests::noise, file::tests::Counting, package::tests::pack};

use std::sync::Arc;

use crate::api::{ByteSource, Cost, Reach, Request};

/// The source of an Office file as it is best read: in few large pieces, however small the ones are that are asked for. `head`
/// is what has been read of its start.
pub(crate) fn near(source: &Arc<dyn ByteSource>, head: Vec<u8>) -> Arc<dyn ByteSource> {
    match file::Near::knowing(source, head) {
        Some(near) => near,
        None => source.clone(),
    }
}

/// What reading a document costs that is read from end to end, `fast` being the size that takes up to 30 ms.
fn cost(req: &Request, fast: u64) -> Cost {
    match (req.source.reach(), req.source.len()) {
        (Reach::Local, len) if len <= fast => Cost::Fast,
        (Reach::Local | Reach::Share, len) if len <= fast * 16 => Cost::Slow,
        _ => Cost::Heavy,
    }
}
