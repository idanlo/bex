//! Which kind of archive a file is, and the decoders of the formats that pack a single stream.

use std::io::{self, BufRead, BufReader, Read};

use bex_core::{
    error::{Error, Result},
    name::NameRef,
};
use ruzstd::decoding::{
    BlockDecodingStrategy, FrameDecoder,
    errors::{FrameDecoderError, ReadFrameHeaderError},
};

use crate::{
    error::damaged,
    source::{Section, read_exact_at},
};

/// How a stream is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Codec {
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

/// What a file is, by its contents. The name only helps where they say nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Also programs that extract themselves, if a zip is inside.
    Zip,
    /// 7-Zip's own.
    SevenZ,
    /// A tar, mostly packed as a whole.
    Tar(Option<Codec>),
    /// One packed file, such as `data.json.gz`.
    Single(Codec),
}

const TAR_BLOCK: usize = 512;

/// Looks at the first bytes, and at the end for a zip. Reads little, except that a packed stream is unpacked far
/// enough to see whether a tar is inside.
pub(crate) fn detect(file: &Section, name: &str) -> Result<Format> {
    let source = file.source();
    let mut start = vec![0; TAR_BLOCK.min(source.len() as usize)];
    read_exact_at(&**source, 0, &mut start)?;
    let named = |extensions: &[&str]| {
        let name = name.as_bytes();
        extensions.iter().any(|ext| {
            name.len() > ext.len()
                && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext.as_bytes())
        })
    };

    let codec = match &start[..] {
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] | [b'P', b'K', 7, 8, ..] => {
            return Ok(Format::Zip);
        }
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, ..] => return Ok(Format::SevenZ),
        [0x1F, 0x8B, 8, ..] => Codec::Gzip,
        // Compressed data, or the end of an empty stream.
        [
            b'B',
            b'Z',
            b'h',
            b'1'..=b'9',
            0x31,
            0x41,
            0x59,
            0x26,
            0x53,
            0x59,
            ..,
        ]
        | [
            b'B',
            b'Z',
            b'h',
            b'1'..=b'9',
            0x17,
            0x72,
            0x45,
            0x38,
            0x50,
            0x90,
            ..,
        ] => Codec::Bzip2,
        [0xFD, b'7', b'z', b'X', b'Z', 0, ..] => Codec::Xz,
        [0x28, 0xB5, 0x2F, 0xFD, ..] | [0x50..=0x5F, 0x2A, 0x4D, 0x18, ..] => Codec::Zstd,
        [b'R', b'a', b'r', b'!', 0x1A, 7, ..] => return Err(Error::unsupported().with_text("RAR")),
        [b'M', b'S', b'C', b'F', 0, 0, 0, 0, ..] => {
            return Err(Error::unsupported().with_text("CAB"));
        }
        _ if is_tar_header(&start) => return Ok(Format::Tar(None)),
        _ if start.len() == TAR_BLOCK && start.iter().all(|b| *b == 0) && named(&[".tar"]) => {
            return Ok(Format::Tar(None)); // an empty one
        }
        _ if crate::zip::has_directory(&**source)? => return Ok(Format::Zip),
        _ => {
            const OURS: [&str; 14] = [
                ".zip", ".7z", ".tar", ".tgz", ".tbz2", ".txz", ".tzst", ".gz", ".bz2", ".xz",
                ".zst", ".jar", ".docx", ".xlsx",
            ];
            return Err(if named(&OURS) {
                damaged("the file does not start like an archive")
            } else {
                Error::unsupported()
            });
        }
    };

    let mut inside = Vec::new();
    let unpacked = decoder(codec, file.clone(), 1)
        .and_then(|d| Ok(d.take(TAR_BLOCK as u64).read_to_end(&mut inside)?));
    let tar_name = named(&[
        ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tzst",
    ]);
    // A tar whose beginning is damaged is better called that than extracted as one odd file.
    let tar = is_tar_header(&inside)
        || (tar_name && (unpacked.is_err() || inside.iter().all(|b| *b == 0)));
    Ok(if tar {
        Format::Tar(Some(codec))
    } else {
        Format::Single(codec)
    })
}

/// Tar has no signature that all of them carry, but a checksum.
fn is_tar_header(block: &[u8]) -> bool {
    let Ok(bytes) = <&[u8; TAR_BLOCK]>::try_from(block) else {
        return false;
    };
    if bytes[0] == 0 {
        return false;
    }
    let mut header = tar::Header::new_old();
    header.as_mut_bytes().copy_from_slice(bytes);
    let sum: u32 = bytes[..148]
        .iter()
        .chain(&[b' '; 8])
        .chain(&bytes[156..])
        .map(|b| u32::from(*b))
        .sum();
    header.cksum().is_ok_and(|stored| stored == sum)
}

