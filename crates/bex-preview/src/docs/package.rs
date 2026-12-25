//! The zip container that Office documents are kept in.

use std::{
    collections::HashMap,
    io::{BufReader, Read},
    sync::Arc,
};

use memchr::memmem;
use zip::{ZipArchive, result::ZipError};

use super::{
    file::{self, File},
    xml::{Node, Xml, io_fail},
};
use crate::api::{ByteSource, Cancel, Fail};

/// Unpacked size at which a part is a trap and not a document.
const LARGEST_PART: u64 = 512 << 20;
/// The same for the small parts beside the main one, which are kept in memory, as they are or as what is in them.
const LARGEST_SMALL_PART: u64 = 64 << 20;

pub struct Package {
    zip: ZipArchive<File>,
    /// Lower-case name to index. Part names compare without case, and some writers mix it.
    parts: HashMap<String, usize>,
    cancel: Cancel,
}

/// Where a part points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    /// The last word of its type: `image`, `hyperlink`, `styles`.
    pub kind: String,
    /// The name of a part, or an address if it is `external`.
    pub target: String,
    pub external: bool,
}

pub type Relations = HashMap<String, Relation>;

impl Package {
    pub fn open(source: Arc<dyn ByteSource>, cancel: &Cancel) -> Result<Self, Fail> {
        if let Some(fail) = old_container(&*source, cancel)? {
            return Err(fail);
        }
        let (file, _) = file::open(source, cancel);
        let zip = ZipArchive::new(file).map_err(zip_fail)?;
        let parts = zip
            .file_names()
            .enumerate()
            .filter_map(|(i, name)| Some((name.ok()?.replace('\\', "/").to_lowercase(), i)))
            .collect();
        Ok(Self {
            zip,
            parts,
            cancel: cancel.clone(),
        })
    }

    pub fn has(&self, name: &str) -> bool {
        self.parts.contains_key(&name.to_lowercase())
    }

    /// The unpacked size of a part, as the container says. 0 if there is none.
    pub fn size(&self, name: &str) -> u64 {
        let Some(&index) = self.parts.get(&name.to_lowercase()) else {
            return 0;
        };
        // From the directory: nothing is read for it.
        self.zip.by_index_data(index).map_or(0, |part| part.size())
    }

    /// What a part takes in the file, as the container says. 0 if there is none.
    pub fn packed_size(&self, name: &str) -> u64 {
        let index = self.parts.get(&name.to_lowercase());
        let part = index.and_then(|index| self.zip.by_index_data(*index).ok());
        part.map_or(0, |part| part.compressed_size())
    }

    /// A part, as a reader that ends at `most` bytes. `None` if there is no such part.
    fn part(&mut self, name: &str, most: u64) -> Result<Option<impl Read>, Fail> {
        let Some(&index) = self.parts.get(&name.to_lowercase()) else {
            return Ok(None);
        };
        let part = self.zip.by_index(index).map_err(zip_fail)?;
        if part.size() > most {
            return Err(Fail::Blocked("limit"));
        }
        // The size in the container may be a lie.
        Ok(Some(part.take(most)))
    }

    /// The part with the content, to read as XML. Whoever reads it has a limit of its own for what it keeps.
    pub fn main_xml(&mut self, name: &str) -> Result<Option<Xml<BufReader<impl Read>>>, Fail> {
        self.xml_up_to(name, LARGEST_PART)
    }

    /// A smaller part to read as XML.
    pub fn xml(&mut self, name: &str) -> Result<Option<Xml<BufReader<impl Read>>>, Fail> {
        self.xml_up_to(name, LARGEST_SMALL_PART)
    }

    fn xml_up_to(
        &mut self,
        name: &str,
        most: u64,
    ) -> Result<Option<Xml<BufReader<impl Read>>>, Fail> {
        let cancel = self.cancel.clone();
        let part = self.part(name, most)?;
        Ok(part.map(|part| Xml::new(BufReader::with_capacity(32 << 10, part), &cancel)))
    }

    pub fn bytes(&mut self, name: &str) -> Result<Option<Vec<u8>>, Fail> {
        let Some(mut part) = self.part(name, LARGEST_SMALL_PART)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        part.read_to_end(&mut bytes).map_err(|e| io_fail(&e))?;
        Ok(Some(bytes))
    }

    /// The first `most` bytes of a part. None if there is no such part.
    pub fn beginning(&mut self, name: &str, most: u64) -> Result<Vec<u8>, Fail> {
        let mut bytes = Vec::new();
        if let Some(part) = self.part(name, LARGEST_PART)? {
            let read = part.take(most).read_to_end(&mut bytes);
            read.map_err(|e| io_fail(&e))?;
        }
        Ok(bytes)
    }

