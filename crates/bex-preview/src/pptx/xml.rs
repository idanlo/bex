//! A small read-only tree over one XML part.
//!
//! A slide is drawn by looking the same things up again and again in four parts (slide, layout, master, theme), so a
//! tree fits better than a stream. It keeps element names without their namespace prefix: where two namespaces share a
//! name, the parent tells which one is meant. Relationship attributes (`r:id`, `r:embed`) are the exception and keep
//! the prefix `r:`, whatever the file calls it, because elements carry both `id` and `r:id`.
//!
//! `mc:AlternateContent` never shows up. It is replaced by what its fallback holds, which is what a reader that knows
//! none of the extensions has to do.

use std::ops::Range;

use quick_xml::{Reader, XmlVersion, events::Event};

use crate::api::{Cancel, Fail};

/// Real parts stay under 30. The tree is built and walked without recursion, so this only bounds what a hostile file
/// can make us keep.
const MAX_DEPTH: usize = 256;
const MAX_NODES: usize = 4_000_000;
const NONE: u32 = u32::MAX;

/// Offsets into [`Doc::strings`].
#[derive(Clone, Copy, Default)]
struct Span(u32, u32);

struct Node {
    name: Span,
    attrs: Range<u32>,
    first: u32,
    next: u32,
    text: Span,
}

/// One parsed part. The root is [`Doc::root`].
pub struct Doc {
    strings: String,
    attrs: Vec<(Span, Span)>,
    nodes: Vec<Node>,
}

/// An element that is still open while parsing.
struct Open {
    node: u32,
    last_child: u32,
    text_start: usize,
}

impl Doc {
    /// Parses a part. `Damaged` if it is not XML.
    pub fn parse(bytes: &[u8], cancel: &Cancel) -> Result<Doc, Fail> {
        let source = decode(bytes)?;
        let mut reader = Reader::from_str(&source);
        let config = reader.config_mut();
        config.expand_empty_elements = true;
        config.check_end_names = false;
        let mut doc = Doc {
            strings: String::with_capacity(source.len() / 2),
            attrs: Vec::new(),
            nodes: vec![Node {
                name: Span(0, 0),
                attrs: 0..0,
                first: NONE,
                next: NONE,
                text: Span(0, 0),
            }],
        };
        let mut open = vec![Open {
            node: 0,
            last_child: NONE,
            text_start: 0,
        }];
        // The prefix bound to the relationships namespace. Declared on the root in every real file.
        let mut rel_prefix = String::from("r");
        let mut events = 0u32;
        loop {
            events = events.wrapping_add(1);
            if events.is_multiple_of(4096) && cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            match reader.read_event().map_err(|_| Fail::Damaged)? {
                Event::Start(tag) => {
                    if open.len() > MAX_DEPTH || doc.nodes.len() > MAX_NODES {
                        return Err(Fail::Blocked("limit"));
                    }
                    let name = doc.push(tag.local_name().as_ref());
                    let first_attr = doc.attrs.len() as u32;
                    for attr in tag.attributes().with_checks(false).flatten() {
                        let key = attr.key.as_ref();
                        let value = attr
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map_err(|_| Fail::Damaged)?;
                        if let Some(prefix) = key.strip_prefix("xmlns:") {
                            if value.ends_with("/relationships") {
                                rel_prefix = prefix.to_owned();
                            }
                            continue;
                        }
                        let key = match key.split_once(':') {
                            Some((prefix, local)) if prefix == rel_prefix => {
                                let start = doc.strings.len();
                                doc.strings.push_str("r:");
                                doc.strings.push_str(local);
                                Span(start as u32, doc.strings.len() as u32)
                            }
                            Some((_, local)) => doc.push(local),
                            None => doc.push(key),
                        };
                        let value = doc.push(&value);
                        doc.attrs.push((key, value));
                    }
                    let node = doc.nodes.len() as u32;
                    doc.nodes.push(Node {
                        name,
                        attrs: first_attr..doc.attrs.len() as u32,
                        first: NONE,
                        next: NONE,
                        text: Span(0, 0),
                    });
                    open.push(Open {
                        node,
                        last_child: NONE,
                        text_start: doc.strings.len(),
                    });
                }
                Event::End(_) => {
                    if open.len() < 2 {
                        return Err(Fail::Damaged);
                    }
                    if let Some(closed) = open.pop() {
                        doc.close(closed, &mut open);
                    }
                }
                Event::Text(text) => doc.strings.push_str(&text.xml10_content()),
                Event::CData(text) => doc.strings.push_str(&text.xml10_content()),
                Event::GeneralRef(name) => match name.resolve_char_ref() {
                    Ok(Some(c)) => doc.strings.push(c),
                    _ => match &*name.xml10_content() {
                        "amp" => doc.strings.push('&'),
                        "lt" => doc.strings.push('<'),
                        "gt" => doc.strings.push('>'),
                        "quot" => doc.strings.push('"'),
                        "apos" => doc.strings.push('\''),
                        // Entities of the file's own would be expansion bombs. Office writes none.
                        _ => {}
                    },
                },
                Event::Eof => break,
                // The reader splits empty elements into a start and an end.
                Event::Empty(_) => {}
                Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
            }
        }
        if open.len() != 1 || doc.nodes[0].first == NONE {
            return Err(Fail::Damaged);
        }
        doc.strings.shrink_to_fit();
        Ok(doc)
    }

