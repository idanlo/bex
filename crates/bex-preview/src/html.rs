//! Web pages. Here it is only decided that a file is one; a browser control that the UI hosts draws it.

use std::sync::Arc;

use crate::{
    api::{Content, Cost, Fail, FileKind, Provider, Request, Tier},
    model::WebDoc,
    source::MemSource,
    text::Texts,
};

/// HTML. Quick tier: its source as text, which is there long before a browser has started. Full tier: [`Content::Web`],
/// with the whole file in memory: the browser gets it from there and opens nothing.
pub struct WebPages;

/// Larger ones are shown as text. A browser needs a multiple of this to lay one out.
const LARGEST: u64 = 64 << 20;

impl Provider for WebPages {
    fn name(&self) -> &'static str {
        "html"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Html
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        match tier {
            Tier::Quick => Texts.cost(tier, req),
            Tier::Full => Some(Cost::Heavy),
        }
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        if tier == Tier::Quick {
            return Texts.load(tier, req, emit);
        }
        let len = req.source.len();
        // A browser only takes web archives from a file, which would tell the page where it is.
        let name = req.name.to_ascii_lowercase();
        if len > LARGEST || name.ends_with(".mht") || name.ends_with(".mhtml") {
            return Err(Fail::Unsupported);
        }
        let bytes: Arc<[u8]> = req.source.read_up_to(0, len as usize, &req.cancel)?.into();
        let from_memory = Request {
            source: Arc::new(MemSource::new(bytes.clone())),
            ..req.clone()
        };
        let mut source = None;
        Texts.load(Tier::Quick, &from_memory, &mut |content| {
            if let Content::Text(doc) = content {
                source = Some(doc);
            }
        })?;
        let source = source.ok_or(Fail::Unsupported)?;
        emit(Content::Web(WebDoc { bytes, source }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::request;

    #[test]
    fn a_page_comes_with_its_bytes_and_its_source() {
        let req = request(*b"<html>\nhi", "a.html", (10, 10));
        let mut got = None;
        WebPages
            .load(Tier::Full, &req, &mut |content| got = Some(content))
            .unwrap();
        let Some(Content::Web(doc)) = got else {
            panic!()
        };
        assert_eq!(&*doc.bytes, b"<html>\nhi");
        let lines = doc.source.lines(0..2);
        assert_eq!(&*lines[1].as_ref().unwrap().text, "hi");
    }

    #[test]
    fn what_is_no_page_is_left_to_others() {
        for (bytes, name) in [
            (&b"MIME-Version: 1.0"[..], "a.mht"),
            (b"\x01\x02\0\0\x03\0", "a.html"),
        ] {
            let req = request(bytes, name, (10, 10));
            let result = WebPages.load(Tier::Full, &req, &mut |_| panic!("{name}"));
            assert!(matches!(result, Err(Fail::Unsupported)), "{name}");
        }
    }
}
