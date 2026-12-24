//! Markdown as blocks. Nothing in a file is fetched or opened: pictures next to it are named for the pipeline to load,
//! and others are only described.

use std::collections::HashMap;

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd,
};

use super::{encoding, parts::apart, rich::starts_rtl};
use crate::{
    api::{Content, Cost, Fail, FileKind, Provider, Reach, Request, Tier},
    model::{Align, Block, Marker, Rich, RunStyle},
    pdf::read_whole,
};

/// Text to read, not a book in one file. Longer ones are shown as text.
const LARGEST: u64 = 2 << 20;
/// Quotes in lists in quotes. What is deeper is shown at this depth, and read without recursion: a file of 3 KB can
/// open 1,500 lists on one line.
const DEEPEST: usize = 32;

/// Shows Markdown files.
pub struct MarkdownProvider;

impl Provider for MarkdownProvider {
    fn name(&self) -> &'static str {
        "markdown"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Markdown
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        (tier == Tier::Full).then(|| match req.source.reach() {
            Reach::Local | Reach::Share => Cost::Fast,
            Reach::Remote => Cost::Slow,
            Reach::CloudPlaceholder => Cost::Heavy,
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        if req.source.len() > LARGEST {
            return Err(Fail::Unsupported);
        }
        let bytes = read_whole(&*req.source, &req.cancel)?;
        let (encoding, mark) = encoding::detect(&bytes);
        let (text, _) = encoding.decode_without_bom_handling(&bytes[mark..]);
        emit(Content::Blocks(apart(parse(&text))));
        Ok(())
    }
}

/// The blocks of a Markdown text.
pub fn parse(text: &str) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_GFM;
    let mut reader = Reader {
        events: Parser::new_ext(text, options),
        notes: HashMap::new(),
        depth: 0,
        written: Vec::new(),
    };
    let mut blocks = reader.blocks(None);
    // Notes stand at the end, in the order in which the text refers to them.
    let mut notes: Vec<(usize, Vec<Block>)> = std::mem::take(&mut reader.written);
    notes.sort_by_key(|(number, _)| *number);
    if !notes.is_empty() {
        blocks.push(Block::Rule);
        for (number, note) in notes {
            let mut numbered = false;
            for mut block in note {
                if let Block::Paragraph(text) = &mut block
                    && !std::mem::replace(&mut numbered, true)
                {
                    let mut with_number = Rich {
                        rtl: text.rtl,
                        ..Default::default()
                    };
                    let raised = RunStyle {
                        shift: 1,
                        ..Default::default()
                    };
                    with_number.push(&number.to_string(), &raised);
                    with_number.push(" ", &RunStyle::default());
                    with_number.append(text);
                    *text = with_number;
                }
                blocks.push(block);
            }
        }
    }
    blocks
}

struct Reader<'a> {
    events: Parser<'a>,
    /// The number of each note that has been referred to or written.
    notes: HashMap<String, usize>,
    written: Vec<(usize, Vec<Block>)>,
    depth: usize,
}

/// A paragraph while it is read.
#[derive(Default)]
struct Line {
    text: Rich,
    style: RunStyle,
    /// Open `**`, `*` and so on: the style before each.
    outer: Vec<RunStyle>,
    before: Vec<Block>,
    after: Vec<Block>,
    /// Descriptions of pictures elsewhere, which stand in the text.
    elsewhere: Vec<String>,
}

impl Line {
    fn push(&mut self, text: &str) {
        self.text.push(text, &self.style);
    }

    fn open(&mut self, change: impl FnOnce(&mut RunStyle)) {
        self.outer.push(self.style.clone());
        change(&mut self.style);
    }

    fn close(&mut self) {
        self.style = self.outer.pop().unwrap_or_default();
    }

    /// The text, and the pictures around it.
    fn finish(mut self) -> (Rich, Vec<Block>, Vec<Block>) {
        self.text.trim();
        self.text.rtl = starts_rtl(&self.text.text);
        // A picture on its own line is a picture, also if it can't be shown. Among words it is its description.
        if let [description] = &self.elsewhere[..]
            && self.text.text == description.trim()
        {
            self.before
                .push(Block::PictureMissing(description.trim().into()));
            self.text = Rich::default();
        }
        (self.text, self.before, self.after)
    }

