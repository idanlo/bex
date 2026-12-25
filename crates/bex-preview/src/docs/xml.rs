//! The XML of Office documents, read forwards in one pass.

use std::{
    io::{self, BufRead},
    ops::Range,
};

use quick_xml::{Reader, XmlVersion, escape::resolve_predefined_entity, events::Event};

use crate::api::{Cancel, Fail};

/// Word nests tables in tables in text boxes. Nothing real comes near this, and we recurse.
const DEEPEST: usize = 256;

/// What comes next in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    /// An element starts: ask [`Xml::name`] and [`Xml::attr`]. Every start has an end, also `<b/>`.
    Start,
    /// The element that started last and hasn't ended ends.
    End,
    /// Text, in [`Xml::text`]. One text may come in several pieces.
    Text,
    /// The file ends.
    Eof,
}

/// A reader that knows names without their prefixes, because every producer chooses its own.
pub struct Xml<R> {
    reader: Reader<R>,
    buffer: Vec<u8>,
    cancel: Cancel,
    depth: usize,
    /// The element that starts, as one string with the places of its parts.
    element: String,
    name: Range<usize>,
    attrs: Vec<(Range<usize>, Range<usize>)>,
    text: String,
}

impl<R: BufRead> Xml<R> {
    pub fn new(from: R, cancel: &Cancel) -> Self {
        let mut reader = Reader::from_reader(from);
        let config = reader.config_mut();
        config.expand_empty_elements = true;
        // Ends are matched by counting, which is quicker, and forgiving where Office is.
        config.check_end_names = false;
        Self {
            reader,
            buffer: Vec::with_capacity(1024),
            cancel: cancel.clone(),
            depth: 0,
            element: String::new(),
            name: 0..0,
            attrs: Vec::new(),
            text: String::new(),
        }
    }

    pub fn next(&mut self) -> Result<Node, Fail> {
        loop {
            self.buffer.clear();
            let event = self
                .reader
                .read_event_into(&mut self.buffer)
                .map_err(|e| fail(&e))?;
            match event {
                Event::Start(start) => {
                    self.depth += 1;
                    if self.depth > DEEPEST {
                        return Err(Fail::Damaged);
                    }
                    if self.cancel.is_cancelled() {
                        return Err(Fail::Cancelled);
                    }
                    let element = &mut self.element;
                    element.clear();
                    self.attrs.clear();
                    let mut add = |text: &str| {
                        element.push_str(text);
                        element.len() - text.len()..element.len()
                    };
                    self.name = add(start.local_name().as_ref());
                    for attr in start.attributes().with_checks(false).flatten() {
                        let name = add(attr.key.as_ref());
                        let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
                            Ok(value) => add(&value),
                            Err(_) => add(&attr.value),
                        };
                        self.attrs.push((name, value));
                    }
                    return Ok(Node::Start);
                }
                Event::End(_) => {
                    self.depth = self.depth.saturating_sub(1);
                    return Ok(Node::End);
                }
                Event::Text(text) => {
                    self.text.clear();
                    self.text.push_str(&text.xml10_content());
                    return Ok(Node::Text);
                }
                Event::CData(text) => {
                    self.text.clear();
                    self.text.push_str(&text.xml10_content());
                    return Ok(Node::Text);
                }
                Event::GeneralRef(reference) => {
                    self.text.clear();
                    if let Ok(Some(c)) = reference.resolve_char_ref() {
                        self.text.push(c);
                    } else if let Some(text) = resolve_predefined_entity(&reference.xml10_content())
                    {
                        self.text.push_str(text);
                    }
                    return Ok(Node::Text);
                }
                Event::Eof => return Ok(Node::Eof),
                _ => {}
            }
        }
    }

    /// How many bytes of the file have been read as far as here.
    pub fn position(&self) -> u64 {
        self.reader.buffer_position()
    }

    /// The name of the element that started last.
    pub fn name(&self) -> &str {
        &self.element[self.name.clone()]
    }

    /// One of its attributes, by the name without the prefix.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.find(|key| key.rsplit(':').next() == Some(name))
    }

    /// One of its attributes that names a relation. `r:id` stands beside a `w:id` that is something else.
    pub fn relation(&self, name: &str) -> Option<&str> {
        self.find(|key| {
            key.split_once(':')
                .is_some_and(|(prefix, key)| key == name && prefix != "w")
        })
    }

    fn find(&self, wanted: impl Fn(&str) -> bool) -> Option<&str> {
        let (_, value) = self
            .attrs
            .iter()
            .find(|(name, _)| wanted(&self.element[name.clone()]))?;
        Some(&self.element[value.clone()])
    }

    /// An attribute that is a number.
    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.attr(name)?.trim().parse().ok()
    }

    /// Whether an element like `<w:b/>` turns its property on. Its value may say that it doesn't.
    pub fn is_on(&self) -> bool {
        !matches!(self.attr("val"), Some("0" | "false" | "off" | "none"))
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Passes over the rest of the element that started last.
    pub fn skip(&mut self) -> Result<(), Fail> {
        let mut open = 1;
        while open > 0 {
            match self.next()? {
                Node::Start => open += 1,
                Node::End => open -= 1,
                Node::Text => {}
                Node::Eof => return Err(Fail::Damaged),
            }
        }
        Ok(())
    }

    /// All text inside the element that started last.
    pub fn all_text(&mut self) -> Result<String, Fail> {
        let (mut open, mut all) = (1, String::new());
        while open > 0 {
            match self.next()? {
                Node::Start => open += 1,
                Node::End => open -= 1,
                Node::Text => all.push_str(&self.text),
                Node::Eof => return Err(Fail::Damaged),
            }
        }
        Ok(all)
    }
}

