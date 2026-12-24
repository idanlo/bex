//! Decks written here, part by part, and what becomes of them.

use std::sync::Arc;

use super::{
    color::Color,
    package::tests::zip,
    scene::{Align, Anchor, Estimate, Fill, Item, Mark, Recolor, Scene, Shape, Spacing, TextBox},
    *,
};
use crate::{
    api::{Identity, Key},
    registry,
    source::{FileSource, MemSource},
};
use bex_core::{Location, entry::Time};

const NAMES: &str = "xmlns:a='http://schemas.openxmlformats.org/drawingml/2006/main' \
     xmlns:p='http://schemas.openxmlformats.org/presentationml/2006/main' \
     xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships' \
     xmlns:c='http://schemas.openxmlformats.org/drawingml/2006/chart' \
     xmlns:mc='http://schemas.openxmlformats.org/markup-compatibility/2006' \
     xmlns:dgm='http://schemas.openxmlformats.org/drawingml/2006/diagram' \
     xmlns:dsp='http://schemas.microsoft.com/office/drawing/2008/diagram'";

const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A deck of 720 by 540 points: a master, a layout with a title and a body, and the slides given.
struct Builder {
    parts: Vec<(String, Vec<u8>)>,
    slides: usize,
}

impl Builder {
    fn new() -> Builder {
        let mut deck = Builder {
            parts: Vec::new(),
            slides: 0,
        };
        deck.part(
            "ppt/theme/theme1.xml",
            "<a:theme><a:themeElements>\
             <a:clrScheme name='T'>\
             <a:dk1><a:sysClr val='windowText' lastClr='000000'/></a:dk1><a:lt1><a:srgbClr val='FFFFFF'/></a:lt1>\
             <a:dk2><a:srgbClr val='111122'/></a:dk2><a:lt2><a:srgbClr val='EEEEDD'/></a:lt2>\
             <a:accent1><a:srgbClr val='0000FF'/></a:accent1><a:accent2><a:srgbClr val='00FF00'/></a:accent2>\
             <a:accent3><a:srgbClr val='333333'/></a:accent3><a:accent4><a:srgbClr val='444444'/></a:accent4>\
             <a:accent5><a:srgbClr val='555555'/></a:accent5><a:accent6><a:srgbClr val='666666'/></a:accent6>\
             <a:hlink><a:srgbClr val='0563C1'/></a:hlink><a:folHlink><a:srgbClr val='954F72'/></a:folHlink>\
             </a:clrScheme>\
             <a:fontScheme name='T'>\
             <a:majorFont><a:latin typeface='Major'/><a:ea typeface=''/><a:cs typeface=''/>\
             <a:font script='Hebr' typeface='Hebrew Major'/></a:majorFont>\
             <a:minorFont><a:latin typeface='Minor'/><a:ea typeface=''/><a:cs typeface=''/>\
             <a:font script='Hebr' typeface='Hebrew Minor'/></a:minorFont>\
             </a:fontScheme>\
             <a:fmtScheme name='T'>\
             <a:fillStyleLst><a:solidFill><a:schemeClr val='phClr'/></a:solidFill></a:fillStyleLst>\
             <a:lnStyleLst><a:ln w='12700'><a:solidFill><a:schemeClr val='phClr'/></a:solidFill></a:ln></a:lnStyleLst>\
             <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
             <a:bgFillStyleLst><a:solidFill><a:schemeClr val='phClr'/></a:solidFill></a:bgFillStyleLst>\
             </a:fmtScheme></a:themeElements></a:theme>",
        );
        deck.part(
            "ppt/slideMasters/slideMaster1.xml",
            "<p:sldMaster><p:cSld><p:bg><p:bgRef idx='1001'><a:schemeClr val='bg2'/></p:bgRef></p:bg><p:spTree>\
             <p:sp><p:nvSpPr><p:cNvPr id='1' name='Logo'/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>\
             <p:spPr><a:xfrm><a:off x='0' y='0'/><a:ext cx='127000' cy='127000'/></a:xfrm>\
             <a:prstGeom prst='rect'/><a:solidFill><a:schemeClr val='accent2'/></a:solidFill></p:spPr></p:sp>\
             <p:sp><p:nvSpPr><p:cNvPr id='2' name='T'/><p:cNvSpPr/><p:nvPr><p:ph type='title'/></p:nvPr></p:nvSpPr>\
             <p:spPr><a:xfrm><a:off x='0' y='0'/><a:ext cx='1270000' cy='1270000'/></a:xfrm></p:spPr>\
             <p:txBody><a:bodyPr anchor='ctr' lIns='0' tIns='0' rIns='0' bIns='0'/><a:p/></p:txBody></p:sp>\
             </p:spTree></p:cSld>\
             <p:clrMap bg1='lt1' tx1='dk1' bg2='lt2' tx2='dk2' accent1='accent1' accent2='accent2'/>\
             <p:txStyles><p:titleStyle><a:lvl1pPr algn='ctr'><a:defRPr sz='4400'><a:latin typeface='+mj-lt'/>\
             <a:cs typeface='+mj-cs'/></a:defRPr></a:lvl1pPr></p:titleStyle>\
             <p:bodyStyle><a:lvl1pPr marL='342900' indent='-342900'><a:spcBef><a:spcPct val='20000'/></a:spcBef>\
             <a:buFont typeface='Arial'/><a:buChar char='•'/><a:defRPr sz='3200'/></a:lvl1pPr>\
             <a:lvl2pPr marL='742950' indent='-285750'><a:buChar char='–'/><a:defRPr sz='2800'/></a:lvl2pPr>\
             </p:bodyStyle></p:txStyles></p:sldMaster>",
        );
        deck.links(
            "ppt/slideMasters/slideMaster1.xml",
            &[("rId1", "theme", "../theme/theme1.xml")],
        );
        deck.part(
            "ppt/slideLayouts/slideLayout1.xml",
            "<p:sldLayout><p:cSld><p:spTree>\
             <p:sp><p:nvSpPr><p:cNvPr id='2' name='T'/><p:cNvSpPr/><p:nvPr><p:ph type='title'/></p:nvPr></p:nvSpPr>\
             <p:spPr><a:xfrm><a:off x='254000' y='127000'/><a:ext cx='5080000' cy='1270000'/></a:xfrm><a:noFill/>\
             </p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>Click to edit</a:t></a:r></a:p></p:txBody></p:sp>\
             <p:sp><p:nvSpPr><p:cNvPr id='3' name='B'/><p:cNvSpPr/><p:nvPr><p:ph idx='1'/></p:nvPr></p:nvSpPr>\
             <p:spPr><a:xfrm><a:off x='254000' y='2540000'/><a:ext cx='7620000' cy='3810000'/></a:xfrm></p:spPr>\
             <p:txBody><a:bodyPr/><a:lstStyle><a:lvl1pPr><a:defRPr b='1'/></a:lvl1pPr></a:lstStyle><a:p/></p:txBody>\
             </p:sp></p:spTree></p:cSld></p:sldLayout>",
        );
        deck.links(
            "ppt/slideLayouts/slideLayout1.xml",
            &[("rId1", "slideMaster", "../slideMasters/slideMaster1.xml")],
        );
        deck
    }

