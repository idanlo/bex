//! The interface between preview providers, the pipeline and the UI.
//!
//! A [`Provider`] turns the bytes of one file into [`Content`]: pixels, a paged document, text, blocks, a table, a
//! tree or a card. The pipeline chooses the provider, runs it on a worker thread and hands what it emits to the UI.
//! Nothing here knows GPUI: pixels leave as a [`Bitmap`], and the UI makes a texture of it.
//!
//! This file is shared by everyone who writes a provider. Add to it; do not change what a name already means.
//!
//! # Which calls may block
//!
//! Everything that takes a [`Cancel`] reads or decodes and so blocks: call it on a worker. What a document trait marks
//! as *quick* answers from memory and is safe on the main thread.

use std::{fmt, io, path::Path, sync::Arc};

pub use bex_core::Cancel;
use bex_core::{Backend, Location, entry::Time};

use crate::audio::Sound;
use crate::model::{Block, Cut, InfoCard, TableDoc, TextDoc, TreeDoc, WebDoc};

/// Pixels: 8 bits per channel in the order blue, green, red, alpha, alpha not multiplied in, rows from the top, no
/// padding between rows. This is the layout GPUI uploads without converting.
///
/// A bitmap owns its bytes so that the UI can move them into a texture without a copy.
#[derive(Clone, PartialEq, Eq)]
pub struct Bitmap {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

impl Bitmap {
    /// From pixels that already have this layout. `None` if either side is 0 or the length is not `width * height * 4`.
    pub fn from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        let len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (len != 0 && bgra.len() == len).then_some(Self {
            width,
            height,
            bgra,
        })
    }

    /// From red, green, blue, alpha with straight alpha, as `image` and hayro give them. Swaps in place.
    pub fn from_rgba(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Self> {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Self::from_bgra(width, height, rgba)
    }

    /// From BGRA with alpha multiplied in, as Direct2D gives it. Opaque pixels are left as they are.
    pub fn from_premultiplied_bgra(width: u32, height: u32, mut bgra: Vec<u8>) -> Option<Self> {
        for pixel in bgra.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            if alpha != 0 && alpha != 255 {
                for channel in &mut pixel[..3] {
                    *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Self::from_bgra(width, height, bgra)
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels.
    pub fn bytes(&self) -> &[u8] {
        &self.bgra
    }

    /// The pixels, to move into a texture.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bgra
    }

    /// What this holds in memory, for a cache's accounting.
    pub fn byte_len(&self) -> usize {
        self.bgra.len()
    }
}

impl fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bitmap({}x{})", self.width, self.height)
    }
}

/// Bytes, wherever they live. Blocking on purpose: every decoder we use blocks.
///
/// For decoders that want `Read + Seek`, wrap it in [`SourceReader`](crate::source::SourceReader).
pub trait ByteSource: Send + Sync {
    /// The size in bytes.
    fn len(&self) -> u64;

    /// Whether there are no bytes at all.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `Some` only for real files on a disk or share, for the Windows APIs that insist on a path (shell thumbnails,
    /// preview handlers). Never open it yourself to get around [`reach`](Self::reach).
    fn local_path(&self) -> Option<&Path>;

    /// Reads at an offset. Fewer bytes than asked for is normal; 0 means the end. A set `cancel` ends a slow read with
    /// an error of kind `Interrupted`.
    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize>;

    /// How far away the bytes are. Providers and the pipeline decide by it how much they may read unasked.
    ///
    /// A file that the person asked for with "Load preview" answers [`Reach::Local`] wherever it is.
    fn reach(&self) -> Reach;

    /// The backend and the place behind it, for folders: they have no bytes, but can be listed.
    fn folder(&self) -> Option<(&Arc<dyn Backend>, &Location)> {
        None
    }

    /// Closes the file until the next read, so that it and its folder can be renamed or deleted. The pipeline calls it
    /// for documents that are no longer shown. Blocks.
    fn release(&self) {}

    /// Whether reading has failed because there is another version of the file by now. Loading it anew helps.
    fn is_outdated(&self) -> bool {
        false
    }

    /// Bytes of the file that this keeps in memory, for the cache's accounting. Quick: it doesn't wait for a read that
    /// is going on.
    fn held_bytes(&self) -> usize {
        0
    }

