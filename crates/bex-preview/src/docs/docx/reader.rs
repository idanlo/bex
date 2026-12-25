//! Reads the text of a document: what is a heading, a list item, a table, and what stands in them.

use std::{io::BufRead, ops::Range, rc::Rc, sync::Arc};

use super::{
    numbering::Numbering,
    styles::{ParaProps, Resolved, RunProps, Styles},
};
use crate::{
    api::Fail,
    docs::{
        package::Relations,
        xml::{Node, Xml},
    },
    model::{Block, Marker, Rich, RunStyle},
};

/// Blocks after which reading stops. A book has 20,000.
const MOST_BLOCKS: usize = 200_000;
/// Cells of all tables together after which their rows are passed over. An empty one takes 56 bytes, and a file of
/// 100 KB can ask for 20 million.
pub const MOST_CELLS: usize = 400_000;
/// Text and its formatting after which the rest is passed over. The Bible has 4 MB.
const MOST_TEXT: usize = 48 << 20;
/// What a paragraph or a picture counts as beside its text.
const BLOCK: usize = 128;
/// The first blocks to show, enough for any screen.
const FIRST: usize = 200;
/// Word allows 63 columns.
const COLUMNS: usize = 63;
/// English Metric Units in a point.
const EMU: f32 = 12_700.0;

/// Told about the blocks so far.
type Update<'a> = &'a mut dyn FnMut(&[Block]);

/// Blocks in order, and the pictures to put into them.
#[derive(Default)]
pub struct Flow {
    pub blocks: Vec<Block>,
    /// By the place of a block that is a [`Block::PictureSpace`], or a list item with one in it.
    pub wanted: Vec<(usize, Wanted)>,
}

/// A picture that isn't decoded yet.
#[derive(Clone)]
pub struct Wanted {
    pub part: String,
    /// In points. 0 if the document doesn't say.
    pub size: (f32, f32),
    /// What to cut off its left, top, right and bottom, as shares of the sides.
    pub crop: [f32; 4],
    pub alt: Arc<str>,
}

impl Flow {
    fn append(&mut self, other: Flow) {
        let mut wanted = other.wanted.into_iter().peekable();
        for (at, block) in other.blocks.into_iter().enumerate() {
            if block == Block::PageBreak {
                self.page_break();
                continue;
            }
            while let Some((_, picture)) = wanted.next_if(|(place, _)| *place == at) {
                self.wanted.push((self.blocks.len(), picture));
            }
            self.blocks.push(block);
        }
    }

    fn page_break(&mut self) {
        if !matches!(self.blocks.last(), None | Some(Block::PageBreak)) {
            self.blocks.push(Block::PageBreak);
        }
    }

    fn picture(&mut self, picture: Wanted) {
        let size = picture.size;
        self.wanted.push((self.blocks.len(), picture));
        self.blocks.push(Block::PictureSpace(size));
    }
}

/// A field: a stretch of text that Word computed. We show what it computed last.
#[derive(Default)]
struct Field {
    instruction: String,
    in_result: bool,
    link: Option<Arc<str>>,
}

pub struct Reader {
    relations: Relations,
    styles: Styles,
    numbering: Numbering,
    /// They may go on over several paragraphs.
    fields: Vec<Field>,
    link: Option<Arc<str>>,
    /// Notes in the order they are referred to: whether it is an endnote, and its id.
    notes: Vec<(bool, String)>,
    /// Blocks to have before the next update goes out.
    next_update: usize,
    /// What may still be kept: cells of tables, and bytes of text.
    cells_left: usize,
    text_left: usize,
}

/// A paragraph while it is read.
struct Para {
    props: ParaProps,
    style: Rc<Resolved>,
    /// What its text looks like unless it says otherwise.
    base: RunProps,
    text: Rich,
    /// Pictures and page breaks that come before any text, and what comes later.
    before: Flow,
    after: Flow,
}

impl Para {
    /// Where to put what isn't text.
    fn aside(&mut self) -> &mut Flow {
        if self.text.text.trim().is_empty() {
            &mut self.before
        } else {
            &mut self.after
        }
    }
}