    /// Adds a part, with the namespaces written into its root element.
    fn part(&mut self, name: &str, xml: &str) {
        let end = xml.find([' ', '>', '/']).unwrap();
        let xml = format!("{} {NAMES}{}", &xml[..end], &xml[end..]);
        self.parts.push((name.into(), xml.into_bytes()));
    }

    fn links(&mut self, part: &str, links: &[(&str, &str, &str)]) {
        let links: String = links
            .iter()
            .map(|(id, kind, target)| {
                let mode = if target.contains("://") {
                    "TargetMode='External'"
                } else {
                    ""
                };
                format!("<Relationship Id='{id}' Type='{TYPES}/{kind}' Target='{target}' {mode}/>")
            })
            .collect();
        self.parts.push((
            package::rels_name(part),
            format!("<Relationships>{links}</Relationships>").into_bytes(),
        ));
    }

    fn with(mut self, name: &str, xml: &str) -> Builder {
        self.part(name, xml);
        self
    }

    /// Adds a slide with these shapes.
    fn slide(self, shapes: &str) -> Builder {
        self.slide_with(shapes, &[])
    }

    fn slide_with(mut self, shapes: &str, links: &[(&str, &str, &str)]) -> Builder {
        self.slides += 1;
        let name = format!("ppt/slides/slide{}.xml", self.slides);
        self.part(
            &name,
            &format!("<p:sld><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"),
        );
        let mut all = vec![("layout", "slideLayout", "../slideLayouts/slideLayout1.xml")];
        all.extend(links);
        self.links(&name, &all);
        self
    }

    fn zip(mut self) -> Vec<u8> {
        let ids: String = (1..=self.slides)
            .map(|n| format!("<p:sldId id='{}' r:id='s{n}'/>", 255 + n))
            .collect();
        self.part(
            "ppt/presentation.xml",
            &format!(
                "<p:presentation><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx='9144000' cy='6858000'/></p:presentation>"
            ),
        );
        let slides: Vec<_> = (1..=self.slides)
            .map(|n| (format!("s{n}"), format!("slides/slide{n}.xml")))
            .collect();
        let links: Vec<_> = slides
            .iter()
            .map(|(id, target)| (id.as_str(), "slide", target.as_str()))
            .collect();
        self.links("ppt/presentation.xml", &links);
        self.links("", &[("rId1", "officeDocument", "ppt/presentation.xml")]);
        let parts: Vec<_> = self
            .parts
            .iter()
            .map(|(name, bytes)| (name.as_str(), &bytes[..]))
            .collect();
        zip(&parts, false)
    }

    fn open(self) -> Deck {
        open(self.zip()).unwrap()
    }

