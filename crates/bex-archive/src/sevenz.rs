//! 7z archives. Files are packed together in blocks, and a block can only be unpacked from its start.

use std::{
    borrow::Cow,
    io::{self, Read},
    sync::Arc,
};

use bex_core::{
    entry::Time,
    error::{Error, Result},
};
use bex_platform::Secret;
use sevenz_rust2::{Archive, BlockDecoder, Password};

use crate::{
    contents::Contents,
    error::{damaged, from_decoder, into_io, unknown_method, wrong_password},
    format::DECODER_MEMORY,
    names::Separators,
    source::{Section, Source, Window},
    tree::{Added, Item, Stamp, Tree, What},
    zip::{ENCRYPTED, dos_attrs, unix_kind},
};

/// [`Item::record`] of a file without data, which is in no block.
pub(crate) const NO_BLOCK: u64 = u64::MAX;
/// In [`Item::flags`]: the archive has no checksum for this file.
pub(crate) const NO_CRC: u16 = 2;

/// Reads blocks. For files, [`Item::at`] is the number in the archive and [`Item::record`] the block.
pub(crate) struct Blocks {
    archive: Archive,
    /// The item of each file. `NONE` for folders and what isn't in the tree.
    items: Vec<u32>,
}

const NONE: u32 = u32::MAX;

fn password_of(secret: Option<&Secret>) -> Password {
    Password::from(secret.map_or("", |secret| secret.reveal()))
}

/// Reads the list of files. Kind `Auth` if even that is encrypted and the password is missing or wrong.
pub(crate) fn read(
    source: &Arc<dyn Source>,
    password: Option<&Secret>,
) -> Result<(Contents, Blocks)> {
    let mut reader = Window::new(Section::all(source.clone()));
    let limit = (DECODER_MEMORY / 1024) as usize;
    let archive = match Archive::read_with_memory_limit(&mut reader, &Password::empty(), limit) {
        Err(sevenz_rust2::Error::PasswordRequired) => {
            if password.is_none() {
                return Err(wrong_password());
            }
            Archive::read_with_memory_limit(&mut reader, &password_of(password), limit)
                .map_err(convert)
                .map_err(|e| {
                    if crate::is_damaged(&e) {
                        wrong_password()
                    } else {
                        e
                    }
                })
        }
        other => other.map_err(convert),
    };
    let mut archive = archive?;

    let mut contents = Contents::new(Tree::new(Separators::Both));
    let mut items = vec![NONE; archive.files.len()];
    for (i, file) in archive.files.iter_mut().enumerate() {
        if file.is_anti_item {
            continue; // "delete this", in an archive of changes
        }
        let encrypted = archive_encrypted(&archive.blocks, archive.stream_map.file_block_index[i]);
        contents.encrypted |= encrypted;
        let (attrs, what) = match file.windows_attributes {
            _ if !file.has_windows_attributes => Default::default(),
            // p7zip and 7-Zip for Linux keep the Unix mode in the upper half, and say so.
            bits if bits & 0x8000 != 0 => (dos_attrs(bits), unix_kind(bits >> 16).0),
            bits if bits & 0x400 != 0 => (dos_attrs(bits), What::Link), // a reparse point
            bits => (dos_attrs(bits), What::File),
        };
        let stamp = if file.has_last_modified_date {
            Stamp::Exact(Time::from_filetime(
                u64::from(file.last_modified_date) as i64
            ))
        } else {
            Stamp::Unknown
        };
        let item = Item {
            what,
            attrs,
            stamp,
            size: if file.has_stream { file.size } else { 0 },
            packed: file.compressed_size,
            at: i as u64,
            record: match archive.stream_map.file_block_index[i] {
                Some(block) if file.has_stream => block as u64,
                _ => NO_BLOCK,
            },
            crc: file.crc as u32,
            flags: if encrypted { ENCRYPTED } else { 0 } | if file.has_crc { 0 } else { NO_CRC },
            ..Item::default()
        };
        if let Some(Added::Item(id)) = contents.add(&file.name, file.is_directory, item) {
            items[i] = id;
        }
        // Checked by us. The crate gives up on the whole block when one file in it is damaged.
        file.has_crc = false;
    }
    contents.tree.finish();
    Ok((contents, Blocks { archive, items }))
}

fn archive_encrypted(blocks: &[sevenz_rust2::Block], block: Option<usize>) -> bool {
    block
        .and_then(|block| blocks.get(block))
        .is_some_and(|block| {
            let aes = sevenz_rust2::EncoderMethod::ID_AES256_SHA256;
            block.coders.iter().any(|c| c.encoder_method_id() == aes)
        })
}

impl Blocks {
    pub fn count(&self) -> usize {
        self.archive.blocks.len()
    }