impl Reader {
    pub fn new(relations: Relations, styles: Styles, numbering: Numbering) -> Self {
        Self {
            relations,
            styles,
            numbering,
            fields: Vec::new(),
            link: None,
            notes: Vec::new(),
            next_update: FIRST,
            cells_left: MOST_CELLS,
            text_left: MOST_TEXT,
        }
    }

    /// Reads the main part. `flow` has what was read also when it fails.
    pub fn document(
        &mut self,
        xml: &mut Xml<impl BufRead>,
        flow: &mut Flow,
        update: Update,
    ) -> Result<(), Fail> {
        loop {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "document" => {}
                    "body" => break,
                    _ => xml.skip()?,
                },
                Node::Eof => return Err(Fail::Damaged),
                _ => {}
            }
        }
        self.blocks(xml, flow, Some(update))?;
        while let Some(Block::PageBreak) = flow.blocks.last() {
            flow.blocks.pop();
        }
        if self.text_left == 0 {
            goes_on(flow);
        }
        Ok(())
    }

    pub fn has_notes(&self, end: bool) -> bool {
        self.notes.iter().any(|(kind, _)| *kind == end)
    }

    /// Adds the foot- or endnotes that the text refers to, under a line.
    pub fn notes(
        &mut self,
        end: bool,
        xml: &mut Xml<impl BufRead>,
        relations: Relations,
        flow: &mut Flow,
    ) -> Result<(), Fail> {
        self.relations = relations;
        self.fields.clear();
        let mut all: Vec<Option<Flow>> = self.notes.iter().map(|_| None).collect();
        let wanted = self.notes.clone();
        loop {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "footnotes" | "endnotes" => {}
                    "footnote" | "endnote" => {
                        let id = xml.attr("id").unwrap_or_default();
                        let at = wanted.iter().position(|note| note.0 == end && note.1 == id);
                        match at {
                            Some(at) => {
                                let mut note = Flow::default();
                                self.blocks(xml, &mut note, None)?;
                                all[at] = Some(note);
                            }
                            None => xml.skip()?,
                        }
                    }
                    _ => xml.skip()?,
                },
                Node::Eof => break,
                _ => {}
            }
        }
        let mut line = false;
        for (at, note) in all.into_iter().enumerate() {
            let Some(mut note) = note.filter(|note| !note.blocks.is_empty()) else {
                continue;
            };
            if !std::mem::replace(&mut line, true) {
                flow.blocks.push(Block::Rule);
            }
            if let Some(Block::Paragraph(text)) = note.blocks.first_mut() {
                let mut numbered = Rich {
                    rtl: text.rtl,
                    align: text.align,
                    ..Default::default()
                };
                numbered.push(&self.note_number(at), &RAISED);
                numbered.push(" ", &RunStyle::default());
                numbered.append(text);
                *text = numbered;
            }
            flow.append(note);
        }
        Ok(())
    }

    /// Footnotes and endnotes count apart: 1, 2 and i, ii in Word, and here 1, 2 and e1, e2.
    fn note_number(&self, at: usize) -> String {
        let (end, _) = &self.notes[at];
        let number = self.notes[..=at]
            .iter()
            .filter(|note| note.0 == *end)
            .count();
        if *end {
            format!("e{number}")
        } else {
            number.to_string()
        }
    }

    /// Reads paragraphs and tables up to the end of the element they are in.
    fn blocks(
        &mut self,
        xml: &mut Xml<impl BufRead>,
        flow: &mut Flow,
        mut update: Option<Update>,
    ) -> Result<(), Fail> {
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "p" => self.paragraph(xml, flow)?,
                    "tbl" => self.table(xml, flow)?,
                    name if is_transparent(name) => open += 1,
                    _ => xml.skip()?,
                },
                Node::End => open -= 1,
                Node::Text => {}
                Node::Eof => return Err(Fail::Damaged),
            }
            if let Some(update) = &mut update {
                if flow.blocks.len() >= self.next_update {
                    update(&flow.blocks);
                    // Every update copies all of them, so they get rarer.
                    self.next_update = flow.blocks.len() * 4;
                }
                if flow.blocks.len() >= MOST_BLOCKS {
                    goes_on(flow);
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn paragraph(&mut self, xml: &mut Xml<impl BufRead>, flow: &mut Flow) -> Result<(), Fail> {
        if self.text_left == 0 {
            return xml.skip();
        }
        self.text_left = self.text_left.saturating_sub(BLOCK);
        let style = self.styles.paragraph(None);
        let mut para = Para {
            props: ParaProps::default(),
            base: style.run.clone(),
            style,
            text: Rich::default(),
            before: Flow::default(),
            after: Flow::default(),
        };
        self.inline(xml, &mut para)?;
        self.finish(para, flow);
        Ok(())
    }

    fn finish(&mut self, para: Para, flow: &mut Flow) {
        let Para {
            props,
            style,
            mut text,
            before,
            mut after,
            ..
        } = para;
        text.trim();
        text.rtl = props.rtl.or(style.para.rtl).unwrap_or(false);
        text.align = props.align.or(style.para.align).unwrap_or_default();
        let list = props.list.or(style.para.list).filter(|list| *list != 0);
        let level = props.level.or(style.para.level);
        let marker = list.and_then(|list| {
            self.numbering
                .next(list, level, props.style.as_deref(), &self.styles)
        });
        if props.break_before.or(style.para.break_before) == Some(true) {
            flow.page_break();
        }
        flow.append(before);
        match (style.heading(&props), marker) {
            _ if text.text.is_empty() => {
                if props.line && after.blocks.is_empty() {
                    flow.blocks.push(Block::Rule);
                }
            }
            (Some(level), marker) => {
                if let Some((_, Marker::Number(number))) = marker {
                    let mut numbered = Rich {
                        rtl: text.rtl,
                        align: text.align,
                        ..Default::default()
                    };
                    numbered.push(&number, &RunStyle::default());
                    numbered.push(" ", &RunStyle::default());
                    numbered.append(&text);
                    text = numbered;
                }
                flow.blocks.push(Block::Heading(level, text));
            }
            (None, Some((depth, marker))) => {
                flow.blocks.push(Block::ListItem {
                    depth,
                    marker,
                    text,
                });
                for block in &mut after.blocks {
                    if !matches!(block, Block::PageBreak) {
                        let inner = std::mem::replace(block, Block::Rule);
                        *block = Block::InItem {
                            depth,
                            block: Box::new(inner),
                        };
                    }
                }
            }
            (None, None) => flow.blocks.push(Block::Paragraph(text)),
        }
        flow.append(after);
        if props.break_after {
            flow.page_break();
        }
    }

    /// Reads what stands in a paragraph, a link or a field, up to its end.
    fn inline(&mut self, xml: &mut Xml<impl BufRead>, para: &mut Para) -> Result<(), Fail> {
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => {}
                Node::End => {
                    open -= 1;
                    continue;
                }
                Node::Text => continue,
                Node::Eof => return Err(Fail::Damaged),
            }
            match xml.name() {
                "pPr" => {
                    para.props = ParaProps::read(xml)?;
                    para.style = self.styles.paragraph(para.props.style.as_deref());
                    // Headings have a look of their own here. Theirs would only fight it.
                    para.base = match para.style.heading(&para.props) {
                        Some(_) => RunProps::default(),
                        None => para.style.run.clone(),
                    };
                }
                "r" => self.run(xml, para)?,
                "hyperlink" => {
                    let target = xml.relation("id").and_then(|id| self.relations.get(id));
                    // Links inside the document lead nowhere here.
                    let link = target
                        .filter(|relation| relation.external)
                        .map(|relation| relation.target.as_str().into());
                    let outer = std::mem::replace(&mut self.link, link);
                    self.inline(xml, para)?;
                    self.link = outer;
                }
                "fldSimple" => {
                    self.fields.push(Field {
                        link: xml.attr("instr").and_then(link_of),
                        in_result: true,
                        ..Default::default()
                    });
                    self.inline(xml, para)?;
                    self.fields.pop();
                }
                "oMath" => {
                    let text = formula(xml)?;
                    let props = para.base.clone();
                    self.text(para, &props, &text);
                }
                "oMathPara" | "dir" | "bdo" => open += 1,
                name if is_transparent(name) => open += 1,
                _ => xml.skip()?,
            }
        }
        Ok(())
    }

    fn run(&mut self, xml: &mut Xml<impl BufRead>, para: &mut Para) -> Result<(), Fail> {
        let mut props = para.base.clone();
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => {}
                Node::End => {
                    open -= 1;
                    continue;
                }
                Node::Text => continue,
                Node::Eof => return Err(Fail::Damaged),
            }
            match xml.name() {
                "rPr" => {
                    let own = RunProps::read(xml)?;
                    let style = own.style.as_ref().and_then(|id| self.styles.character(id));
                    props = own.over(&style.unwrap_or_default()).over(&para.base);
                    continue;
                }
                "t" => {
                    let keep = xml.attr("space") == Some("preserve");
                    let text = xml.all_text()?;
                    self.text(para, &props, if keep { &text } else { text.trim() });
                    continue;
                }
                "instrText" => {
                    let text = xml.all_text()?;
                    if let Some(field) = self.fields.last_mut()
                        && !field.in_result
                        && field.instruction.len() < 4096
                    {
                        field.instruction.push_str(&text);
                    }
                    continue;
                }
                "drawing" | "pict" | "object" if self.text_left > 0 => {
                    self.text_left = self.text_left.saturating_sub(BLOCK);
                    self.drawing(xml, para)?;
                    continue;
                }
                // The base of ruby text has runs in it. What is written above it is left out.
                "r" => {
                    self.run(xml, para)?;
                    continue;
                }
                "AlternateContent" | "Choice" | "ruby" | "rubyBase" => {
                    open += 1;
                    continue;
                }
                "fldChar" => match xml.attr("fldCharType") {
                    Some("begin") => self.fields.push(Field::default()),
                    Some("separate") => {
                        if let Some(field) = self.fields.last_mut() {
                            field.in_result = true;
                            field.link = link_of(&field.instruction);
                        }
                    }
                    Some("end") => _ = self.fields.pop(),
                    _ => {}
                },
                "br" => match xml.attr("type") {
                    Some("page") => {
                        if self.is_shown(&props) {
                            para.aside().blocks.push(Block::PageBreak);
                        }
                    }
                    Some("column") => {}
                    _ => self.text(para, &props, "\n"),
                },
                "cr" => self.text(para, &props, "\n"),
                "tab" | "ptab" => self.text(para, &props, "\t"),
                "noBreakHyphen" => self.text(para, &props, "\u{2011}"),
                "softHyphen" => self.text(para, &props, "\u{AD}"),
                "sym" => {
                    let code = xml.attr("char");
                    let code = code.and_then(|code| u32::from_str_radix(code, 16).ok());
                    if let Some(c) = code.and_then(char::from_u32) {
                        self.text(para, &props, c.encode_utf8(&mut [0; 4]));
                    }
                }
                name @ ("footnoteReference" | "endnoteReference") => {
                    let note = (
                        name == "endnoteReference",
                        xml.attr("id").unwrap_or_default().to_string(),
                    );
                    if self.is_shown(&props) {
                        self.notes.push(note);
                        let number = self.note_number(self.notes.len() - 1);
                        para.text.push(&number, &RAISED);
                    }
                }
                _ => {}
            }
            xml.skip()?;
        }
        Ok(())
    }

    /// Whether text with these properties can be seen: not hidden, and not the instruction of a field.
    fn is_shown(&self, props: &RunProps) -> bool {
        props.hidden != Some(true) && self.fields.iter().all(|field| field.in_result)
    }

    fn text(&mut self, para: &mut Para, props: &RunProps, text: &str) {
        if !self.is_shown(props) || self.text_left == 0 {
            return;
        }
        let run = size_of::<(Range<u32>, RunStyle)>();
        self.text_left = self.text_left.saturating_sub(text.len() + run);
        let mut style = props.look();
        style.link = self.link.clone().or_else(|| {
            let mut fields = self.fields.iter().rev();
            fields.find_map(|field| field.link.clone())
        });
        if style.link.is_some() {
            // Links have our look, not the document's blue.
            style.color = None;
            style.underline = false;
        }
        let capitals = props.capitals == Some(true);
        if !capitals && !text.contains(is_private) {
            para.text.push(text, &style);
            return;
        }
        let shown: String = text.chars().filter_map(symbol).collect();
        if capitals {
            para.text.push(&shown.to_uppercase(), &style);
        } else {
            para.text.push(&shown, &style);
        }
    }

    /// Pictures, charts and text boxes, of today and of Word 2003.
    fn drawing(&mut self, xml: &mut Xml<impl BufRead>, para: &mut Para) -> Result<(), Fail> {
        /// One picture, or something else that we can only name.
        struct Item {
            part: Option<String>,
            size: (f32, f32),
            crop: [f32; 4],
        }
        let mut items: Vec<Item> = Vec::new();
        let (mut size, mut alt) = ((0.0, 0.0), String::new());
        let mut texts = Flow::default();
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => {}
                Node::End => {
                    open -= 1;
                    continue;
                }
                Node::Text => continue,
                Node::Eof => return Err(Fail::Damaged),
            }
            let extent = |xml: &Xml<_>| {
                let side = |name| xml.number::<f32>(name).unwrap_or(0.0) / EMU;
                (side("cx"), side("cy"))
            };
            match xml.name() {
                "extent" => size = extent(xml),
                "docPr" => {
                    let text = xml.attr("descr").or_else(|| xml.attr("title"));
                    alt = text.unwrap_or_default().to_string();
                }
                "blip" | "imagedata" => {
                    let id = ["embed", "id", "link"]
                        .iter()
                        .find_map(|key| xml.relation(key));
                    let relation = id.and_then(|id| self.relations.get(id));
                    if alt.is_empty()
                        && let Some(title) = xml.attr("title")
                    {
                        alt = title.to_string();
                    }
                    items.push(Item {
                        // Pictures elsewhere are never fetched.
                        part: relation
                            .filter(|relation| !relation.external)
                            .map(|relation| relation.target.clone()),
                        size: (0.0, 0.0),
                        crop: [0.0; 4],
                    });
                }
                "srcRect" => {
                    if let Some(item) = items.last_mut() {
                        item.crop = ["l", "t", "r", "b"]
                            .map(|side| xml.number::<f32>(side).unwrap_or(0.0) / 100_000.0);
                    }
                }
                // The size of one picture in a group.
                "ext" if xml.attr("cx").is_some() => {
                    if let Some(item) = items.last_mut() {
                        item.size = extent(xml);
                    }
                }
                name @ ("chart" | "relIds") => {
                    if alt.is_empty() {
                        alt = if name == "chart" { "Chart" } else { "Diagram" }.into();
                    }
                    items.push(Item {
                        part: None,
                        size: (0.0, 0.0),
                        crop: [0.0; 4],
                    });
                }
                "shape" => {
                    if let Some(style) = xml.attr("style") {
                        size = (length(style, "width"), length(style, "height"));
                    }
                }
                "txbxContent" => {
                    self.blocks(xml, &mut texts, None)?;
                    continue;
                }
                "Fallback" | "svgBlip" => {
                    xml.skip()?;
                    continue;
                }
                _ => {}
            }
            open += 1;
        }
        let single = items.len() == 1;
        let aside = para.aside();
        for item in items {
            let alt = if alt.is_empty() { "Picture" } else { &alt };
            match item.part {
                Some(part) => aside.picture(Wanted {
                    part,
                    size: if single { size } else { item.size },
                    crop: item.crop,
                    alt: alt.into(),
                }),
                None => aside.blocks.push(Block::PictureMissing(alt.into())),
            }
        }
        // A box beside the text is read after it.
        para.after.append(texts);
        Ok(())
    }

    fn table(&mut self, xml: &mut Xml<impl BufRead>, flow: &mut Flow) -> Result<(), Fail> {
        let mut table = Table::default();
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "tblPr" => open += 1,
                    "tr" if table.cut => xml.skip()?,
                    "tr" => self.row(xml, &mut table)?,
                    name if is_transparent(name) => open += 1,
                    name => {
                        match name {
                            "bidiVisual" => table.rtl = xml.is_on(),
                            "tblStyle" => {
                                let style = self.styles.name(xml.attr("val").unwrap_or_default());
                                let plain = matches!(style, "" | "normal table" | "table grid");
                                table.styled = !plain;
                            }
                            "tblLook" => {
                                let bits = xml.attr("val").unwrap_or_default();
                                let bits = u32::from_str_radix(bits, 16).unwrap_or(0);
                                table.first_row = match xml.attr("firstRow") {
                                    Some(on) => on == "1" || on == "true",
                                    None => bits & 0x20 != 0,
                                };
                            }
                            _ => {}
                        }
                        xml.skip()?;
                    }
                },
                Node::End => open -= 1,
                Node::Text => {}
                Node::Eof => return Err(Fail::Damaged),
            }
        }
        table.finish(flow);
        Ok(())
    }

    fn row(&mut self, xml: &mut Xml<impl BufRead>, table: &mut Table) -> Result<(), Fail> {
        let mut row = Vec::new();
        let (mut header, mut deleted) = (false, false);
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "trPr" => open += 1,
                    "tc" if row.len() >= COLUMNS => xml.skip()?,
                    "tc" => self.cell(xml, table, &mut row)?,
                    name if is_transparent(name) => open += 1,
                    name => {
                        match name {
                            "tblHeader" => header = xml.is_on(),
                            "del" => deleted = true,
                            "gridBefore" => {
                                let empty = xml.number::<usize>("val").unwrap_or(0).min(COLUMNS);
                                row.extend(std::iter::repeat_n(Rich::default(), empty));
                            }
                            _ => {}
                        }
                        xml.skip()?;
                    }
                },
                Node::End => open -= 1,
                Node::Text => {}
                Node::Eof => return Err(Fail::Damaged),
            }
        }
        if deleted || row.is_empty() {
            return Ok(());
        }
        // In the end every row is as wide as the widest.
        let widest = table.widest.max(row.len());
        let more = widest * (table.rows.len() + 1) - table.widest * table.rows.len();
        if more > self.cells_left {
            // For the tables after this one too: what would fit there is of no use without this.
            self.cells_left = 0;
            table.cut = true;
            return Ok(());
        }
        self.cells_left -= more;
        table.widest = widest;
        if header && table.headers == table.rows.len() {
            table.headers += 1;
        }
        table.rows.push(row);
        Ok(())
    }

    fn cell(
        &mut self,
        xml: &mut Xml<impl BufRead>,
        table: &mut Table,
        row: &mut Vec<Rich>,
    ) -> Result<(), Fail> {
        let mut content = Flow::default();
        let (mut span, mut covered) = (1, false);
        let mut open = 1;
        while open > 0 {
            match xml.next()? {
                Node::Start => match xml.name() {
                    "tcPr" => open += 1,
                    "p" => self.paragraph(xml, &mut content)?,
                    "tbl" => self.table(xml, &mut content)?,
                    name if is_transparent(name) => open += 1,
                    name => {
                        match name {
                            "gridSpan" => span = xml.number("val").unwrap_or(1),
                            // The cell above or before reaches over this one.
                            "vMerge" | "hMerge" => covered = xml.attr("val") != Some("restart"),
                            _ => {}
                        }
                        xml.skip()?;
                    }
                },
                Node::End => open -= 1,
                Node::Text => {}
                Node::Eof => return Err(Fail::Damaged),
            }
        }
        if covered {
            content = Flow::default();
        }
        if table.cells == 0 {
            table.first = content.blocks.clone();
        }
        table.cells += 1;
        row.push(table.take(content));
        row.extend(std::iter::repeat_n(
            Rich::default(),
            span.clamp(1, COLUMNS) - 1,
        ));
        row.truncate(COLUMNS);
        Ok(())
    }
}

