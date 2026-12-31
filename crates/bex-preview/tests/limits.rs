//! Files that are made to use up memory, or that did so by being damaged. Each is previewed in a process of its own,
//! which ends when it holds more than it may: a reviewer's PDFs once took 220 GB in two minutes.

// Clippy allows it in tests, and doesn't see that the functions around them are only for tests.
#![allow(clippy::unwrap_used)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    fmt::Write as _,
    io::Write as _,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use bex_preview::{
    Cancel, Content, Fail, FileKind, Identity, Key, Request, Tier, registry::providers_for,
    source::MemSource,
};

/// Refuses to give out more than the limit. Whoever asks for it then ends the process.
struct Limited;

static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: it hands everything to the system's allocator, or returns null, which says that there is no memory.
unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        if held > LIMIT.load(Relaxed) {
            HELD.fetch_sub(layout.size(), Relaxed);
            return std::ptr::null_mut();
        }
        MOST.fetch_max(held, Relaxed);
        // SAFETY: the caller's promises are the same.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the caller's promises are the same.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Limited = Limited;

/// Most of these stay far below. A picture may take 512 MB, and hayro has it twice for a moment.
const MEMORY: usize = 1400 << 20;
const TIME: Duration = Duration::from_secs(60);
const CASE: &str = "BEX_LIMITS_CASE";

