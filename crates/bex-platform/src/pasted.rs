//! What pasting makes a file of: the best form of a picture or text on the clipboard.

use std::io::Write as _;

use bex_core::error::{Error, Result};

use crate::Pasted;

/// The most that is made a file of. A picture of three 5K screens has 177 MB before it is packed, and it is in memory
/// twice for a moment.
#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "only Windows has other programs' content")
)]
pub(crate) const MOST_CONTENT: usize = 256 << 20;

/// The forms of content that a new file is made of, the best one first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    /// What browsers and the Snipping Tool call "PNG": a file, with transparency.
    Png,
    /// CF_DIBV5. Windows makes it of every other picture without a name of its own.
    Dib,
    /// CF_UNICODETEXT.
    Text,
}

/// The best form there is of what is on the clipboard, and its bytes.
pub(crate) fn best_form(
    has_files: bool,
    mut get: impl FnMut(Form) -> Result<Option<Vec<u8>>>,
) -> Result<Option<(Form, Vec<u8>)>> {
    if has_files {
        return Ok(None);
    }
    for form in [Form::Png, Form::Dib, Form::Text] {
        if let Some(bytes) = get(form)? {
            return Ok(Some((form, bytes)));
        }
    }
    Ok(None)
}

/// What a file is made of.
pub(crate) fn pasted((form, bytes): (Form, Vec<u8>)) -> Result<Pasted> {
    match form {
        Form::Png => Ok(Pasted::Picture(bytes)),
        Form::Dib => png_of(&bytes)
            .map(Pasted::Picture)
            .ok_or_else(|| Error::other("The picture on the clipboard can't be read.")),
        Form::Text => Ok(Pasted::Text(text_of(&bytes))),
    }
}

