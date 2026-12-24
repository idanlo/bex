use super::*;
use crate::source::MemSource;

/// A document with one page per string, using a font it doesn't carry.
pub fn pdf(pages: &[&str]) -> Vec<u8> {
    pdf_with(pages, "")
}

/// The same, with more in the dictionary of every page.
fn pdf_with(pages: &[&str], more: &str) -> Vec<u8> {
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        format!(
            "<</Type/Pages/Count {}/Kids[{}]/MediaBox[0 0 200 100]>>",
            pages.len(),
            (0..pages.len())
                .map(|i| format!("{} 0 R ", 4 + i * 2))
                .collect::<String>()
        ),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_string(),
    ];
    for (i, page) in pages.iter().enumerate() {
        objects.push(format!(
            "<</Type/Page/Parent 2 0 R/Resources<</Font<</F 3 0 R>>>>/Contents {} 0 R{}{more}>>",
            5 + i * 2,
            if i % 2 == 1 { "/Rotate 90" } else { "" }
        ));
        objects.push(format!(
            "<</Length {}>>stream\n{page}\nendstream",
            page.len()
        ));
    }
    let mut file = b"%PDF-1.4\n".to_vec();
    let mut table = String::new();
    for (i, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", file.len());
        file.extend(format!("{} 0 obj{object}endobj\n", i + 1).bytes());
    }
    let count = objects.len() + 1;
    let start = file.len();
    file.extend(
        format!(
            "xref\n0 {count}\n0000000000 65535 f \n{table}trailer<</Size {count}/Root 1 0 R>>\n\
             startxref\n{start}\n%%EOF"
        )
        .bytes(),
    );
    file
}

fn open(bytes: Vec<u8>) -> Result<PdfDoc, Fail> {
    PdfDoc::open(Arc::new(MemSource::new(bytes)), None, &Cancel::new())
}

const RED_CORNER: &str = "1 0 0 rg 0 50 100 50 re f BT /F 12 Tf 10 20 Td (Hello, page) Tj ET";

fn pixel(bitmap: &Bitmap, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * bitmap.width() + x) * 4) as usize;
    bitmap.bytes()[at..at + 4].try_into().unwrap()
}

#[test]
fn draws_pages_at_the_size_asked_for() {
    let doc = open(pdf(&[RED_CORNER, RED_CORNER])).unwrap();
    let cancel = Cancel::new();
    assert_eq!(doc.page_count(), 2);
    assert_eq!(doc.page_size(0), (200.0, 100.0));
    assert_eq!(doc.page_size(1), (100.0, 200.0), "turned by a quarter");
    assert_eq!(doc.page_size(99), (595.0, 842.0));

    let page = doc.render(0, (400, 400), &cancel).unwrap();
    assert_eq!((page.width(), page.height()), (400, 200));
    assert_eq!(pixel(&page, 10, 10), [0, 0, 255, 255], "red, top left");
    assert_eq!(pixel(&page, 390, 10), [255; 4]);
    let turned = doc.render(1, (1000, 401), &cancel).unwrap();
    assert_eq!((turned.width(), turned.height()), (201, 401));
    assert_eq!(pixel(&turned, 190, 10), [0, 0, 255, 255], "red, top right");

    // A part of the page is the same pixels as the whole.
    let part = Part {
        full: (400, 200),
        at: (180, 80),
        size: (40, 40),
    };
    let part = doc.render_part(0, part, &cancel).unwrap();
    assert_eq!((part.width(), part.height()), (40, 40));
    assert_eq!(pixel(&part, 10, 10), pixel(&page, 190, 90));
    assert_eq!(pixel(&part, 30, 30), pixel(&page, 210, 110));

    assert!(doc.refine(0, (400, 400), &cancel).unwrap().is_none());
    assert!(matches!(doc.render(2, (9, 9), &cancel), Err(Fail::Damaged)));
}

#[test]
fn notices_annotations_that_are_left_to_the_viewer() {
    let left_out = |annotation: &str| {
        let more = format!("/Annots[<</Rect[10 10 90 30]{annotation}>>]");
        let doc = open(pdf_with(&[RED_CORNER], &more)).unwrap();
        doc.render(0, (100, 100), &Cancel::new()).unwrap();
        match &doc.engine {
            Engine::Hayro { doc, .. } => doc.left_out(0),
            Engine::System(_) => panic!("hayro can read this"),
        }
    };
    assert!(left_out("/Subtype/Widget/FT/Tx/V(filled in)"));
    assert!(left_out("/Subtype/Widget/Parent<</V(filled in)>>"));
    assert!(left_out("/Subtype/Widget/FT/Ch/V[(one)(two)]"));
    assert!(left_out(
        "/Subtype/Highlight/QuadPoints[10 30 90 30 10 10 90 10]"
    ));
    assert!(!left_out("/Subtype/Widget/FT/Tx/V()"));
    assert!(!left_out("/Subtype/Widget/FT/Tx"));
    assert!(!left_out("/Subtype/Widget/FT/Btn/V/Yes"));
    assert!(!left_out("/Subtype/Widget/FT/Tx/V(hidden)/F 2"));
    assert!(!left_out("/Subtype/Link/V(no field)"));
}

#[test]
fn reads_text() {
    let page = "BT /F 12 Tf 10 60 Td (First line) Tj 0 -14 Td (Second) Tj 60 0 Td (cell) Tj ET";
    let doc = open(pdf(&[page, page])).unwrap();
    let cancel = Cancel::new();
    assert_eq!(doc.text(0, &cancel).unwrap(), "First line\nSecond\tcell");
    assert_eq!(doc.text(1, &cancel).unwrap(), "First line\nSecond\tcell");
    assert!(doc.text(2, &cancel).is_err());
}

#[test]
fn refuses_what_is_no_pdf() {
    assert!(matches!(open(Vec::new()), Err(Fail::Damaged)));
    assert!(matches!(
        open(b"%PDF-1.7 nothing".to_vec()),
        Err(Fail::Damaged)
    ));
    let whole = pdf(&[RED_CORNER]);
    for len in (0..whole.len()).step_by(7) {
        // Whatever comes out, it comes out: no panic, no hang.
        if let Ok(doc) = open(whole[..len].to_vec()) {
            _ = doc.render(0, (100, 100), &Cancel::new());
        }
    }
}

#[test]
fn cancelled_work_answers_at_once() {
    let doc = open(pdf(&[RED_CORNER])).unwrap();
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(matches!(
        doc.render(0, (100, 100), &cancel),
        Err(Fail::Cancelled)
    ));
    let source = Arc::new(MemSource::new(pdf(&[RED_CORNER])));
    assert!(matches!(
        PdfDoc::open(source, None, &cancel),
        Err(Fail::Cancelled)
    ));
}