const RAISED: RunStyle = RunStyle {
    bold: false,
    italic: false,
    underline: false,
    strike: false,
    code: false,
    shift: 1,
    color: None,
    link: None,
};

#[derive(Default)]
struct Table {
    rows: Vec<Vec<Rich>>,
    headers: usize,
    rtl: bool,
    /// Its style makes something of the first row, if the table asks for that.
    styled: bool,
    first_row: bool,
    cells: usize,
    /// Cells of its widest row.
    widest: usize,
    /// It has more rows than are kept.
    cut: bool,
    /// The blocks of the first cell, in case it is the only one.
    first: Vec<Block>,
    /// Pictures in cells. They come after the table, because cells hold text.
    pictures: Flow,
}

impl Table {
    /// Makes one text of a cell's blocks.
    fn take(&mut self, content: Flow) -> Rich {
        let mut cell = Rich::default();
        let mut wanted = content.wanted.into_iter().peekable();
        for (at, block) in content.blocks.into_iter().enumerate() {
            let plain = RunStyle::default();
            let start = |cell: &mut Rich, from: &Rich| {
                if cell.text.is_empty() {
                    (cell.rtl, cell.align) = (from.rtl, from.align);
                } else {
                    cell.push("\n", &plain);
                }
            };
            match block {
                Block::Paragraph(text) | Block::Heading(_, text) => {
                    start(&mut cell, &text);
                    cell.append(&text);
                }
                Block::ListItem { marker, text, .. } => {
                    start(&mut cell, &text);
                    match marker {
                        Marker::Number(number) => cell.push(&number, &plain),
                        _ => cell.push("•", &plain),
                    }
                    cell.push(" ", &plain);
                    cell.append(&text);
                }
                Block::Table { rows, .. } => {
                    for row in rows {
                        start(&mut cell, row.first().unwrap_or(&Rich::default()));
                        for (i, text) in row.iter().enumerate() {
                            cell.push(if i > 0 { "\t" } else { "" }, &plain);
                            cell.append(text);
                        }
                    }
                }
                Block::PictureSpace(_) | Block::InItem { .. } => {
                    if let Some((_, picture)) = wanted.next_if(|(place, _)| *place == at) {
                        self.pictures.picture(picture);
                    }
                }
                block @ Block::PictureMissing(_) => self.pictures.blocks.push(block),
                _ => {}
            }
        }
        cell
    }

