//! How text and paragraphs look: what is said on the spot, and what styles say.

use std::{cell::RefCell, collections::HashMap, io::BufRead, rc::Rc};

use crate::{
    api::Fail,
    docs::xml::{Node, Xml},
    model::{Align, RunStyle},
};

/// Properties of a stretch of text. `None` leaves the decision to the next one up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunProps {
    pub style: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    code: Option<bool>,
    shift: Option<i8>,
    color: Option<Option<[u8; 3]>>,
    pub capitals: Option<bool>,
    pub hidden: Option<bool>,
}

impl RunProps {
    /// Reads an `rPr` that has just started, to its end.
    pub fn read(xml: &mut Xml<impl BufRead>) -> Result<Self, Fail> {
        let mut props = Self::default();
        loop {
            match xml.next()? {
                Node::Start => {}
                Node::Text => continue,
                Node::End => return Ok(props),
                Node::Eof => return Err(Fail::Damaged),
            }
            match xml.name() {
                "rStyle" => props.style = xml.attr("val").map(Into::into),
                "b" => props.bold = Some(xml.is_on()),
                "i" => props.italic = Some(xml.is_on()),
                "u" => props.underline = Some(xml.is_on()),
                "strike" | "dstrike" => props.strike = Some(xml.is_on()),
                "caps" => props.capitals = Some(xml.is_on()),
                "vanish" => props.hidden = Some(xml.is_on()),
                "vertAlign" => {
                    props.shift = Some(match xml.attr("val") {
                        Some("superscript") => 1,
                        Some("subscript") => -1,
                        _ => 0,
                    });
                }
                "color" => props.color = Some(xml.attr("val").and_then(color)),
                "rFonts" => props.code = xml.attr("ascii").map(is_monospaced),
                _ => {}
            }
            xml.skip()?;
        }
    }

    /// These properties, and those of `base` where these say nothing.
    pub fn over(&self, base: &Self) -> Self {
        Self {
            style: self.style.clone(),
            bold: self.bold.or(base.bold),
            italic: self.italic.or(base.italic),
            underline: self.underline.or(base.underline),
            strike: self.strike.or(base.strike),
            code: self.code.or(base.code),
            shift: self.shift.or(base.shift),
            color: self.color.or(base.color),
            capitals: self.capitals.or(base.capitals),
            hidden: self.hidden.or(base.hidden),
        }
    }

    pub fn look(&self) -> RunStyle {
        RunStyle {
            bold: self.bold.unwrap_or(false),
            italic: self.italic.unwrap_or(false),
            underline: self.underline.unwrap_or(false),
            strike: self.strike.unwrap_or(false),
            code: self.code.unwrap_or(false),
            shift: self.shift.unwrap_or(0),
            color: self.color.flatten(),
            link: None,
        }
    }
}

/// A colour that says something. Black and white are how the page looks, and ours looks as the theme says.
fn color(hex: &str) -> Option<[u8; 3]> {
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    let color = [r, g, b];
    let plain = color.iter().all(|c| *c < 0x48) || color.iter().all(|c| *c > 0xE8);
    (!plain && hex.len() == 6).then_some(color)
}

fn is_monospaced(font: &str) -> bool {
    const FONTS: [&str; 8] = [
        "Consolas",
        "Courier New",
        "Courier",
        "Cascadia Code",
        "Cascadia Mono",
        "Lucida Console",
        "Menlo",
        "Source Code Pro",
    ];
    FONTS.iter().any(|name| name.eq_ignore_ascii_case(font))
}

/// Properties of a paragraph.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParaProps {
    pub style: Option<String>,
    /// The list it is in, 0 for none, and how deep.
    pub list: Option<u32>,
    pub level: Option<u8>,
    pub align: Option<Align>,
    pub rtl: Option<bool>,
    /// 0 to 8 for headings, 9 for text.
    pub outline: Option<u8>,
    pub break_before: Option<bool>,
    /// A line is drawn along its bottom or top.
    pub line: bool,
    /// A section ends here and the next starts on a new page.
    pub break_after: bool,
}

impl ParaProps {
    /// Reads a `pPr` that has just started, to its end.
    pub fn read(xml: &mut Xml<impl BufRead>) -> Result<Self, Fail> {
        let mut props = Self::default();
        let mut open = 1;
        // Of a section, until its kind says otherwise.
        let mut in_section = 0;
        while open > 0 {
            match xml.next()? {
                Node::Start => open += 1,
                Node::Text => continue,
                Node::End => {
                    open -= 1;
                    continue;
                }
                Node::Eof => return Err(Fail::Damaged),
            }
            match xml.name() {
                "pStyle" => props.style = xml.attr("val").map(Into::into),
                "numId" => props.list = xml.number("val"),
                "ilvl" => props.level = xml.number::<u8>("val").map(|level| level.min(8)),
                "jc" => {
                    // "left" is where a line starts, also for text from the right: that is what Word does.
                    props.align = Some(match xml.attr("val") {
                        Some("center") => Align::Center,
                        Some("right" | "end") => Align::End,
                        Some("both" | "distribute") => Align::Justify,
                        _ => Align::Start,
                    });
                }
                "bidi" if in_section == 0 => props.rtl = Some(xml.is_on()),
                "outlineLvl" => props.outline = xml.number("val"),
                "pageBreakBefore" => props.break_before = Some(xml.is_on()),
                "bottom" | "top" if in_section == 0 => {
                    props.line |= xml
                        .attr("val")
                        .is_some_and(|kind| kind != "nil" && kind != "none");
                }
                "sectPr" => {
                    in_section = open;
                    props.break_after = true;
                }
                "type" if in_section > 0 => {
                    props.break_after = xml.attr("val") != Some("continuous");
                }
                "numPr" | "pBdr" => {}
                // The look of the paragraph mark, and an older version of all this.
                _ if in_section == 0 => {
                    xml.skip()?;
                    open -= 1;
                }
                _ => {}
            }
        }
        Ok(props)
    }