    /// Whether everything that is read stays in memory, because the file can only be read from its start: one inside an
    /// archive. Read no more of such a source than is shown, even where [`reach`](Self::reach) is [`Reach::Local`].
    fn keeps_what_it_reads(&self) -> bool {
        false
    }

    /// Whether it reads in larger pieces than it is asked for and keeps them, so that many small reads cost no more than one.
    fn reads_pieces(&self) -> bool {
        false
    }

    /// Reads only these bytes, for somebody who wants a few here and there. Where [`read_at`](Self::read_at) fetches more
    /// than it was asked for, because reading usually goes on, this doesn't, and nothing of it is kept.
    fn read_apart(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        self.read_at(offset, buf, cancel)
    }

    /// Whether these are only the first bytes of a longer text, of which the rest can't be had.
    fn cut(&self) -> Option<Cut> {
        None
    }

    /// Whether the end may be looked for, such as the last row of a table, when only the start is shown. Not where that
    /// would leave a large file in memory.
    fn may_be_read_whole(&self) -> bool {
        /// About what one decoded photo takes. Most tables are smaller.
        const SMALL: u64 = 16 << 20;
        let len = self.len();
        !self.keeps_what_it_reads() || len <= SMALL || self.held_bytes() as u64 >= len
    }

    /// Fills `buf` from `offset`, or fails with `UnexpectedEof`.
    fn read_exact_at(
        &self,
        mut offset: u64,
        mut buf: &mut [u8],
        cancel: &Cancel,
    ) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_at(offset, buf, cancel)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => {
                    offset += n as u64;
                    buf = &mut buf[n..];
                }
            }
        }
        Ok(())
    }

    /// Up to `max` bytes from `offset`, fewer at the end of the file.
    fn read_up_to(&self, offset: u64, max: usize, cancel: &Cancel) -> io::Result<Vec<u8>> {
        let left = self.len().saturating_sub(offset);
        let mut bytes = vec![0; max.min(usize::try_from(left).unwrap_or(usize::MAX))];
        let mut done = 0;
        while done < bytes.len() {
            match self.read_at(offset + done as u64, &mut bytes[done..], cancel)? {
                0 => break,
                n => done += n,
            }
        }
        bytes.truncate(done);
        Ok(bytes)
    }
}

/// How far away a source's bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reach {
    /// A local disk. Read freely, prefetch neighbours.
    Local,
    /// A network share. No prefetch, and whole files only up to a limit.
    Share,
    /// A cloud file that is not on this machine: reading downloads it. Only when the person asks.
    CloudPlaceholder,
    /// S3 or another backend that reads ranges over the network. Read only the ranges needed.
    Remote,
}

/// Which version of which file. Equal identities mean equal bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Identity {
    /// Where the file is.
    pub location: Location,
    /// Its size.
    pub len: u64,
    /// When it was last changed, or [`Time::UNKNOWN`].
    pub modified: Time,
    /// What the storage calls this version, if it says: an S3 ETag.
    pub version: Option<Arc<str>>,
}

/// Names one result. Equal keys mean equal pixels.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// The file.
    pub id: Identity,
    /// The page, slide or frame, from 0. 0 for files without parts.
    pub part: u32,
    /// The box to fit into, in device pixels.
    pub px: (u16, u16),
    /// Whether the result is for the dark theme. Matters for what is drawn on the theme's background: text, SVG.
    pub dark: bool,
    /// The largest side of a cover, in device pixels: however large the box is, a cover isn't shown larger.
    pub cover: u16,
}