    fn push(&mut self, text: &str) -> Span {
        let start = self.strings.len() as u32;
        self.strings.push_str(text);
        Span(start, self.strings.len() as u32)
    }

    /// Ends an element: gives it its text and links it, or what stands for it, into its parent.
    fn close(&mut self, closed: Open, open: &mut [Open]) {
        let Some(parent) = open.last_mut() else {
            return;
        };
        let node = closed.node;
        // Only leaves have text that matters. White space between child elements is formatting.
        if closed.last_child == NONE {
            self.nodes[node as usize].text =
                Span(closed.text_start as u32, self.strings.len() as u32);
        }
        let (mut first, mut last) = (node, node);
        if self.el(node).name() == "AlternateContent" {
            let chosen = {
                let this = self.el(node);
                this.child("Fallback").or_else(|| this.child("Choice"))
            };
            let Some(chosen) = chosen.map(|branch| branch.node) else {
                return;
            };
            first = self.nodes[chosen as usize].first;
            if first == NONE {
                return;
            }
            last = first;
            while self.nodes[last as usize].next != NONE {
                last = self.nodes[last as usize].next;
            }
        }
        match parent.last_child {
            NONE => self.nodes[parent.node as usize].first = first,
            before => self.nodes[before as usize].next = first,
        }
        parent.last_child = last;
        // Text before the next sibling starts afresh.
        parent.text_start = self.strings.len();
    }

    fn el(&self, node: u32) -> El<'_> {
        El { doc: self, node }
    }

    fn str(&self, span: Span) -> &str {
        &self.strings[span.0 as usize..span.1 as usize]
    }

    /// The document element.
    pub fn root(&self) -> El<'_> {
        // Parsing fails without one.
        self.el(self.nodes[0].first)
    }

    /// Bytes this holds.
    pub fn byte_len(&self) -> usize {
        self.strings.capacity()
            + self.attrs.capacity() * size_of::<(Span, Span)>()
            + self.nodes.capacity() * size_of::<Node>()
    }
}

/// XML parts are UTF-8 or UTF-16, and say which with a byte order mark.
fn decode(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>, Fail> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect();
        String::from_utf16_lossy(&units).into()
    };
    Ok(match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest),
        _ => String::from_utf8_lossy(bytes),
    })
}

/// An element. Cheap to copy.
#[derive(Clone, Copy)]
pub struct El<'a> {
    doc: &'a Doc,
    node: u32,
}

impl<'a> El<'a> {
    fn get(self) -> &'a Node {
        &self.doc.nodes[self.node as usize]
    }

    /// The name without its prefix.
    pub fn name(self) -> &'a str {
        self.doc.str(self.get().name)
    }

    /// The text of an element that has no child elements.
    pub fn text(self) -> &'a str {
        self.doc.str(self.get().text)
    }

    /// An attribute, by its name without prefix (`r:` for relationships).
    pub fn attr(self, name: &str) -> Option<&'a str> {
        let range = self.get().attrs.start as usize..self.get().attrs.end as usize;
        self.doc.attrs[range]
            .iter()
            .find(|(key, _)| self.doc.str(*key) == name)
            .map(|(_, value)| self.doc.str(*value))
    }

    /// An attribute as a number. Percentages written as `"50%"` count in thousandths, like the plain form.
    pub fn num(self, name: &str) -> Option<f32> {
        number(self.attr(name)?)
    }

    /// An attribute as a boolean.
    pub fn flag(self, name: &str) -> Option<bool> {
        match self.attr(name)? {
            "1" | "true" | "on" => Some(true),
            "0" | "false" | "off" => Some(false),
            _ => None,
        }
    }

    /// The child elements, in order.
    pub fn children(self) -> impl Iterator<Item = El<'a>> {
        let doc = self.doc;
        let mut next = self.get().first;
        std::iter::from_fn(move || {
            (next != NONE).then(|| {
                let el = doc.el(next);
                next = el.get().next;
                el
            })
        })
    }

    /// The first child of this name.
    pub fn child(self, name: &str) -> Option<El<'a>> {
        self.children().find(|el| el.name() == name)
    }

    /// Children of this name.
    pub fn all(self, name: &'static str) -> impl Iterator<Item = El<'a>> {
        self.children().filter(move |el| el.name() == name)
    }

    /// Walks down one name at a time.
    pub fn path(self, names: &[&str]) -> Option<El<'a>> {
        names.iter().try_fold(self, |el, name| el.child(name))
    }

    /// The `val` attribute of a child, which is how most settings are written.
    pub fn val(self, child: &str) -> Option<&'a str> {
        self.child(child)?.attr("val")
    }

    /// The first element of this name anywhere below, in document order.
    pub fn find(self, name: &str) -> Option<El<'a>> {
        let mut stack: Vec<El<'a>> = self.children().collect();
        stack.reverse();
        while let Some(el) = stack.pop() {
            if el.name() == name {
                return Some(el);
            }
            let from = stack.len();
            stack.extend(el.children());
            stack[from..].reverse();
        }
        None
    }
}

