use std::fmt::Write;

use super::*;
use crate::{
    api::{Identity, Key},
    docs::{chunk::LONGEST, file::tests::Counting, package::tests::pack},
    source::MemSource,
};

/// A workbook with these sheets, each given as the XML of its rows.
pub(crate) fn xlsx(sheets: &[(&str, &str, &str)]) -> Vec<u8> {
    xlsx_with(sheets, &[])
}

/// The same with more parts. A sheet with `chartsheet` in its attributes has a chart and no cells. A `<dimension>` there is
/// put where it belongs.
fn xlsx_with(sheets: &[(&str, &str, &str)], more: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut list, mut relations, mut parts) = (String::new(), String::new(), Vec::new());
    for (i, (name, attrs, rows)) in sheets.iter().enumerate() {
        let of_sheet = if attrs.starts_with('<') { "" } else { attrs };
        _ = write!(
            list,
            r#"<sheet name="{name}" sheetId="{}" {of_sheet} r:id="rId{i}"/>"#,
            i + 1
        );
        let kind = if attrs.contains("chartsheet") {
            "chartsheet"
        } else {
            "worksheet"
        };
        _ = write!(
            relations,
            r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="worksheets/s{i}.xml"/>"#
        );
        let view = match attrs.contains("rightToLeft") {
            _ if attrs.contains("<dimension") => (*attrs).to_string(),
            true => format!(
                r#"<sheetPr/><sheetViews><sheetView {attrs} workbookViewId="0"><pane xSplit="1"/></sheetView></sheetViews>"#
            ),
            false => String::new(),
        };
        parts.push((
            format!("xl/worksheets/s{i}.xml"),
            format!(r#"<worksheet xmlns="x">{view}<sheetData>{rows}</sheetData></worksheet>"#),
        ));
    }
    let workbook = format!(r#"<workbook xmlns="x" xmlns:r="r"><sheets>{list}</sheets></workbook>"#);
    let relations = format!(
        r#"<Relationships xmlns="x">{relations}
        <Relationship Id="s1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
        <Relationship Id="s2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
    );
    let styles = r##"<styleSheet xmlns="x"><numFmts count="1"><numFmt numFmtId="164" formatCode="#,##0.00\ &quot;EUR&quot;"/></numFmts>
        <fonts count="1"><font/></fonts><fills count="1"><fill/></fills><borders count="1"><border/></borders>
        <cellXfs count="4"><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="14"/><xf numFmtId="10"/></cellXfs></styleSheet>"##;
    let strings = r#"<sst xmlns="x" count="2" uniqueCount="2"><si><t>Name</t></si><si><r><t xml:space="preserve">two </t></r><r><t>runs</t></r></si></sst>"#;
    let mut all: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", b"<Types/>"),
        ("_rels/.rels", br#"<Relationships xmlns="x"><Relationship Id="a" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", relations.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/sharedStrings.xml", strings.as_bytes()),
    ];
    all.extend(
        parts
            .iter()
            .map(|(name, xml)| (name.as_str(), xml.as_bytes())),
    );
    all.extend(more);
    pack(&all)
}

fn load(file: Vec<u8>, name: &str, cancel: &Cancel) -> Result<Arc<dyn TableDoc>, Fail> {
    load_from(Arc::new(MemSource::new(file)), name, cancel)
}

fn load_from(
    source: Arc<dyn ByteSource>,
    name: &str,
    cancel: &Cancel,
) -> Result<Arc<dyn TableDoc>, Fail> {
    let request = Request {
        source,
        key: Key {
            id: Identity {
                location: bex_core::Location::parse(r"C:\a").unwrap(),
                len: 0,
                modified: bex_core::entry::Time::UNKNOWN,
                version: None,
            },
            part: 0,
            px: (300, 300),
            dark: false,
            cover: 360,
        },
        kind: FileKind::from_name(name),
        name: name.into(),
        password: None,
        cancel: cancel.clone(),
    };
    let mut last = None;
    SheetProvider.load(Tier::Full, &request, &mut |content| match content {
        Content::Table(doc) => last = Some(doc),
        other => panic!("{other:?}"),
    })?;
    Ok(last.unwrap())
}

fn texts(doc: &dyn TableDoc, sheet: usize, range: Range<u64>) -> Vec<Vec<String>> {
    let rows = doc.rows(sheet, range).unwrap();
    rows.iter()
        .map(|row| row.iter().map(|cell| cell.text.to_string()).collect())
        .collect()
}

#[test]
fn values_formats_and_sheets() {
    let rows = r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="s"><v>1</v></c></row>
        <row r="3"><c r="A3" s="1"><v>1292265.36</v></c><c r="B3" s="2"><v>45943</v></c><c r="C3" s="3"><v>0.125</v></c>
          <c r="D3" t="b"><v>1</v></c><c r="E3" t="e"><v>#DIV/0!</v></c><c r="F3" t="str"><f>A1</f><v>calc</v></c>
          <c r="G3" t="inlineStr"><is><t>in line</t></is></c><c r="H3" s="1"/></row>"#;
    let file = xlsx(&[
        ("Summary &amp; more", "", rows),
        ("Hidden", r#"state="hidden""#, ""),
        ("Empty", "", ""),
    ]);
    let cancel = Cancel::new();
    let doc = load(file, "a.xlsx", &cancel).unwrap();
    let sheets = doc.sheets();
    let names: Vec<_> = sheets.iter().map(|sheet| &*sheet.name).collect();
    assert_eq!(names, ["Summary & more", "Empty"]);
    let first = &sheets[0];
    assert_eq!(
        (first.rows, first.columns, first.complete, first.capped),
        (3, 7, true, false)
    );
    assert_eq!(
        texts(&*doc, 0, 0..3),
        [
            vec!["Name", "", "two runs"],
            vec![],
            vec![
                "1,292,265.36 EUR",
                "10/13/2025",
                "12.50%",
                "TRUE",
                "#DIV/0!",
                "calc",
                "in line"
            ],
        ]
    );
    let row = doc.rows(0, 2..3).unwrap();
    let numeric: Vec<_> = row[0].iter().map(|cell| cell.numeric).collect();
    assert_eq!(numeric, [true, true, true, false, false, false, false]);
    assert!(!sheets[1].complete);
    doc.fetch(1, 0..100, &cancel).unwrap();
    assert!(doc.sheets()[1].complete && doc.sheets()[1].rows == 0);
    assert!(doc.fetch(2, 0..1, &cancel).is_err());
    assert!(doc.rows(0, 0..4).is_none() && doc.rows(9, 0..1).is_none());
}

#[test]
fn a_sheet_says_whether_it_runs_from_right_to_left() {
    let row = r#"<row r="1"><c r="A1"><v>1</v></c></row>"#;
    let file = xlsx(&[
        ("One", r#"rightToLeft="1""#, row),
        ("Two", "", row),
        ("Three", r#"rightToLeft="0""#, row),
        ("Four", r#"rightToLeft="true""#, row),
    ]);
    let doc = load(file, "a.xlsx", &Cancel::new()).unwrap();
    let sheets = doc.sheets();
    let of: Vec<_> = sheets.iter().map(|sheet| sheet.right_to_left).collect();
    assert_eq!(of, [true, false, false, true]);
    assert_eq!(texts(&*doc, 0, 0..1), [["1"]]);
}

#[test]
fn what_is_left_out_is_known_for_each_sheet() {
    fn relations(of: &[(&str, &str)]) -> Vec<u8> {
        let mut all = String::from(r#"<Relationships xmlns="x">"#);
        for (i, (kind, target)) in of.iter().enumerate() {
            _ = write!(
                all,
                r#"<Relationship Id="r{i}" Type="http://x/relationships/{kind}" Target="{target}"/>"#
            );
        }
        (all + "</Relationships>").into_bytes()
    }
    let of = |sheets: &[(&str, &str, &str)], more: &[(&str, &[u8])]| -> Vec<(bool, bool)> {
        let doc = load(xlsx_with(sheets, more), "a.xlsx", &Cancel::new()).unwrap();
        let sheets = doc.sheets();
        let what = sheets.iter().map(|sheet| sheet.left_out);
        what.map(|what| (what.charts, what.pictures)).collect()
    };
    let sheets = [
        ("One", "", ""),
        ("Two", "", ""),
        ("Three", "", ""),
        ("Four", "", ""),
    ];
    let to_drawing = |number: u32| {
        let drawing = format!("../drawings/drawing{number}.xml");
        relations(&[
            ("printerSettings", "../a.bin"),
            ("drawing", drawing.as_str()),
        ])
    };
    let (one, two, four) = (to_drawing(1), to_drawing(2), to_drawing(3));
    let chart = relations(&[("chart", "../charts/chart1.xml")]);
    let both = relations(&[
        ("chartEx", "../charts/chartEx1.xml"),
        ("image", "../media/a.png"),
    ]);
    let more: [(&str, &[u8]); 6] = [
        ("xl/worksheets/_rels/s0.xml.rels", &one),
        ("xl/worksheets/_rels/s1.xml.rels", &two),
        ("xl/worksheets/_rels/s3.xml.rels", &four),
        ("xl/drawings/_rels/drawing1.xml.rels", &chart),
        ("xl/drawings/_rels/drawing2.xml.rels", &both),
        // Damaged: the cells are shown all the same.
        ("xl/drawings/_rels/drawing3.xml.rels", b"<Relationships><"),
    ];
    let nothing = (false, false);
    assert_eq!(
        of(&sheets, &more),
        [(true, false), (true, true), nothing, nothing]
    );
    assert_eq!(of(&sheets, &[]), [nothing; 4]);
    // A chart on a sheet of its own has no tab at all.
    let apart = [("One", "", ""), ("Chart", r#"kind="chartsheet""#, "")];
    assert_eq!(of(&apart, &[]), [(true, false)]);
}

fn numbered(rows: u64) -> String {
    let mut xml = String::new();
    for i in 1..=rows {
        _ = write!(
            xml,
            r#"<row r="{i}"><c r="A{i}"><v>{i}</v></c><c r="B{i}"><v>{}</v></c></row>"#,
            i * 2
        );
    }
    xml
}

#[test]
fn large_sheets_are_read_as_needed() {
    let rows = numbered(20_000);
    let doc = load(
        xlsx(&[("a", "", &rows), ("b", "", &rows)]),
        "a.xlsx",
        &Cancel::new(),
    )
    .unwrap();
    let cancel = Cancel::new();
    assert_eq!((doc.sheets()[0].rows, doc.sheets()[1].rows), (256, 0));
    doc.fetch(0, 700..710, &cancel).unwrap();
    assert_eq!(texts(&*doc, 0, 709..710), [["710", "1420"]]);
    assert!(!doc.sheets()[0].complete);

    // Somebody opens the second sheet while the first is read to its end.
    let mut grown = 0;
    std::thread::scope(|scope| {
        let other = scope.spawn(|| doc.fetch(1, 0..50, &cancel));
        doc.read_to_end(0, &cancel, &mut || grown += 1).unwrap();
        other.join().unwrap().unwrap();
    });
    assert!(grown > 0);
    let sheets = doc.sheets();
    assert!(sheets[0].complete && sheets[0].rows == 20_000);
    assert!(sheets[1].rows >= 50 && !sheets[1].complete);
    for at in [0, 255, 256, 5000, 19_999u64] {
        assert_eq!(texts(&*doc, 0, at..at + 1)[0][0], (at + 1).to_string());
    }
    doc.read_to_end(1, &cancel, &mut || {}).unwrap();
    assert_eq!(texts(&*doc, 1, 19_999..20_000), [["20000", "40000"]]);
}

#[test]
fn rows_further_down_say_what_they_need() {
    let mut rows = String::new();
    for i in 1..=400 {
        let amount = if i > 300 { "12346078" } else { "5" };
        _ = write!(
            rows,
            r#"<row r="{i}"><c r="A{i}"><v>{i}</v></c><c r="B{i}" s="1"><v>{amount}</v></c></row>"#
        );
    }
    let doc = load(xlsx(&[("a", "", &rows)]), "a.xlsx", &Cancel::new()).unwrap();
    // 5.00 EUR
    assert_eq!(&*doc.sheets()[0].widths, [3, 8]);
    doc.read_to_end(0, &Cancel::new(), &mut || {}).unwrap();
    assert_eq!(texts(&*doc, 0, 399..400), [["400", "12,346,078.00 EUR"]]);
    assert_eq!(doc.widths(0, 0..40), Some(vec![3, 8]));
    assert_eq!(doc.widths(0, 250..257), Some(vec![3, 17]));
    assert_eq!(doc.widths(0, 399..400), Some(vec![3, 17]));
    assert_eq!(doc.widths(0, 512..513), None);
    assert_eq!(doc.widths(1, 0..1), None);
}

#[test]
fn sheets_end_at_a_limit() {
    let far = r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="XFD1048576"><v>2</v></c></row>"#;
    let doc = load(
        xlsx(&[
            ("far", "", far),
            ("long", "", &numbered(100_010)),
            ("just", "", &numbered(100_000)),
        ]),
        "a.xlsx",
        &Cancel::new(),
    )
    .unwrap();
    let cancel = Cancel::new();
    doc.read_to_end(0, &cancel, &mut || {}).unwrap();
    doc.read_to_end(1, &cancel, &mut || {}).unwrap();
    doc.read_to_end(2, &cancel, &mut || {}).unwrap();
    let sheets = doc.sheets();
    assert_eq!((sheets[2].rows, sheets[2].capped), (MOST_ROWS, false));
    // What is beyond the columns we keep doesn't count.
    assert_eq!((sheets[0].rows, sheets[0].capped), (1, false));
    assert_eq!(
        (sheets[1].rows, sheets[1].capped, sheets[1].complete),
        (MOST_ROWS, true, true)
    );
    doc.fetch(1, 99_990..100_500, &cancel).unwrap();
    assert_eq!(texts(&*doc, 1, 99_999..100_000), [["100000", "200000"]]);
}

#[test]
fn cancelling() {
    let cancel = Cancel::new();
    let file = xlsx(&[("a", "", &numbered(50_000))]);
    let doc = load(file.clone(), "a.xlsx", &Cancel::new()).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(5));
            cancel.cancel();
        });
        while doc.read_to_end(0, &cancel, &mut || {}).is_ok() && !cancel.is_cancelled() {}
    });
    assert!(
        matches!(doc.fetch(0, 0..100_000, &cancel), Err(Fail::Cancelled))
            || doc.sheets()[0].complete
    );
    assert!(matches!(
        load(file, "a.xlsx", &cancel),
        Err(Fail::Cancelled)
    ));
    // A cancelled request does no harm to the next.
    doc.read_to_end(0, &Cancel::new(), &mut || {}).unwrap();
    assert_eq!(doc.sheets()[0].rows, 50_000);
}

#[test]
fn open_document() {
    let content = r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:spreadsheet>
        <table:table table:name="Kosten"><table:table-column/>
          <table:table-header-rows><table:table-row><table:table-cell office:value-type="string"><text:p>Name</text:p></table:table-cell>
            <table:table-cell table:number-columns-repeated="2"/><table:table-cell office:value-type="float" office:value="3" table:number-columns-repeated="2"><text:p>3,00 €</text:p></table:table-cell></table:table-row></table:table-header-rows>
          <table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="1024"/></table:table-row>
          <table:table-row table:number-rows-repeated="2"><table:table-cell><office:annotation><text:p>note</text:p></office:annotation><text:p>a<text:s text:c="2"/><text:span>b</text:span></text:p><text:p>c</text:p></table:table-cell></table:table-row>
          <table:table-row table:number-rows-repeated="1048000"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>
        </table:table>
        <table:table table:name="Zwei"/></office:spreadsheet></office:body></office:document-content>"#;
    let file = pack(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let doc = load(file, "a.ods", &Cancel::new()).unwrap();
    let sheets = doc.sheets();
    assert_eq!(
        (&*sheets[0].name, sheets[0].rows, sheets[0].complete),
        ("Kosten", 5, true)
    );
    assert_eq!(&*sheets[1].name, "Zwei");
    assert_eq!(
        texts(&*doc, 0, 0..5),
        [
            vec!["Name", "", "", "3,00 €", "3,00 €"],
            vec![],
            vec![],
            vec!["a  b c"],
            vec!["a  b c"]
        ]
    );
    assert!(doc.rows(0, 0..1).unwrap()[0][3].numeric);
    let locked = pack(&[
        ("content.xml", b"?"),
        ("META-INF/manifest.xml", b"<manifest:encryption-data/>"),
    ]);
    assert!(matches!(
        load(locked, "a.ods", &Cancel::new()),
        Err(Fail::Encrypted)
    ));
}

#[test]
fn what_is_no_spreadsheet() {
    let cancel = Cancel::new();
    // Many exports are text under Excel's name.
    let doc = load(b"a\tb\n1\t2\n".to_vec(), "export.xls", &cancel).unwrap();
    assert_eq!(texts(&*doc, 0, 1..2), [["1", "2"]]);
    let fail = |bytes: &[u8]| load(bytes.to_vec(), "a.xls", &Cancel::new()).err();
    assert!(matches!(
        fail(b"\r\n<html><table>"),
        Some(Fail::Unsupported)
    ));
    assert!(matches!(fail(b""), Some(Fail::Damaged)));
    assert!(fail(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1 and nothing").is_some());
    let whole = xlsx(&[("a", "", &numbered(3000))]);
    for len in (0..whole.len()).step_by(61) {
        _ = load(whole[..len].to_vec(), "a.xlsx", &cancel);
    }
    let mut broken = whole.clone();
    for at in (100..whole.len()).step_by(997) {
        broken[at] ^= 0x55;
        if let Ok(doc) = load(broken.clone(), "a.xlsx", &cancel) {
            _ = doc.read_to_end(0, &cancel, &mut || {});
        }
    }
}

/// A workbook in Excel's binary format with a visible and a hidden sheet of `rows` rows: a shared text, a number and a
/// date.
fn xlsb(rows: u32) -> Vec<u8> {
    fn record(out: &mut Vec<u8>, kind: u16, body: &[u8]) {
        let low = (kind & 0x7F) as u8;
        if kind < 0x80 {
            out.push(low);
        } else {
            out.extend([low | 0x80, (kind >> 7) as u8]);
        }
        assert!(body.len() < 0x80);
        out.push(body.len() as u8);
        out.extend(body);
    }
    fn wide(text: &str) -> Vec<u8> {
        let mut out = (text.encode_utf16().count() as u32).to_le_bytes().to_vec();
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }
    let words = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };

    let mut book = Vec::new();
    for (i, (name, state)) in [("Binary", 0), ("Hidden", 1)].iter().enumerate() {
        let id = wide(&format!("rId{i}"));
        record(
            &mut book,
            0x9C,
            &[words(&[*state, i as u32 + 1]), id, wide(name)].concat(),
        );
    }
    record(&mut book, 0x90, &[]);
    record(&mut book, 0x84, &[]);

    let mut strings = Vec::new();
    record(&mut strings, 0x9F, &words(&[rows, 1]));
    record(&mut strings, 0x13, &[vec![0], wide("שלום")].concat());

    let mut styles = Vec::new();
    record(&mut styles, 0x269, &words(&[2]));
    for format in [0u8, 14] {
        record(&mut styles, 0x2F, &[0, 0, format, 0]);
    }

    let mut sheet = Vec::new();
    record(&mut sheet, 0x94, &words(&[0, rows - 1, 0, 2]));
    record(&mut sheet, 0x91, &[]);
    for row in 0..rows {
        record(&mut sheet, 0x00, &words(&[row]));
        record(&mut sheet, 0x07, &words(&[0, 0, 0]));
        let number = (f64::from(row) + 0.5).to_le_bytes();
        record(&mut sheet, 0x05, &[&words(&[1, 0])[..], &number].concat());
        let day = f64::from(45943 + row).to_le_bytes();
        record(&mut sheet, 0x05, &[&words(&[2, 1])[..], &day].concat());
    }
    record(&mut sheet, 0x92, &[]);

    let relation = |i| {
        format!(
            r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i}.bin"/>"#
        )
    };
    pack(&[
        ("[Content_Types].xml", b"<Types/>"),
        (
            "xl/_rels/workbook.bin.rels",
            format!(
                "<Relationships>{}{}</Relationships>",
                relation(0),
                relation(1)
            )
            .as_bytes(),
        ),
        ("xl/workbook.bin", &book),
        ("xl/sharedStrings.bin", &strings),
        ("xl/styles.bin", &styles),
        ("xl/worksheets/sheet0.bin", &sheet),
        ("xl/worksheets/sheet1.bin", &sheet),
    ])
}

#[test]
fn binary_workbooks() {
    let cancel = Cancel::new();
    let file = xlsb(1000);
    let doc = load(file.clone(), "a.xlsb", &cancel).unwrap();
    let names: Vec<_> = doc
        .sheets()
        .iter()
        .map(|sheet| sheet.name.clone())
        .collect();
    assert_eq!(names, ["Binary".into()], "the hidden one is left out");
    assert!(!doc.sheets()[0].complete);
    let first = &texts(&*doc, 0, 0..1)[0];
    assert_eq!(first[..2], ["שלום", "0.5"]);
    assert!(first[2].contains("2025"), "a date, not a number: {first:?}");
    doc.read_to_end(0, &cancel, &mut || {}).unwrap();
    assert_eq!(
        (doc.sheets()[0].rows, doc.sheets()[0].complete),
        (1000, true)
    );
    assert_eq!(texts(&*doc, 0, 999..1000)[0][1], "999.5");
    for len in (0..file.len()).step_by(97) {
        _ = load(file[..len].to_vec(), "a.xlsb", &cancel);
    }
}

/// A file of a few hundred bytes can ask for a grid of gigabytes.
#[test]
fn a_document_has_one_budget() {
    let cancel = Cancel::new();
    let long = "x".repeat(LONGEST);
    let sheet = |name: usize| {
        format!(
            r#"<table:table table:name="{name}"><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="16384"><text:p>{long}</text:p></table:table-cell></table:table-row></table:table>"#
        )
    };
    let sheets: String = (0..200).map(sheet).collect();
    let content = format!(
        r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:spreadsheet>{sheets}</office:spreadsheet></office:body></office:document-content>"#
    );
    let doc = load(
        pack(&[("content.xml", content.as_bytes())]),
        "a.ods",
        &cancel,
    )
    .unwrap();
    let sheets = doc.sheets();
    assert_eq!(sheets.len(), 200);
    assert!(sheets.iter().all(|sheet| sheet.capped && sheet.complete));
    assert!(sheets[0].rows > 40 && sheets[1].rows > 20 && sheets[199].rows == 0);
    assert_eq!(texts(&*doc, 0, 40..41)[0].len(), COLUMNS);
    assert!(doc.byte_len() <= MOST_BYTES, "{}", doc.byte_len());

    // Whole rows fit or are left out.
    let filler = |left: usize| {
        let doc = SheetDoc::new(
            vec!["a".into()],
            Region::new(&*bex_platform::Services::new().format),
            None,
            0,
        );
        let mut filler = Filler::new(&doc, 0, u64::MAX);
        filler.left = left;
        for row in 0..10 {
            for column in 0..3 {
                if !filler.cell(row, column, "12345678", true) {
                    break;
                }
            }
        }
        filler.finish();
        let sheet = doc.sheets()[0].clone();
        (sheet.rows, sheet.columns, sheet.capped)
    };
    assert_eq!(filler(10_000), (10, 3, false));
    // Three cells of 8 bytes and four numbers: 40 bytes a row.
    assert_eq!(filler(100), (2, 3, true));
    assert_eq!(filler(35), (0, 0, true));
}

#[test]
fn cancelling_the_first_read() {
    /// Cancels the request when somebody reads from it, a number of reads later.
    struct Trap {
        bytes: MemSource,
        reads: AtomicUsize,
        cancel: Mutex<Cancel>,
    }
    impl ByteSource for Trap {
        fn len(&self) -> u64 {
            self.bytes.len()
        }
        fn local_path(&self) -> Option<&std::path::Path> {
            None
        }
        fn read_at(&self, at: u64, buf: &mut [u8], cancel: &Cancel) -> std::io::Result<usize> {
            if self.reads.fetch_sub(1, Relaxed) == 0 {
                self.cancel.lock().cancel();
            }
            // In small pieces, for more places at which to be interrupted.
            let most = buf.len().min(500);
            self.bytes.read_at(at, &mut buf[..most], cancel)
        }
        fn reach(&self) -> crate::api::Reach {
            crate::api::Reach::Local
        }
    }
    let file = xlsx(&[("a", "", &numbered(300)), ("b", "", &numbered(10))]);
    let mut cancelled = 0;
    for reads in 0..60 {
        let source = Arc::new(Trap {
            bytes: MemSource::new(file.clone()),
            reads: AtomicUsize::new(reads),
            cancel: Mutex::default(),
        });
        let doc = SheetDoc::new(
            vec!["a".into(), "b".into()],
            Region::new(&*bex_platform::Services::new().format),
            Some(Book::Closed(source.clone())),
            1000,
        );
        assert_eq!(doc.byte_len(), 0);
        let cancel = source.cancel.lock().clone();
        match doc.fetch(0, 0..300, &cancel) {
            Err(Fail::Cancelled) => cancelled += 1,
            other => other.unwrap(),
        }
        // The person comes back to it.
        doc.fetch(0, 0..300, &Cancel::new()).unwrap();
        assert_eq!(texts(&doc, 0, 299..300), [["300", "600"]], "after {reads}");
        assert!(doc.byte_len() > 1000, "the open book counts");
        let held = doc.byte_len();
        doc.fetch(1, 0..1, &Cancel::new()).unwrap();
        assert!(doc.byte_len() < held, "all was read and the book is closed");
    }
    assert!(cancelled > 5, "{cancelled}");

    // Without a book there is nothing to wait for.
    let region = Region::new(&*bex_platform::Services::new().format);
    let doc = SheetDoc::new(vec!["a".into()], region, None, 0);
    assert!(doc.fetch(0, 0..1, &Cancel::new()).is_err());
}

#[test]
fn the_numbers_of_the_rows_have_room_from_the_start() {
    let rows = numbered(3000);
    let sized = |of: &str| format!(r#"<dimension ref="{of}"/>"#);
    let right = sized("A1:B3000");
    let one = sized("A1");
    let few = sized("A1:B90");
    let all = sized("A1:XFD1048576");
    let file = xlsx(&[
        ("right", &right, &rows),
        ("nothing", "", &rows),
        ("one", &one, &rows),
        ("few", &few, &rows),
        ("all", &all, &rows),
        ("more", &all, &numbered(100_010)),
    ]);
    let doc = load(file, "a.xlsx", &Cancel::new()).unwrap();
    let cancel = Cancel::new();
    for (sheet, stated) in [
        (0, Some(3000)),
        // Not known, or a lie: the size says about how many there are.
        (1, None),
        (2, None),
        (3, None),
        (4, None),
        (5, Some(100_000)),
    ] {
        doc.fetch(sheet, 0..1, &cancel).unwrap();
        let known = &doc.sheets()[sheet];
        assert_eq!((known.rows, known.complete), (256, false));
        match stated {
            Some(stated) => assert_eq!(known.highest, stated, "{sheet}"),
            None => assert!((3000..3300).contains(&known.highest), "{}", known.highest),
        }
        doc.read_to_end(sheet, &cancel, &mut || {}).unwrap();
        assert_eq!(doc.sheets()[sheet].highest, known.highest, "{sheet}");
    }
}

#[test]
fn the_end_is_read_after_a_rest_or_for_who_scrolls() {
    let file = xlsx(&[("a", "", &numbered(3000)), ("b", "", &numbered(3000))]);
    let end = |doc: &dyn TableDoc, sheet: usize, cancel: &Cancel| {
        let start = Instant::now();
        let result = doc.read_to_end(sheet, cancel, &mut || {});
        (result, start.elapsed())
    };
    let doc = load(file.clone(), "a.xlsx", &Cancel::new()).unwrap();
    // The first rows are on the screen, and the selection moves on.
    assert!(doc.rows(0, 0..40).is_some());
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            cancel.cancel();
        });
        let (result, took) = end(&*doc, 0, &cancel);
        assert!(matches!(result, Err(Fail::Cancelled)) && took < REST);
    });
    assert_eq!(doc.sheets()[0].rows, 256, "nothing was read for it");
    // It stays.
    let (result, took) = end(&*doc, 0, &Cancel::new());
    assert!(result.is_ok() && took >= REST && doc.sheets()[0].complete);

    // Somebody scrolls while it rests.
    let doc = load(file.clone(), "a.xlsx", &Cancel::new()).unwrap();
    assert!(doc.widths(0, 0..40).is_some());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            doc.rows(0, 3..43);
        });
        let (result, took) = end(&*doc, 0, &Cancel::new());
        assert!(result.is_ok() && took < REST, "{took:?}");
    });
    // Whoever turns to another sheet has seen the first.
    let doc = load(file, "a.xlsx", &Cancel::new()).unwrap();
    doc.rows(1, 0..0);
    assert!(end(&*doc, 1, &Cancel::new()).1 < REST);
}