/// What a file is, for choosing a provider. Found from the extension and corrected by the first 4 KiB
/// ([`FileKind::from_extension`], [`FileKind::sniff`]).
///
/// Add kinds at the end of a group; never reuse one for something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[allow(missing_docs)] // the names are the formats
pub enum FileKind {
    // Pictures.
    Jpeg,
    Png,
    Gif,
    Bmp,
    Tiff,
    Ico,
    WebP,
    Heif,
    Avif,
    JpegXl,
    /// A camera's raw format, which Windows may or may not have a codec for.
    CameraRaw,
    Svg,
    /// EMF and WMF. Not drawn for files from the internet.
    Metafile,
    // Documents.
    Pdf,
    Pptx,
    Docx,
    Rtf,
    Xlsx,
    /// The old binary PowerPoint and Word formats: a card, or a shell handler on request.
    LegacyOffice,
    /// XLS, XLSB and ODS, which the spreadsheet reader also opens.
    OtherSheet,
    Csv,
    Tsv,
    Markdown,
    Html,
    // Text.
    Text,
    /// Source code and configuration, coloured by its extension.
    Code,
    Json,
    Xml,
    Log,
    // Containers.
    Zip,
    SevenZ,
    Tar,
    /// A tar inside gzip, bzip2, xz or zstd: listed by decompressing.
    CompressedTar,
    Rar,
    Iso,
    Cabinet,
    Folder,
    // Shown as a card.
    Font,
    /// EXE, DLL, SYS, MSI.
    Program,
    Shortcut,
    InternetShortcut,
    Video,
    Audio,
    /// Nothing we know. A card, with "Show as text" and "Show as hex".
    Unknown,
    // Not found out but chosen by the person, on a card.
    /// Whatever it is, shown as text.
    AsText,
    /// Whatever it is, shown as hex.
    AsHex,
}

impl FileKind {
    /// The kind an extension stands for, without the dot, in any case. [`FileKind::Unknown`] for the rest.
    pub fn from_extension(extension: &str) -> FileKind {
        use FileKind::*;
        let mut lower = [0u8; 12];
        let Some(lower) = lower.get_mut(..extension.len()) else {
            return Unknown;
        };
        lower.copy_from_slice(extension.as_bytes());
        lower.make_ascii_lowercase();
        match &*lower {
            b"jpg" | b"jpeg" | b"jpe" | b"jfif" => Jpeg,
            b"png" => Png,
            b"gif" => Gif,
            b"bmp" | b"dib" => Bmp,
            b"tif" | b"tiff" => Tiff,
            b"ico" | b"cur" => Ico,
            b"webp" => WebP,
            b"heic" | b"heif" => Heif,
            b"avif" => Avif,
            b"jxl" => JpegXl,
            b"cr2" | b"cr3" | b"nef" | b"arw" | b"dng" | b"orf" | b"rw2" | b"raf" => CameraRaw,
            b"svg" => Svg,
            b"emf" | b"wmf" => Metafile,
            b"pdf" => Pdf,
            b"pptx" | b"ppsx" | b"potx" | b"pptm" => Pptx,
            b"docx" | b"dotx" | b"docm" => Docx,
            b"xlsx" | b"xlsm" | b"xltx" => Xlsx,
            b"rtf" => Rtf,
            b"ppt" | b"pps" | b"doc" => LegacyOffice,
            b"xls" | b"xlsb" | b"ods" => OtherSheet,
            b"csv" => Csv,
            b"tsv" | b"tab" => Tsv,
            b"md" | b"markdown" | b"mdown" => Markdown,
            b"html" | b"htm" | b"xhtml" | b"mht" | b"mhtml" => Html,
            b"txt" | b"text" | b"nfo" | b"me" => Text,
            b"json" | b"jsonl" | b"ndjson" | b"geojson" => Json,
            b"xml" | b"xsd" | b"xsl" | b"xslt" | b"xaml" | b"csproj" | b"vcxproj" | b"props"
            | b"targets" | b"config" | b"manifest" | b"plist" | b"resx" => Xml,
            b"log" => Log,
            b"rs" | b"toml" | b"c" | b"h" | b"cc" | b"cpp" | b"cxx" | b"hpp" | b"cs" | b"java"
            | b"kt" | b"go" | b"py" | b"pyw" | b"rb" | b"php" | b"js" | b"mjs" | b"cjs"
            | b"jsx" | b"ts" | b"tsx" | b"css" | b"scss" | b"less" | b"sql" | b"sh" | b"bash"
            | b"zsh" | b"ps1" | b"psm1" | b"psd1" | b"bat" | b"cmd" | b"vbs" | b"lua" | b"pl"
            | b"swift" | b"m" | b"mm" | b"r" | b"dart" | b"yaml" | b"yml" | b"ini" | b"cfg"
            | b"conf" | b"inf" | b"reg" | b"env" | b"gitignore" | b"editorconfig"
            | b"dockerfile" | b"makefile" | b"cmake" | b"gradle" | b"tf" | b"proto" | b"diff"
            | b"patch" | b"tex" | b"vue" | b"svelte" | b"asm" | b"s" | b"lock" | b"sln" => Code,
            b"zip" | b"jar" | b"apk" | b"nupkg" | b"vsix" | b"whl" | b"epub" => Zip,
            b"7z" => SevenZ,
            b"tar" => Tar,
            b"tgz" | b"gz" | b"bz2" | b"tbz2" | b"xz" | b"txz" | b"zst" | b"tzst" => CompressedTar,
            b"rar" => Rar,
            b"iso" | b"img" => Iso,
            b"cab" => Cabinet,
            b"ttf" | b"otf" | b"ttc" | b"otc" | b"woff" | b"woff2" => Font,
            b"exe" | b"dll" | b"sys" | b"msi" | b"scr" | b"ocx" | b"cpl" => Program,
            b"lnk" => Shortcut,
            b"url" => InternetShortcut,
            b"mp4" | b"m4v" | b"mov" | b"mkv" | b"webm" | b"avi" | b"wmv" | b"mpg" | b"mpeg"
            | b"3gp" | b"flv" | b"m2ts" => Video,
            b"mp3" | b"m4a" | b"aac" | b"wav" | b"flac" | b"ogg" | b"opus" | b"wma" | b"aiff"
            | b"mid" | b"midi" => Audio,
            _ => Unknown,
        }
    }