    fn finish(mut self, flow: &mut Flow) {
        if self.cells == 1 {
            // A frame around text, not a table.
            let mut blocks = self.first;
            blocks.retain(|block| {
                !matches!(
                    block,
                    Block::PictureSpace(_) | Block::PictureMissing(_) | Block::InItem { .. }
                )
            });
            flow.blocks.extend(blocks);
            flow.append(self.pictures);
            return;
        }
        let is_empty = |row: &[Rich]| row.iter().all(|cell| cell.text.is_empty());
        if self.rows.iter().all(|row| is_empty(row)) {
            flow.append(self.pictures);
            if self.cut {
                goes_on(flow);
            }
            return;
        }
        for row in &mut self.rows {
            row.resize(self.widest, Rich::default());
        }
        if self.headers == 0 && self.rows.len() > 1 {
            let bold = |row: &[Rich]| !is_empty(row) && row.iter().all(is_bold);
            let marked = self.styled && self.first_row;
            self.headers = (marked || bold(&self.rows[0]) && !bold(&self.rows[1])).into();
        }
        // A table that is all header says nothing.
        let headers = if self.headers < self.rows.len() {
            self.headers
        } else {
            0
        };
        let rows = self.rows.len() as u64;
        flow.blocks.push(Block::Table {
            rows: self.rows,
            header_rows: headers.min(255) as u8,
            rtl: self.rtl,
        });
        if self.cut {
            flow.blocks.push(Block::FirstRows(rows));
        }
        flow.append(self.pictures);
    }
}

