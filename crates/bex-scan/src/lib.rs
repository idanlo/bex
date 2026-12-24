//! What takes up space, and finding files by name. No UI in here.
//!
//! | Question | Answer |
//! | --- | --- |
//! | What is in this place and what does it take? | [`Scan`] reads it on several threads and gives a [`Tree`] |
//! | What was in it yesterday? | [`Saved`]: a finished scan in a file, which [`Scan::resume`] shows at once and updates |
//! | What matters in it? | [`Overview`]: the few hundred items for the map and the list of largest items |
//! | Where does each of them go? | [`Overview::layout`]: the tiles of the treemap, and [`map`] for hits, arrow keys and a window that is being resized |
//! | Where is the file called …? | [`Search`] walks a folder and hands over what it finds |
//!
//! Places are drives, folders, shares, and buckets and prefixes in S3: anything that
//! [`Backends`](bex_core::backend::Backends) has a backend for. Disks are read directly instead, which is quicker, and
//! gives the sizes on disk also of the files whose folder is wrong about them.
//!
//! What is never done: entering junctions and links, which can lead in circles; reading what is in a file; and listing
//! a folder that is only in the cloud, which would make the provider fetch it.

mod category;
pub mod map;
mod overview;
mod scan;
mod search;
mod source;
#[cfg(test)]
mod testing;
mod tree;
mod walk;

pub use category::Category;
pub use overview::{Group, Item, Overview, Rest, Show};
pub use scan::{Phase, Saved, Scan, Status};
pub use search::{Found, Hit, Query, Search, Summary};
pub use tree::{FolderState, NodeId, SizeBy, Tree, Usage};