    /// The kind of a file name, by its extension. A name without one, or one that starts with its only dot
    /// (`.gitignore`), is looked up whole.
    pub fn from_name(name: &str) -> FileKind {
        match name.rsplit_once('.') {
            Some((_, extension)) => Self::from_extension(extension),
            None => Self::from_extension(name),
        }
    }

    /// What the first bytes of a file say it is, when they say so beyond doubt. `None` otherwise: keep the kind the
    /// name gave.
    ///
    /// Zip-based documents (PPTX, DOCX, XLSX, EPUB) all answer [`FileKind::Zip`] here; the name tells them apart.
    pub fn sniff(head: &[u8]) -> Option<FileKind> {
        use FileKind::*;
        let starts = |magic: &[u8]| head.starts_with(magic);
        let at = |offset: usize, magic: &[u8]| {
            head.get(offset..)
                .is_some_and(|rest| rest.starts_with(magic))
        };
        Some(if starts(b"\xFF\xD8\xFF") {
            Jpeg
        } else if starts(b"\x89PNG\r\n\x1A\n") {
            Png
        } else if starts(b"GIF87a") || starts(b"GIF89a") {
            Gif
        } else if starts(b"RIFF") && at(8, b"WEBP") {
            WebP
        } else if starts(b"II*\0") || starts(b"MM\0*") {
            Tiff
        } else if at(4, b"ftypavif") {
            Avif
        } else if at(4, b"ftypheic") || at(4, b"ftypheix") || at(4, b"ftypmif1") {
            Heif
        } else if starts(b"%PDF-") {
            Pdf
        } else if starts(b"{\\rtf") {
            Rtf
        } else if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") {
            Zip
        } else if starts(b"7z\xBC\xAF\x27\x1C") {
            SevenZ
        } else if starts(b"Rar!\x1A\x07") {
            Rar
        } else if starts(b"MSCF") {
            Cabinet
        } else if at(257, b"ustar") {
            Tar
        } else if starts(b"\x1F\x8B")
            || starts(b"BZh")
            || starts(b"\xFD7zXZ\0")
            || starts(b"\x28\xB5\x2F\xFD")
        {
            CompressedTar
        } else if starts(b"MZ") {
            Program
        } else {
            return None;
        })
    }

    /// The kind to use: what the name says, unless the first bytes prove it wrong.
    ///
    /// A zip container under a document's name stays that document. Compressed single files (`.gz` of a log) are not
    /// told apart from compressed tars here: the provider finds out.
    pub fn of(name: &str, head: &[u8]) -> FileKind {
        use FileKind::*;
        let named = Self::from_name(name);
        match (named, Self::sniff(head)) {
            (_, None) => named,
            (Pptx | Docx | Xlsx | OtherSheet, Some(Zip)) => named,
            // Installers and self-extracting archives are programs that also carry an archive: believe the name.
            (Zip | SevenZ | Rar | Cabinet | Iso, Some(Program)) => named,
            (_, Some(found)) => found,
        }
    }
}