    fn html(&mut self, tag: &str) {
        let name = tag.trim_start_matches("</").trim_start_matches('<');
        let name = name.trim_end_matches(['>', '/', ' ']).to_ascii_lowercase();
        let closes = tag.starts_with("</");
        match &*name {
            "br" => self.push("\n"),
            "b" | "strong" | "i" | "em" | "u" | "ins" | "s" | "del" | "code" | "kbd" | "sub"
            | "sup"
                if closes =>
            {
                self.close();
            }
            "b" | "strong" => self.open(|style| style.bold = true),
            "i" | "em" => self.open(|style| style.italic = true),
            "u" | "ins" => self.open(|style| style.underline = true),
            "s" | "del" => self.open(|style| style.strike = true),
            "code" | "kbd" => self.open(|style| style.code = true),
            "sub" => self.open(|style| style.shift = -1),
            "sup" => self.open(|style| style.shift = 1),
            _ if tag.starts_with("<!--") => {}
            _ => self.push(tag),
        }
    }
}

impl<'a> Reader<'a> {
    /// Blocks up to `end`, or to the end of the text.
    fn blocks(&mut self, end: Option<TagEnd>) -> Vec<Block> {
        let mut blocks = Vec::new();
        self.depth += 1;
        while let Some(event) = self.events.next() {
            match event {
                Event::End(tag) if Some(tag) == end => break,
                Event::Start(tag) => self.block(tag, 0, &mut blocks),
                Event::Rule => blocks.push(Block::Rule),
                Event::Html(html) => push_html(&html, &mut blocks),
                // The text of a tight list's item, or a stray piece.
                event => {
                    let (text, before, after) = self.line(Some(event), end).finish();
                    push_paragraph(text, before, after, &mut blocks);
                    if end.is_some() {
                        break;
                    }
                }
            }
        }
        self.depth -= 1;
        blocks
    }