fn fail(error: &quick_xml::Error) -> Fail {
    match error {
        quick_xml::Error::Io(error) => io_fail(error),
        _ => Fail::Damaged,
    }
}

/// Errors that come from unpacking, not from reading, mean that the file is damaged.
pub fn io_fail(error: &io::Error) -> Fail {
    use io::ErrorKind::{Interrupted, InvalidData, InvalidInput, Other, UnexpectedEof};
    match error.kind() {
        Interrupted => Fail::Cancelled,
        InvalidData | InvalidInput | UnexpectedEof | Other => Fail::Damaged,
        kind => match error.raw_os_error() {
            Some(code) => Fail::Io(io::Error::from_raw_os_error(code)),
            None => Fail::Io(kind.into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xml(text: &str) -> Xml<&[u8]> {
        Xml::new(text.as_bytes(), &Cancel::new())
    }

    #[test]
    fn elements_attributes_and_text() {
        let mut xml = xml(
            r#"<?xml version="1.0"?><w:p w:id="7" r:id="rId1"><w:b w:val="0"/>a &amp; &#x5D0;<x><y>no</y></x><w:i/></w:p>"#,
        );
        assert_eq!(xml.next().unwrap(), Node::Start);
        assert_eq!((xml.name(), xml.attr("id")), ("p", Some("7")));
        assert_eq!(xml.relation("id"), Some("rId1"));
        assert_eq!(xml.number::<u8>("id"), Some(7));
        assert_eq!(xml.next().unwrap(), Node::Start);
        assert!(!xml.is_on());
        assert_eq!(xml.next().unwrap(), Node::End);
        let mut text = String::new();
        while xml.next().unwrap() == Node::Text {
            text.push_str(xml.text());
        }
        assert_eq!((&*text, xml.name()), ("a & א", "x"));
        xml.skip().unwrap();
        assert_eq!(xml.next().unwrap(), Node::Start);
        assert!(xml.name() == "i" && xml.is_on());
        assert_eq!(xml.next().unwrap(), Node::End);
        assert_eq!(xml.next().unwrap(), Node::End);
        assert_eq!(xml.next().unwrap(), Node::Eof);
    }

    #[test]
    fn what_is_wrong_with_it() {
        let deep = "<a>".repeat(300);
        let mut deep = xml(&deep);
        assert!(matches!(
            (0..300).find_map(|_| deep.next().err()),
            Some(Fail::Damaged)
        ));
        let mut cut = xml("<a><b>text");
        cut.next().unwrap();
        assert!(matches!(cut.skip(), Err(Fail::Damaged)));
        assert_eq!(xml("<a>x<b>y</b></a>").next().unwrap(), Node::Start);
    }
}
