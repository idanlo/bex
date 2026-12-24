//! Thumbnails, from the cache that Explorer fills and uses (windows-shell.md, section 4).

use std::{
    sync::{Arc, LazyLock, Weak},
    time::Duration,
};

use bex_core::{
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use windows::Win32::{
    Foundation::SIZE,
    UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_INCACHEONLY,
        SIIGBF_THUMBNAILONLY,
    },
};

use super::{
    super::error,
    bitmap::Bitmap,
    items::shell_name,
    launch::Shortcut,
    reach::{Look, SERVERS, is_shortcut, is_trusted, look},
};
use crate::{
    Image, Reply, ThumbnailRequest, Thumbnails,
    hangs::{StuckFiles, WaitsFor},
    pool::{Answer, Lost, Pool, Turn},
    win::pcwstr,
};

/// Making a thumbnail takes 20 to 400 ms, and up to a few seconds for a video. After this, its codec hangs.
const LIMIT: Duration = Duration::from_secs(5);

/// Files whose thumbnail never came.
static STUCK: LazyLock<StuckFiles> = LazyLock::new(StuckFiles::default);

/// Two threads that ask Windows for thumbnails, and two more for files on other computers. While one of those doesn't
/// answer, everything on this one still gets its thumbnails.
pub struct WindowsThumbnails {
    near: Arc<Pool>,
    far: Arc<Pool>,
}

impl WindowsThumbnails {
    pub fn new() -> Self {
        Self {
            near: Arc::new(Pool::new("bex-thumbs", 2, LIMIT)),
            far: Arc::new(Pool::new("bex-thumbs-far", 2, LIMIT)),
        }
    }
}

impl Thumbnails for WindowsThumbnails {
    fn thumbnail(&self, request: ThumbnailRequest, reply: Reply<Image>) {
        let wanted = Wanted {
            request,
            waits: WaitsFor::default(),
            answer: Answer::new(reply),
        };
        let this = wanted.clone();
        // Weak: a pool must not be kept alive by its own jobs.
        let (near, far) = (Arc::downgrade(&self.near), Arc::downgrade(&self.far));
        let job = move || {
            if let Some(seen) = this.check(None) {
                return this.find(near, seen);
            }
            if let Some(pool) = far.upgrade() {
                let again = this.clone();
                let lost = move |why| again.give_up(why, None);
                let job = move || {
                    let seen = this.check_far();
                    this.find(far, seen);
                };
                pool.post_or(Turn::First, job, lost);
            }
        };
        self.near
            .post_or(Turn::First, job, move |why| wanted.give_up(why, None));
    }
}

/// A request for a thumbnail.
#[derive(Clone)]
struct Wanted {
    request: ThumbnailRequest,
    waits: WaitsFor,
    answer: Answer<Image>,
}

impl Wanted {
    /// Whether the file is there and may be opened, or why not. `Ok(false)`: opening it would download something.
    /// `None` if a computer has to be asked for it that may not answer for a while, and `waits` isn't there.
    fn check(&self, waits: Option<&WaitsFor>) -> Option<Result<bool>> {
        let path = &self.request.path;
        if self.request.cancel.is_cancelled() {
            return Some(Err(Error::cancelled()));
        }
        if STUCK.contains(path) {
            return Some(Err(Error::unsupported()));
        }
        let seen = may_open(look(path, waits)?);
        if !is_shortcut(path) || !matches!(seen, Ok(true)) {
            return Some(seen);
        }
        // The shell shows the picture that a shortcut leads to. So the same goes for that one, and a server that has
        // nothing to do with this computer is not told who is signed in here.
        match Shortcut::read(path).map(|shortcut| shortcut.target) {
            Ok(Some(target)) if !is_shortcut(&target) && is_trusted(&target.to_shell(), path) => {
                Some(may_open(look(&target, waits)?))
            }
            Ok(_) => Some(Err(Error::unsupported())),
            Err(e) => Some(Err(e)),
        }
    }