/// A number as Office writes them: `"914400"`, `"-0.5"`, `"50%"` (meaning 50000).
pub fn number(text: &str) -> Option<f32> {
    let text = text.trim();
    let (digits, factor) = match text.strip_suffix('%') {
        Some(percent) => (percent, 1000.0),
        None => (text, 1.0),
    };
    let value = digits.parse::<f32>().ok()? * factor;
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(xml: &str) -> Doc {
        Doc::parse(xml.as_bytes(), &Cancel::new()).unwrap()
    }

    #[test]
    fn finds_things() {
        let doc = parse(
            r#"<?xml version="1.0"?>
            <p:sld xmlns:p="p" xmlns:rel="http://x/officeDocument/2006/relationships">
              <p:id id="7" rel:id="rId&#50;" show="0"/>
              <a:t>a &amp; b &#x5D0;</a:t><a:t> two </a:t>
              <x><y><z val="50%"/></y></x>
            </p:sld>"#,
        );
        let root = doc.root();
        assert_eq!(root.name(), "sld");
        let id = root.child("id").unwrap();
        assert_eq!((id.attr("id"), id.attr("r:id")), (Some("7"), Some("rId2")));
        assert_eq!(id.flag("show"), Some(false));
        let texts: Vec<_> = root.all("t").map(El::text).collect();
        assert_eq!(texts, ["a & b \u{5D0}", " two "]);
        assert_eq!(
            root.path(&["x", "y", "z"]).unwrap().num("val"),
            Some(50000.0)
        );
        assert_eq!(root.path(&["x", "y"]).unwrap().val("z"), Some("50%"));
        assert!(root.find("z").is_some() && root.find("nope").is_none());
    }

    #[test]
    fn alternate_content_is_replaced_by_its_fallback() {
        let doc = parse(
            "<t><a/><mc:AlternateContent><mc:Choice Requires='x'><new/></mc:Choice><mc:Fallback><old/><old2/>\
             </mc:Fallback></mc:AlternateContent><b/><AlternateContent><Choice><only/></Choice></AlternateContent>\
             <AlternateContent><Choice><gone/></Choice><Fallback/></AlternateContent></t>",
        );
        let names: Vec<_> = doc.root().children().map(El::name).collect();
        assert_eq!(names, ["a", "old", "old2", "b", "only"]);
    }

    #[test]
    fn utf16_and_damage() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(
            "<a>\u{5D0}</a>"
                .encode_utf16()
                .flat_map(|unit| unit.to_le_bytes()),
        );
        let doc = Doc::parse(&bytes, &Cancel::new()).unwrap();
        assert_eq!(doc.root().text(), "\u{5D0}");
        for bad in ["", "<a>", "<a><b></a>", "plain", "</a>", "<a b='1></a>"] {
            assert!(Doc::parse(bad.as_bytes(), &Cancel::new()).is_err(), "{bad}");
        }
        let deep = "<a>".repeat(1000);
        assert!(matches!(
            Doc::parse(deep.as_bytes(), &Cancel::new()),
            Err(Fail::Blocked(_))
        ));
        let cancel = Cancel::new();
        cancel.cancel();
        let long = format!("<a>{}</a>", "<b/>".repeat(5000));
        assert!(matches!(
            Doc::parse(long.as_bytes(), &cancel),
            Err(Fail::Cancelled)
        ));
    }
}
