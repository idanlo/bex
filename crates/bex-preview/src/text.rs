//! Text, code, logs, and bytes as hex.

mod colour;
mod encoding;
mod file;
mod hex;
mod json;
mod powershell;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) use colour::{forget as forget_grammars, loaded as has_grammars};
pub(crate) use encoding::{after_last_line, whole_letters};
pub use file::{TextFile, is_rtl};
pub use hex::HexFile;

use colour::Syntax;

use crate::{
    api::{ByteSource, Content, Cost, Fail, FileKind, Provider, Reach, Request, Tier},
    model::TextDoc,
    source::MemSource,
};

/// Everything that can be read as text, and with [`FileKind::AsHex`] everything else.
///
/// Both tiers show the first lines at once, without colours. The full tier then colours the start and counts the lines
/// of local files, telling the UI as it goes; the rest happens in [`TextDoc::fetch`].
///
/// Also the last resort for kinds that others draw better: the source of a web page, a drawing or a table.
pub struct Texts;

/// Work on colours before a person sees anything of it, at most. A view asks again for what was left out.
const COLOUR_BUDGET: Duration = Duration::from_millis(300);

const HEAD: usize = 64 << 10;

/// Lines that fill a tall preview.
const FIRST_LINES: u64 = 100;

/// Between two times the UI is told that there are more lines.
const PROGRESS: Duration = Duration::from_millis(100);

impl Texts {
    /// The file, and its first bytes.
    fn open(req: &Request) -> Result<(TextFile, Vec<u8>), Fail> {
        let head = req.source.read_up_to(0, HEAD, &req.cancel)?;
        // Asked for by name, it is text whatever it looks like.
        if req.kind != FileKind::AsText && encoding::is_binary(&head) {
            return Err(Fail::Unsupported);
        }
        if req.kind == FileKind::Json && req.source.len() <= json::LARGEST && json::is_dense(&head)
        {
            let all = req
                .source
                .read_up_to(0, json::LARGEST as usize, &req.cancel)?;
            let mark = if all.starts_with(b"\xEF\xBB\xBF") {
                3
            } else {
                0
            };
            let spread = std::str::from_utf8(&all)
                .is_ok()
                .then(|| json::spread(&all[mark..]));
            if let Some(spread) = spread.flatten() {
                let source: Arc<dyn ByteSource> =
                    Arc::new(MemSource::new(spread).with_cut(req.source.cut()));
                let head = source.read_up_to(0, HEAD, &req.cancel)?;
                return Ok((TextFile::new(source, &head, None), head));
            }
        }
        Ok((TextFile::new(req.source.clone(), &head, None), head))
    }
}

/// Short text without a mark that says how it is written: a path in a shortcut, a small settings file.
pub(crate) fn decode_unmarked(bytes: &[u8]) -> String {
    let guess = encoding::guess(bytes, true);
    let text = bytes.get(guess.mark..).unwrap_or_default();
    guess.encoding.decode(text).into()
}