    fn block(&mut self, tag: Tag<'a>, list_depth: u8, blocks: &mut Vec<Block>) {
        let end = tag.to_end();
        match tag {
            tag if self.depth >= DEEPEST && holds_blocks(&tag) => {
                self.flat(tag, list_depth, blocks);
            }
            Tag::Heading { level, .. } => {
                let (text, before, after) = self.line(None, Some(end)).finish();
                blocks.extend(before);
                if !text.text.is_empty() {
                    blocks.push(Block::Heading(level as u8, text));
                }
                blocks.extend(after);
            }
            Tag::BlockQuote(kind) => {
                let mut quoted = self.blocks(Some(end));
                if let Some(kind) = kind {
                    let name = match kind {
                        BlockQuoteKind::Note => "Note",
                        BlockQuoteKind::Tip => "Tip",
                        BlockQuoteKind::Important => "Important",
                        BlockQuoteKind::Warning => "Warning",
                        BlockQuoteKind::Caution => "Caution",
                    };
                    let bold = RunStyle {
                        bold: true,
                        ..Default::default()
                    };
                    let mut title = Rich::default();
                    title.push(name, &bold);
                    quoted.insert(0, Block::Paragraph(title));
                }
                blocks.push(Block::Quote(quoted));
            }
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        // ```rust,no_run or ```{.python}
                        let word = info.split([' ', ',', '\t']).next().unwrap_or_default();
                        let word = word.trim_matches(['{', '}', '.']);
                        (!word.is_empty()).then(|| word.into())
                    }
                    CodeBlockKind::Indented => None,
                };
                let code = self.all_text(end);
                blocks.push(Block::Code(language, code.trim_end_matches('\n').into()));
            }
            Tag::MetadataBlock(_) => {
                let text = self.all_text(end);
                blocks.push(Block::Code(Some("yaml".into()), text.trim_end().into()));
            }
            Tag::HtmlBlock => {
                let html = self.all_text(end);
                push_html(&html, blocks);
            }
            Tag::List(start) => self.list(start, list_depth, end, blocks),
            Tag::Table(columns) => self.table(&columns, end, blocks),
            Tag::FootnoteDefinition(name) => {
                let number = self.note(&name);
                let note = self.blocks(Some(end));
                self.written.push((number, note));
            }
            _ => {
                let (text, before, after) = self.line(None, Some(end)).finish();
                push_paragraph(text, before, after, blocks);
            }
        }
    }

    fn list(&mut self, start: Option<u64>, depth: u8, end: TagEnd, blocks: &mut Vec<Block>) {
        let mut number = start;
        while let Some(event) = self.events.next() {
            match event {
                Event::Start(Tag::Item) => {
                    self.item(next_marker(&mut number), depth, blocks);
                }
                Event::End(tag) if tag == end => return,
                _ => {}
            }
        }
    }

    /// An item: its first paragraph beside the marker, and what else is in it below.
    fn item(&mut self, mut marker: Marker, depth: u8, blocks: &mut Vec<Block>) {
        self.depth += 1;
        let mut first = true;
        let mut pending: Option<Event<'a>> = None;
        while let Some(event) = pending.take().or_else(|| self.events.next()) {
            match event {
                Event::End(TagEnd::Item) => break,
                Event::TaskListMarker(done) => marker = Marker::Task(done),
                Event::Start(tag @ Tag::List(_)) => {
                    if std::mem::replace(&mut first, false) {
                        blocks.push(list_item(depth, &marker, Rich::default()));
                    }
                    self.block(tag, depth.saturating_add(1), blocks);
                }
                Event::Start(tag) if is_block(&tag) && !matches!(tag, Tag::Paragraph) => {
                    if std::mem::replace(&mut first, false) {
                        blocks.push(list_item(depth, &marker, Rich::default()));
                    }
                    let mut inner = Vec::new();
                    self.block(tag, depth, &mut inner);
                    blocks.extend(inner.into_iter().map(|block| in_item(depth, block)));
                }
                event => {
                    // Text, with or without a paragraph around it.
                    let (line, next) = match event {
                        Event::Start(Tag::Paragraph) => (self.task_line(&mut marker), None),
                        event => self.tight_line(event),
                    };
                    pending = next;
                    let (text, before, after) = line.finish();
                    if std::mem::replace(&mut first, false) {
                        blocks.push(list_item(depth, &marker, text));
                    } else if !text.text.is_empty() {
                        blocks.push(in_item(depth, Block::Paragraph(text)));
                    }
                    let pictures = before.into_iter().chain(after);
                    blocks.extend(pictures.map(|block| in_item(depth, block)));
                }
            }
        }
        if first {
            blocks.push(list_item(depth, &marker, Rich::default()));
        }
        self.depth -= 1;
    }

    /// What stands in a list, quote or note that is nested too deeply, with everything further in at the same depth.
    fn flat(&mut self, tag: Tag<'a>, depth: u8, blocks: &mut Vec<Block>) {
        // For each open list the number of its next item. They are all that has to be remembered.
        let mut numbers: Vec<Option<u64>> = Vec::new();
        let mut open = 0usize;
        let mut marker = None;
        let mut pending = Some(Event::Start(tag));
        while let Some(event) = pending.take().or_else(|| self.events.next()) {
            match event {
                Event::Start(tag) if holds_blocks(&tag) => {
                    open += 1;
                    match tag {
                        Tag::List(start) => numbers.push(start),
                        Tag::Item => marker = numbers.last_mut().map(next_marker),
                        _ => {}
                    }
                }
                Event::End(
                    end @ (TagEnd::List(_)
                    | TagEnd::Item
                    | TagEnd::BlockQuote(_)
                    | TagEnd::FootnoteDefinition),
                ) => {
                    if matches!(end, TagEnd::List(_)) {
                        numbers.pop();
                    }
                    marker = None;
                    open -= 1;
                    if open == 0 {
                        return;
                    }
                }
                Event::TaskListMarker(done) => marker = Some(Marker::Task(done)),
                Event::Rule => blocks.push(Block::Rule),
                Event::Start(tag) if is_block(&tag) && !matches!(tag, Tag::Paragraph) => {
                    let mut inner = Vec::new();
                    self.block(tag, depth, &mut inner);
                    blocks.extend(inner.into_iter().map(|block| in_item(depth, block)));
                }
                event => {
                    let line = match event {
                        Event::Start(Tag::Paragraph) => self.line(None, Some(TagEnd::Paragraph)),
                        event => {
                            let (line, next) = self.tight_line(event);
                            pending = next;
                            line
                        }
                    };
                    let (text, before, after) = line.finish();
                    if !text.text.is_empty() {
                        blocks.push(match marker.take() {
                            Some(marker) => list_item(depth, &marker, text),
                            None => in_item(depth, Block::Paragraph(text)),
                        });
                    }
                    let pictures = before.into_iter().chain(after);
                    blocks.extend(pictures.map(|block| in_item(depth, block)));
                }
            }
        }
    }

    /// A paragraph in an item, which may start with the box of a task.
    fn task_line(&mut self, marker: &mut Marker) -> Line {
        let end = Some(TagEnd::Paragraph);
        match self.events.next() {
            Some(Event::TaskListMarker(done)) => {
                *marker = Marker::Task(done);
                self.line(None, end)
            }
            Some(Event::End(TagEnd::Paragraph)) | None => Line::default(),
            event => self.line(event, end),
        }
    }

    /// Text that ends where a block starts or the item ends. Returns that event too.
    fn tight_line(&mut self, first: Event<'a>) -> (Line, Option<Event<'a>>) {
        let mut line = Line::default();
        let mut next = Some(first);
        while let Some(event) = next {
            match event {
                Event::End(TagEnd::Item) => return (line, Some(Event::End(TagEnd::Item))),
                Event::Start(tag) if is_block(&tag) => return (line, Some(Event::Start(tag))),
                event => self.inline(event, &mut line),
            }
            next = self.events.next();
        }
        (line, None)
    }

    fn table(&mut self, columns: &[Alignment], end: TagEnd, blocks: &mut Vec<Block>) {
        let mut rows: Vec<Vec<Rich>> = Vec::new();
        while let Some(event) = self.events.next() {
            match event {
                Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(Vec::new()),
                Event::Start(Tag::TableCell) => {
                    let (mut text, before, after) =
                        self.line(None, Some(TagEnd::TableCell)).finish();
                    if let Some(row) = rows.last_mut() {
                        text.align = match columns.get(row.len()) {
                            Some(Alignment::Center) => Align::Center,
                            Some(Alignment::Right) => Align::End,
                            _ => Align::Start,
                        };
                        // Cells hold text. A picture in one is its description.
                        for picture in before.into_iter().chain(after) {
                            if let Block::PictureFile { alt, .. } | Block::PictureMissing(alt) =
                                picture
                            {
                                text.push(&alt, &RunStyle::default());
                            }
                        }
                        row.push(text);
                    }
                }
                Event::End(tag) if tag == end => break,
                _ => {}
            }
        }
        let rtl = rows
            .first()
            .and_then(|row| row.first())
            .is_some_and(|cell| cell.rtl);
        blocks.push(Block::Table {
            rows,
            header_rows: 1,
            rtl,
        });
    }

    /// Text up to `end`.
    fn line(&mut self, first: Option<Event<'a>>, end: Option<TagEnd>) -> Line {
        let mut line = Line::default();
        if let Some(event) = first {
            self.inline(event, &mut line);
        }
        while let Some(event) = self.events.next() {
            match event {
                Event::End(tag) if Some(tag) == end => break,
                event => self.inline(event, &mut line),
            }
        }
        line
    }

    fn inline(&mut self, event: Event<'a>, line: &mut Line) {
        match event {
            Event::Text(text) => line.push(&text),
            Event::Code(text) => {
                line.open(|style| style.code = true);
                line.push(&text);
                line.close();
            }
            Event::SoftBreak => line.push(" "),
            Event::HardBreak => line.push("\n"),
            Event::InlineHtml(html) | Event::Html(html) => line.html(&html),
            Event::FootnoteReference(name) => {
                let number = self.note(&name);
                line.open(|style| style.shift = 1);
                line.push(&number.to_string());
                line.close();
            }
            Event::Start(Tag::Emphasis) => line.open(|style| style.italic = true),
            Event::Start(Tag::Strong) => line.open(|style| style.bold = true),
            Event::Start(Tag::Strikethrough) => line.open(|style| style.strike = true),
            Event::Start(Tag::Superscript) => line.open(|style| style.shift = 1),
            Event::Start(Tag::Subscript) => line.open(|style| style.shift = -1),
            Event::Start(Tag::Link { dest_url, .. }) => line.open(|style| {
                // Links inside the document lead nowhere here.
                let leads = !dest_url.is_empty() && !dest_url.starts_with('#');
                style.link = leads.then(|| dest_url.as_ref().into());
            }),
            Event::Start(Tag::Image { dest_url, .. }) => self.picture(&dest_url, line),
            Event::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Superscript
                | TagEnd::Subscript
                | TagEnd::Link,
            ) => line.close(),
            Event::InlineMath(text) | Event::DisplayMath(text) => line.push(&text),
            _ => {}
        }
    }

    fn picture(&mut self, address: &str, line: &mut Line) {
        let alt = self.all_text(TagEnd::Image);
        let name = || address.rsplit(['/', '\\']).next().unwrap_or_default();
        if let Some(path) = beside(address) {
            let block = Block::PictureFile {
                path: path.into(),
                alt: alt.as_str().into(),
            };
            if line.text.text.trim().is_empty() {
                line.before.push(block);
            } else {
                line.after.push(block);
            }
            return;
        }
        let description = match alt.trim() {
            "" if address.starts_with("data:") => "Picture",
            "" => name(),
            alt => alt,
        };
        line.elsewhere.push(description.into());
        line.push(description);
    }

    fn note(&mut self, name: &CowStr) -> usize {
        let next = self.notes.len() + 1;
        *self.notes.entry(name.to_string()).or_insert(next)
    }

    fn all_text(&mut self, end: TagEnd) -> String {
        let mut all = String::new();
        for event in self.events.by_ref() {
            match event {
                Event::End(tag) if tag == end => break,
                Event::Text(text) | Event::Code(text) | Event::Html(text) => all.push_str(&text),
                Event::SoftBreak | Event::HardBreak => all.push(' '),
                _ => {}
            }
        }
        all
    }
}