/// One thing to preview.
#[derive(Clone)]
pub struct Request {
    /// The file's bytes.
    pub source: Arc<dyn ByteSource>,
    /// What is asked for. `key.px` is the box to fit into, in device pixels.
    pub key: Key,
    /// What the file is.
    pub kind: FileKind,
    /// The file's name with its extension, for what the kind does not say (which language, which sheet format).
    pub name: Arc<str>,
    /// The password the person typed, after a provider answered [`Fail::Encrypted`].
    pub password: Option<Arc<str>>,
    /// Set when the answer is no longer wanted. Check it in every loop that can run for more than 5 ms.
    pub cancel: Cancel,
}

/// What a preview shows.
///
/// Not `Clone`: pixels are moved, never copied. Documents are shared.
pub enum Content {
    /// A picture, at the size asked for.
    Image(Bitmap),
    /// Pages or slides, drawn one at a time: PDF, PPTX.
    Pages(Arc<dyn PagedDoc>),
    /// Lines: text, code, logs, hex.
    Text(Arc<dyn TextDoc>),
    /// Flowed blocks: Markdown, DOCX. Emitting again replaces the list, so send a longer one as parsing goes on.
    Blocks(Arc<[Block]>),
    /// Rows and columns: CSV, spreadsheets.
    Table(Arc<dyn TableDoc>),
    /// Folders and files: archives, folders.
    Tree(Arc<dyn TreeDoc>),
    /// A page that the WebView2 host draws: HTML.
    Web(WebDoc),
    /// A sound with its player.
    Sound(Sound),
    /// Facts about the file, for everything else and for whatever could not be shown.
    Card(InfoCard),
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Content::Image(bitmap) => write!(f, "Image({bitmap:?})"),
            Content::Pages(doc) => write!(f, "Pages({})", doc.page_count()),
            Content::Text(_) => f.write_str("Text"),
            Content::Blocks(blocks) => write!(f, "Blocks({})", blocks.len()),
            Content::Table(_) => f.write_str("Table"),
            Content::Tree(_) => f.write_str("Tree"),
            Content::Web(_) => f.write_str("Web"),
            Content::Sound(_) => f.write_str("Sound"),
            Content::Card(_) => f.write_str("Card"),
        }
    }
}

/// How good an answer is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    /// Whatever is nearly free: an embedded thumbnail, the shell's cached one, the first 64 KiB of text. Runs at once,
    /// even while an arrow key repeats.
    Quick,
    /// The real thing.
    Full,
}

/// How long a load takes, as the provider expects it. The pipeline's timing rules go by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Cost {
    /// Under 2 ms: from memory or a header.
    Instant,
    /// Under 30 ms.
    Fast,
    /// 30 to 500 ms. One at a time.
    Slow,
    /// Longer, or costly in another way: a cold WebView2, a whole S3 object, a shell handler. Only after the
    /// selection has rested.
    Heavy,
}

/// Makes previews for some kinds of file.
///
/// One value serves every request, from several worker threads at once: keep per-file state in what you emit, not in
/// the provider.
pub trait Provider: Send + Sync {
    /// A short name for logs and timing output: `"wic"`, `"pdf"`.
    fn name(&self) -> &'static str;

    /// Whether this provider wants files of this kind. Quick, and reads nothing.
    fn handles(&self, kind: FileKind) -> bool;

    /// What `load` would cost for this request. `None`: this tier does not exist here. Quick, and reads nothing
    /// (decide by `req.source.len()` and `reach()`).
    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost>;

    /// Reads and decodes, on a preview worker. May call `emit` more than once; later content replaces earlier.
    ///
    /// Must not panic on any input, read a [`Reach::CloudPlaceholder`] at the `Quick` tier, or follow a path or
    /// address found inside the file.
    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail>;