    /// The first slide.
    fn scene(self) -> Scene {
        scene(&self.open(), 0).unwrap()
    }
}

fn open(bytes: Vec<u8>) -> Result<Deck, Fail> {
    Deck::open(Arc::new(MemSource::new(bytes)), &Cancel::new())
}

fn scene(deck: &Deck, index: usize) -> Result<Scene, Fail> {
    slide::scene(deck, index, &Estimate, &Cancel::new())
}

/// A shape with a place, some properties and text.
fn sp(ph: &str, x: i32, y: i32, w: i32, h: i32, props: &str, rest: &str) -> String {
    let place = |points: i32| points * 12_700;
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id='9' name='Shape'/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr>\
         <a:xfrm><a:off x='{}' y='{}'/><a:ext cx='{}' cy='{}'/></a:xfrm>{props}</p:spPr>{rest}</p:sp>",
        place(x),
        place(y),
        place(w),
        place(h)
    )
}

fn placeholder(ph: &str, rest: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id='9' name='P'/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr/>{rest}</p:sp>"
    )
}

fn text(paragraphs: &str) -> String {
    format!("<p:txBody><a:bodyPr/>{paragraphs}</p:txBody>")
}

fn words(words: &str) -> String {
    format!("<a:p><a:r><a:t>{words}</a:t></a:r></a:p>")
}

fn shapes<'a>(scene: &'a Scene) -> Vec<&'a Shape> {
    let shape = |item: &'a Item| match item {
        Item::Shape(shape) => Some(shape),
        Item::Text(_) => None,
    };
    scene.items.iter().filter_map(shape).collect()
}

fn texts<'a>(scene: &'a Scene) -> Vec<&'a TextBox> {
    let text = |item: &'a Item| match item {
        Item::Text(text) => Some(text),
        Item::Shape(_) => None,
    };
    scene.items.iter().filter_map(text).collect()
}

/// Where a shape's corners are: top left, then bottom right, before any turning.
fn corners(shape: &Shape) -> [(i32, i32); 2] {
    let (w, h) = shape.size;
    [(0.0, 0.0), (w, h)].map(|p| {
        let (x, y) = shape.matrix.apply(p);
        (x.round() as i32, y.round() as i32)
    })
}

const TITLE: &str = "<p:ph type='title'/>";

#[test]
fn placeholders_inherit_place_and_look() {
    let slide = [
        placeholder(TITLE, &text(&words("Hello"))),
        placeholder(
            "<p:ph idx='1'/>",
            &text(&format!(
                "{}<a:p><a:pPr lvl='1'/><a:r><a:t>Deeper</a:t></a:r></a:p>",
                words("Point")
            )),
        ),
    ]
    .concat();
    let scene = Builder::new().slide(&slide).scene();
    assert_eq!(scene.size, (720.0, 540.0));
    assert_eq!(scene.background, Fill::Solid(Color::rgb(0xEEEEDD)));
    assert_eq!(scene.title.as_deref(), Some("Hello"));
    // The layout's own words are only a prompt.
    assert_eq!(scene.text, "Hello\nPoint\nDeeper\n");
    assert!(!scene.simplified);

    let boxes = texts(&scene);
    let [title, body] = boxes[..] else {
        panic!("{boxes:?}")
    };
    // The place comes from the layout, insets and anchor from the master, size and font from its title style.
    assert_eq!(title.matrix.apply((0.0, 0.0)), (20.0, 10.0));
    assert_eq!(title.frame, geometry::Rect::new(0.0, 0.0, 400.0, 100.0));
    assert_eq!(title.body.anchor, Anchor::Middle);
    let paragraph = &title.body.paragraphs[0];
    assert_eq!(paragraph.align, Align::Center);
    assert_eq!(paragraph.runs[0].style.size, 44.0);
    assert_eq!(&*paragraph.runs[0].style.latin, "Major");
    assert!(paragraph.bullet.is_none());

    let [first, second] = &body.body.paragraphs[..] else {
        panic!()
    };
    assert_eq!((first.margin, first.indent), (27.0, -27.0));
    assert_eq!(first.before, Spacing::Lines(0.2));
    assert!(first.runs[0].style.bold, "from the layout's list style");
    assert_eq!(first.runs[0].style.size, 32.0);
    let mark = |p: &scene::Paragraph| p.bullet.as_ref().map(|bullet| bullet.mark.clone());
    assert_eq!(mark(first), Some(Mark::Text("•".into(), "Arial".into())));
    assert_eq!(second.runs[0].style.size, 28.0);
    assert_eq!(mark(second), Some(Mark::Text("–".into(), "Minor".into())));

    // The master's own square is behind everything.
    let behind = shapes(&scene);
    assert_eq!(behind.len(), 1);
    assert_eq!(behind[0].fill, Fill::Solid(Color::rgb(0x00FF00)));
}