#[test]
fn a_small_workbook_is_read_once() {
    let file = xlsx(&[("a", "", &numbered(60)), ("b", "", &numbered(300))]);
    let len = file.len();
    let reads = |source: &Counting| source.reads.load(Relaxed);
    let share = Counting::new(file.clone(), crate::api::Reach::Share);
    let doc = load_from(share.clone(), "a.xlsx", &Cancel::new()).unwrap();
    assert_eq!(reads(&share), 1);
    let before = doc.byte_len();
    assert!(before > len, "what is kept of the file counts");
    doc.fetch(1, 0..300, &Cancel::new()).unwrap();
    assert_eq!(reads(&share), 1);
    // Everything has been read: the file is let go.
    assert!(doc.byte_len() < before);
    // A server that asks for each request is asked for no more than before.
    let far = Counting::new(file, crate::api::Reach::Remote);
    load_from(far.clone(), "a.xlsx", &Cancel::new()).unwrap();
    assert!(reads(&far) > 5);
}

/// The numbers for which the column has room, one after another: before the first row, with the first ones, and while the
/// others are read.
fn room(file: Vec<u8>) -> Vec<u64> {
    let doc = load(file, "a.xlsx", &Cancel::new()).unwrap();
    let mut all = vec![doc.sheets()[0].highest];
    let mut seen = Vec::new();
    doc.read_to_end(0, &Cancel::new(), &mut || {
        seen.push(doc.sheets()[0].highest)
    })
    .unwrap();
    all.extend(seen);
    all.push(doc.sheets()[0].highest);
    all.dedup();
    all
}

