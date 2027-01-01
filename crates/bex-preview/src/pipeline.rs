//! The preview pipeline: from "this item is selected" to something to draw, without ever making the UI wait.
//!
//! A [`Session`] belongs to one window and lives on its main thread. Everything it does there is quick; files are read
//! and decoded on its own few threads, which exist only while there is something to preview.
//!
//! # How the UI uses it
//!
//! 1. [`Session::new`] with a notifier: any thread may call it, and it should make the main thread call
//!    [`Session::poll`] soon. Nothing else needs a timer: rests, spinners and the end of idle threads come the same way.
//! 2. When the selection changes: [`Session::show`], with the neighbours to load ahead ([`nearby`] says which).
//! 3. When `poll` returns `true`, draw again from [`Session::view`].
//! 4. While drawing a document, say which part is visible: [`show_lines`](Session::show_lines),
//!    [`show_rows`](Session::show_rows), [`show_pages`](Session::show_pages). Cheap to call in every frame.
//! 5. After `poll`, hand [`Session::take_dropped`] to `drop_image`, or their textures stay on the graphics card.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use bex_preview::{Bitmap, pipeline::{Env, Item, Preview, Session, State}};
//! # fn redraw() {} fn draw(_: &Arc<Bitmap>) {} fn skeleton() {}
//! # fn example(env: Env, item: Item, wake: impl Fn() + Send + Sync + 'static) {
//! let mut session = Session::new(env, wake, |bitmap| Arc::new(bitmap)); // with GPUI: into a `RenderImage`
//! session.set_size((1200, 1600), true);
//! session.show(item, Vec::new());
//! // ... in the task that `wake` wakes, on the main thread:
//! if session.poll() {
//!     redraw();
//! }
//! // ... while drawing:
//! let view = session.view();
//! match view.preview {
//!     Some(Preview::Picture(picture)) => draw(&picture.image),
//!     Some(_) => {}
//!     None if view.state == State::Waiting => skeleton(),
//!     None => {}
//! }
//! # }
//! ```

mod alarm;
mod load;
mod pool;
mod rules;
mod session;
mod shown;

use std::{sync::Arc, time::Duration};

use bex_core::Backends;
use bex_platform::Thumbnails;

pub use load::Item;
pub use rules::{Rules, nearby};
pub use session::Session;
#[cfg(windows)]
pub(crate) use session::unreadable;
pub use shown::{Card, Pages, Picture, Preview, Sound};

use crate::{
    api::{Fact, FileKind, Provider},
    registry,
    source::BlockCache,
};

/// Told when there is something for [`Session::poll`]. Called on any thread, and not again before `poll` has run.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// What a session needs from the rest of Bex. Windows share all of it by cloning.
#[derive(Clone)]
pub struct Env {
    /// Where files are read from.
    pub backends: Backends,
    /// Blocks of remote files.
    pub blocks: BlockCache,
    /// The shell's thumbnails: something to show at once, and posters of videos. `None` goes without.
    pub thumbnails: Option<Arc<dyn Thumbnails>>,
    /// Who shows what: [`registry::providers`].
    pub providers: Arc<[Arc<dyn Provider>]>,
    /// The timing and the limits.
    pub rules: Rules,
}

impl Env {
    /// With all providers and the usual rules.
    pub fn new(backends: Backends) -> Self {
        Self {
            backends,
            blocks: BlockCache::default(),
            thumbnails: None,
            providers: registry::providers().into(),
            rules: Rules::default(),
        }
    }
}

/// What to draw now.
pub struct View<'a, P> {
    /// The item that is selected. Its name, icon, size and date are always right, whatever `preview` shows.
    pub item: Option<&'a Item>,
    /// The content. **Not always of `item`**: see [`State::Previous`].
    pub preview: Option<&'a Preview<P>>,
    /// What the file is that `preview` shows, by its content and not only by its name. `None` until it has been opened.
    pub kind: Option<FileKind>,
    /// The item that `preview` shows, if there is one: `item`, or with [`State::Previous`] one from before.
    pub preview_of: Option<&'a Item>,
    /// With [`State::Previous`], for how long the item in `preview_of` has not been selected any more.
    pub outdated: Option<Duration>,
    /// `preview` is of the file as it was before it changed, and the new one is being loaded.
    pub is_old: bool,
    /// Facts about the item that the list doesn't have.
    pub facts: &'a [Fact],
    /// How far things are.
    pub state: State,
}

/// How far a preview is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No item.
    Nothing,
    /// There is nothing to show yet: a skeleton. No spinner.
    Waiting,
    /// The same for a while now: a spinner is in order.
    Slow,
    /// `preview` is still one from before, so that nothing flickers: of the item in [`View::preview_of`].
    ///
    /// It goes a tenth of a second after its item was left ([`Rules::hold_previous`]), also while a key is held and
    /// others are selected meanwhile. Then there is nothing to show until something of the selected item is there.
    Previous,
    /// `preview` is of this item, but something better is coming.
    Loading,
    /// This is it.
    Ready,
}

/// Counts for tests and for measuring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Counters {
    /// Calls of `show` with a new item.
    pub shown: u64,
    /// Answered from the store.
    pub from_store: u64,
    /// Answered by a load that was already under way because the item was near.
    pub from_ahead: u64,
    /// Jobs that a worker began.
    pub started: u64,
    /// Of those, cancelled before they ended.
    pub cancelled: u64,
    /// Jobs replaced by a newer one before a worker began them.
    pub replaced: u64,
    /// The most jobs that ever waited at the same time.
    pub most_waiting: usize,
    /// Neighbours that a worker began to load.
    pub ahead: u64,
    /// Threads given up because a decoder didn't react.
    pub given_up: u64,
}