    /// What a part refers to, by id. Empty if it refers to nothing.
    pub fn relations(&mut self, part: &str) -> Result<Relations, Fail> {
        let (folder, file) = part.rsplit_once('/').unwrap_or(("", part));
        let folder = folder.to_string();
        let mut all = Relations::new();
        let name = format!("{folder}/_rels/{file}.rels");
        let Some(mut xml) = self.xml(name.trim_start_matches('/'))? else {
            return Ok(all);
        };
        loop {
            match xml.next()? {
                Node::Start if xml.name() == "Relationship" => {
                    let (Some(id), Some(target)) = (xml.attr("Id"), xml.attr("Target")) else {
                        continue;
                    };
                    let external = xml.attr("TargetMode") == Some("External");
                    let kind = xml.attr("Type").and_then(|kind| kind.rsplit('/').next());
                    let relation = Relation {
                        kind: kind.unwrap_or_default().into(),
                        target: if external {
                            target.into()
                        } else {
                            resolve(&folder, target)
                        },
                        external,
                    };
                    all.insert(id.into(), relation);
                }
                Node::Eof => return Ok(all),
                _ => {}
            }
        }
    }

    /// The main part: `word/document.xml` in most files, but not in all.
    pub fn main_part(&mut self, usual: &str) -> Result<String, Fail> {
        if self.has(usual) {
            return Ok(usual.into());
        }
        let named = self
            .relations("")?
            .into_values()
            .find(|relation| relation.kind == "officeDocument" && !relation.external);
        named
            .map(|relation| relation.target)
            .filter(|name| self.has(name))
            .ok_or(Fail::Damaged)
    }
}

/// The name of a part that is given from inside a folder.
fn resolve(folder: &str, target: &str) -> String {
    let (folder, target) = match target.strip_prefix('/') {
        Some(target) => ("", target),
        None => (folder, target),
    };
    let mut path: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => _ = path.pop(),
            part => path.push(part),
        }
    }
    path.join("/")
}

pub fn zip_fail(error: ZipError) -> Fail {
    match error {
        ZipError::Io(error) => io_fail(&error),
        ZipError::InvalidPassword | ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => {
            Fail::Encrypted
        }
        _ => Fail::Damaged,
    }
}

/// Office keeps documents with a password in the container of its old formats. So `.docx` in there is either a
/// protected document or an old one under a new name.
pub fn old_container(source: &dyn ByteSource, cancel: &Cancel) -> Result<Option<Fail>, Fail> {
    const NEAR: usize = 1 << 20;
    let head = source.read_up_to(0, 512, cancel)?;
    if head.is_empty() {
        return Err(Fail::Damaged);
    }
    if !head.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        return Ok(None);
    }
    let name: Vec<u8> = "EncryptedPackage"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    // The list of its streams is one of the last things written, or else one of the first.
    for start in [source.len().saturating_sub(NEAR as u64), 0] {
        let bytes = source.read_up_to(start, NEAR, cancel)?;
        if memmem::find(&bytes, &name).is_some() {
            return Ok(Some(Fail::Encrypted));
        }
    }
    Ok(Some(Fail::Unsupported))
}

#[cfg(test)]
pub mod tests {
    use std::io::{Cursor, Write};

    use zip::{ZipWriter, write::SimpleFileOptions};

    use super::*;
    use crate::source::MemSource;

    /// A container with these parts.
    pub fn pack(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in parts {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    pub fn source(bytes: Vec<u8>) -> Arc<dyn ByteSource> {
        Arc::new(MemSource::new(bytes))
    }

    #[test]
    fn parts_and_relations() {
        let rels = br#"<Relationships xmlns="x">
            <Relationship Id="rId1" Type="http://x/relationships/image" Target="media/a.png"/>
            <Relationship Id="rId2" Type="http://x/relationships/hyperlink" Target="https://x.y/?a=1&amp;b=2" TargetMode="External"/>
            <Relationship Id="rId3" Type="http://x/relationships/styles" Target="/Word/../styles.xml"/></Relationships>"#;
        let zip = pack(&[
            ("Word/document.xml", b"<a/>"),
            ("word/_rels/document.xml.rels", rels),
        ]);
        let mut package = Package::open(source(zip), &Cancel::new()).unwrap();
        assert_eq!(
            package.main_part("word/document.xml").unwrap(),
            "word/document.xml"
        );
        let relations = package.relations("word/document.xml").unwrap();
        let get = |id: &str| (relations[id].kind.as_str(), relations[id].target.as_str());
        assert_eq!(get("rId1"), ("image", "word/media/a.png"));
        assert_eq!(get("rId2"), ("hyperlink", "https://x.y/?a=1&b=2"));
        assert_eq!(get("rId3"), ("styles", "styles.xml"));
        assert!(package.relations("other.xml").unwrap().is_empty());
        assert!(package.bytes("word/none").unwrap().is_none());
        assert_eq!(
            package.bytes("WORD/document.xml").unwrap().unwrap(),
            b"<a/>"
        );
        assert_eq!(package.size("word/document.xml"), 4);
        assert!(package.packed_size("word/document.xml") > 0);
        assert_eq!((package.size("no"), package.packed_size("no")), (0, 0));
    }

    #[test]
    fn other_containers() {
        let open = |bytes: Vec<u8>| Package::open(source(bytes), &Cancel::new()).err();
        assert!(matches!(open(vec![]), Some(Fail::Damaged)));
        assert!(matches!(
            open(b"PK\x03\x04 cut".to_vec()),
            Some(Fail::Damaged)
        ));
        let mut old = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1".to_vec();
        old.resize(2000, 0);
        assert!(matches!(open(old.clone()), Some(Fail::Unsupported)));
        old.extend("EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes));
        assert!(matches!(open(old), Some(Fail::Encrypted)));
    }
}