impl Provider for Texts {
    fn name(&self) -> &'static str {
        "text"
    }

    fn handles(&self, kind: FileKind) -> bool {
        use FileKind::*;
        matches!(
            kind,
            Text | Code
                | Json
                | Xml
                | Log
                | Csv
                | Tsv
                | Markdown
                | Rtf
                | Html
                | Svg
                | Unknown
                | AsText
                | AsHex
        )
    }

    fn cost(&self, _: Tier, req: &Request) -> Option<Cost> {
        Some(match req.source.reach() {
            Reach::Local | Reach::CloudPlaceholder => Cost::Instant,
            Reach::Share | Reach::Remote => Cost::Fast,
        })
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        if req.kind == FileKind::AsHex {
            let file = HexFile::new(req.source.clone());
            file.fetch(0..FIRST_LINES, &req.cancel)?;
            emit(Content::Text(Arc::new(file)));
            return Ok(());
        }
        let (file, head) = Self::open(req)?;
        let file = Arc::new(file);
        emit(Content::Text(file.clone()));
        if tier == Tier::Quick {
            return Ok(());
        }
        // The lines on screen first, and a screenful is shown as soon as it is done.
        let start = Instant::now();
        let enough = || start.elapsed() > COLOUR_BUDGET;
        let count = file.line_count().0;
        // Loading the grammars takes longer than all of the above, so the plain text doesn't wait for it.
        if let Some(syntax) = (req.source.len() <= file::MOST_COLOURED)
            .then(|| Syntax::find(&req.name, req.kind, &head))
            .flatten()
        {
            file.set_syntax(syntax);
        }
        if file.is_coloured() {
            file.colour(0..FIRST_LINES.min(count), &req.cancel, enough)?;
            emit(Content::Text(file.clone()));
        }
        // Over a network that would be the whole file, and out of an archive all of it in memory: there it is counted as
        // far as somebody scrolls.
        if req.source.reach() == Reach::Local && !req.source.keeps_what_it_reads() {
            let mut told = Instant::now();
            while file.count_more(&req.cancel)? {
                if told.elapsed() > PROGRESS {
                    told = Instant::now();
                    emit(Content::Text(file.clone()));
                }
            }
            if count != file.line_count().0 {
                emit(Content::Text(file.clone()));
            }
        }
        if file.is_coloured() && !file.colour(0..u64::MAX, &req.cancel, enough)? {
            log::debug!("{}: not all is coloured yet", req.name);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::request;

    fn load(tier: Tier, bytes: &[u8], name: &str) -> Result<Vec<Arc<dyn TextDoc>>, Fail> {
        let mut got = Vec::new();
        let req = request(bytes, name, (500, 500));
        Texts.load(tier, &req, &mut |content| match content {
            Content::Text(doc) => got.push(doc),
            other => panic!("{other:?}"),
        })?;
        Ok(got)
    }

    fn first(doc: &Arc<dyn TextDoc>) -> String {
        doc.lines(0..1)[0].as_ref().unwrap().text.to_string()
    }

    #[test]
    fn plain_first_then_coloured() {
        let code = "fn main() {}\n".repeat(300);
        let docs = load(Tier::Full, code.as_bytes(), "a.rs").unwrap();
        assert!(docs.len() >= 2);
        assert!(!docs[0].lines(0..1)[0].as_ref().unwrap().spans.is_empty());
        assert!(!docs[0].wants(0..300));
        let docs = load(Tier::Quick, code.as_bytes(), "a.rs").unwrap();
        assert_eq!(docs.len(), 1);
        assert!(docs[0].lines(0..1)[0].as_ref().unwrap().spans.is_empty());
        assert!(!docs[0].wants(0..100), "nothing is missing but the colours");
    }

    #[test]
    fn text_or_not() {
        assert_eq!(
            first(&load(Tier::Quick, b"MIT License", "LICENSE").unwrap()[0]),
            "MIT License"
        );
        let binary = [b"\x01\x02\0\x03".as_slice(), &[7; 100]].concat();
        assert!(matches!(
            load(Tier::Full, &binary, "a.bin"),
            Err(Fail::Unsupported)
        ));
        assert!(matches!(
            load(Tier::Full, &binary, "a.txt"),
            Err(Fail::Unsupported)
        ));
        let mut req = request(binary, "a.bin", (1, 1));
        for (kind, start) in [
            (FileKind::AsText, "\u{2401}\u{2402}\u{2400}"),
            (FileKind::AsHex, "00000000  01 02 00 03"),
        ] {
            req.kind = kind;
            let mut got = None;
            Texts
                .load(Tier::Full, &req, &mut |c| got = Some(c))
                .unwrap();
            let Some(Content::Text(doc)) = got else {
                panic!()
            };
            assert!(first(&doc).starts_with(start), "{}", first(&doc));
        }
    }

    #[test]
    fn dense_json_is_spread() {
        let dense = format!("[{}1]", "{\"key\":\"value\"},".repeat(100));
        let docs = load(Tier::Full, dense.as_bytes(), "a.json").unwrap();
        assert_eq!(docs[0].line_count(), (303, true));
        assert_eq!(first(&docs[0]), "[");
        // Broken: as it is.
        let docs = load(Tier::Full, &dense.as_bytes()[1..], "a.json").unwrap();
        assert_eq!(docs[0].line_count(), (1, true));
    }

    #[test]
    fn cancelled() {
        let req = request(*b"hello", "a.txt", (1, 1));
        req.cancel.cancel();
        let result = Texts.load(Tier::Full, &req, &mut |_| panic!("too late"));
        assert!(matches!(result, Err(Fail::Cancelled)));
    }
}