/// The name of an archive without the extensions of its format: `logs` for `logs.tar.gz`, `data.json` for
/// `data.json.gz`. The name itself if nothing is left.
pub(crate) fn stem(name: &str, format: Format) -> &str {
    let without = |name: &'_ str| -> usize {
        let extension = NameRef::new(name).extension().len();
        name.len() - if extension == 0 { 0 } else { extension + 1 }
    };
    let mut stem = &name[..without(name)];
    if format == Format::Tar(None) || matches!(format, Format::Tar(Some(_))) {
        let inner = &stem[..without(stem)];
        if stem[inner.len()..].eq_ignore_ascii_case(".tar") {
            stem = inner;
        }
    }
    if stem.is_empty() { name } else { stem }
}

/// More than this for one decoder is refused. Honest archives stay far below, and a few bytes in a hostile one can
/// ask for four gigabytes.
pub(crate) const DECODER_MEMORY: u64 = 1 << 30;

/// Unpacks a whole file. Every codec allows several streams one after the other, and `pigz`, `pbzip2`, `xz` and
/// `zstd` all write such files.
pub(crate) fn decoder(codec: Codec, file: Section, threads: usize) -> Result<Box<dyn Read + Send>> {
    let buffered = |file| BufReader::with_capacity(256 * 1024, file);
    Ok(match codec {
        Codec::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(buffered(file))),
        Codec::Bzip2 => Box::new(bzip2::bufread::MultiBzDecoder::new(buffered(file))),
        Codec::Xz => {
            // `xz -T0` writes independent blocks. Each worker holds its block and dictionary in memory.
            if threads > 1
                && let Ok(parallel) =
                    lzma_rust2::XzReaderMt::new(buffered(file.clone()), true, threads.min(4) as u32)
                && parallel.block_count() > 1
                && file.len() / (parallel.block_count() as u64) < 64 << 20
            {
                return Ok(Box::new(parallel));
            }
            Box::new(lzma_rust2::XzReader::new_mem_limit(
                buffered(file),
                true,
                (DECODER_MEMORY / 1024) as u32,
            ))
        }
        Codec::Zstd => Box::new(ZstdFrames::new(buffered(file))),
    })
}

/// Reads all frames of a zstd stream, and skips the ones that hold no data. The crate reads a single frame.
pub(crate) struct ZstdFrames<R> {
    source: R,
    decoder: FrameDecoder,
    /// In the middle of a frame.
    inside: bool,
}

impl<R: BufRead> ZstdFrames<R> {
    pub fn new(source: R) -> Self {
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(DECODER_MEMORY / 2); // `zstd --long=29`
        Self {
            source,
            decoder,
            inside: false,
        }
    }
}

