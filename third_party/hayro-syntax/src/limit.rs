//! Bex: how much memory a file may ask for.
//!
//! A failed allocation ends the process, and a damaged number in a file can ask for any amount. What would need more
//! than this counts as damaged: a picture is then reported as one that did not decode, a stream as missing.

/// The most bytes a stream may unpack to, and the streams of one page together.
pub(crate) const STREAM: usize = 256 << 20;
/// The most bytes a picture may unpack to. A colour scan of an A0 sheet at 300 dots per inch has 420 MB.
pub(crate) const PICTURE: usize = 512 << 20;
/// The most bytes all object streams of a file may unpack to. They are kept for as long as the file is open.
pub(crate) const OBJECTS: usize = 512 << 20;
/// The most entries of the table of objects. The PDF reference names 8,388,607 as the limit of its time.
pub(crate) const ENTRIES: usize = 8 << 20;
/// The most pages.
pub(crate) const PAGES: usize = 200_000;

/// Whether a picture of this size may be unpacked, with one byte for each component of a pixel.
pub(crate) fn picture_fits(width: u32, height: u32, components: usize) -> bool {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(components.max(1)))
        .is_some_and(|bytes| bytes <= PICTURE)
}
