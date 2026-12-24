//! The picture under the pointer when Windows has none: an icon on a white sheet, and how many files there are. It looks
//! like the one Windows draws.
//!
//! Windows draws its own from the files as the shell names them ([`item_list`](super::item_list)). There are no such
//! names for `\\server\share` and for many files at once, and Windows then shows an empty sheet. For a drive letter that
//! stands for a share there are names, but Windows looks at the files to draw them, and the main thread would wait for
//! the server.

use bex_core::name::NameRef;
use windows::Win32::{
    Foundation::{COLORREF, RECT, SIZE},
    Graphics::Gdi::*,
    UI::HiDpi::GetDpiForWindow,
};

use super::{pcwstr, places};
use crate::{DragImage, DragItem, DriveKind, IconOf, Image, Owner};

/// The sheet and the icon on it, at 100%.
const SHEET: u32 = 102;
const ICON: u32 = 96;
/// Where the pointer is on the sheet.
const POINTER: (u32, u32) = (51, 91);

// Blue, green, red.
const WHITE: [u8; 3] = [255; 3];
const FRAME: [u8; 3] = [88, 83, 80];
const NUMBER: [u8; 3] = [204, 114, 0];
const PAPER: [u8; 3] = [250, 249, 248];
const EDGE: [u8; 3] = [190, 188, 186];

/// Whether some of the items are on a server.
pub fn any_far(items: &[DragItem]) -> bool {
    let mut last = None;
    items.iter().any(|item| {
        let letter = item.path.drive_letter();
        let looked = letter.is_some() && letter == last;
        last = letter;
        !looked && places::drive_kind(&item.path.root()) == DriveKind::Network
    })
}

/// Whose icon is on it: the first one's. That of its type, because its own is in the file.
pub fn icon_of(items: &[DragItem]) -> IconOf {
    match items.first() {
        Some(item) if item.is_folder => IconOf::Folder,
        Some(item) => {
            let name = item.path.file_name();
            let extension = name.map_or(&b""[..], NameRef::extension);
            IconOf::Extension(String::from_utf8_lossy(extension).to_lowercase().into())
        }
        None => IconOf::Extension("".into()),
    }
}

/// Pixels for so many at 100%, on the screen where the window is.
fn scaled(owner: Owner, size: u32) -> u32 {
    // SAFETY: only asks. The answer is 0 if the window is gone.
    let dpi = unsafe { GetDpiForWindow(super::drag_drop::window(owner)) }.max(96);
    (size * dpi + 48) / 96
}

/// How large the icon should be.
pub fn icon_size(owner: Owner) -> u32 {
    scaled(owner, ICON)
}

/// Draws it. Without an icon there is an empty page in its place.
pub fn draw(owner: Owner, icon: Option<&Image>, count: usize) -> DragImage {
    let px = |size| scaled(owner, size);
    let mut sheet = Sheet::new(px(SHEET), px(1), px(4));
    let page;
    let icon = match icon {
        Some(icon) => icon,
        None => {
            page = blank_page(px(64), px(84), px(1));
            &page
        }
    };
    // As many as there are, one behind the other, up to four.
    let behind = count.clamp(1, 4) as i32 - 1;
    let (across, down) = (px(2) as i32, px(3) as i32);
    let middle = |icon: u32| (sheet.side as i32 - icon as i32) / 2;
    let (left, top) = (middle(icon.width), middle(icon.height));
    for back in (0..=behind).rev() {
        let shift = |step: i32| behind * step / 2 - back * step;
        sheet.put(icon, left + shift(across), top + shift(down));
    }
    if count > 1
        && let Some(number) = number(count, px(12) as i32, px(4) as i32, px(1) as i32)
    {
        let at = |size: u32| (sheet.side as i32 - size as i32) / 2;
        sheet.put(&number, at(number.width), at(number.height));
    }
    DragImage {
        image: Image {
            width: sheet.side,
            height: sheet.side,
            pixels: sheet.pixels,
        },
        hot_x: px(POINTER.0) as i32,
        hot_y: px(POINTER.1) as i32,
    }
}

/// A white square with a frame and round corners.
struct Sheet {
    side: u32,
    frame: u32,
    pixels: Vec<u8>,
}

impl Sheet {
    fn new(side: u32, frame: u32, round: u32) -> Self {
        let (half, round) = (side as f32 / 2.0, round as f32);
        let pixels = (0..side * side).flat_map(|at| {
            let from_middle = |at: u32| (at as f32 + 0.5 - half).abs() - (half - round);
            let (x, y) = (from_middle(at % side), from_middle(at / side));
            // How far it is from the edge, negative inside.
            let away = x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - round;
            let part = |away: f32| (0.5 - away).clamp(0.0, 1.0);
            let (there, white) = (part(away), part(away + frame as f32));
            let mix = |i: usize| {
                (f32::from(WHITE[i]) * white + f32::from(FRAME[i]) * (1.0 - white)) as u8
            };
            [mix(0), mix(1), mix(2), (there * 255.0) as u8]
        });
        Self {
            side,
            frame,
            pixels: pixels.collect(),
        }
    }

    /// Lays a picture on it. What would be on the frame or beyond is left out.
    fn put(&mut self, picture: &Image, left: i32, top: i32) {
        let inside = self.frame as i32..(self.side - self.frame) as i32;
        let row = picture.width.max(1);
        for (at, from) in picture.pixels.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (
                left + (at as u32 % row) as i32,
                top + (at as u32 / row) as i32,
            );
            if !inside.contains(&x) || !inside.contains(&y) {
                continue;
            }
            let to = (y as usize * self.side as usize + x as usize) * 4;
            let alpha = u32::from(from[3]);
            for (to, from) in self.pixels[to..to + 3].iter_mut().zip(from) {
                let mixed = u32::from(*from) * alpha + u32::from(*to) * (255 - alpha);
                *to = ((mixed + 127) / 255) as u8;
            }
        }
    }
}