/// Says that there is more in the document than is shown.
fn goes_on(flow: &mut Flow) {
    let mut end = Rich::default();
    end.push("…", &RunStyle::default());
    flow.blocks.extend([Block::Rule, Block::Paragraph(end)]);
}

fn is_bold(text: &Rich) -> bool {
    let bold: u32 = text
        .runs
        .iter()
        .filter(|(_, style)| style.bold)
        .map(|(range, _)| range.end - range.start)
        .sum();
    bold as usize == text.text.len()
}

/// Elements that only wrap what we read: content controls, changes that were made, a choice's first answer.
fn is_transparent(name: &str) -> bool {
    matches!(
        name,
        "sdt"
            | "sdtContent"
            | "ins"
            | "moveTo"
            | "customXml"
            | "smartTag"
            | "AlternateContent"
            | "Choice"
    )
}

/// The address in `HYPERLINK "https://example.com" \o "tip"`.
pub(in crate::docs) fn link_of(instruction: &str) -> Option<Arc<str>> {
    let rest = instruction.trim().strip_prefix("HYPERLINK")?.trim_start();
    let address = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split_whitespace().next()?,
    };
    // A switch: it leads to a place in this document.
    (!address.is_empty() && !address.starts_with('\\')).then(|| address.into())
}

/// `width:120pt;height:1in` in an old drawing, in points.
fn length(style: &str, name: &str) -> f32 {
    let value = style.split(';').find_map(|part| {
        let (key, value) = part.split_once(':')?;
        (key.trim() == name).then_some(value.trim())
    });
    let value = value.unwrap_or_default();
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &value[digits.len()..] {
        "in" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 72.0 / 25.4,
        "px" => 0.75,
        _ => 1.0,
    };
    digits.parse().unwrap_or(0.0) * unit
}

