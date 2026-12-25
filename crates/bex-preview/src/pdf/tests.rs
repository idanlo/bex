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
            "<</Type/Page/Parent 2 0 R/Resources<</Font<</F 3 0 R>>/ExtGState<</Half<</ca .5>>\
             /Difference<</BM/Difference>>/Multiply<</BM/Multiply/ca .7>>>>>>/Contents {} 0 R{}{more}>>",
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
            Engine::System(..) => panic!("hayro can read this"),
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

/// Draws the first page with hayro as it is, 400 by 200 pixels.
fn draw_with(
    file: Vec<u8>,
    paint_at: usize,
    resolver: Option<hayro::hayro_interpret::FontResolverFn>,
) -> Vec<u8> {
    use hayro::{
        RenderCache, RenderSettings,
        hayro_interpret::{InterpreterSettings, TransformExt},
        hayro_syntax::Pdf,
        render_into,
        vello_cpu::{self, color::palette::css::WHITE},
    };

    let pdf = Pdf::new(Arc::new(file)).unwrap();
    let page = &pdf.pages()[0];
    let mut settings = InterpreterSettings::default();
    if let Some(resolver) = resolver {
        settings.font_resolver = resolver;
    }
    let mut cache = RenderCache::new();
    cache.bounds.paint_at = paint_at;
    let mut context = vello_cpu::RenderContext::new(400, 200);
    render_into(
        page,
        &cache,
        &settings,
        &RenderSettings::default(),
        &mut context,
        hayro::kurbo::Affine::scale(2.0) * page.initial_transform(true).to_kurbo(),
    );
    context.flush();
    let mut pixels = vello_cpu::Pixmap::new(400, 200);
    context.render_with(
        &mut pixels,
        &mut Default::default(),
        vello_cpu::RasterizerSettings {
            target_init: vello_cpu::TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    pixels.data_as_u8_slice().to_vec()
}

/// A page that holds too much is painted in between. That must not show.
#[test]
fn painting_in_between_changes_nothing() {
    let page = "q 20 10 150 80 re W n 1 0 0 rg 0 50 100 50 re f /Half gs 0 0 1 rg 60 20 m 190 30 120 90 60 99 c f \
        q 1 .2 -.2 1 20 -10 cm 30 30 60 30 re W* n /Multiply gs 0 1 0 rg 0 0 200 100 re f 0 .5 .5 RG 3 w 10 10 m 180 90 l S Q \
        /Difference gs 1 1 0 rg 100 0 60 60 re f BT /F 24 Tf 30 40 Td (Hello, page) Tj ET Q \
        /Multiply gs .5 g 0 0 40 200 re f";
    let draw = |paint_at| draw_with(pdf(&[page]), paint_at, None);
    let (once, often) = (draw(usize::MAX), draw(1));
    // See-through colours are rounded once more.
    let far = |(a, b): &(&u8, &u8)| a.abs_diff(**b) > 2;
    let different = once.iter().zip(&often).filter(far).count();
    assert_eq!(different, 0, "of {} values", once.len());
    assert!(once.iter().any(|value| *value != 255));
}

/// A font that isn't in the file is looked for by its name. It used to be Arial, whatever the name.
#[test]
fn fonts_are_asked_for_by_name() {
    use hayro::hayro_interpret::font::{FontQuery, StandardFont};

    let mut file = pdf(&["BT /F 24 Tf 30 40 Td (Hello) Tj ET"]);
    let at = file.windows(9).position(|w| w == b"Helvetica").unwrap();
    file[at..at + 9].copy_from_slice(b"Wide-Bold");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let resolver = |answer: bool| {
        let asked = asked.clone();
        Arc::new(move |query: &FontQuery| match query {
            FontQuery::Standard(font) => {
                asked.lock().push(format!("{font:?}"));
                Some(font.get_font_data())
            }
            FontQuery::Fallback(query) => {
                asked.lock().extend(query.post_script_name.clone());
                answer.then(|| StandardFont::CourierBold.get_font_data())
            }
        })
    };
    let found = draw_with(file.clone(), usize::MAX, Some(resolver(true)));
    assert_eq!(*asked.lock(), ["Wide-Bold"]);
    asked.lock().clear();
    // Without an answer it is a standard font, and never nothing.
    let not_found = draw_with(file, usize::MAX, Some(resolver(false)));
    assert_eq!(asked.lock().len(), 2, "{asked:?}");
    assert!(not_found.contains(&0));
    assert_ne!(found, not_found);
}

/// Only the pages that use a font nobody has are given to the system's renderer.
#[test]
fn pages_with_missing_fonts() {
    let file = b"%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Count 3/MediaBox[0 0 200 100]/Kids[10 0 R 11 0 R 12 0 R]>>endobj
3 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
4 0 obj<</Type/Font/Subtype/Type0/BaseFont/Nobody-Mincho/Encoding/UniJIS-UTF16-H/DescendantFonts[5 0 R]>>endobj
5 0 obj<</Type/Font/Subtype/CIDFontType0/BaseFont/Nobody-Mincho/CIDSystemInfo<</Registry(Adobe)/Ordering(Japan1)/Supplement 6>>>>endobj
6 0 obj<</Length 34>>stream
BT /F 20 Tf 9 9 Td <65E5672C> Tj ET
endstream endobj
7 0 obj<</Type/XObject/Subtype/Form/BBox[0 0 200 100]/Resources<</Font<</F 4 0 R>>>>/Length 34>>stream
BT /F 20 Tf 9 9 Td <65E5672C> Tj ET
endstream endobj
8 0 obj<</Length 5>>stream
/G Do
endstream endobj
10 0 obj<</Type/Page/Parent 2 0 R/Contents 6 0 R/Resources<</Font<</F 4 0 R>>>>>>endobj
11 0 obj<</Type/Page/Parent 2 0 R/Contents 6 0 R/Resources<</Font<</F 3 0 R>>>>>>endobj
12 0 obj<</Type/Page/Parent 2 0 R/Contents 8 0 R/Resources<</XObject<</G 7 0 R>>>>>>endobj
trailer<</Root 1 0 R>>
%%EOF";
    let doc = open(file.to_vec()).unwrap();
    let Engine::Hayro { doc, .. } = &doc.engine else {
        panic!("hayro can read this")
    };
    let part = Part {
        full: (200, 100),
        at: (0, 0),
        size: (200, 100),
    };
    // In this order: the second page comes after the font was found missing.
    let left_out = [0, 1, 2].map(|page| {
        doc.render(page, part, &Cancel::new()).unwrap();
        doc.left_out(page)
    });
    // Windows comes with a Japanese font in every language, and then nothing is left out.
    let missing = !cfg!(windows) || left_out[0];
    assert_eq!(left_out, [missing, false, missing]);
}

/// Threads that go on with a page nobody waits for must not become many.
#[test]
fn a_page_ends_when_nobody_waits() {
    // About a second of work, in many small steps.
    let heavy = "/Half gs 0 0 m 200 0 0 100 200 100 c f\n".repeat(200_000);
    let doc = open(pdf(&[&heavy, RED_CORNER])).unwrap();
    for _ in 0..5 {
        let cancel = Cancel::new();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                cancel.cancel();
            });
            doc.render(0, (1000, 1000), &cancel)
        });
        assert!(matches!(result, Err(Fail::Cancelled)));
    }
    let start = std::time::Instant::now();
    assert!(doc.render(1, (100, 100), &Cancel::new()).is_ok());
    let took = start.elapsed();
    assert!(took.as_millis() < 500, "the next page waited {took:?}");
}