#[test]
fn a_shapes_style_counts_more_than_its_placeholder() {
    let style = "<p:style><a:lnRef idx='1'><a:schemeClr val='accent2'/></a:lnRef>\
                 <a:fillRef idx='1'><a:schemeClr val='accent1'/></a:fillRef>\
                 <a:fontRef idx='minor'><a:schemeClr val='bg1'/></a:fontRef></p:style>";
    let slide = placeholder(TITLE, &format!("{style}{}", text(&words("White on blue"))));
    let scene = Builder::new().slide(&slide).scene();
    let title = shapes(&scene)[1];
    assert_eq!(title.fill, Fill::Solid(Color::rgb(0x0000FF)));
    let line = title.stroke.as_ref().unwrap();
    assert_eq!(
        (line.width, &line.fill),
        (1.0, &Fill::Solid(Color::rgb(0x00FF00)))
    );
    let run = &texts(&scene)[0].body.paragraphs[0].runs[0];
    assert_eq!(run.style.color, Some(Color::WHITE));
    assert_eq!(&*run.style.latin, "Minor");
}

#[test]
fn hebrew_reads_from_the_right() {
    let slide = placeholder(
        "<p:ph idx='1'/>",
        &text(
            "<a:p><a:pPr algn='r' rtl='1'><a:buFont typeface='+mj-lt'/><a:buAutoNum type='hebrew2Minus'/></a:pPr>\
             <a:r><a:rPr lang='he-IL'/><a:t>שלום עולם</a:t></a:r><a:r><a:rPr lang='en-US'/><a:t> (Bex 2026)</a:t></a:r>\
             </a:p><a:p><a:pPr algn='r' rtl='1'><a:buAutoNum type='hebrew2Minus'/></a:pPr><a:r><a:t>שני</a:t></a:r></a:p>",
        ),
    );
    let scene = Builder::new().slide(&slide).scene();
    assert_eq!(scene.text, "שלום עולם (Bex 2026)\nשני\n");
    let paragraphs = &texts(&scene)[0].body.paragraphs;
    assert!(paragraphs.iter().all(|p| p.rtl && p.align == Align::Right));
    assert_eq!(&*paragraphs[0].runs[0].style.complex, "Hebrew Minor");
    let marks: Vec<_> = paragraphs
        .iter()
        .map(|p| match &p.bullet.as_ref().unwrap().mark {
            Mark::Text(text, _) => text.as_str(),
            Mark::Picture(_) => panic!(),
        })
        .collect();
    assert_eq!(marks, ["א-", "ב-"]);
}

#[test]
fn groups_stretch_flip_and_turn_what_is_inside() {
    let child = sp(TITLE, 10, 20, 100, 50, "<a:prstGeom prst='rect'/>", "").replace(TITLE, "");
    let child = child.replace(
        "<a:prstGeom prst='rect'/>",
        "<a:prstGeom prst='rect'/><a:solidFill><a:srgbClr val='FF0000'/></a:solidFill>",
    );
    let group = |xfrm: &str| {
        format!(
            "<p:grpSp><p:nvGrpSpPr><p:cNvPr id='5' name='G'/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr>\
             <a:xfrm {xfrm}><a:off x='1270000' y='1270000'/><a:ext cx='2540000' cy='2540000'/>\
             <a:chOff x='0' y='0'/><a:chExt cx='1270000' cy='2540000'/></a:xfrm></p:grpSpPr>{child}</p:grpSp>"
        )
    };
    let place = |xfrm: &str| {
        let scene = Builder::new().slide(&group(xfrm)).scene();
        let all = shapes(&scene);
        (corners(all[1]), all[1].size)
    };
    // Twice as wide, as high as before.
    assert_eq!(place(""), ([(120, 120), (320, 170)], (200.0, 50.0)));
    // Mirrored inside the group's box, which spans 100 to 300 both ways.
    assert_eq!(place("flipH='1'").0, [(280, 120), (80, 170)]);
    assert_eq!(place("flipV='1'").0, [(120, 280), (320, 230)]);
    // A quarter turn about the group's middle, at 200, 200.
    assert_eq!(place("rot='5400000'").0, [(280, 120), (230, 320)]);
}

#[test]
fn flipping_a_shape_leaves_its_text_readable() {
    let flipped = |flip: &str| {
        let shape = sp(
            "",
            100,
            100,
            200,
            50,
            "<a:prstGeom prst='rect'/>",
            &text(&words("Text")),
        )
        .replace("<a:xfrm>", &format!("<a:xfrm {flip}>"));
        let scene = Builder::new().slide(&shape).scene();
        texts(&scene)[0].matrix
    };
    assert_eq!(flipped("flipH='1'"), flipped(""));
    // Upside down turns the text over but does not mirror it.
    let turned = flipped("flipV='1'");
    assert_eq!(turned.apply((0.0, 0.0)), (300.0, 150.0));
    assert!(turned.a * turned.d - turned.b * turned.c > 0.0);
}