    /// The same with time to wait.
    fn check_far(&self) -> Result<bool> {
        let seen = self.check(Some(&self.waits));
        seen.unwrap_or(Err(ErrorKind::Offline.into()))
    }

    /// Answers from the cache, or puts the slow way in the queue of `pool`.
    fn find(self, pool: Weak<Pool>, seen: Result<bool>) {
        let may_open = match seen {
            Ok(may_open) => may_open,
            Err(e) => return self.answer.send(Err(e)),
        };
        let cached = thumbnail(&self.request.path, self.request.size, true);
        // Where Explorer has only shown small pictures, a small one comes back when a large one was asked for.
        let enough = cached
            .as_ref()
            .is_ok_and(|image| image.width.max(image.height) >= side(self.request.size));
        if enough || self.request.cached_only || !may_open {
            let missing = |_| Error::new(ErrorKind::NotFound);
            return self.answer.send(cached.map_err(missing));
        }
        let Some(pool) = pool.upgrade() else { return };
        let small = cached.ok();
        let (this, instead) = (self.clone(), small.clone());
        // Whatever is in the cache for other rows comes first.
        pool.post_or(
            Turn::Last,
            move || this.make(small),
            move |why| self.give_up(why, instead),
        );
    }

    /// Has Windows make the thumbnail. `small` is what was in the cache, which is better than nothing.
    fn make(self, small: Option<Image>) {
        // Again, because this may have waited for a while.
        let made = self.check_far().and_then(|may_open| {
            if !may_open {
                return Err(ErrorKind::NotFound.into());
            }
            let made = thumbnail(&self.request.path, self.request.size, false);
            if made
                .as_ref()
                .map_or_else(|e| e.kind() == ErrorKind::Offline, |_| true)
            {
                STUCK.remove(&self.request.path); // if it was put there meanwhile: it was only slow
            }
            made
        });
        self.answer.send(match (made, small) {
            (Err(e), Some(small)) if !e.is_cancelled() => Ok(small),
            (made, _) => made,
        });
    }

    fn give_up(self, why: Lost, small: Option<Image>) {
        let mut e = why.error();
        if why == Lost::Hangs {
            if let Some(server) = self.waits.who() {
                SERVERS.add(server);
                e = ErrorKind::Offline.into();
            } else {
                STUCK.add(&self.request.path);
                e = Error::unsupported();
            }
        }
        self.answer.send(small.ok_or(e));
    }
}

/// `Ok(false)`: opening it would download it.
fn may_open(looked: Look) -> Result<bool> {
    match looked {
        Look::Is(attrs) => Ok(!attrs.is_dehydrated()),
        Look::Gone(e) => Err(e),
        Look::Silent => Err(ErrorKind::Offline.into()),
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
    // The alpha is straight as it comes (measured for PNG, WebP, GIF, TIFF and ICO), whatever is said about it
    // elsewhere. Pictures of other types come without holes.
    let pixels = image.pixels.as_chunks_mut::<4>().0;
    let empty = pixels.iter().all(|pixel| pixel[3] == 0);
    if empty && !knows_alpha(path) && pixels.iter().any(|pixel| pixel[..3] != [0; 3]) {
        // Made by a codec that has no alpha and left it at zero.
        pixels.iter_mut().for_each(|pixel| pixel[3] = 255);
    }
    Ok(image)
}

/// Whether a picture of this type can be transparent on purpose.
fn knows_alpha(path: &LocalPath) -> bool {
    let extension = path.file_name().map_or(String::new(), |name| {
        String::from_utf8_lossy(name.extension()).to_ascii_lowercase()
    });
    ALPHA.contains(&extension.as_str())
}

const ALPHA: [&str; 11] = [
    "png", "webp", "gif", "ico", "cur", "tif", "tiff", "heic", "heif", "avif", "svg",
];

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