    /// Facts about the content that the list of files doesn't show: `("Dimensions", "4032 × 3024")`,
    /// `("Pages", "6, A4 portrait")`. Shown below the preview.
    ///
    /// Asked for after the full tier has succeeded, on the same worker, so that a preview made ahead has them too.
    /// Blocks. Read no more than a header for it.
    fn facts(&self, req: &Request) -> Result<Vec<Fact>, Fail> {
        let _ = req;
        Ok(Vec::new())
    }
}

/// A labelled fact about a file: `("Version", "10.0.26100.1")`.
pub type Fact = (Arc<str>, Arc<str>);

/// A document shown page by page. PDF pages and slides.
///
/// Opening is done by the provider; this is what stays while the preview is up. It is used from several threads, one
/// page being rendered while another is asked for its size.
pub trait PagedDoc: Send + Sync {
    /// How many pages. Quick.
    fn page_count(&self) -> usize;

    /// A page's size in points (1/72 inch). Quick: the scrollbar needs every page's size before any is drawn.
    fn page_size(&self, page: usize) -> (f32, f32);

    /// Draws a page as large as fits into `px` (device pixels) with its proportions kept. Blocks.
    ///
    /// The page's own background is drawn, so the result is opaque unless the format says otherwise.
    fn render(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Bitmap, Fail>;

    /// Draws a part of a page, for zooming in: see [`Part`]. Blocks. `Unsupported` where a format can't.
    fn render_part(&self, page: usize, part: Part, cancel: &Cancel) -> Result<Bitmap, Fail> {
        let _ = (page, part, cancel);
        Err(Fail::Unsupported)
    }

    /// Draws a page again, more completely, after [`render`](Self::render) could not draw all of it: a font nobody has,
    /// a picture that did not decode. `None` when `render` left nothing out, which is the usual answer and quick.
    ///
    /// Call it once `render`'s bitmap is on screen, at a low priority. Blocks, and can take seconds the first time.
    fn refine(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Option<Bitmap>, Fail> {
        let _ = (page, px, cancel);
        Ok(None)
    }

    /// A page's text in reading order, for screen readers, search and copying. Blocks.
    fn text(&self, page: usize, cancel: &Cancel) -> Result<String, Fail>;

    /// What to call a page besides its number: a slide's title. Quick; `None` when that would need parsing.
    fn label(&self, page: usize) -> Option<Arc<str>> {
        let _ = page;
        None
    }

    /// Whether something on a page was left out or drawn as a stand-in, so that the UI can say "Simplified preview".
    /// Quick; known once the page has been drawn, `false` before.
    fn simplified(&self, page: usize) -> bool {
        let _ = page;
        false
    }

    /// What this holds in memory now, for the cache's accounting. Quick.
    ///
    /// **Everything that goes away with it**, but not what the source it was opened from keeps: the cache adds
    /// [`ByteSource::held_bytes`] itself. It knows no more than these numbers: what is left out is kept without limit.
    fn byte_len(&self) -> usize;
}

/// A rectangle of a page drawn large: what is on screen when zoomed in, or one tile of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Part {
    /// How large the whole page would be, in device pixels.
    pub full: (u32, u32),
    /// The rectangle's left top corner in that page.
    pub at: (u32, u32),
    /// The rectangle's size, which is the size of the bitmap.
    pub size: (u16, u16),
}

/// The largest size with the proportions of `page` that fits into `px`, at least 1 by 1. What
/// [`PagedDoc::render`] draws, for whoever has to leave room for it.
pub fn fit(page: (f32, f32), px: (u16, u16)) -> (u16, u16) {
    let (w, h) = (f64::from(page.0.max(0.01)), f64::from(page.1.max(0.01)));
    let scale = (f64::from(px.0.max(1)) / w).min(f64::from(px.1.max(1)) / h);
    let side = |length: f64, most: u16| ((length * scale).round() as u16).clamp(1, most.max(1));
    (side(w, px.0), side(h, px.1))
}

/// Why there is no preview. The UI turns each into a card with the right words and action.
#[derive(Debug)]
pub enum Fail {
    /// The request was cancelled. Not shown.
    Cancelled,
    /// This provider cannot show this file; the pipeline tries the next one, then a card.
    Unsupported,
    /// A password is needed, or the one in the request is wrong.
    Encrypted,
    /// The file is broken beyond showing anything.
    Damaged,
    /// Too large to load unasked: the size in bytes. The card offers "Load preview".
    TooLarge(u64),
    /// Refused by a safety rule, named for the log: `"placeholder"`, `"internet-zone"`, `"limit"`.
    Blocked(&'static str),
    /// Reading failed.
    Io(io::Error),
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Cancelled => f.write_str("cancelled"),
            Fail::Unsupported => f.write_str("unsupported"),
            Fail::Encrypted => f.write_str("encrypted"),
            Fail::Damaged => f.write_str("damaged"),
            Fail::TooLarge(bytes) => write!(f, "too large ({bytes} bytes)"),
            Fail::Blocked(rule) => write!(f, "blocked ({rule})"),
            Fail::Io(error) => write!(f, "read failed: {error}"),
        }
    }
}