const TABLE: &str = "<a:graphicData uri='t'><a:tbl><a:tblPr firstRow='1' bandRow='1'>\
     <a:tableStyleId>{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}</a:tableStyleId></a:tblPr>\
     <a:tblGrid><a:gridCol w='1270000'/><a:gridCol w='1270000'/></a:tblGrid>\
     <a:tr h='254000'><a:tc gridSpan='2'><a:txBody><a:bodyPr/><a:p><a:r><a:t>Both</a:t></a:r></a:p></a:txBody>\
     <a:tcPr/></a:tc><a:tc hMerge='1'><a:txBody><a:bodyPr/><a:p/></a:txBody><a:tcPr/></a:tc></a:tr>\
     <a:tr h='254000'><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>Left</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>\
     <a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>This is far too much text for one line of the cell</a:t></a:r></a:p>\
     </a:txBody><a:tcPr/></a:tc></a:tr></a:tbl></a:graphicData>";

fn frame(data: &str) -> String {
    format!(
        "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id='7' name='Thing 7'/><p:cNvGraphicFramePr/><p:nvPr/>\
         </p:nvGraphicFramePr><p:xfrm><a:off x='1270000' y='1270000'/><a:ext cx='2540000' cy='1270000'/></p:xfrm>\
         <a:graphic>{data}</a:graphic></p:graphicFrame>"
    )
}

#[test]
fn tables() {
    let scene = Builder::new().slide(&frame(TABLE)).scene();
    assert!(!scene.simplified);
    assert!(scene.text.contains("Both") && scene.text.contains("Left"));
    let boxes = texts(&scene);
    assert_eq!(boxes.len(), 3);
    let header = &boxes[0];
    // Across both columns, white and bold on the accent colour, as the built-in style says.
    assert!(header.frame.width() > 180.0);
    let run = &header.body.paragraphs[0].runs[0];
    assert_eq!(
        (run.style.color, run.style.bold),
        (Some(Color::WHITE), true)
    );
    let fills: Vec<_> = shapes(&scene).iter().map(|s| s.fill.clone()).collect();
    assert!(fills.contains(&Fill::Solid(Color::rgb(0x0000FF))));
    // The second row grew with its text.
    let bottom = shapes(&scene)
        .iter()
        .map(|s| s.matrix.apply((0.0, s.size.1)).1)
        .fold(0.0, f32::max);
    assert!(bottom > 150.0, "{bottom}");
}

const CHART: &str = "<c:chartSpace><c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>Sales</a:t></a:r></a:p>\
     </c:rich></c:tx></c:title><c:plotArea><c:barChart><c:barDir val='col'/><c:grouping val='clustered'/>\
     <c:ser><c:idx val='0'/><c:tx><c:strRef><c:strCache><c:pt idx='0'><c:v>North</c:v></c:pt></c:strCache></c:strRef>\
     </c:tx><c:cat><c:strRef><c:strCache><c:ptCount val='2'/><c:pt idx='0'><c:v>Q1</c:v></c:pt>\
     <c:pt idx='1'><c:v>Q2</c:v></c:pt></c:strCache></c:strRef></c:cat>\
     <c:val><c:numRef><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val='2'/>\
     <c:pt idx='0'><c:v>3</c:v></c:pt><c:pt idx='1'><c:v>6</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser>\
     <c:axId val='1'/><c:axId val='2'/></c:barChart>\
     <c:catAx><c:axId val='1'/><c:axPos val='b'/><c:crossAx val='2'/></c:catAx>\
     <c:valAx><c:axId val='2'/><c:axPos val='l'/><c:crossAx val='1'/></c:valAx></c:plotArea></c:chart></c:chartSpace>";

#[test]
fn charts() {
    let link: &[_] = &[("rId5", "chart", "../charts/chart1.xml")];
    let slide = frame("<a:graphicData uri='c'><c:chart r:id='rId5'/></a:graphicData>");
    let deck = Builder::new()
        .slide_with(&slide, link)
        .with("ppt/charts/chart1.xml", CHART);
    let scene = deck.scene();
    assert!(!scene.simplified);
    for word in ["Sales", "North", "Q1", "Q2"] {
        assert!(scene.text.contains(word), "{word} in {:?}", scene.text);
    }
    // Two columns in the first accent colour, the second twice as high as the first.
    let bars: Vec<_> = shapes(&scene)
        .into_iter()
        .filter(|shape| shape.fill == Fill::Solid(Color::rgb(0x0000FF)) && shape.size.1 > 12.0)
        .collect();
    let [low, high] = bars[..] else {
        panic!("{bars:?}")
    };
    assert!((high.size.1 / low.size.1 - 2.0).abs() < 0.05);
    assert_eq!(corners(low)[1].1, corners(high)[1].1);

    // A kind that is not drawn leaves a box with the object's name.
    let radar = CHART.replace("barChart", "radarChart");
    let scene = Builder::new()
        .slide_with(&slide, link)
        .with("ppt/charts/chart1.xml", &radar)
        .scene();
    assert!(scene.simplified);
    let label = &texts(&scene)[0].body.paragraphs[0].runs[0].text;
    assert_eq!(label, "Thing 7");
}

