//! The yardstick: pixels of the screen, sampled as fast as Windows gives them, from an input to the last change.

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, ReleaseDC, SRCCOPY,
    SelectObject,
};

use crate::{Fail, stop};

/// A rectangle in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn is_inside(&self, outer: &Self) -> bool {
        self.x >= outer.x
            && self.y >= outer.y
            && self.x + self.w <= outer.x + outer.w
            && self.y + self.h <= outer.y + outer.h
    }
}

/// Copies one rectangle of the screen into memory, again and again.
pub struct Camera {
    area: Area,
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
}

impl Camera {
    pub fn new(area: Area) -> Result<Self, Fail> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: area.w,
                biHeight: -area.h, // the first row is the top one
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: the description outlives the call, and everything made here is freed in `drop`.
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let bitmap = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| Fail::new(format!("no memory for the picture: {e}")))?;
            SelectObject(memory, bitmap.into());
            Ok(Self {
                area,
                screen,
                memory,
                bitmap,
                bits: bits.cast(),
            })
        }
    }

    /// Copies the rectangle as it is on the screen now.
    pub fn take(&mut self) -> Result<&[u32], Fail> {
        let Area { x, y, w, h } = self.area;
        // SAFETY: the bitmap has w * h pixels of four bytes, and `GdiFlush` waits until they are written.
        unsafe {
            BitBlt(self.memory, 0, 0, w, h, Some(self.screen), x, y, SRCCOPY)
                .map_err(|e| Fail::new(format!("the screen can't be read: {e}")))?;
            let _ = GdiFlush();
            Ok(std::slice::from_raw_parts(self.bits, (w * h) as usize))
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: made in `new`, and not used after this.
        unsafe {
            let _ = DeleteDC(self.memory);
            let _ = DeleteObject(self.bitmap.into());
            ReleaseDC(None, self.screen);
        }
    }
}

/// One change of the picture.
pub struct Change {
    /// Milliseconds after the action began.
    pub at: f64,
    /// It has text or lines in it. An empty list has not.
    pub filled: bool,
    pub picture: Vec<u32>,
}

/// What happened in the rectangle after an action.
pub struct Seen {
    pub changes: Vec<Change>,
    /// Milliseconds between two looks, usually.
    pub every: f64,
    /// The longest time without a look.
    pub longest: f64,
}

/// When a watch ends.
#[derive(Clone, Copy)]
pub struct Until {
    /// So long without a change means that it is settled.
    pub quiet: Duration,
    /// It gives up after this.
    pub most: Duration,
    /// Only a picture with something in it counts as the first one.
    pub filled: bool,
}

/// Does something, and looks at the rectangle until nothing changes any more. The clock starts right before.
pub fn watch(
    area: Area,
    until: Until,
    act: impl FnOnce() -> Result<(), Fail>,
) -> Result<Seen, Fail> {
    let mut camera = Camera::new(area)?;
    let before = camera.take()?.to_vec();
    let start = Instant::now();
    act()?;
    follow(camera, before, until, start)
}

/// Looks at a rectangle that was not known before something began. Its first picture counts as a change.
pub fn watch_since(area: Area, until: Until, start: Instant) -> Result<Seen, Fail> {
    let nothing = vec![0x0012_3456; (area.w * area.h) as usize];
    follow(Camera::new(area)?, nothing, until, start)
}

fn follow(
    mut camera: Camera,
    mut last: Vec<u32>,
    until: Until,
    start: Instant,
) -> Result<Seen, Fail> {
    let area = camera.area;
    let (mut changes, mut gaps) = (Vec::<Change>::new(), Vec::new());
    let (mut before, mut changed) = (Instant::now(), None);
    loop {
        stop::check()?;
        let picture = camera.take()?;
        let now = Instant::now();
        gaps.push(ms(now - before));
        before = now;
        if !same(picture, &last) {
            last.copy_from_slice(picture);
            let filled = is_filled(picture, area.w as usize);
            // Everything between the first and the last hundred only costs memory.
            if changes.len() > 200 {
                changes.remove(100);
            }
            changes.push(Change {
                at: ms(now - start),
                filled,
                picture: last.clone(),
            });
            changed = Some(now);
        }
        let good = !until.filled || changes.last().is_some_and(|change| change.filled);
        if good && changed.is_some_and(|at| now - at >= until.quiet) {
            break;
        }
        if now - start >= until.most {
            break;
        }
    }
    gaps.sort_by(f64::total_cmp);
    Ok(Seen {
        every: gaps.get(gaps.len() / 2).copied().unwrap_or(0.0),
        longest: gaps.last().copied().unwrap_or(0.0),
        changes,
    })
}

/// Waits until nothing has changed for a while. False when it did not become quiet in time.
pub fn settle(area: Area, quiet: Duration, most: Duration) -> Result<bool, Fail> {
    let mut camera = Camera::new(area)?;
    let mut last = camera.take()?.to_vec();
    let start = Instant::now();
    let mut changed = start;
    while start.elapsed() < most {
        stop::check()?;
        let picture = camera.take()?;
        if !same(picture, &last) {
            last.copy_from_slice(picture);
            changed = Instant::now();
        } else if changed.elapsed() >= quiet {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The rectangle as it is now, and whether something is in it.
pub fn look(area: Area) -> Result<(Vec<u32>, bool), Fail> {
    let mut camera = Camera::new(area)?;
    let picture = camera.take()?.to_vec();
    let filled = is_filled(&picture, area.w as usize);
    Ok((picture, filled))
}

fn same(a: &[u32], b: &[u32]) -> bool {
    // The highest byte means nothing in a picture of the screen.
    a.iter().zip(b).all(|(a, b)| (a ^ b) & 0x00ff_ffff == 0)
}

/// Whether there are rows: at least one pixel in two hundred differs clearly from the one to its left. A blank list, a
/// window that fades in, or the plain sheet behind it have no such edges.
fn is_filled(picture: &[u32], width: usize) -> bool {
    let part = |pixel: u32, shift: u32| (pixel >> shift & 0xff) as i32;
    let edge = |pair: &[u32]| {
        [0, 8, 16]
            .iter()
            .any(|&s| (part(pair[0], s) - part(pair[1], s)).abs() > 24)
    };
    let edges: usize = picture
        .chunks_exact(width)
        .map(|row| row.windows(2).filter(|pair| edge(pair)).count())
        .sum();
    edges * 200 >= picture.len()
}

pub fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}