/// Formulas on one line: `x^2`, `a/b`.
fn formula(xml: &mut Xml<impl BufRead>) -> Result<String, Fail> {
    let (mut open, mut text) = (1, String::new());
    while open > 0 {
        match xml.next()? {
            Node::Start => {
                match xml.name() {
                    "den" => text.push('/'),
                    "sup" => text.push('^'),
                    "sub" => text.push('_'),
                    name if name.ends_with("Pr") => {
                        xml.skip()?;
                        continue;
                    }
                    _ => {}
                }
                open += 1;
            }
            Node::End => open -= 1,
            Node::Text => text.push_str(xml.text()),
            Node::Eof => return Err(Fail::Damaged),
        }
    }
    Ok(text)
}

fn is_private(c: char) -> bool {
    ('\u{E000}'..='\u{F8FF}').contains(&c)
}

/// Symbol and Wingdings have their signs where other fonts have nothing. Those that documents use, as what they are.
pub(in crate::docs) fn symbol(c: char) -> Option<char> {
    if !is_private(c) {
        return Some(c);
    }
    Some(match c {
        '\u{F0B7}' | '\u{F06C}' => '•',
        '\u{F0A7}' | '\u{F06E}' => '▪',
        '\u{F0A8}' | '\u{F06F}' | '\u{F071}' => '☐',
        '\u{F0FE}' => '☑',
        '\u{F0FD}' => '☒',
        '\u{F0FC}' => '✓',
        '\u{F0FB}' => '✗',
        '\u{F0E0}' | '\u{F0AE}' => '→',
        '\u{F0DF}' | '\u{F0AC}' => '←',
        '\u{F0D8}' => '➢',
        '\u{F04A}' => '☺',
        // The rest are ordinary characters, moved up.
        '\u{F020}'..='\u{F07E}' => char::from_u32(c as u32 - 0xF000)?,
        _ => return None,
    })
}