#[test]
fn smart_art_is_drawn_from_its_stored_picture() {
    let slide = frame("<a:graphicData uri='d'><dgm:relIds r:dm='rId6'/></a:graphicData>");
    let links: &[_] = &[
        ("rId6", "diagramData", "../diagrams/data1.xml"),
        ("rId7", "diagramDrawing", "../diagrams/drawing1.xml"),
    ];
    let inside = sp(
        "",
        10,
        10,
        50,
        20,
        "<a:prstGeom prst='ellipse'/><a:solidFill><a:srgbClr val='123456'/></a:solidFill>",
        &text(&words("Step one")),
    );
    let drawing = format!("<dsp:drawing><dsp:spTree>{inside}</dsp:spTree></dsp:drawing>");
    let scene = Builder::new()
        .slide_with(&slide, links)
        .with(
            "ppt/diagrams/data1.xml",
            "<dgm:dataModel><a:ext><dgm:dataModelExt relId='rId7'/></a:ext></dgm:dataModel>",
        )
        .with("ppt/diagrams/drawing1.xml", &drawing)
        .scene();
    assert!(!scene.simplified);
    assert_eq!(scene.text, "Step one\n");
    assert_eq!(corners(shapes(&scene)[1]), [(110, 110), (160, 130)]);

    // Without the drawing there is nothing to go by.
    let scene = Builder::new().slide_with(&slide, &links[..1]).scene();
    assert!(scene.simplified);
}

#[test]
fn pictures() {
    let pic = |embed: &str, extra: &str| {
        format!(
            "<p:pic><p:nvPicPr><p:cNvPr id='4' name='Picture 4' descr='A harbour at night'/><p:cNvPicPr/><p:nvPr/>\
             </p:nvPicPr><p:blipFill><a:blip r:{embed}='rId3'/>{extra}<a:stretch><a:fillRect/></a:stretch></p:blipFill>\
             <p:spPr><a:xfrm><a:off x='0' y='0'/><a:ext cx='1270000' cy='1270000'/></a:xfrm></p:spPr></p:pic>"
        )
    };
    let scene = Builder::new()
        .slide_with(
            &pic("embed", "<a:srcRect l='10000' b='25000'/>"),
            &[("rId3", "image", "../media/image1.png")],
        )
        .scene();
    assert_eq!(scene.text, "A harbour at night\n");
    let Fill::Picture(picture) = &shapes(&scene)[1].fill else {
        panic!()
    };
    assert_eq!(&*picture.part, "ppt/media/image1.png");
    assert_eq!(picture.crop, geometry::Rect::new(0.1, 0.0, 0.0, 0.25));

    // A picture that is only linked to is never fetched.
    for embed in ["embed", "link"] {
        let scene = Builder::new()
            .slide_with(
                &pic(embed, ""),
                &[("rId3", "image", "http://tracker.example/pixel.png")],
            )
            .scene();
        assert!(scene.simplified);
        assert!(!format!("{scene:?}").contains("tracker"));
    }
}

#[test]
fn newer_content_shows_its_fallback() {
    let red = "<a:prstGeom prst='rect'/><a:solidFill><a:srgbClr val='FF0000'/></a:solidFill>";
    let new = sp("", 0, 0, 10, 10, "", &text(&words("new")));
    let old = sp("", 0, 0, 10, 10, red, "");
    let scene = Builder::new()
        .slide(&format!(
            "<mc:AlternateContent><mc:Choice Requires='x'>{new}</mc:Choice><mc:Fallback>{old}</mc:Fallback>\
             </mc:AlternateContent>"
        ))
        .scene();
    assert_eq!(scene.text, "");
    assert_eq!(shapes(&scene)[1].fill, Fill::Solid(Color::rgb(0xFF0000)));
}

#[test]
fn one_damaged_slide_does_not_spoil_the_others() {
    let mut deck = Builder::new()
        .slide(&placeholder(TITLE, &text(&words("One"))))
        .slide("")
        .slide(&placeholder(TITLE, &text(&words("Three"))));
    for (name, bytes) in &mut deck.parts {
        if name == "ppt/slides/slide2.xml" {
            *bytes = b"<p:sld><p:cSld>".to_vec();
        }
    }
    let source = Arc::new(MemSource::new(deck.zip()));
    let deck = SlideDeck::open(source, &Cancel::new()).unwrap();
    let cancel = Cancel::new();
    assert_eq!(deck.page_count(), 3);
    assert_eq!(deck.label(0), None, "not read yet");
    assert_eq!(deck.text(0, &cancel).unwrap(), "One\n");
    assert_eq!(deck.label(0).as_deref(), Some("One"));
    assert!(matches!(deck.text(1, &cancel), Err(Fail::Damaged)));
    assert!(matches!(
        deck.render(1, (100, 100), &cancel),
        Err(Fail::Damaged)
    ));
    assert_eq!(deck.text(2, &cancel).unwrap(), "Three\n");
    assert!(matches!(deck.text(3, &cancel), Err(Fail::Damaged)));
    let picture = deck.render(2, (400, 400), &cancel).unwrap();
    assert_eq!((picture.width(), picture.height()), (400, 300));
    assert!(deck.byte_len() > 1000);
    assert!(!deck.is_hidden(0, &cancel).unwrap());

    cancel.cancel();
    assert!(matches!(deck.text(2, &cancel), Err(Fail::Cancelled)));
    assert!(matches!(
        deck.render(2, (400, 300), &cancel),
        Err(Fail::Cancelled)
    ));
}