/// Stands for a file of any type.
fn blank_page(width: u32, height: u32, edge: u32) -> Image {
    let pixels = (0..width * height).flat_map(|at| {
        let (x, y) = (at % width, at / width);
        let inside = |at: u32, size: u32| (edge..size - edge).contains(&at);
        let paper = inside(x, width) && inside(y, height);
        let [blue, green, red] = if paper { PAPER } else { EDGE };
        [blue, green, red, 255]
    });
    Image {
        width,
        height,
        pixels: pixels.collect(),
    }
}

/// How many there are, in white on blue with a white edge.
fn number(count: usize, font: i32, beside: i32, edge: i32) -> Option<Image> {
    let text: Vec<u16> = count.to_string().encode_utf16().collect();
    let face: Vec<u16> = "Segoe UI Semibold\0".encode_utf16().collect();
    let color = |[blue, green, red]: [u8; 3]| COLORREF(u32::from_le_bytes([red, green, blue, 0]));
    // SAFETY: whatever is made here is let go of here. The bitmap has four bytes per pixel, and they are read after
    // everything was drawn, while it is still there.
    unsafe {
        let canvas = CreateCompatibleDC(None);
        let font = CreateFontW(
            -font,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            // Not ClearType, whose coloured edges only fit pixels that stay in their place.
            ANTIALIASED_QUALITY,
            0,
            pcwstr(&face),
        );
        let old_font = SelectObject(canvas, font.into());
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(canvas, &text, &mut size);
        let (width, height) = (size.cx + 2 * (beside + edge), size.cy + 2 * edge);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top row first
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0);
        let image = bitmap.ok().filter(|_| !pixels.is_null()).map(|bitmap| {
            let old_bitmap = SelectObject(canvas, bitmap.into());
            let blue = RECT {
                left: edge,
                top: edge,
                right: width - edge,
                bottom: height - edge,
            };
            SetTextColor(canvas, color(WHITE));
            SetBkColor(canvas, color(WHITE));
            let all = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let _ = ExtTextOutW(canvas, 0, 0, ETO_OPAQUE, Some(&all), None, 0, None);
            SetBkColor(canvas, color(NUMBER));
            let _ = ExtTextOutW(
                canvas,
                edge + beside,
                edge,
                ETO_OPAQUE,
                Some(&blue),
                pcwstr(&[&text[..], &[0]].concat()),
                text.len() as u32,
                None,
            );
            let _ = GdiFlush();
            let bytes = std::slice::from_raw_parts(
                pixels.cast::<u8>(),
                width as usize * height as usize * 4,
            );
            let mut pixels = bytes.to_vec();
            // GDI leaves the alpha alone.
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            SelectObject(canvas, old_bitmap);
            let _ = DeleteObject(bitmap.into());
            Image {
                width: width as u32,
                height: height as u32,
                pixels,
            }
        });
        SelectObject(canvas, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(canvas);
        image
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::{entry::Time, path::LocalPath};

    fn item(path: &str, is_folder: bool) -> DragItem {
        DragItem {
            path: LocalPath::parse(path).unwrap(),
            is_folder,
            size: 7,
            modified: Time::from_filetime(133_000_000_000_000_000),
        }
    }

    #[test]
    fn whose_picture() {
        assert!(any_far(&[
            item(r"C:\a.txt", false),
            item(r"\\no-such-server\share\a.TXT", false)
        ]));
        assert!(!any_far(&[item(r"C:\a.txt", false), item(r"C:\b", true)]));
        let far = [item(r"\\no-such-server\share\a.TXT", false)];
        assert_eq!(icon_of(&far), IconOf::Extension("txt".into()));
        assert_eq!(icon_of(&[item(r"C:\a.b", true)]), IconOf::Folder);
        assert_eq!(icon_of(&[]), IconOf::Extension("".into()));
    }

    #[test]
    fn never_an_empty_sheet() {
        let red = Image {
            width: 48,
            height: 48,
            pixels: [0, 0, 255, 255].repeat(48 * 48),
        };
        let at = |drawn: &DragImage, x: u32, y: u32| {
            let at = ((y * drawn.image.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&drawn.image.pixels[at..at + 4]).unwrap()
        };
        let one = draw(Owner::NONE, Some(&red), 1);
        assert_eq!((one.image.width, one.image.height), (SHEET, SHEET));
        assert_eq!(at(&one, 51, 51), [0, 0, 255, 255]);
        assert_eq!(at(&one, 5, 51), [255; 4]);
        assert_eq!(at(&one, 0, 0)[3], 0);
        let many = draw(Owner::NONE, Some(&red), 100_000);
        assert_eq!(at(&many, 51, 36), [0, 0, 255, 255]);
        let blue = [NUMBER[0], NUMBER[1], NUMBER[2], 255];
        let count = |drawn: &DragImage| {
            let pixels = drawn.image.pixels.as_chunks::<4>().0;
            pixels.iter().filter(|pixel| **pixel == blue).count()
        };
        assert!(count(&many) > 200, "{}", count(&many));
        assert_eq!(count(&one), 0);
        let page = draw(Owner::NONE, None, 1);
        assert_eq!(at(&page, 51, 51)[..3], PAPER);
    }
}