impl<R: BufRead> Read for ZstdFrames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.inside {
                if self.source.fill_buf()?.is_empty() {
                    return Ok(0);
                }
                match self.decoder.init(&mut self.source) {
                    Ok(()) => self.inside = true,
                    Err(FrameDecoderError::ReadFrameHeaderError(
                        ReadFrameHeaderError::SkipFrame { length, .. },
                    )) => {
                        let mut skipped = (&mut self.source).take(length.into());
                        io::copy(&mut skipped, &mut io::sink())?;
                        continue;
                    }
                    Err(e) => return Err(io::Error::other(e)),
                }
            }
            while self.decoder.can_collect() == 0 && !self.decoder.is_finished() {
                self.decoder
                    .decode_blocks(&mut self.source, BlockDecodingStrategy::UptoBlocks(1))
                    .map_err(io::Error::other)?;
            }
            let n = self.decoder.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            self.inside = false;
            let stored = self.decoder.get_checksum_from_data();
            if stored.is_some() && stored != self.decoder.get_calculated_checksum() {
                return Err(io::Error::other(damaged("the checksum is wrong")));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::error::is_damaged;
    use bex_core::ErrorKind;
    use std::{io::Write, sync::Arc};

    pub fn pack(codec: Codec, data: &[u8]) -> Vec<u8> {
        match codec {
            Codec::Gzip => {
                let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            Codec::Bzip2 => {
                let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            Codec::Xz => {
                let options = lzma_rust2::XzOptions::with_preset(1);
                let mut e = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
                e.write_all(data).unwrap();
                e.finish().unwrap()
            }
            Codec::Zstd => {
                ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
            }
        }
    }

    pub const CODECS: [Codec; 4] = [Codec::Gzip, Codec::Bzip2, Codec::Xz, Codec::Zstd];

    fn section(data: Vec<u8>) -> Section {
        Section::all(Arc::new(data))
    }

    fn unpack(codec: Codec, data: Vec<u8>) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        decoder(codec, section(data), 4)
            .map_err(crate::error::into_io)?
            .read_to_end(&mut all)?;
        Ok(all)
    }

    #[test]
    fn several_streams_in_one_file() {
        let data: Vec<u8> = (0..300_000u32)
            .flat_map(|i| (i / 7).to_le_bytes())
            .collect();
        for codec in CODECS {
            let mut packed = pack(codec, &data);
            assert_eq!(unpack(codec, packed.clone()).unwrap(), data, "{codec:?}");
            if codec == Codec::Zstd {
                packed.extend(b"\x51\x2A\x4D\x18\x03\0\0\0abc");
            }
            packed.extend(pack(codec, b"more"));
            let all = unpack(codec, packed).unwrap();
            assert!(
                all.len() == data.len() + 4 && all.ends_with(b"more"),
                "{codec:?}"
            );
        }
    }

    #[test]
    fn damage_is_an_error() {
        let data: Vec<u8> = (0..100_000u32)
            .flat_map(|i| i.wrapping_mul(i).to_le_bytes())
            .collect();
        for codec in CODECS {
            let packed = pack(codec, &data);
            assert!(unpack(codec, packed[..packed.len() / 2].to_vec()).is_err());
            let mut flipped = packed.clone();
            let middle = flipped.len() / 2;
            flipped[middle] ^= 0x55;
            if codec != Codec::Zstd {
                // The test's zstd encoder writes no checksum.
                assert!(unpack(codec, flipped).is_err(), "{codec:?}");
            }
        }
    }

    #[test]
    fn formats_by_content() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        tar.append_data(&mut header, "a.txt", &b"hi"[..]).unwrap();
        let tar = tar.into_inner().unwrap();
        let check = |data: &[u8], name: &str| detect(&section(data.to_vec()), name);

        assert_eq!(check(&tar, "x").unwrap(), Format::Tar(None));
        assert_eq!(check(&[0; 1024], "x.tar").unwrap(), Format::Tar(None));
        for codec in CODECS {
            assert_eq!(
                check(&pack(codec, &tar), "x").unwrap(),
                Format::Tar(Some(codec))
            );
            assert_eq!(
                check(&pack(codec, b"hello"), "x").unwrap(),
                Format::Single(codec)
            );
            assert_eq!(
                check(&pack(codec, b""), "x.gz").unwrap(),
                Format::Single(codec)
            );
            assert_eq!(
                check(&pack(codec, &[0; 1024]), "x.TGZ").unwrap(),
                Format::Tar(Some(codec))
            );
        }
        assert_eq!(check(b"PK\x03\x04junk", "x").unwrap(), Format::Zip);
        assert_eq!(check(b"7z\xBC\xAF\x27\x1C", "x").unwrap(), Format::SevenZ);

        let error = |data: &[u8], name: &str| check(data, name).unwrap_err();
        assert_eq!(error(b"Rar!\x1A\x07\x01\0", "x.rar").text(), Some("RAR"));
        assert_eq!(error(b"hello", "x.ace").kind(), ErrorKind::Unsupported);
        assert_eq!(error(b"", "x.ace").kind(), ErrorKind::Unsupported);
        assert!(is_damaged(&error(b"hello", "x.zip")));
        assert!(is_damaged(&error(b"", "x.7z")));
    }

    #[test]
    fn stems() {
        let gz = Format::Tar(Some(Codec::Gzip));
        for (name, format, expected) in [
            ("a.zip", Format::Zip, "a"),
            ("route-engine-2.1.tar.gz", gz, "route-engine-2.1"),
            ("x.TAR", Format::Tar(None), "x"),
            ("x.tgz", gz, "x"),
            ("report.2026.zip", Format::Zip, "report.2026"),
            ("data.json.gz", Format::Single(Codec::Gzip), "data.json"),
            ("a.tar.zip", Format::Zip, "a.tar"),
            ("noextension", Format::Zip, "noextension"),
            (".zip", Format::Zip, ".zip"),
        ] {
            assert_eq!(stem(name, format), expected, "{name}");
        }
    }
}