fn is_block(tag: &Tag) -> bool {
    !matches!(
        tag,
        Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Superscript
            | Tag::Subscript
            | Tag::Link { .. }
            | Tag::Image { .. }
    )
}

/// Whether there can be lists and quotes in it, and in those again.
fn holds_blocks(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::List(_) | Tag::Item | Tag::BlockQuote(_) | Tag::FootnoteDefinition(_)
    )
}

/// What stands before the next item of a list, given its number if the list counts.
fn next_marker(number: &mut Option<u64>) -> Marker {
    match number {
        Some(number) => {
            let marker = Marker::Number(format!("{number}.").into());
            *number = number.saturating_add(1);
            marker
        }
        None => Marker::Bullet,
    }
}

fn list_item(depth: u8, marker: &Marker, text: Rich) -> Block {
    Block::ListItem {
        depth,
        marker: marker.clone(),
        text,
    }
}

fn in_item(depth: u8, block: Block) -> Block {
    match block {
        // It knows its depth already.
        Block::ListItem { .. } | Block::InItem { .. } => block,
        block => Block::InItem {
            depth,
            block: Box::new(block),
        },
    }
}

fn push_paragraph(text: Rich, before: Vec<Block>, after: Vec<Block>, blocks: &mut Vec<Block>) {
    blocks.extend(before);
    if !text.text.is_empty() {
        blocks.push(Block::Paragraph(text));
    }
    blocks.extend(after);
}

