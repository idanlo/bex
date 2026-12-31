use std::sync::Arc;

use super::*;
use crate::{
    api::{Cancel, Identity, Key},
    docs::{
        file::tests::Counting,
        package::tests::pack,
        picture::tests::{jpeg, png},
    },
    model::{Align, Marker, Rich},
    source::MemSource,
};

const STYLES: &str = r#"<w:styles xmlns:w="w">
    <w:docDefaults><w:rPrDefault><w:rPr><w:color w:val="auto"/></w:rPr></w:rPrDefault></w:docDefaults>
    <w:style w:type="paragraph" w:default="1" w:styleId="Standard"><w:name w:val="Normal"/></w:style>
    <w:style w:type="paragraph" w:styleId="berschrift2"><w:name w:val="heading 2"/><w:basedOn w:val="Standard"/>
        <w:pPr><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:color w:val="2F5496"/></w:rPr></w:style>
    <w:style w:type="paragraph" w:styleId="Titel"><w:name w:val="Title"/><w:pPr><w:jc w:val="center"/></w:pPr></w:style>
    <w:style w:type="paragraph" w:styleId="Zitat"><w:name w:val="Quote"/><w:rPr><w:i/></w:rPr></w:style>
    <w:style w:type="character" w:styleId="Stark"><w:name w:val="Strong"/><w:rPr><w:b/></w:rPr></w:style>
    <w:style w:type="table" w:styleId="Raster"><w:name w:val="Table Grid"/></w:style>
    <w:style w:type="table" w:styleId="Bunt"><w:name w:val="Grid Table 4"/></w:style></w:styles>"#;

const NUMBERING: &str = r#"<w:numbering xmlns:w="w"><w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
    <w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/><w:lvlText w:val="o"/></w:lvl></w:abstractNum>
    <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#;

const RELATIONS: &str = r#"<Relationships>
    <Relationship Id="rId1" Type="t/image" Target="media/a.png"/>
    <Relationship Id="rId2" Type="t/hyperlink" Target="https://example.com/a" TargetMode="External"/>
    <Relationship Id="rId3" Type="t/image" Target="file://server/share/x.png" TargetMode="External"/>
    <Relationship Id="rId4" Type="t/footnotes" Target="footnotes.xml"/></Relationships>"#;

const FOOTNOTES: &str = r#"<w:footnotes xmlns:w="w"><w:footnote w:id="0"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
    <w:footnote w:id="5"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t>See page 3.</w:t></w:r></w:p></w:footnote></w:footnotes>"#;

fn docx(body: &str) -> Vec<u8> {
    let document = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="w" xmlns:r="r"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    pack(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", RELATIONS.as_bytes()),
        ("word/styles.xml", STYLES.as_bytes()),
        ("word/numbering.xml", NUMBERING.as_bytes()),
        ("word/footnotes.xml", FOOTNOTES.as_bytes()),
        ("word/media/a.png", &png(400, 200)),
    ])
}

/// Every list of blocks that is emitted.
fn load(file: Vec<u8>, cancel: &Cancel) -> Result<Vec<Arc<[Block]>>, Fail> {
    load_from(Arc::new(MemSource::new(file)), cancel, |_| {})
}

/// The same from any source, with a look at each list as it comes.
fn load_from(
    source: Arc<dyn ByteSource>,
    cancel: &Cancel,
    mut look: impl FnMut(&[Block]),
) -> Result<Vec<Arc<[Block]>>, Fail> {
    let id = Identity {
        location: bex_core::Location::parse(r"C:\a.docx").unwrap(),
        len: 0,
        modified: bex_core::entry::Time::UNKNOWN,
        version: None,
    };
    let request = Request {
        source,
        key: Key {
            id,
            part: 0,
            px: (300, 9999),
            dark: false,
            cover: 360,
        },
        kind: FileKind::Docx,
        name: "a.docx".into(),
        password: None,
        cancel: cancel.clone(),
    };
    let mut all = Vec::new();
    DocxProvider.load(Tier::Full, &request, &mut |content| match content {
        Content::Blocks(blocks) => {
            look(&blocks);
            all.push(blocks);
        }
        other => panic!("{other:?}"),
    })?;
    Ok(all)
}

fn blocks(body: &str) -> Vec<Block> {
    let all = load(docx(body), &Cancel::new()).unwrap();
    all.last().unwrap().to_vec()
}