/// UTF-16 up to the zero at its end.
pub(crate) fn text_of(bytes: &[u8]) -> String {
    let units = bytes.as_chunks().0.iter().copied().map(u16::from_le_bytes);
    let units: Vec<u16> = units.take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// Makes a PNG file of a picture as Windows keeps it in memory: a header, and rows of 24 or 32 bits for each pixel, as
/// every program puts it there that isn't very old. `None` for others, and for one that is damaged.
fn png_of(dib: &[u8]) -> Option<Vec<u8>> {
    const PLAIN: u32 = 0; // BI_RGB
    const MASKS: u32 = 3; // BI_BITFIELDS
    let number = |at: usize| Some(u32::from_le_bytes(*dib.get(at..)?.first_chunk()?));
    let (header, width, height) = (number(0)? as usize, number(4)?, number(8)?.cast_signed());
    let (bits, packing, colors) = (number(12)? >> 16, number(16)?, number(32)? as usize);
    if header < 40 {
        return None; // of OS/2
    }
    let (red, green, blue) = match (bits, packing) {
        (24 | 32, PLAIN) => (0xFF_0000, 0xFF00, 0xFF),
        (32, MASKS) => (number(40)?, number(44)?, number(48)?),
        _ => return None,
    };
    let mut start = header + colors * 4;
    if packing == MASKS && header == 40 {
        start += 12;
    }
    let pixel = bits as usize / 8;
    let stride = (width as usize * pixel).next_multiple_of(4);
    let size = stride.checked_mul(height.unsigned_abs() as usize)?;
    // Windows repeats the masks behind a long header when it has made it itself.
    let repeated = header > 40 && packing == MASKS && dib.get(start..start + 12) == dib.get(40..52);
    if repeated && dib.len().checked_sub(start + 12) >= Some(size) {
        start += 12;
    }
    let pixels = dib.get(start..)?.get(..size).filter(|p| !p.is_empty())?;

    // Which byte of a pixel a colour is in.
    let place = |mask: u32| (0..pixel).find(|&byte| mask == 0xFF << (byte * 8));
    let (red, green, blue) = (place(red)?, place(green)?, place(blue)?);
    // Many programs leave a zero there and mean a picture one can see.
    let alpha = if bits == 32 && header >= 56 {
        place(number(52)?)
    } else {
        None
    };
    let alpha = alpha.filter(|&at| pixels[at..].iter().step_by(4).any(|&alpha| alpha != 0));

    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, height.unsigned_abs());
    encoder.set_color(match alpha {
        Some(_) => png::ColorType::Rgba,
        None => png::ColorType::Rgb,
    });
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    let mut stream = writer.stream_writer().ok()?;
    let mut line = Vec::with_capacity(width as usize * 4);
    let mut write = |row: &[u8]| {
        line.clear();
        for pixel in row[..width as usize * pixel].chunks_exact(pixel) {
            line.extend([pixel[red], pixel[green], pixel[blue]]);
            line.extend(alpha.map(|at| pixel[at]));
        }
        stream.write_all(&line)
    };
    let mut rows = pixels.chunks_exact(stride);
    if height < 0 {
        rows.try_for_each(&mut write).ok()?;
    } else {
        rows.rev().try_for_each(&mut write).ok()?; // from the bottom up
    }
    stream.finish().ok()?;
    writer.finish().ok()?;
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header with every number after the size of the picture, then the pixels.
    fn dib(
        header: u32,
        height: i32,
        bits: u32,
        packing: u32,
        rest: &[u32],
        pixels: &[u8],
    ) -> Vec<u8> {
        let mut numbers = vec![header, 2, height.cast_unsigned(), 1 | bits << 16, packing];
        numbers.resize(10, 0);
        numbers.extend(rest);
        let mut bytes: Vec<u8> = numbers.into_iter().flat_map(u32::to_le_bytes).collect();
        bytes.extend(pixels);
        bytes
    }

    /// The colours of a picture, and how many bytes each pixel has.
    fn pixels(png: &[u8]) -> (Vec<u8>, usize) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        (pixels, info.color_type.samples())
    }

    const TOP: [u8; 6] = [1, 2, 3, 4, 5, 6];
    const BOTTOM: [u8; 6] = [7, 8, 9, 10, 11, 12];

    #[test]
    fn pictures_of_24_and_32_bits() {
        let right = ([TOP, BOTTOM].concat(), 3);
        let top = [3, 2, 1, 6, 5, 4, 0, 0];
        let bottom = [9, 8, 7, 12, 11, 10, 0, 0];
        let up = dib(40, 2, 24, 0, &[], &[bottom, top].concat());
        let down = dib(40, -2, 24, 0, &[], &[top, bottom].concat());
        assert_eq!(pixels(&png_of(&up).unwrap()), right);
        assert_eq!(pixels(&png_of(&down).unwrap()), right);

        // The fourth byte means nothing with a short header, whatever is in it.
        let top = [3, 2, 1, 0, 6, 5, 4, 99];
        let bottom = [9, 8, 7, 0, 12, 11, 10, 0];
        let masks = [0xFF_0000, 0xFF00, 0xFF];
        for (packing, rest) in [(0, &masks[..0]), (3, &masks)] {
            let up = dib(40, 2, 32, packing, rest, &[bottom, top].concat());
            let down = dib(40, -2, 32, packing, rest, &[top, bottom].concat());
            assert_eq!(pixels(&png_of(&up).unwrap()), right);
            assert_eq!(pixels(&png_of(&down).unwrap()), right);
        }
        // The other way round: red first.
        let rows = [1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0, 10, 11, 12, 0];
        let other = dib(40, -2, 32, 3, &[0xFF, 0xFF00, 0xFF_0000], &rows);
        assert_eq!(pixels(&png_of(&other).unwrap()), right);
    }

    #[test]
    fn a_long_header_can_have_transparency() {
        let masks = [0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000];
        let mut rest = [0; 21];
        rest[..4].copy_from_slice(&masks);
        let clear = [3, 2, 1, 0, 6, 5, 4, 128, 9, 8, 7, 255, 12, 11, 10, 1];
        let seen = [1, 2, 3, 0, 4, 5, 6, 128, 7, 8, 9, 255, 10, 11, 12, 1];
        let picture = dib(124, -2, 32, 3, &rest, &clear);
        assert_eq!(pixels(&png_of(&picture).unwrap()), (seen.to_vec(), 4));

        // With the masks once more behind the header.
        let mut again: Vec<u8> = masks[..3]
            .iter()
            .flat_map(|mask| mask.to_le_bytes())
            .collect();
        again.extend(clear);
        let picture = dib(124, -2, 32, 3, &rest, &again);
        assert_eq!(pixels(&png_of(&picture).unwrap()), (seen.to_vec(), 4));

        // Nobody copies a picture that can't be seen at all.
        let zeros = [3, 2, 1, 0, 6, 5, 4, 0, 9, 8, 7, 0, 12, 11, 10, 0];
        let picture = dib(124, -2, 32, 3, &rest, &zeros);
        let right = ([TOP, BOTTOM].concat(), 3);
        assert_eq!(pixels(&png_of(&picture).unwrap()), right);
    }

    #[test]
    fn odd_pictures_are_refused() {
        let whole = dib(40, 2, 24, 0, &[], &[0; 16]);
        for length in 0..whole.len() {
            assert_eq!(png_of(&whole[..length]), None, "{length}");
        }
        assert!(png_of(&whole).is_some());
        assert_eq!(png_of(&dib(40, 2, 8, 0, &[], &[0; 2000])), None);
        assert_eq!(png_of(&dib(40, 0, 24, 0, &[], &[0; 16])), None);
        assert_eq!(png_of(&dib(40, i32::MIN, 32, 0, &[], &[0; 16])), None);
        assert_eq!(png_of(&dib(u32::MAX, 2, 32, 3, &[1; 21], &[0; 16])), None);
        assert_eq!(png_of(&dib(41, 2, 32, 3, &[], &[0; 16])), None);
    }

    #[test]
    fn files_come_before_a_picture_and_that_before_text() {
        let forms = [Form::Png, Form::Dib, Form::Text];
        for first in 0..=forms.len() {
            let there = &forms[first..];
            let get = |form| Ok(there.contains(&form).then(|| vec![1]));
            let best = there.first().map(|&form| (form, vec![1]));
            assert_eq!(best_form(false, get).unwrap(), best);
            assert_eq!(best_form(true, get).unwrap(), None);
        }
    }

    #[test]
    fn text_stays_as_it_is() {
        let text = "שלום\r\nHello \u{1F600}\r\n";
        let units = text.encode_utf16().chain([0, 65, 66]);
        let bytes: Vec<u8> = units.flat_map(u16::to_le_bytes).collect();
        assert_eq!(
            pasted((Form::Text, bytes)).unwrap(),
            Pasted::Text(text.into())
        );
        assert_eq!(text_of(&[]), "");
    }
}
