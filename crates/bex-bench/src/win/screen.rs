//! The yardstick: pixels of the screen, sampled as fast as Windows gives them, from an input to the last change.

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, ReleaseDC, SRCCOPY,
    SelectObject,
};

use super::desktop::{self, Window};
use crate::{Fail, data::Random, stop};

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
    /// Whose windows were at the corners and in the middle of the rectangle then.
    owners: [Option<Window>; 5],
}

/// What happened in the rectangle after an action.
pub struct Seen {
    pub changes: Vec<Change>,
    /// Milliseconds between two looks, usually.
    pub every: f64,
    /// The longest time without a look.
    pub longest: f64,
    /// It came to rest. If not, the last change is only the one before the kit gave up.
    pub is_settled: bool,
    width: usize,
}

impl Seen {
    /// Whether every picture with something in it showed only these windows. A reminder that came up over the list is
    /// not a list.
    pub fn is_only_of(&self, windows: &[Window]) -> bool {
        let filled = self.changes.iter().filter(|change| change.filled);
        filled
            .flat_map(|change| change.owners)
            .all(|owner| owner.is_some_and(|owner| windows.contains(&owner)))
    }

    /// When rows could be read as well as at the end: a new window fades in, and its first rows are very faint.
    pub fn clear(&self) -> Option<f64> {
        let end = strength(&self.changes.last()?.picture, self.width);
        self.changes
            .iter()
            .find(|change| change.filled && strength(&change.picture, self.width) >= end * 0.95)
            .map(|change| change.at)
    }
}

/// How dark the text is: the difference between neighbours that only one pixel in 200 is above.
fn strength(picture: &[u32], width: usize) -> f64 {
    let grey = |pixel: u32| ((pixel >> 16 & 0xff) + (pixel >> 8 & 0xff) + (pixel & 0xff)) / 3;
    let mut counts = [0usize; 256];
    for row in picture.chunks_exact(width) {
        for pair in row.windows(2) {
            counts[grey(pair[0]).abs_diff(grey(pair[1])) as usize] += 1;
        }
    }
    let (mut left, mut at) = (picture.len() / 200, 255);
    while at > 0 && counts[at] <= left {
        left -= counts[at];
        at -= 1;
    }
    at as f64
}

/// The part of the pixels that differ, from 0 to 1.
pub fn difference(a: &[u32], b: &[u32]) -> f64 {
    let differ = a
        .iter()
        .zip(b)
        .filter(|(a, b)| (*a ^ *b) & 0x00ff_ffff != 0);
    differ.count() as f64 / a.len().max(1) as f64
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
///
/// A look comes back in step with the display. A person's key does not, so there is a wait by chance of up to one picture
/// between the last look and the start.
pub fn watch(
    area: Area,
    until: Until,
    act: impl FnOnce() -> Result<(), Fail>,
) -> Result<Seen, Fail> {
    let mut camera = Camera::new(area)?;
    let picture = 1_000_000 / super::facts::refresh_rate().unwrap_or(60).max(1);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos() as u64);
    let chance = Random::new(9, seed).next() % u64::from(picture);
    let before = camera.take()?.to_vec();
    std::thread::sleep(Duration::from_micros(chance));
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
    let mut is_settled = false;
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
                owners: desktop::owners(area),
            });
            changed = Some(now);
        }
        let good = !until.filled || changes.last().is_some_and(|change| change.filled);
        if good && changed.is_some_and(|at| now - at >= until.quiet) {
            is_settled = true;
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
        is_settled,
        width: area.w as usize,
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