#[test]
fn a_slide_without_its_layout_still_shows() {
    let mut deck = Builder::new().slide(&placeholder(TITLE, &text(&words("Alone"))));
    deck.parts
        .retain(|(name, _)| !name.contains("slideLayout1") && !name.contains("slideMaster1"));
    let scene = deck.scene();
    assert_eq!(scene.title.as_deref(), Some("Alone"));
    assert_eq!(texts(&scene).len(), 1);
}

#[test]
fn no_change_of_a_single_byte_makes_it_crash() {
    let slide = [
        placeholder(TITLE, &text(&words("Hello"))),
        frame(TABLE),
        frame("<a:graphicData uri='c'><c:chart r:id='rId5'/></a:graphicData>"),
    ]
    .concat();
    let bytes = Builder::new()
        .slide_with(&slide, &[("rId5", "chart", "../charts/chart1.xml")])
        .with("ppt/charts/chart1.xml", CHART)
        .zip();
    // A different change at every place, and a different place in each round.
    for (round, change) in [0x01u8, 0x0F, 0x40, 0xFF].into_iter().enumerate() {
        for at in (round..bytes.len()).step_by(7) {
            let mut broken = bytes.clone();
            broken[at] ^= change;
            if let Ok(deck) = open(broken) {
                _ = scene(&deck, 0);
            }
        }
    }
}

fn request(bytes: impl Into<Arc<[u8]>>) -> Request {
    let source: Arc<dyn ByteSource> = Arc::new(MemSource::new(bytes));
    Request {
        key: Key {
            id: Identity {
                location: Location::parse(r"C:\deck.pptx").unwrap(),
                len: source.len(),
                modified: Time::UNKNOWN,
                version: None,
            },
            part: 0,
            px: (640, 480),
            dark: false,
        },
        source,
        kind: FileKind::Pptx,
        name: "deck.pptx".into(),
        password: None,
        cancel: Cancel::new(),
    }
}

fn load(request: &Request) -> Result<Content, Fail> {
    let mut content = None;
    PptxProvider.load(Tier::Full, request, &mut |new| content = Some(new))?;
    Ok(content.expect("a provider that succeeds emits something"))
}

#[test]
fn the_provider_answers_for_every_kind_of_file() {
    assert!(
        registry::providers_for(FileKind::Pptx)
            .iter()
            .any(|p| p.name() == "pptx")
    );
    let good = Builder::new().slide("").slide("").zip();
    let request_good = request(good.clone());
    assert!(matches!(load(&request_good), Ok(Content::Pages(doc)) if doc.page_count() == 2));
    assert_eq!(PptxProvider.cost(Tier::Quick, &request_good), None);
    assert_eq!(
        PptxProvider.cost(Tier::Full, &request_good),
        Some(Cost::Slow)
    );

    assert!(matches!(load(&request(b"".to_vec())), Err(Fail::Damaged)));
    assert!(matches!(
        load(&request(b"not a deck".to_vec())),
        Err(Fail::Damaged)
    ));
    assert!(matches!(
        load(&request(good[..good.len() / 2].to_vec())),
        Err(Fail::Damaged)
    ));
    // A Word file under the wrong name.
    let word = zip(&[("ppt/presentation.xml", b"<w:document/>")], true);
    assert!(matches!(load(&request(word)), Err(Fail::Unsupported)));

    // The old binary format, and an encrypted deck, are both in the same older container.
    let mut old = vec![0; 2048];
    old[..8].copy_from_slice(&OLE_MAGIC);
    old[30] = 9; // sectors of 512 bytes, the directory in the first
    assert!(matches!(
        load(&request(old.clone())),
        Err(Fail::Unsupported)
    ));
    for (at, unit) in "EncryptedPackage".encode_utf16().enumerate() {
        old[640 + at * 2..642 + at * 2].copy_from_slice(&unit.to_le_bytes());
    }
    let Ok(Content::Card(card)) = load(&request(old)) else {
        panic!()
    };
    assert_eq!(card.reason, Some(CardReason::NeedsPassword(false)));
    assert!(card.actions.is_empty());

    let cancelled = request(good);
    cancelled.cancel.cancel();
    assert!(matches!(load(&cancelled), Err(Fail::Cancelled)));
}

