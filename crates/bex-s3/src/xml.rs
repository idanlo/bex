//! Reading and writing S3's XML.

use percent_encoding::percent_decode_str;
use quick_xml::{Reader, events::Event};

/// Calls `found` with the path and the text of each element, when it ends. Namespaces are ignored on purpose: servers
/// disagree about them. `Err` with the reason if it isn't XML.
pub(crate) fn elements(xml: &str, mut found: impl FnMut(&[&str], String)) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    let mut open: Vec<String> = Vec::new();
    let mut text = String::new();
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                open.push(e.local_name().as_ref().to_string());
                text.clear();
            }
            Event::Empty(e) => {
                open.push(e.local_name().as_ref().to_string());
                found(
                    &open.iter().map(String::as_str).collect::<Vec<_>>(),
                    String::new(),
                );
                open.pop();
                text.clear();
            }
            Event::Text(t) => text += &t.xml10_content(),
            Event::CData(t) => text += &t.xml10_content(),
            Event::GeneralRef(name) => {
                let reference = format!("&{};", &*name);
                text += &quick_xml::escape::unescape(&reference).map_err(|e| e.to_string())?;
            }
            Event::End(_) => {
                let path: Vec<&str> = open.iter().map(String::as_str).collect();
                found(&path, std::mem::take(&mut text));
                open.pop();
            }
            Event::Eof if open.is_empty() => return Ok(()),
            Event::Eof => return Err("the answer ends in the middle".into()),
            _ => {}
        }
    }
}

/// Text for the inside of an element. Characters XML can't hold are written as references, which S3 understands.
pub(crate) fn escape(text: &str) -> String {
    let escaped = quick_xml::escape::escape(text);
    let mut out = String::with_capacity(escaped.len());
    for c in escaped.chars() {
        if c < ' ' {
            out += &format!("&#x{:X};", c as u32);
        } else {
            out.push(c);
        }
    }
    out
}

/// One object of a listing.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Object {
    pub key: String,
    pub size: u64,
    pub modified: String,
    pub etag: String,
    pub storage_class: String,
}

/// Up to 1,000 results of a listing.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Page {
    pub objects: Vec<Object>,
    /// "Folders", with everything up to the slash at the end.
    pub prefixes: Vec<String>,
    /// Gets the next page.
    pub next: Option<String>,
}

pub(crate) fn parse_page(xml: &str) -> Result<Page, String> {
    let (mut page, mut object) = (Page::default(), Object::default());
    let (mut truncated, mut token, mut encoded) = (false, None, false);
    elements(xml, |path, text| match path {
        [_, "EncodingType"] => encoded = text == "url",
        [_, "IsTruncated"] => truncated = text == "true",
        [_, "NextContinuationToken"] => token = Some(text),
        [_, "CommonPrefixes", "Prefix"] => page.prefixes.push(text),
        [_, "Contents", "Key"] => object.key = text,
        [_, "Contents", "Size"] => object.size = text.parse().unwrap_or(0),
        [_, "Contents", "LastModified"] => object.modified = text,
        [_, "Contents", "ETag"] => object.etag = text,
        [_, "Contents", "StorageClass"] => object.storage_class = text,
        [_, "Contents"] => page.objects.push(std::mem::take(&mut object)),
        _ => {}
    })?;
    if encoded {
        // `EncodingType` can come after the keys, so this is done at the end.
        page.objects.iter_mut().for_each(|o| decode(&mut o.key));
        page.prefixes.iter_mut().for_each(decode);
    }
    if truncated {
        let token = token.filter(|token| !token.is_empty());
        page.next = Some(token.ok_or("there is more, but no way to get it")?);
    }
    Ok(page)
}

fn decode(text: &mut String) {
    if text.contains(['%', '+']) {
        *text = percent_decode_str(&text.replace('+', " "))
            .decode_utf8_lossy()
            .into_owned();
    }
}

