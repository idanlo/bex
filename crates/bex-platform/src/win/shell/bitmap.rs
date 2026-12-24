//! Pixels out of GDI's bitmaps and icons.

use bex_core::error::{Error, Result};
use windows::Win32::{
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO},
};

use super::super::error;
use crate::Image;

/// An icon handle of ours. Leaking them hits a limit of 10,000, after which every window breaks.
pub struct Icon(pub HICON);

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: `Icon` is only made from handles that the caller has to free.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

/// A bitmap handle of ours.
pub struct Bitmap(pub HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `Bitmap` is only made from handles that the caller has to free.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}

impl Icon {
    pub fn image(&self) -> Result<Image> {
        let mut info = ICONINFO::default();
        // SAFETY: fills a structure of ours. Both bitmaps are copies that belong to us.
        unsafe { GetIconInfo(self.0, &mut info) }.map_err(error)?;
        let (color, mask) = (Bitmap(info.hbmColor), Bitmap(info.hbmMask));
        if color.0.is_invalid() {
            return Err(Error::other("a black and white icon"));
        }
        let mut image = color.image()?;
        if image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 0)
        {
            // From before icons had an alpha channel: the mask is white where the icon is transparent.
            let mask = mask.image()?;
            for (pixel, mask) in image
                .pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(mask.pixels.as_chunks::<4>().0)
            {
                pixel[3] = if mask[0] == 0 { 255 } else { 0 };
            }
        }
        Ok(image)
    }
}

impl Bitmap {
    /// The pixels as they are, whatever the alpha channel means.
    pub fn image(&self) -> Result<Image> {
        let mut about = BITMAP::default();
        let size = size_of::<BITMAP>() as i32;
        // SAFETY: fills a structure of ours, whose size is passed along.
        if unsafe { GetObjectW(self.0.into(), size, Some((&raw mut about).cast())) } == 0 {
            return Err(Error::other("not a bitmap"));
        }
        let (width, height) = (about.bmWidth, about.bmHeight.abs());
        // No icon or thumbnail comes near this. A broken handler could still say anything.
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(Error::other(format!("a bitmap of {width} x {height}")));
        }
        let mut format = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // from the top down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        // SAFETY: with 32 bits per pixel, `height` rows of `width` pixels are exactly the size of `pixels`.
        let rows = unsafe {
            let screen = GetDC(None);
            let rows = GetDIBits(
                screen,
                self.0,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut format,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, screen);
            rows
        };
        if rows != height {
            return Err(Error::other("can't read the pixels"));
        }
        Ok(Image {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }
}