impl std::error::Error for Fail {}

impl From<io::Error> for Fail {
    fn from(error: io::Error) -> Self {
        if error
            .get_ref()
            .is_some_and(|e| e.is::<crate::source::NotHere>())
        {
            return Fail::Blocked("placeholder");
        }
        let ours = error.get_ref().and_then(|e| e.downcast_ref());
        if error.kind() == io::ErrorKind::Interrupted
            || ours.is_some_and(bex_core::Error::is_cancelled)
        {
            Fail::Cancelled
        } else {
            Fail::Io(error)
        }
    }
}

impl From<bex_core::Error> for Fail {
    fn from(error: bex_core::Error) -> Self {
        if error.is_cancelled() {
            Fail::Cancelled
        } else {
            Fail::Io(error.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_layouts() {
        assert!(Bitmap::from_bgra(0, 1, vec![]).is_none());
        assert!(Bitmap::from_bgra(1, 1, vec![0; 3]).is_none());
        let swapped = Bitmap::from_rgba(1, 1, vec![1, 2, 3, 4]).unwrap();
        assert_eq!(swapped.bytes(), [3, 2, 1, 4]);
        // Half-transparent white, premultiplied, is 128 in every channel.
        let straight =
            Bitmap::from_premultiplied_bgra(2, 1, vec![128, 128, 128, 128, 9, 9, 9, 255]).unwrap();
        assert_eq!(straight.bytes(), [255, 255, 255, 128, 9, 9, 9, 255]);
        assert_eq!(
            (straight.width(), straight.height(), straight.byte_len()),
            (2, 1, 8)
        );
    }

    #[test]
    fn fits_pages() {
        assert_eq!(fit((595.0, 842.0), (1000, 10_000)), (1000, 1415));
        assert_eq!(fit((595.0, 842.0), (1000, 1000)), (707, 1000));
        assert_eq!(fit((0.0, f32::NAN), (0, 5)), (1, 1));
        assert_eq!(fit((100_000.0, 1.0), (800, 800)), (800, 1));
    }

    #[test]
    fn kinds_by_name_and_bytes() {
        assert_eq!(FileKind::from_name("Report.PDF"), FileKind::Pdf);
        assert_eq!(FileKind::from_name("deck.pptx"), FileKind::Pptx);
        assert_eq!(FileKind::from_name(".gitignore"), FileKind::Code);
        assert_eq!(FileKind::from_name("Makefile"), FileKind::Code);
        assert_eq!(
            FileKind::from_name("no-extension-at-all"),
            FileKind::Unknown
        );
        assert_eq!(
            FileKind::from_name("archive.tar.gz"),
            FileKind::CompressedTar
        );
        assert_eq!(FileKind::sniff(b"%PDF-1.7"), Some(FileKind::Pdf));
        assert_eq!(FileKind::sniff(b"hello"), None);
        // A picture under a text name is a picture; a document in a zip container stays a document.
        assert_eq!(
            FileKind::of("notes.txt", b"\x89PNG\r\n\x1A\n"),
            FileKind::Png
        );
        assert_eq!(FileKind::of("deck.pptx", b"PK\x03\x04"), FileKind::Pptx);
        assert_eq!(FileKind::of("photo.jpg", b"PK\x03\x04"), FileKind::Zip);
        assert_eq!(FileKind::of("setup.zip", b"MZ\x90\0"), FileKind::Zip);
    }
}