/// HTML is shown as it is written. Comments in it are for writers, not readers.
fn push_html(html: &str, blocks: &mut Vec<Block>) {
    let mut text = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        text.push_str(&rest[..start]);
        rest = rest[start..]
            .find("-->")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    text.push_str(rest);
    if !text.trim().is_empty() {
        blocks.push(Block::Code(Some("html".into()), text.trim_end().into()));
    }
}

/// The path of a picture beside the document, if the address is one: relative, and not leaving the folder.
fn beside(address: &str) -> Option<String> {
    let path = address.split(['?', '#']).next().unwrap_or_default();
    let path = decode_percent(path)?.replace('\\', "/");
    // A colon is a scheme, a drive or a hidden stream of a file. A slash first is another computer or the drive's top.
    if path.is_empty()
        || path.contains([':', '\0', '*', '"', '<', '>', '|'])
        || path.starts_with('/')
    {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop()?,
            part if is_device(part) => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Names that Windows opens as a device in every folder.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1)
    };
    matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || port("COM")
        || port("LPT")
}

fn decode_percent(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let code = after.get(..2).filter(|_| *first == b'%');
        let code = code.and_then(|code| std::str::from_utf8(code).ok());
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(block: &Block) -> &str {
        match block {
            Block::Paragraph(text) | Block::Heading(_, text) | Block::ListItem { text, .. } => {
                &text.text
            }
            Block::Code(_, text) | Block::PictureMissing(text) => text,
            Block::InItem { block, .. } => text(block),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn paragraphs_and_runs() {
        let all = parse(
            "# Plan *A*\n\nSome **bold** and `code`,\nnext [link](https://a.b/c) [in](#x)  \nbroken<br>twice H<sub>2</sub>O <blink>\n\n---\n<!-- no -->\n<div>raw</div>\n",
        );
        assert!(
            matches!(&all[0], Block::Heading(1, t) if t.text == "Plan A" && t.runs[0].1.italic)
        );
        let Block::Paragraph(line) = &all[1] else {
            panic!("{all:?}")
        };
        assert_eq!(
            line.text,
            "Some bold and code, next link in\nbroken\ntwice H2O <blink>"
        );
        let run = |i: usize| {
            let (range, style) = &line.runs[i];
            (&line.text[range.start as usize..range.end as usize], style)
        };
        assert!(run(0).0 == "bold" && run(0).1.bold);
        assert!(run(1).0 == "code" && run(1).1.code);
        assert_eq!(
            (run(2).0, run(2).1.link.as_deref()),
            ("link", Some("https://a.b/c"))
        );
        assert!(run(3).0 == "2" && run(3).1.shift == -1);
        assert_eq!(all[2], Block::Rule);
        assert_eq!(
            all[3],
            Block::Code(Some("html".into()), "<div>raw</div>".into())
        );
    }

    #[test]
    fn lists() {
        let all = parse(
            "3. three\n4. four\n\n   more of four\n\n   ```sh\n   ls -la\n   ```\n   - [x] done\n   - [ ] open\n     1. deep\n\n- loose\n\n- items\n-\n",
        );
        let shape: Vec<String> = all
            .iter()
            .map(|block| match block {
                Block::ListItem {
                    depth,
                    marker,
                    text,
                } => {
                    let marker = match marker {
                        Marker::Bullet => "-".into(),
                        Marker::Number(n) => n.to_string(),
                        Marker::Task(done) => done.to_string(),
                    };
                    format!("{depth} {marker} {}", text.text)
                }
                Block::InItem { depth, block } => format!("{depth} in {}", text(block)),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "0 3. three",
                "0 4. four",
                "0 in more of four",
                "0 in ls -la",
                "1 true done",
                "1 false open",
                "2 1. deep",
                "0 - loose",
                "0 - items",
                "0 - ",
            ]
        );
    }

    #[test]
    fn tables_quotes_notes_and_front_matter() {
        let all = parse(
            "---\ntitle: x\n---\n\n| שם | n |\n|---|--:|\n| a | **1** |\n\n> [!WARNING]\n> Hot[^b] and wet[^a]\n\n```rust,ignore\nfn main() {}\n```\n\n[^a]: first written\n[^b]: second written\n",
        );
        assert_eq!(all[0], Block::Code(Some("yaml".into()), "title: x".into()));
        let Block::Table {
            rows,
            header_rows,
            rtl,
        } = &all[1]
        else {
            panic!("{all:?}")
        };
        assert_eq!((rows.len(), *header_rows, *rtl), (2, 1, true));
        assert_eq!((&*rows[1][1].text, rows[1][1].align), ("1", Align::End));
        assert!(
            matches!(&all[2], Block::Quote(inner) if text(&inner[0]) == "Warning" && text(&inner[1]) == "Hot1 and wet2")
        );
        assert_eq!(
            all[3],
            Block::Code(Some("rust".into()), "fn main() {}".into())
        );
        assert_eq!(all[4], Block::Rule);
        assert_eq!(
            (text(&all[5]), text(&all[6])),
            ("1 second written", "2 first written")
        );
    }

    #[test]
    fn pictures() {
        let all = parse(
            "![plan](img/floor%20plan.png)\n\n![logo](https://x.y/logo.png)\n\n[![build](https://ci/x.svg)](https://ci) [![docs](https://d/x.svg)](https://d)\n\nsee ![a](b.png) there\n",
        );
        let file = |path: &str, alt: &str| Block::PictureFile {
            path: path.into(),
            alt: alt.into(),
        };
        assert_eq!(all[0], file("img/floor plan.png", "plan"));
        assert_eq!(all[1], Block::PictureMissing("logo".into()));
        assert_eq!(text(&all[2]), "build docs");
        assert_eq!(text(&all[3]), "see  there");
        assert_eq!(all[4], file("b.png", "a"));
        for address in [
            "https://x/y.png",
            "//server/share/x.png",
            "\\\\server\\share\\x.png",
            "/etc/passwd",
            "../up.png",
            "a/../../up.png",
            "C:/x.png",
            "c:x.png",
            "file:///c:/x.png",
            "a.png:stream",
            "NUL",
            "img/com1.png",
            "%2e%2e/up.png",
            "%5c%5cserver/share/x.png",
            "",
        ] {
            assert_eq!(beside(address), None, "{address}");
        }
        assert_eq!(beside("./a/../b.png?raw=true").as_deref(), Some("b.png"));
    }

    /// The stack of a worker is small, and going over its end takes the whole program down.
    #[test]
    fn nesting_without_end() {
        let read = |text: String| {
            let thread = std::thread::Builder::new().stack_size(512 << 10);
            thread.spawn(move || parse(&text)).unwrap().join().unwrap()
        };
        const LEVELS: usize = 100_000;
        for (sign, end) in [
            ("- ", "x"),
            ("1. ", "x"),
            ("> ", "x"),
            ("- > ", "x"),
            ("> 1. - ", "x"),
            ("- ", "```\nx"),
        ] {
            let all = read(sign.repeat(LEVELS) + end);
            assert!(all.len() < 100, "{sign}: {}", all.len());
            assert!(format!("{all:?}").contains("\"x\""), "{sign}");
        }
        // What follows is where it belongs again.
        let mut steps = String::new();
        for level in 0..60 {
            steps += &format!("{}- {level}\n", "  ".repeat(level));
        }
        let all = read(steps + "- last\n\nafter\n");
        let shape: Vec<(u8, &str)> = all
            .iter()
            .filter_map(|block| match block {
                Block::ListItem { depth, text, .. } => Some((*depth, &*text.text)),
                _ => None,
            })
            .collect();
        assert_eq!(shape.len(), 61);
        assert_eq!((shape[20], shape[59]), ((20, "20"), (31, "59")));
        assert_eq!(shape[60], (0, "last"));
        assert_eq!(text(&all[61]), "after");
    }

    #[test]
    fn right_to_left_and_nonsense() {
        let all = parse("# כותרת\n\nשלום *world*\n\nHello שלום\n");
        let rtl = |block: &Block| match block {
            Block::Heading(_, text) | Block::Paragraph(text) => text.rtl,
            other => panic!("{other:?}"),
        };
        assert_eq!(all.iter().map(rtl).collect::<Vec<_>>(), [true, true, false]);
        parse(&"> ".repeat(5000));
        parse(&"- ".repeat(5000));
        parse(&"*".repeat(5000));
        parse(&"[".repeat(5000));
        parse("<b></b></b></i>**a");
        assert!(parse("").is_empty());
    }
}