type Case = (&'static str, fn() -> Vec<u8>);

const CASES: &[Case] = &[
    ("fax-columns.pdf", || {
        fax("/Width 105/Height 33", "/K -1/Columns 4294967295")
    }),
    ("fax-height.pdf", || {
        fax("/Width 105/Height 2147483648", "/K -1/Columns 105")
    }),
    ("fax-rows.pdf", || {
        fax(
            "/Width 60000/Height 60000",
            "/K 0/Columns 60000/Rows 4294967295",
        )
    }),
    ("fax-group-3.pdf", || {
        fax("/Width 105/Height 33", "/K 4/Columns 4294967295/Rows 9")
    }),
    ("large-picture.pdf", || {
        let dict = "/Subtype/Image/ColorSpace/DeviceRGB/BitsPerComponent 8/Width 60000/Height 60000/Filter/FlateDecode";
        picture(dict, &deflate(&[0; 1000], 1))
    }),
    ("unpacks-to-3-gb.pdf", || {
        pdf(
            &[("/Filter/FlateDecode", &deflate(&[b' '; 1 << 20], 3000))],
            "",
        )
    }),
    ("packed-twice.pdf", || {
        let once = deflate(&[b' '; 1 << 20], 3000);
        pdf(
            &[("/Filter[/FlateDecode/FlateDecode]", &deflate(&once, 1))],
            "",
        )
    }),
    ("vast-drawing.pdf", || {
        // It took 3.4 GB before there were limits.
        let curve = "0 0 m 612 0 0 792 612 792 c 0 700 600 50 9 9 c f*\n";
        let page = format!("/Half gs {}", curve.repeat(400_000));
        pdf(&[("", page.as_bytes())], "")
    }),
    ("vast-group.pdf", || {
        let curve = "0 0 m 612 0 0 792 612 792 c 0 700 600 50 9 9 c f*\n";
        let page = format!("/G Do {}", curve);
        let form = curve.repeat(400_000);
        let dict = "/Subtype/Form/BBox[0 0 612 792]/Group<</S/Transparency/I true>>";
        with_object(&page, dict, form.as_bytes())
    }),
    ("many-tiles.pdf", || {
        let dict = "/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 1 1]/XStep .01/YStep .01/Resources<<>>";
        with_object("/Pattern cs /G scn 0 0 612 792 re f", dict, b"0 0 1 1 re f")
    }),
    ("many-pages.pdf", || {
        let pages = "<<>>".repeat(20 << 20);
        let mut file = b"%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n".to_vec();
        _ = write!(
            file,
            "2 0 obj<</Type/Pages/Kids[{pages}]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF"
        );
        file
    }),
    ("many-objects.pdf", || {
        let mut file = b"%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
            2 0 obj<</Type/Pages/Kids[<<>>]>>endobj\n"
            .to_vec();
        let start = file.len();
        let dict = "/Type/XRef/Root 1 0 R/Size 4000000000/W[0 1 0]/Filter/FlateDecode";
        object(&mut file, 3, dict, &deflate(&[0; 1 << 20], 250));
        _ = write!(file, "startxref\n{start}\n%%EOF");
        file
    }),
    ("nested.md", || {
        ["- ".repeat(300_000), "x\n".into()].concat().into_bytes()
    }),
    ("nested-lines.md", || {
        // Every line looks through all the lists again.
        ["- ".repeat(20_000), "x\n".into(), "\n".repeat(20_000)]
            .concat()
            .into_bytes()
    }),
    ("wide.docx", || {
        let row = r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="63"/></w:tcPr><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr>"#;
        docx(&format!("<w:tbl>{}</w:tbl>", row.repeat(300_000)))
    }),
    ("long.docx", || {
        let run = "<w:r><w:rPr><w:b/></w:rPr><w:t>x</w:t></w:r><w:r><w:t>y</w:t></w:r>";
        docx(&format!("<w:p>{}</w:p>", run.repeat(4_000_000)))
    }),
    ("boxes.docx", || {
        let inner = "<w:p><w:r><w:pict><v:imagedata/></w:pict><w:br w:type=\"page\"/></w:r></w:p>";
        docx(&format!(
            "<w:p><w:r><w:pict><w:txbxContent>{}</w:txbxContent></w:pict></w:r></w:p>",
            inner.repeat(3_000_000)
        ))
    }),
    ("wide.ods", || ods(1, 512)),
    ("many-sheets.ods", || ods(1000, 512)),
    ("long-cell.ods", || ods(1, 40 << 20)),
    ("wide.xlsx", || {
        let mut rows = String::new();
        for i in 1..=300 {
            _ = write!(rows, r#"<row r="{i}">"#);
            for _ in 0..1024 {
                _ = write!(rows, r#"<c t="s"><v>0</v></c>"#);
            }
            rows.push_str("</row>");
        }
        xlsx(&rows, &format!("<si><t>{}</t></si>", "x".repeat(600)))
    }),
    ("many-texts.xlsx", || {
        xlsx("", &"<si><t/></si>".repeat(14 << 20))
    }),
];

#[test]
fn crafted_files_stay_within_their_limits() {
    if let Ok(name) = std::env::var(CASE) {
        let (name, make) = CASES.iter().find(|case| case.0 == name).unwrap();
        return preview(name, make());
    }
    let mut failed = Vec::new();
    for (name, _) in CASES {
        let start = Instant::now();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crafted_files_stay_within_their_limits"])
            .args(["--nocapture", "--test-threads=1"])
            .env(CASE, name)
            .spawn()
            .unwrap();
        let status = loop {
            match child.try_wait().unwrap() {
                Some(status) => break Some(status),
                None if start.elapsed() > TIME => {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    break None;
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        match status {
            Some(status) if status.success() => {}
            Some(status) => failed.push(format!("{name}: {status}")),
            None => failed.push(format!("{name}: took too long")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Loads the file, and asks for everything a preview asks for.
fn preview(name: &str, bytes: Vec<u8>) {
    let len = bytes.len();
    let source = Arc::new(MemSource::new(bytes));
    let cancel = Cancel::new();
    let before = HELD.load(Relaxed);
    MOST.store(before, Relaxed);
    LIMIT.store(before + MEMORY, Relaxed);
    let start = Instant::now();
    let kind = FileKind::from_name(name);
    let request = Request {
        key: Key {
            id: Identity {
                location: bex_core::Location::parse(r"C:\a").unwrap(),
                len: 0,
                modified: bex_core::entry::Time::UNKNOWN,
                version: None,
            },
            part: 0,
            px: (1000, 1400),
            dark: false,
            cover: 360,
        },
        source,
        kind,
        name: name.into(),
        password: None,
        cancel: cancel.clone(),
    };
    let mut last = None;
    let mut result = String::new();
    // Only as far as the pipeline goes: the last provider makes a card of anything, and would hide the document.
    for provider in providers_for(kind) {
        let loaded = provider.load(Tier::Full, &request, &mut |content| last = Some(content));
        if !matches!(loaded, Err(Fail::Unsupported)) {
            _ = write!(result, "{:?}", loaded.map_err(|fail| fail.to_string()));
            break;
        }
    }
    let held = match &last {
        Some(Content::Pages(doc)) => {
            for page in 0..doc.page_count().min(2) {
                let drawn = doc.render(page, (1000, 1400), &cancel);
                let drawn = drawn.map(drop).map_err(|fail| fail.to_string());
                let text = doc.text(page, &cancel);
                let text = text.map(drop).map_err(|fail| fail.to_string());
                _ = write!(result, ", drawn {drawn:?}, text {text:?}");
            }
            doc.byte_len()
        }
        Some(Content::Table(doc)) => {
            for sheet in 0..doc.sheets().len() {
                let read = doc.read_to_end(sheet, &cancel, &mut || {});
                read.unwrap();
            }
            doc.byte_len()
        }
        Some(Content::Blocks(blocks)) => blocks.iter().map(|block| block.byte_len()).sum(),
        _ => panic!("{name}: no document, so nothing was tested: {result}"),
    };
    let mb = |bytes: usize| bytes.div_ceil(1 << 20);
    println!(
        "{name}: {} KB, {:.0?}, most {} MB, holds {} MB: {result}",
        len / 1024,
        start.elapsed(),
        mb(MOST.load(Relaxed) - before),
        mb(held),
    );
    assert!(held < 200 << 20, "{held}");
}

// --- the files ---

/// A document of one page with these streams as its content, each with more in its dictionary.
fn pdf(streams: &[(&str, &[u8])], resources: &str) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n".to_vec();
    let contents: String = (0..streams.len())
        .map(|i| format!("{} 0 R ", 10 + i))
        .collect();
    _ = write!(
        file,
        "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Count 1/Kids[3 0 R]>>endobj\n\
         3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents[{contents}]\
         /Resources<</ExtGState<</Half<</ca .5>>>>{resources}>>>>endobj\n"
    );
    for (i, (dict, bytes)) in streams.iter().enumerate() {
        object(&mut file, 10 + i, dict, bytes);
    }
    // Without a table of its objects. Readers look for them then.
    file.extend(b"trailer<</Root 1 0 R>>\n%%EOF");
    file
}

fn object(file: &mut Vec<u8>, number: usize, dict: &str, bytes: &[u8]) {
    _ = writeln!(
        file,
        "{number} 0 obj<<{dict}/Length {}>>stream",
        bytes.len()
    );
    file.extend_from_slice(bytes);
    file.extend(b"\nendstream endobj\n");
}

/// A page that uses an object, as a picture, a form or a pattern with the name `G`.
fn with_object(page: &str, dict: &str, bytes: &[u8]) -> Vec<u8> {
    let file = pdf(
        &[("", page.as_bytes())],
        "/XObject<</G 20 0 R>>/Pattern<</G 20 0 R>>",
    );
    let mut with = Vec::new();
    let trailer = file.windows(7).rposition(|w| w == b"trailer").unwrap();
    with.extend_from_slice(&file[..trailer]);
    object(&mut with, 20, dict, bytes);
    with.extend_from_slice(&file[trailer..]);
    with
}

fn picture(dict: &str, bytes: &[u8]) -> Vec<u8> {
    with_object("q 600 0 0 700 6 6 cm /G Do Q", dict, bytes)
}

/// A picture as fax machines send it, with the numbers of a reviewer's damaged files.
fn fax(size: &str, parameters: &str) -> Vec<u8> {
    let dict = format!(
        "/Subtype/Image/ColorSpace/DeviceGray/BitsPerComponent 1{size}/Filter/CCITTFaxDecode/DecodeParms<<{parameters}>>"
    );
    // Rows like the one before, of which one bit each is enough.
    picture(&dict, &[0xFF; 600])
}

/// The same bytes a number of times, packed.
fn deflate(bytes: &[u8], times: usize) -> Vec<u8> {
    let mut packer = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for _ in 0..times {
        packer.write_all(bytes).unwrap();
    }
    packer.finish().unwrap()
}

fn zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn docx(body: &str) -> Vec<u8> {
    let document =
        format!(r#"<w:document xmlns:w="w" xmlns:v="v"><w:body>{body}</w:body></w:document>"#);
    zip(&[("word/document.xml", document.as_bytes())])
}

/// Sheets that say that one cell fills them.
fn ods(sheets: usize, letters: usize) -> Vec<u8> {
    let sheet = format!(
        r#"<table:table table:name="a"><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="16384"><text:p>{}</text:p></table:table-cell></table:table-row></table:table>"#,
        "x".repeat(letters)
    );
    let content = format!(
        r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:spreadsheet>{}</office:spreadsheet></office:body></office:document-content>"#,
        sheet.repeat(sheets)
    );
    zip(&[("content.xml", content.as_bytes())])
}

fn xlsx(rows: &str, texts: &str) -> Vec<u8> {
    const TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let relation = |id: &str, kind: &str, target: &str| {
        format!(r#"<Relationship Id="{id}" Type="{TYPE}/{kind}" Target="{target}"/>"#)
    };
    let list = |all: String| format!(r#"<Relationships xmlns="x">{all}</Relationships>"#);
    let main = list(relation("a", "officeDocument", "xl/workbook.xml"));
    let parts = relation("a", "worksheet", "worksheets/a.xml")
        + &relation("b", "sharedStrings", "sharedStrings.xml");
    let sheet = format!(r#"<worksheet xmlns="x"><sheetData>{rows}</sheetData></worksheet>"#);
    zip(&[
        ("_rels/.rels", main.as_bytes()),
        (
            "xl/workbook.xml",
            br#"<workbook xmlns="x" xmlns:r="r"><sheets><sheet name="a" sheetId="1" r:id="a"/></sheets></workbook>"#,
        ),
        ("xl/_rels/workbook.xml.rels", list(parts).as_bytes()),
        ("xl/worksheets/a.xml", sheet.as_bytes()),
        (
            "xl/sharedStrings.xml",
            format!(r#"<sst xmlns="x">{texts}</sst>"#).as_bytes(),
        ),
    ])
}