fn text(block: &Block) -> &Rich {
    match block {
        Block::Paragraph(text) | Block::Heading(_, text) | Block::ListItem { text, .. } => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn styles_and_runs() {
    let all = blocks(
        r#"<w:p><w:pPr><w:pStyle w:val="Titel"/></w:pPr><w:r><w:t>Plan</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="berschrift2"/></w:pPr><w:r><w:t>Goals</w:t></w:r></w:p>
        <w:p/>
        <w:p><w:r><w:t xml:space="preserve">One </w:t></w:r><w:r><w:rPr><w:b/><w:color w:val="C00000"/></w:rPr><w:t>two</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="Stark"/><w:i/></w:rPr><w:t xml:space="preserve"> three</w:t><w:tab/><w:t>x</w:t><w:br/><w:t>y</w:t></w:r>
          <w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r><w:r><w:rPr><w:caps/><w:vertAlign w:val="superscript"/></w:rPr><w:t>nd</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Zitat"/></w:pPr><w:r><w:t>said </w:t></w:r><w:r><w:rPr><w:i w:val="0"/></w:rPr><w:t>plain</w:t></w:r></w:p>
        <w:p><w:pPr><w:pBdr><w:bottom w:val="single"/></w:pBdr></w:pPr></w:p>
        <w:p><w:r><w:sym w:font="Wingdings" w:char="F0FE"/></w:r><w:r><w:t>&lt;done&gt; &amp; dusted</w:t></w:r></w:p>"#,
    );
    let [title, heading, mixed, quote, Block::Rule, symbol] = &all[..] else {
        panic!("{all:?}")
    };
    assert!(matches!(title, Block::Heading(1, t) if t.text == "Plan" && t.align == Align::Center));
    assert!(matches!(heading, Block::Heading(2, t) if t.text == "Goals" && t.runs.is_empty()));
    let mixed = text(mixed);
    assert_eq!(mixed.text, "One two three\tx\nyND");
    let looks: Vec<_> = mixed
        .runs
        .iter()
        .map(|(range, style)| {
            let text = &mixed.text[range.start as usize..range.end as usize];
            (text, style.bold, style.italic, style.shift, style.color)
        })
        .collect();
    assert_eq!(
        looks,
        [
            ("two", true, false, 0, Some([0xC0, 0, 0])),
            (" three\tx\ny", true, true, 0, None),
            ("ND", false, false, 1, None)
        ]
    );
    let quote = text(quote);
    assert_eq!((&*quote.text, quote.runs.len()), ("saidplain", 1));
    assert_eq!(text(symbol).text, "☑<done> & dusted");
}

#[test]
fn right_to_left() {
    let all = blocks(
        r#"<w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/></w:rPr><w:t>שלום עולם</w:t></w:r></w:p>
        <w:p><w:pPr><w:bidi/><w:jc w:val="right"/></w:pPr><w:r><w:t>סוף</w:t></w:r></w:p>
        <w:tbl><w:tblPr><w:bidiVisual/></w:tblPr>
          <w:tr><w:tc><w:p><w:r><w:t>א</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>ב</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    );
    assert!(text(&all[0]).rtl && text(&all[0]).align == Align::Start);
    assert!(text(&all[1]).rtl && text(&all[1]).align == Align::End);
    assert!(matches!(&all[2], Block::Table { rtl: true, .. }));
}

#[test]
fn lists_links_fields_and_notes() {
    let item = |level: u8, text: &str| {
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
        )
    };
    let all = blocks(&[
        item(0, "first"),
        item(1, "inner"),
        item(0, "second"),
        r#"<w:p><w:hyperlink r:id="rId2"><w:r><w:t>site</w:t></w:r></w:hyperlink><w:hyperlink w:anchor="x"><w:r><w:t>here</w:t></w:r></w:hyperlink></w:p>
           <w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK "https://b.c/d" \o "t" </w:instrText></w:r>
             <w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>field</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>
             <w:r><w:t>after</w:t></w:r><w:r><w:footnoteReference w:id="5"/></w:r></w:p>
           <w:p><w:ins><w:r><w:t>new</w:t></w:r></w:ins><w:del><w:r><w:delText>old</w:delText></w:r></w:del><w:moveFrom><w:r><w:t>gone</w:t></w:r></w:moveFrom>
             <w:sdt><w:sdtPr><w:id w:val="1"/></w:sdtPr><w:sdtContent><w:r><w:t>control</w:t></w:r></w:sdtContent></w:sdt></w:p>"#.into(),
    ]
    .concat());
    let markers: Vec<_> = all[..3]
        .iter()
        .map(|block| match block {
            Block::ListItem { depth, marker, .. } => (*depth, marker.clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        markers,
        [
            (0, Marker::Number("1.".into())),
            (1, Marker::Bullet),
            (0, Marker::Number("2.".into()))
        ]
    );
    let links = text(&all[3]);
    assert_eq!((&*links.text, links.runs.len()), ("sitehere", 1));
    assert_eq!(
        links.runs[0].1.link.as_deref(),
        Some("https://example.com/a")
    );
    let field = text(&all[4]);
    assert_eq!(field.text, "fieldafter1");
    assert_eq!(field.runs[0].1.link.as_deref(), Some("https://b.c/d"));
    assert_eq!(field.runs[0].0, 0..5);
    assert_eq!(field.runs[1].1.shift, 1);
    assert_eq!(text(&all[5]).text, "newcontrol");
    assert_eq!(all[6], Block::Rule);
    assert_eq!(text(&all[7]).text, "1 See page 3.");
    assert_eq!(all.len(), 8);
}

#[test]
fn tables() {
    let cell = |props: &str, text: &str| {
        format!("<w:tc><w:tcPr>{props}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
    };
    let table = |style: &str, rows: &[String]| {
        let rows: String = rows
            .iter()
            .map(|row| format!("<w:tr>{row}</w:tr>"))
            .collect();
        format!(
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="{style}"/><w:tblLook w:val="04A0"/></w:tblPr>{rows}</w:tbl>"#
        )
    };
    let rows = [
        cell(r#"<w:gridSpan w:val="2"/>"#, "wide") + &cell("", "c"),
        cell(r#"<w:vMerge w:val="restart"/>"#, "tall") + &cell("", "e") + &cell("", "f"),
        cell("<w:vMerge/>", "") + &cell("", "h"),
    ];
    let all = blocks(&[
        table("Bunt", &rows),
        table("Raster", &rows),
        table("Raster", &[cell("", "alone")]),
        table("Raster", &["<w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc>".to_string() + &cell("", "")]),
    ].concat());
    let Block::Table {
        rows,
        header_rows,
        rtl,
    } = &all[0]
    else {
        panic!("{:?}", all[0])
    };
    let texts: Vec<Vec<&str>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| &*cell.text).collect())
        .collect();
    assert_eq!(
        texts,
        [["wide", "", "c"], ["tall", "e", "f"], ["", "h", ""]]
    );
    assert_eq!((*header_rows, *rtl), (1, false));
    assert!(matches!(&all[1], Block::Table { header_rows: 0, .. }));
    assert_eq!(text(&all[2]).text, "alone", "a frame, not a table");
    assert!(matches!(&all[3], Block::Table { rows, .. } if rows[0][0].text == "a\nb"));
}

#[test]
fn pictures_and_pages() {
    let picture = |id: &str, crop: &str| {
        format!(
            r#"<w:r><w:drawing><wp:inline><wp:extent cx="1270000" cy="635000"/><wp:docPr id="1" name="x" descr="A chart"/>
            <a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip {id}/>{crop}</pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
        )
    };
    let body = [
        "<w:p>".into(),
        picture(r#"r:embed="rId1""#, ""),
        "<w:r><w:t>below</w:t></w:r>".into(),
        picture(r#"r:link="rId3""#, ""),
        r#"<w:r><w:br w:type="page"/></w:r></w:p><w:p><w:pPr><w:pageBreakBefore/><w:sectPr><w:type w:val="nextPage"/></w:sectPr></w:pPr><w:r><w:t>two</w:t></w:r></w:p>"#.into(),
        r#"<w:p><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><wps:txbx><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing></mc:Choice>
           <mc:Fallback><w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict></mc:Fallback></mc:AlternateContent></w:r><w:r><w:t>beside</w:t></w:r></w:p>"#.into(),
        "<w:p>".into(),
        picture(r#"r:embed="rId1""#, r#"<a:srcRect r="50000"/>"#),
        r#"</w:p><w:p><w:r><w:br w:type="page"/></w:r></w:p>"#.into(),
    ]
    .concat();
    let all = load(docx(&body), &Cancel::new()).unwrap();
    assert!(all.len() >= 2, "text first, pictures after");
    assert_eq!(all[0][0], Block::PictureSpace((100.0, 50.0)));
    assert_eq!(all[0].len(), all[1].len(), "nothing moves");

    let all = all.last().unwrap();
    let Block::Picture { bitmap, size, alt } = &all[0] else {
        panic!("{:?}", all[0])
    };
    assert_eq!((bitmap.width(), bitmap.height()), (267, 134), "for 200 %");
    assert_eq!((*size, &**alt), ((100.0, 50.0), "A chart"));
    assert_eq!(text(&all[1]).text, "below");
    assert_eq!(all[2], Block::PictureMissing("A chart".into()));
    assert_eq!(all[3], Block::PageBreak);
    assert_eq!(text(&all[4]).text, "two");
    assert_eq!(all[5], Block::PageBreak);
    assert_eq!(text(&all[6]).text, "beside");
    assert_eq!(text(&all[7]).text, "boxed");
    let Block::Picture { bitmap, .. } = &all[8] else {
        panic!("{:?}", all[8])
    };
    let end = &bitmap.bytes()[bitmap.bytes().len() - 4..];
    assert_eq!(end, [0, 0, 255, 255], "the right half is cut off");
    assert_eq!(all.len(), 9, "no page break at the end");
}

#[test]
fn long_documents_come_in_parts() {
    let body = "<w:p><w:r><w:t>line</w:t></w:r></w:p>".repeat(1000);
    let all = load(docx(&body), &Cancel::new()).unwrap();
    let counts: Vec<_> = all.iter().map(|blocks| blocks.len()).collect();
    assert_eq!(counts, [200, 800, 1000]);
}

#[test]
fn damaged_and_cancelled() {
    let file = docx(&"<w:p><w:r><w:t>line</w:t></w:r></w:p>".repeat(5000));
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(matches!(load(file.clone(), &cancel), Err(Fail::Cancelled)));
    for len in (0..file.len()).step_by(97) {
        assert!(load(file[..len].to_vec(), &Cancel::new()).is_err());
    }
    // The XML ends in the middle: what is there is shown.
    let cut = pack(&[(
        "word/document.xml",
        b"<w:document><w:body><w:p><w:r><w:t>kept</w:t></w:r></w:p><w:p><w:r><w:t>cu",
    )]);
    let all = load(cut, &Cancel::new()).unwrap();
    assert_eq!(text(&all[0][0]).text, "kept");
    let nothing = pack(&[("word/document.xml", b"<html>")]);
    assert!(matches!(load(nothing, &Cancel::new()), Err(Fail::Damaged)));
    // Tables in tables in tables do not end the process.
    let deep = format!("{}x", "<w:tbl><w:tr><w:tc>".repeat(5000));
    let deep = docx(&deep);
    assert!(load(deep, &Cancel::new()).is_err());
}

#[test]
fn tables_and_texts_end_at_a_limit() {
    let size = |blocks: &[Block]| {
        // The table comes in parts of a few rows.
        let rows = blocks.iter().filter_map(|block| match block {
            Block::Part { block, .. } => match &**block {
                Block::Table { rows, .. } => Some(rows),
                _ => None,
            },
            _ => None,
        });
        let widths: Vec<usize> = rows.flatten().map(Vec::len).collect();
        assert!(widths.iter().all(|width| *width == widths[0]));
        (widths.len(), widths[0])
    };
    let row = |span: usize, text: &str| {
        format!(
            r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="{span}"/></w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc></w:tr>"#
        )
    };
    let after = "<w:p><w:r><w:t>after</w:t></w:r></w:p>";
    // 40,000 rows of 63 columns are 2.5 million cells. What fits is shown, and that there is more.
    let wide = format!("<w:tbl>{}</w:tbl>{after}", row(63, "x").repeat(40_000));
    let all = blocks(&wide);
    let most = reader::MOST_CELLS / 63;
    assert_eq!(size(&all), (most, 63));
    let [.., note, last] = &all[..] else {
        panic!("{all:?}");
    };
    assert_eq!(*note, Block::FirstRows(most as u64));
    assert_eq!(text(last).text, "after");
    // One wide row makes all the others wide.
    let late = format!(
        "<w:tbl>{}{}</w:tbl>{after}",
        row(1, "x").repeat(100_000),
        row(63, "y")
    );
    assert_eq!(size(&blocks(&late)), (100_000, 1));
    let held: usize = all.iter().map(Block::byte_len).sum();
    assert!(held < 64 << 20, "{held}");
}

/// A document with these pictures, one below the other, each 100 by 50 points.
fn with_pictures(pictures: &[Vec<u8>]) -> Vec<u8> {
    with_pictures_of(pictures, (1_270_000, 635_000))
}

fn with_pictures_of(pictures: &[Vec<u8>], (cx, cy): (u32, u32)) -> Vec<u8> {
    let (mut body, mut relations) = (String::new(), String::from("<Relationships>"));
    for at in 0..pictures.len() {
        body += &format!(
            r#"<w:p><w:r><w:t>{at}</w:t></w:r></w:p><w:p><w:r><w:drawing><wp:inline><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="1" name="x" descr="{at}"/>
            <a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="i{at}"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        );
        relations +=
            &format!(r#"<Relationship Id="i{at}" Type="t/image" Target="media/{at}.jpg"/>"#);
    }
    let document = format!(
        r#"<w:document xmlns:w="w" xmlns:r="r"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    relations += "</Relationships>";
    let names: Vec<String> = (0..pictures.len())
        .map(|at| format!("word/media/{at}.jpg"))
        .collect();
    let mut parts: Vec<(&str, &[u8])> = vec![
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", relations.as_bytes()),
    ];
    parts.extend(
        names
            .iter()
            .zip(pictures)
            .map(|(name, bytes)| (name.as_str(), &bytes[..])),
    );
    pack(&parts)
}

/// How many pictures there are, and how many are said to be missing.
fn count(blocks: &[Block]) -> (usize, usize) {
    let of = |is: fn(&Block) -> bool| blocks.iter().filter(|block| is(block)).count();
    (
        of(|block| matches!(block, Block::Picture { .. })),
        of(|block| matches!(block, Block::PictureMissing(_))),
    )
}

#[test]
fn many_pictures_come_in_their_places() {
    // Each has its own shape, so that a picture in the wrong place shows. The first are the largest.
    let mut pictures: Vec<_> = (0..24u32).map(|at| jpeg(1500 - at * 50, 400)).collect();
    pictures[5] = b"no picture".to_vec();
    pictures[7].truncate(300);
    let all = load(with_pictures(&pictures), &Cancel::new()).unwrap();
    assert_eq!(count(&all[0]), (0, 0), "the text first");
    let after_text = &all[1..];
    assert!(after_text.len() >= 2 && count(&after_text[0]).0 >= 1);
    for blocks in &all {
        assert_eq!(blocks.len(), all[0].len(), "nothing moves");
    }
    let last = all.last().unwrap();
    for (at, pair) in last.chunks(2).enumerate() {
        assert_eq!(text(&pair[0]).text, at.to_string());
        match &pair[1] {
            Block::Picture { bitmap, alt, .. } => {
                assert_eq!(**alt, at.to_string());
                let shape = (1500 - at as u32 * 50) as f32 / 400.0;
                let got = bitmap.width() as f32 / bitmap.height() as f32;
                assert!((shape - got).abs() < 0.05, "{at}: {shape} {got}");
            }
            Block::PictureMissing(alt) => {
                assert!([5, 7].contains(&at) && **alt == *at.to_string());
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(count(last).0 + count(last).1, 24);
}

#[test]
fn pictures_stop_at_the_limit() {
    // No size in the document, so they are as wide as the view allows and 16,384 high at most: 300 by 16,384 are 19 MB.
    let tall = jpeg(300, 16_384);
    let pictures: Vec<_> = (0..12).map(|_| tall.clone()).collect();
    let file = with_pictures_of(&pictures, (0, 0));
    let all = load(file, &Cancel::new()).unwrap();
    let last = all.last().unwrap();
    let held: usize = last.iter().map(Block::byte_len).sum();
    let (there, missing) = count(last);
    assert!(there > 0 && there + missing == 12);
    // One may go beyond it, as the last one that was begun below it.
    let one = 300 * 16_384 * 4;
    assert!(held < PICTURES + one + (1 << 20), "{held}");
    assert_eq!(there, (PICTURES / one + 1).min(12));
}

#[test]
fn pictures_end_with_the_selection() {
    let pictures: Vec<_> = (0..40).map(|_| jpeg(2500, 1800)).collect();
    let file: Arc<dyn ByteSource> = Arc::new(MemSource::new(with_pictures(&pictures)));
    let start = Instant::now();
    load_from(file.clone(), &Cancel::new(), |_| {}).unwrap();
    let whole = start.elapsed();
    let cancel = Cancel::new();
    let mut stopped = None;
    let result = load_from(file, &cancel, |blocks| {
        if count(blocks).0 > 0 {
            stopped.get_or_insert_with(Instant::now);
            cancel.cancel();
        }
    });
    assert!(matches!(result, Err(Fail::Cancelled)));
    let after = stopped.unwrap().elapsed();
    assert!(after < whole / 2, "{after:?} of {whole:?}");
}

/// A file whose request is cancelled as soon as it is read from `from` on.
struct Left {
    file: MemSource,
    from: u64,
    cancel: Cancel,
}

impl ByteSource for Left {
    fn len(&self) -> u64 {
        self.file.len()
    }
    fn local_path(&self) -> Option<&std::path::Path> {
        None
    }
    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> std::io::Result<usize> {
        if (self.from..self.len() - 4096).contains(&offset) {
            self.cancel.cancel();
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        self.file.read_at(offset, buf, cancel)
    }
    fn reach(&self) -> Reach {
        Reach::Remote // in small reads
    }
}

#[test]
fn a_picture_that_was_not_read_to_its_end_is_not_damaged() {
    let mut photo = jpeg(64, 64);
    photo.extend(noise(300_000));
    let file = with_pictures(&[photo]);
    let cancel = Cancel::new();
    let from = file.len() as u64 - 200_000;
    let source = Left {
        file: MemSource::new(file),
        from,
        cancel: cancel.clone(),
    };
    let mut missing = 0;
    let result = load_from(Arc::new(source), &cancel, |blocks| {
        missing += count(blocks).1;
    });
    assert!(cancel.is_cancelled(), "it got that far");
    assert!(matches!(result, Err(Fail::Cancelled)) && missing == 0);
}

/// Bytes that can't be packed any smaller.
pub(crate) fn noise(len: usize) -> Vec<u8> {
    let mut noise = 1u32;
    std::iter::repeat_with(|| {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        noise as u8
    })
    .take(len)
    .collect()
}

#[test]
fn a_report_costs_what_its_text_does() {
    let mut photo = jpeg(64, 64);
    photo.extend(noise(3_000_000));
    let file = with_pictures(&[photo.clone(), photo.clone(), photo.clone(), photo]);
    let len = file.len() as u64;
    assert!(len > 10 << 20);
    let source = Counting::new(file.clone(), Reach::Share);
    let near = Near::over(&(source.clone() as Arc<dyn ByteSource>));
    let (packed, cost) = text_cost(&near).unwrap();
    assert!(packed < 2000 && cost == Cost::Slow, "{packed} {cost:?}");
    // What was read for this is used for loading. Each photo is in a few pieces.
    load_from(near, &Cancel::new(), |_| {}).unwrap();
    let reads = source.reads.load(std::sync::atomic::Ordering::Relaxed);
    assert!(reads < 30, "{reads}");

    let of = |reach| text_cost(&(Counting::new(file.clone(), reach) as Arc<dyn ByteSource>));
    assert!(of(Reach::Local).is_some());
    assert!(of(Reach::Remote).is_none() && of(Reach::CloudPlaceholder).is_none());
    let damaged = Counting::new(vec![7; 2 << 20], Reach::Local) as Arc<dyn ByteSource>;
    assert!(text_cost(&damaged).is_none());
}

fn text_cost(source: &Arc<dyn ByteSource>) -> Option<(u64, Cost)> {
    super::text(source, &Cancel::new())
}

#[test]
fn a_letter_is_read_once() {
    let body = "<w:p><w:r><w:t>Dear Sir or Madam</w:t></w:r></w:p>".repeat(3000);
    let source = Counting::new(docx(&body), Reach::Share);
    load_from(source.clone(), &Cancel::new(), |_| {}).unwrap();
    assert_eq!(source.reads.load(std::sync::atomic::Ordering::Relaxed), 1);
    // From a server that asks for each request everything stays as it was.
    let far = Counting::new(docx(&body), Reach::Remote);
    load_from(far.clone(), &Cancel::new(), |_| {}).unwrap();
    let read = far.read.load(std::sync::atomic::Ordering::Relaxed);
    assert!(read < far.len() as usize * 8);
}