#[test]
fn the_numbers_of_the_rows_never_get_less_room() {
    let digits = |rows: &u64| rows.ilog10() + 1;
    let many = numbered(60_000);
    for stated in ["", "A1", "A1:B1000", "A1:B1048576", "A1:B60000"] {
        let size = format!(r#"<dimension ref="{stated}"/>"#);
        let size = if stated.is_empty() { "" } else { &size };
        let mut all: Vec<_> = room(xlsx(&[("a", size, &many)]))
            .iter()
            .map(digits)
            .collect();
        all.dedup();
        assert_eq!(all, [5], "{stated}");
    }
    // Rows that are much longer at the top than below: it grows once, at the end.
    let long = "x".repeat(8000);
    let top: String = (1..=10)
        .map(|i| format!(r#"<row r="{i}"><c r="A{i}" t="str"><v>{long}</v></c></row>"#))
        .collect();
    let below = numbered(30_000);
    let from = below.find(r#"<row r="11">"#).unwrap();
    let all = room(xlsx(&[("a", "", &(top + &below[from..]))]));
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0] >= 256 && all[1] == 30_000);
}

#[test]
fn what_the_start_of_a_sheet_says() {
    let of = |xml: &str| {
        let file = pack(&[("a.xml", xml.as_bytes())]);
        let source = Arc::new(MemSource::new(file));
        let cancel = Cancel::new();
        let mut package = Package::open(source, &cancel).unwrap();
        let all = beginning(&mut package, "a.xml", &cancel).unwrap();
        (all.expected(package.size("a.xml")), all.right_to_left)
    };
    // Without numbers, with a prefix, and with a gap before the first row.
    let plain = |rows: usize| "<x:row><x:c><x:v>12</x:v></x:c></x:row>".repeat(rows);
    let (rows, _) = of(&format!("<x:worksheet><x:sheetData>{}", plain(50_000)));
    assert!((49_900..50_100).contains(&rows), "{rows}");
    let gap = r#"<row r="70000"/><row r="70001"/><row r="70002"/>"#;
    let (rows, _) = of(&format!("<worksheet><sheetData>{gap}"));
    assert!((70_002..70_004).contains(&rows), "{rows}");
    // One row that is longer than what is looked at.
    let wide = format!(
        "<worksheet><sheetData><row r=\"1\">{}",
        "<c/>".repeat(50_000)
    );
    assert!(of(&wide).0 < 5);
    // What is stated has to be about right.
    for (stated, wanted) in [
        ("A1:C1900", 1900),
        ("C1900", 1900),
        ("A1:C200", 2000),
        ("A1:C0", 2000),
        ("?", 2000),
    ] {
        let rows = "<row><c><v>1</v></c></row>".repeat(2000);
        let (rows, _) = of(&format!(
            r#"<worksheet><dimension ref="{stated}"/><sheetData>{rows}"#
        ));
        assert!((wanted..wanted + 3).contains(&rows), "{stated}: {rows}");
    }
    let mirrored = r#"<worksheet><dimension ref="A1:B9"/><sheetViews><sheetView rightToLeft="1"/></sheetViews><sheetData/>"#;
    assert_eq!(of(mirrored), (0, true));
    for odd in [
        "",
        "<",
        "<worksheet>",
        "<row r=\"0\"/><row r=\"-1\"/><row r=\"99999999999999999999\"/>",
    ] {
        assert!(of(odd).0 < 10, "{odd}");
    }
    let far = |number: u64| of(&format!("<row r=\"{number}\"/>")).0;
    assert_eq!((far(1 << 20), far(u64::MAX)), (MOST_ROWS, 1));
}