/// Names and creation times. Anything but a list of buckets is an error: an address with a bucket in it answers with
/// the objects of that, which would look like a server without buckets.
pub(crate) fn parse_buckets(xml: &str) -> Result<Vec<(String, String)>, String> {
    let (mut buckets, mut name, mut created) = (Vec::new(), String::new(), String::new());
    let mut top = String::new();
    elements(xml, |path, text| match path {
        [root] => top = (*root).to_owned(),
        [.., "Bucket", "Name"] => name = text,
        [.., "Bucket", "CreationDate"] => created = text,
        [.., "Bucket"] => buckets.push((std::mem::take(&mut name), std::mem::take(&mut created))),
        _ => {}
    })?;
    if top == "ListAllMyBucketsResult" {
        Ok(buckets)
    } else {
        Err(format!("{top} instead of a list of buckets"))
    }
}

/// An upload in parts that was neither finished nor aborted.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OpenUpload {
    pub key: String,
    pub id: String,
    pub started: String,
}

/// The uploads, and the key and id to go on after.
#[allow(clippy::type_complexity)]
pub(crate) fn parse_uploads(
    xml: &str,
) -> Result<(Vec<OpenUpload>, Option<(String, String)>), String> {
    let (mut uploads, mut upload) = (Vec::new(), OpenUpload::default());
    let (mut truncated, mut key, mut id, mut encoded) =
        (false, String::new(), String::new(), false);
    elements(xml, |path, text| match path {
        [_, "EncodingType"] => encoded = text == "url",
        [_, "IsTruncated"] => truncated = text == "true",
        [_, "NextKeyMarker"] => key = text,
        [_, "NextUploadIdMarker"] => id = text,
        [_, "Upload", "Key"] => upload.key = text,
        [_, "Upload", "UploadId"] => upload.id = text,
        [_, "Upload", "Initiated"] => upload.started = text,
        [_, "Upload"] => uploads.push(std::mem::take(&mut upload)),
        _ => {}
    })?;
    if encoded {
        uploads.iter_mut().for_each(|u| decode(&mut u.key));
        decode(&mut key);
    }
    Ok((uploads, truncated.then_some((key, id))))
}

/// The text of the first element with this name, wherever it is.
pub(crate) fn find(xml: &str, name: &str) -> Result<Option<String>, String> {
    let mut found = None;
    elements(xml, |path, text| {
        if path.last() == Some(&name) && found.is_none() {
            found = Some(text);
        }
    })?;
    Ok(found)
}

/// Keys that a batch delete could not delete: key, code, message.
pub(crate) fn parse_delete_errors(xml: &str) -> Result<Vec<[String; 3]>, String> {
    let (mut failed, mut error) = (Vec::new(), <[String; 3]>::default());
    elements(xml, |path, text| match path {
        [_, "Error", "Key"] => error[0] = text,
        [_, "Error", "Code"] => error[1] = text,
        [_, "Error", "Message"] => error[2] = text,
        [_, "Error"] => failed.push(std::mem::take(&mut error)),
        _ => {}
    })?;
    Ok(failed)
}

/// Whether XML can hold a key. References to these characters aren't allowed either, and one of them makes the server
/// refuse the whole request.
pub(crate) fn can_hold(key: &str) -> bool {
    let good = |c: char| (' '..'\u{FFFE}').contains(&c) || c > '\u{FFFF}' || "\t\n\r".contains(c);
    key.chars().all(good)
}

pub(crate) fn delete_request(keys: &[&String]) -> String {
    let mut xml = String::from(
        "<Delete xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Quiet>true</Quiet>",
    );
    for key in keys {
        xml += &format!("<Object><Key>{}</Key></Object>", escape(key));
    }
    xml + "</Delete>"
}