    /// What unpacking a block keeps in memory.
    pub fn memory(&self, block: usize) -> u64 {
        let coders = &self.archive.blocks[block].coders;
        coders
            .iter()
            .map(
                |coder| match (coder.encoder_method_id(), coder.properties()) {
                    // LZMA and PPMd: the size as a number after one byte.
                    ([3, 1, 1] | [3, 4, 1], [_, a, b, c, d, ..]) => {
                        u32::from_le_bytes([*a, *b, *c, *d]).into()
                    }
                    // LZMA2: 2 or 3 times a power of two.
                    ([0x21], [p, ..]) if *p < 40 => (2 | u64::from(p & 1)) << (p / 2 + 11),
                    ([0x21], _) => 4 << 30,
                    _ => 1 << 20,
                },
            )
            .sum()
    }

    /// Unpacks a block from its start and calls `f` with each file in it, by its number in the tree. It stops when `f`
    /// returns `false` or an error. What `f` leaves unread is skipped. Checksums are up to `f`.
    pub fn each(
        &self,
        block: usize,
        source: &Arc<dyn Source>,
        password: Option<&Secret>,
        threads: usize,
        f: &mut dyn FnMut(u32, &mut dyn Read) -> Result<bool>,
    ) -> Result<()> {
        let password = password_of(password);
        let mut section = Window::new(Section::all(source.clone()));
        // The files of a block are neighbours, and `each` gets all of them.
        let mut number = self.archive.stream_map.block_first_file_index[block];
        BlockDecoder::new(
            threads as u32,
            block,
            &self.archive,
            &password,
            &mut section,
        )
        .for_each_entries(&mut |_, reader| {
            let id = self.items[number];
            number += 1;
            if id == NONE {
                return Ok(true);
            }
            f(id, reader).map_err(ours)
        })
        .map_err(convert)?;
        Ok(())
    }
}

/// Our error through the crate. With a text, because the crate takes one without for a wrong password.
fn ours(e: Error) -> sevenz_rust2::Error {
    sevenz_rust2::Error::Io(into_io(e), Cow::Borrowed("bex"))
}

fn convert(e: sevenz_rust2::Error) -> Error {
    use sevenz_rust2::Error as E;
    match e {
        E::Io(e, _) | E::FileOpen(e, _) | E::MaybeBadPassword(e) => from_decoder(io_cause(e)),
        E::PasswordRequired => wrong_password(),
        E::UnsupportedCompressionMethod(method) => unknown_method(method),
        E::Unsupported(what) => unknown_method(what),
        E::ExternalUnsupported => unknown_method("external headers"),
        E::UnsupportedVersion { major, minor } => unknown_method(format!("7z {major}.{minor}")),
        E::MaxMemLimited { actaul_kb, .. } => {
            unknown_method(format!("it needs {} MB of memory", actaul_kb / 1024))
        }
        e => damaged(e.to_string()),
    }
}

/// The crate puts its own errors into `io::Error`, and those can hold ours.
fn io_cause(e: io::Error) -> io::Error {
    match e.downcast::<sevenz_rust2::Error>() {
        Ok(inner) => into_io(convert(inner)),
        Err(e) => e,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader, encoder_options::*};
    use std::io::Cursor;

    /// Packs files, all in one block if `solid`.
    pub fn pack(files: &[(&str, &[u8])], solid: bool, password: Option<&str>) -> Vec<u8> {
        pack_with(files, solid, password, false)
    }

    /// The same, with the names behind the password as well if `hide_names`.
    pub fn pack_with(
        files: &[(&str, &[u8])],
        solid: bool,
        password: Option<&str>,
        hide_names: bool,
    ) -> Vec<u8> {
        let mut writer = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        // The default level takes seconds for a few megabytes.
        let mut methods = vec![Lzma2Options::from_level(1).into()];
        if let Some(password) = password {
            methods.insert(0, AesEncoderOptions::new(Password::from(password)).into());
            writer.set_encrypt_header(hide_names);
        }
        writer.set_content_methods(methods);
        let entry = |name: &str| {
            let mut entry = ArchiveEntry::new_file(name);
            entry.is_directory = name.ends_with('/');
            entry.has_stream = !entry.is_directory;
            entry
        };
        if solid {
            let entries = files.iter().map(|(name, _)| entry(name)).collect();
            let readers = files
                .iter()
                .map(|(_, data)| SourceReader::from(*data))
                .collect();
            writer.push_archive_entries(entries, readers).unwrap();
        } else {
            for (name, data) in files {
                let entry = entry(name);
                let data = entry.has_stream.then_some(*data);
                writer.push_archive_entry(entry, data).unwrap();
            }
        }
        writer.finish().unwrap().into_inner()
    }
}