/// A file of zeros on a share with this at its end, and how much of it was read.
struct OnShare {
    len: u64,
    end: &'static [u8],
    read: AtomicUsize,
}

impl ByteSource for OnShare {
    fn len(&self) -> u64 {
        self.len
    }

    fn local_path(&self) -> Option<&std::path::Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], _: &Cancel) -> std::io::Result<usize> {
        let n = buf.len().min((self.len - offset) as usize);
        let end = self.len - self.end.len() as u64;
        for (at, byte) in (offset..).zip(&mut buf[..n]) {
            *byte = at.checked_sub(end).map_or(0, |i| self.end[i as usize]);
        }
        self.read.fetch_add(n, Relaxed);
        Ok(n)
    }

    fn reach(&self) -> Reach {
        Reach::Share
    }
}

/// A large file on a share that the system can't open is read whole only when somebody asks for it. Elsewhere than on
/// Windows there is no system's renderer, which is a refusal like any other.
#[test]
fn a_large_file_that_the_system_refuses_is_not_read_whole_unasked() {
    let open = |len, end| {
        let source = Arc::new(OnShare {
            len,
            end,
            read: AtomicUsize::new(0),
        });
        let result = PdfDoc::open(source.clone(), None, &Cancel::new());
        (result.err(), source.read.load(Relaxed) as u64)
    };
    // One that was cut off, and one that ends as it should.
    for end in [&b""[..], b"startxref\n0\n%%EOF"] {
        let (fail, read) = open(SECOND_LOOK_SHARE + 1, end);
        assert!(matches!(fail, Some(Fail::TooLarge(len)) if len == SECOND_LOOK_SHARE + 1));
        assert!(read < 100_000, "read {read} bytes");
        let (fail, read) = open(IN_MEMORY_SHARE + 1, end);
        assert!(matches!(fail, Some(Fail::Damaged)));
        assert!(read > IN_MEMORY_SHARE, "read {read} bytes");
    }
}

#[test]
fn the_end_of_a_file_that_was_cut_off_is_missing() {
    let has_end = |bytes| has_end(&MemSource::new(bytes), &Cancel::new()).unwrap();
    let whole = pdf(&[RED_CORNER]);
    let more = [&whole[..], &[0; 5000]].concat();
    assert!(has_end(whole.clone()));
    assert!(has_end(more), "with something behind it");
    assert!(!has_end(whole[..whole.len() - 40].to_vec()));
    assert!(!has_end(Vec::new()));
}

/// What Windows says about a protected file is enough to ask for its password, or to ask once more.
#[test]
fn a_protected_file_on_a_share_is_not_read_to_ask_for_its_password() {
    let look = |fail, len| second_look(fail, len, || Ok(())).err();
    for len in [IN_MEMORY_SHARE + 1, IN_MEMORY] {
        assert!(matches!(look(Fail::Encrypted, len), Some(Fail::Encrypted)));
        assert!(matches!(look(Fail::Cancelled, len), Some(Fail::Cancelled)));
    }
    assert!(look(Fail::Damaged, SECOND_LOOK_SHARE).is_none());
    for fail in [Fail::Damaged, Fail::Unsupported, Fail::Blocked("limit")] {
        assert!(matches!(
            look(fail, IN_MEMORY),
            Some(Fail::TooLarge(IN_MEMORY))
        ));
    }
    // It is not too large but out of reach, and nobody would come further with "Preview anyway".
    let gone = second_look(Fail::Damaged, IN_MEMORY, || {
        Err(Fail::Io(std::io::ErrorKind::HostUnreachable.into()))
    });
    assert!(matches!(gone, Err(Fail::Io(_))));
}
