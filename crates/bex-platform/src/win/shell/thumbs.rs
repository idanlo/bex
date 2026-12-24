//! Thumbnails, from the cache that Explorer fills and uses (windows-shell.md, section 4).

use std::time::Duration;

use bex_core::{
    entry::Attrs,
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use windows::Win32::{
    Foundation::SIZE,
    Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES},
    UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_INCACHEONLY,
        SIIGBF_THUMBNAILONLY,
    },
};

use super::{super::error, bitmap::Bitmap, items::shell_name};
use crate::{
    Image, Reply, ThumbnailRequest, Thumbnails,
    pool::{Answer, Pool, Turn},
    win::pcwstr,
};

/// Making a thumbnail takes 20 to 400 ms, and up to a few seconds for a video. After this, its codec hangs.
const LIMIT: Duration = Duration::from_secs(5);

/// Two threads that ask Windows for thumbnails.
pub struct WindowsThumbnails(std::sync::Arc<Pool>);

impl WindowsThumbnails {
    pub fn new() -> Self {
        Self(std::sync::Arc::new(Pool::new("bex-thumbs", 2, LIMIT)))
    }
}

impl Thumbnails for WindowsThumbnails {
    fn thumbnail(&self, request: ThumbnailRequest, reply: Reply<Image>) {
        let answer = Answer::new(reply);
        // Weak: a pool must not be kept alive by its own jobs.
        let pool = std::sync::Arc::downgrade(&self.0);
        self.0.post(Turn::First, move || {
            if request.cancel.is_cancelled() {
                return answer.send(Err(Error::cancelled()));
            }
            // SAFETY: the path ends with a zero.
            let attributes = unsafe { GetFileAttributesW(pcwstr(&request.path.to_win32())) };
            if attributes == INVALID_FILE_ATTRIBUTES {
                let e = error(windows::core::Error::from_thread());
                return answer.send(Err(e));
            }
            let cached = thumbnail(&request.path, request.size, true);
            // Making one would download the file.
            let away = Attrs::from_windows(attributes, 0).is_dehydrated();
            // Where Explorer has only shown small pictures, a small one comes back when a large one was asked for.
            let enough = cached
                .as_ref()
                .is_ok_and(|image| image.width.max(image.height) >= side(request.size));
            if enough || request.cached_only || away {
                return answer.send(cached.map_err(|_| Error::new(ErrorKind::NotFound)));
            }
            let Some(pool) = pool.upgrade() else { return };
            // Whatever is in the cache for other rows comes first.
            pool.post(Turn::Last, move || {
                answer.send(if request.cancel.is_cancelled() {
                    Err(Error::cancelled())
                } else {
                    // The small one is better than none.
                    thumbnail(&request.path, request.size, false).or_else(|e| cached.map_err(|_| e))
                });
            });
        });
    }
}

/// Windows keeps thumbnails up to this size.
fn side(size: u32) -> u32 {
    size.clamp(16, 2560)
}

fn thumbnail(path: &LocalPath, size: u32, cached_only: bool) -> Result<Image> {
    let name = shell_name(path)?;
    let mut flags: SIIGBF = SIIGBF_THUMBNAILONLY; // or an icon would come back, and be taken for the picture
    if cached_only {
        flags |= SIIGBF_INCACHEONLY;
    }
    let side = side(size) as i32;
    // SAFETY: the name ends with a zero. The bitmap belongs to us.
    let bitmap = unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(pcwstr(&name), None).map_err(error)?;
        item.GetImage(SIZE { cx: side, cy: side }, flags)
            .map_err(failure)?
    };
    let mut image = Bitmap(bitmap).image()?;
    if image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel[3] == 0)
    {
        // Made by a codec that knows no alpha and left it empty.
        image
            .pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
        return Ok(image);
    }
    Ok(image.with_straight_alpha())
}

fn failure(e: windows::core::Error) -> Error {
    /// `STG_E_FILENOTFOUND`: not in the cache.
    const NOT_CACHED: u32 = 0x8003_0002;
    match e.code().0 as u32 {
        NOT_CACHED => ErrorKind::NotFound.into(),
        // WTS_E_FAILEDEXTRACTION and its neighbours: no codec, or not for this file. Nothing is wrong with Bex.
        code @ 0x8004_B200..=0x8004_B2FF => Error::unsupported().with_code(code),
        _ => error(e),
    }
}