#[test]
fn slides_fit_the_box() {
    assert_eq!(fit((960.0, 540.0), (1280, 9999)), (1280, 720));
    assert_eq!(fit((720.0, 540.0), (1000, 300)), (400, 300));
    assert_eq!(fit((720.0, 540.0), (0, 0)), (1, 1));
    let huge = fit((960.0, 540.0), (u16::MAX, u16::MAX));
    assert_eq!(huge, (8192, 4608));
}

#[test]
fn files_from_the_internet_are_told_apart() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("deck.pptx");
    std::fs::write(&path, b"x").unwrap();
    let open = |reach| FileSource::open(&path, reach).unwrap();
    assert!(is_from_here(&open(Reach::Local)));
    assert!(!is_from_here(&open(Reach::Share)));
    assert!(!is_from_here(&MemSource::new(*b"x")));
    let mark = folder.path().join("deck.pptx:Zone.Identifier");
    std::fs::write(&mark, b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    assert!(!is_from_here(&open(Reach::Local)));
    std::fs::write(&mark, b"[ZoneTransfer]\r\nZoneId=0\r\n").unwrap();
    assert!(is_from_here(&open(Reach::Local)));
}

#[test]
fn recolouring() {
    let change = |recolor: Recolor, bgra: [u8; 4]| {
        let mut pixel = bgra;
        recolor.apply(&mut pixel);
        pixel
    };
    let (navy, cream) = (Color::rgb(0x000080), Color::rgb(0xFFFFCC));
    assert_eq!(change(Recolor::Grey, [0, 0, 255, 255]), [53, 53, 53, 255]);
    // A washed-out picture keeps nothing dark behind the text.
    let faint = Recolor::Light {
        bright: 0.7,
        contrast: -0.7,
    };
    assert_eq!(change(faint, [0, 128, 255, 255]), [205, 245, 255, 255]);
    let duotone = Recolor::Duotone(navy, cream);
    assert_eq!(change(duotone, [0, 0, 0, 255]), [128, 0, 0, 255]);
    assert_eq!(change(duotone, [255, 255, 255, 255]), [204, 255, 255, 255]);
    assert_eq!(
        change(Recolor::TwoLevels(0.5), [90, 90, 90, 255]),
        [0, 0, 0, 255]
    );
    let swap = Recolor::Swap(Color::WHITE, navy.alpha(0.0));
    assert_eq!(change(swap, [255, 254, 255, 255]), [0, 0, 0, 0]);
    assert_eq!(change(swap, [255, 200, 255, 255]), [255, 200, 255, 255]);
    // Half transparent and premultiplied: changed as the colour it stands for, transparent as before.
    assert_eq!(change(duotone, [128, 128, 128, 128]), [102, 128, 128, 128]);
    assert_eq!(change(duotone, [0, 0, 0, 0]), [0, 0, 0, 0]);
}

#[test]
fn text_can_have_a_gradient() {
    let run = "<a:p><a:r><a:rPr><a:gradFill><a:gsLst><a:gs pos='0'><a:srgbClr val='FF0000'/></a:gs>\
               <a:gs pos='100000'><a:srgbClr val='0000FF'/></a:gs></a:gsLst><a:lin ang='0'/></a:gradFill></a:rPr>\
               <a:t>Two</a:t></a:r></a:p>";
    let scene = Builder::new()
        .slide(&placeholder(TITLE, &text(run)))
        .scene();
    let style = &texts(&scene)[0].body.paragraphs[0].runs[0].style;
    assert_eq!(style.color, Some(Color::rgb(0xFF0000)));
    assert_eq!(style.gradient.as_ref().unwrap().stops.len(), 2);
}

#[test]
fn several_threads_draw_one_deck() {
    let slide = |n: usize| {
        let gradient = "<a:prstGeom prst='star5'/><a:gradFill><a:gsLst><a:gs pos='0'><a:srgbClr val='FF0000'/></a:gs>\
             <a:gs pos='100000'><a:srgbClr val='0000FF'/></a:gs></a:gsLst><a:lin ang='0'/></a:gradFill>";
        [
            placeholder(TITLE, &text(&words(&format!("Slide {n}, שקף {n}")))),
            sp("", 100, 100, 200 + n as i32 * 10, 200, gradient, ""),
            frame(TABLE),
        ]
        .concat()
    };
    let deck = (0..8).fold(Builder::new(), |deck, n| deck.slide(&slide(n)));
    let cancel = Cancel::new();
    let deck = SlideDeck::open(Arc::new(MemSource::new(deck.zip())), &cancel).unwrap();
    let draw = |page| {
        deck.render(page, (640, 480), &cancel)
            .unwrap()
            .bytes()
            .to_vec()
    };
    let alone: Vec<_> = (0..8).map(draw).collect();
    std::thread::scope(|scope| {
        for thread in 0..6 {
            let (draw, alone) = (&draw, &alone);
            scope.spawn(move || {
                for turn in 0..40 {
                    let page = (thread * 3 + turn) % 8;
                    assert!(
                        draw(page) == alone[page],
                        "slide {page} came out differently"
                    );
                }
            });
        }
    });
}