    fn over(&self, base: &Self) -> Self {
        Self {
            style: self.style.clone(),
            list: self.list.or(base.list),
            level: self.level.or(base.level),
            align: self.align.or(base.align),
            rtl: self.rtl.or(base.rtl),
            outline: self.outline.or(base.outline),
            break_before: self.break_before.or(base.break_before),
            line: self.line,
            break_after: self.break_after,
        }
    }
}

struct Style {
    name: String,
    based_on: Option<String>,
    run: RunProps,
    para: ParaProps,
}

/// A style with everything it is based on.
#[derive(Default)]
pub struct Resolved {
    pub run: RunProps,
    pub para: ParaProps,
    /// "Title", or "heading 3".
    heading: Option<u8>,
}

impl Resolved {
    /// The level of a heading, from 1 to 6, for a paragraph with this style and these properties of its own.
    pub fn heading(&self, own: &ParaProps) -> Option<u8> {
        match own.outline.or(self.para.outline) {
            Some(level @ 0..=8) => Some((level + 1).min(6)),
            Some(_) => None,
            None => self.heading,
        }
    }
}

/// The document's styles.
#[derive(Default)]
pub struct Styles {
    all: HashMap<String, Style>,
    /// For paragraphs that name none.
    default: Option<String>,
    defaults: RunProps,
    resolved: RefCell<HashMap<String, Rc<Resolved>>>,
}

impl Styles {
    pub fn read(xml: &mut Xml<impl BufRead>) -> Result<Self, Fail> {
        let mut styles = Self::default();
        loop {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "styles" | "docDefaults" | "rPrDefault" => {}
                    "rPr" => styles.defaults = RunProps::read(xml)?,
                    "style" => styles.style(xml)?,
                    _ => xml.skip()?,
                },
                Node::Eof => return Ok(styles),
                _ => {}
            }
        }
    }

    fn style(&mut self, xml: &mut Xml<impl BufRead>) -> Result<(), Fail> {
        let id = xml.attr("styleId").unwrap_or_default().to_string();
        let paragraph = xml.attr("type") == Some("paragraph");
        if paragraph && matches!(xml.attr("default"), Some("1" | "true" | "on")) {
            self.default = Some(id.clone());
        }
        let mut style = Style {
            name: String::new(),
            based_on: None,
            run: RunProps::default(),
            para: ParaProps::default(),
        };
        loop {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "name" => {
                        style.name = xml.attr("val").unwrap_or_default().to_lowercase();
                        xml.skip()?;
                    }
                    "basedOn" => {
                        style.based_on = xml.attr("val").map(Into::into);
                        xml.skip()?;
                    }
                    "rPr" => style.run = RunProps::read(xml)?,
                    "pPr" => style.para = ParaProps::read(xml)?,
                    _ => xml.skip()?,
                },
                Node::End => break,
                Node::Text => {}
                Node::Eof => return Err(Fail::Damaged),
            }
        }
        self.all.insert(id, style);
        Ok(())
    }

    /// The style of a paragraph.
    pub fn paragraph(&self, id: Option<&str>) -> Rc<Resolved> {
        match id
            .filter(|id| self.all.contains_key(*id))
            .or(self.default.as_deref())
        {
            Some(id) => self.get(id),
            None => Rc::new(Resolved {
                run: self.defaults.clone(),
                ..Default::default()
            }),
        }
    }

    /// The style of a stretch of text, without the document's defaults.
    pub fn character(&self, id: &str) -> Option<RunProps> {
        let mut props = RunProps::default();
        for style in self.chain(id) {
            props = props.over(&style.run);
        }
        self.all.contains_key(id).then_some(props)
    }

    /// The name of a style, in lower case. Ids are translated in some languages, names aren't.
    pub fn name(&self, id: &str) -> &str {
        self.all.get(id).map_or("", |style| &style.name)
    }

    fn get(&self, id: &str) -> Rc<Resolved> {
        if let Some(done) = self.resolved.borrow().get(id) {
            return done.clone();
        }
        let mut all = Resolved::default();
        for style in self.chain(id) {
            all.run = all.run.over(&style.run);
            all.para = all.para.over(&style.para);
            all.heading = all
                .heading
                .or_else(|| match style.name.strip_prefix("heading ") {
                    Some(level) => level.parse::<u8>().ok().map(|level| level.clamp(1, 6)),
                    None => (style.name == "title").then_some(1),
                });
        }
        all.run = all.run.over(&self.defaults);
        let all = Rc::new(all);
        self.resolved.borrow_mut().insert(id.into(), all.clone());
        all
    }

    /// The style and what it is based on. Ends also if they are based on each other.
    fn chain(&self, id: &str) -> impl Iterator<Item = &Style> {
        let first = self.all.get(id);
        std::iter::successors(first, |style| self.all.get(style.based_on.as_ref()?)).take(20)
    }
}