pub(crate) fn complete_request(etags: &[String]) -> String {
    let mut xml =
        String::from("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">");
    for (at, etag) in etags.iter().enumerate() {
        xml += &format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            at + 1,
            escape(etag)
        );
    }
    xml + "</CompleteMultipartUpload>"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>b</Name><Prefix>x/</Prefix>
<Contents><Key>x/a+b%26c%2B.txt</Key><LastModified>2026-12-24T08:15:00.000Z</LastModified><ETag>&quot;e&quot;</ETag><Size>7</Size><StorageClass>GLACIER</StorageClass></Contents>
<Contents><Key>x/%D7%A9%D7%9C%D7%95%D7%9D</Key><Size>0</Size></Contents>
<CommonPrefixes><Prefix>x/d%20e/</Prefix></CommonPrefixes>
<IsTruncated>true</IsTruncated><NextContinuationToken>t&amp;1</NextContinuationToken><EncodingType>url</EncodingType></ListBucketResult>"#;
        let page = parse_page(xml).unwrap();
        let keys: Vec<_> = page.objects.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["x/a b&c+.txt", "x/שלום"]);
        assert_eq!(
            (page.objects[0].size, page.objects[0].storage_class.as_str()),
            (7, "GLACIER")
        );
        assert_eq!(page.objects[0].etag, "\"e\"");
        assert_eq!(page.prefixes, ["x/d e/"]);
        assert_eq!(page.next.as_deref(), Some("t&1"));
    }

    #[test]
    fn not_a_page() {
        assert!(parse_page("<a><b></a>").is_err());
        assert!(parse_page("<ListBucketResult><Contents>").is_err());
        assert!(parse_page("<r><IsTruncated>true</IsTruncated></r>").is_err());
        assert_eq!(parse_page("").unwrap(), Page::default());
    }

    #[test]
    fn buckets_uploads_and_failures() {
        let xml = "<ListAllMyBucketsResult><Owner><ID>o</ID></Owner><Buckets><Bucket><Name>a</Name><CreationDate>d</CreationDate></Bucket>\
                   <Bucket><Name>b</Name></Bucket></Buckets></ListAllMyBucketsResult>";
        assert_eq!(
            parse_buckets(xml).unwrap(),
            [("a".into(), "d".into()), ("b".into(), String::new())]
        );
        let none = "<ListAllMyBucketsResult xmlns=\"x\"><Buckets/></ListAllMyBucketsResult>";
        assert_eq!(parse_buckets(none).unwrap(), []);
        assert!(parse_buckets("<ListBucketResult><Name>b</Name></ListBucketResult>").is_err());
        assert!(parse_buckets("").is_err());
        let xml = "<R><Upload><Key>k</Key><UploadId>1</UploadId><Initiated>t</Initiated></Upload>\
                   <IsTruncated>false</IsTruncated></R>";
        let (uploads, next) = parse_uploads(xml).unwrap();
        assert_eq!(
            (uploads.len(), uploads[0].id.as_str(), next),
            (1, "1", None)
        );
        let xml = "<DeleteResult><Error><Key>k</Key><Code>AccessDenied</Code><Message>no</Message></Error></DeleteResult>";
        assert_eq!(
            parse_delete_errors(xml).unwrap(),
            [["k".to_string(), "AccessDenied".into(), "no".into()]]
        );
        assert_eq!(parse_delete_errors("<DeleteResult/>").unwrap().len(), 0);
    }

    #[test]
    fn what_xml_can_hold() {
        for good in ["", "a b/ש/🦀\t\r\n", "\u{7F}\u{85}"] {
            assert!(can_hold(good), "{good:?}");
        }
        for bad in ["a\u{1}", "\u{1F}", "\0", "x\u{FFFE}", "\u{FFFF}"] {
            assert!(!can_hold(bad), "{bad:?}");
        }
    }

    #[test]
    fn requests() {
        let xml = delete_request(&[&"a&<b".into(), &"c\r".into()]);
        assert!(
            xml.contains("<Key>a&amp;&lt;b</Key>") && xml.contains("<Key>c&#13;</Key>"),
            "{xml}"
        );
        assert!(
            complete_request(&["\"x\"".into()])
                .contains("<PartNumber>1</PartNumber><ETag>&quot;x&quot;</ETag>")
        );
    }
}
