//! What is in a folder, and how much.

use std::{
    ops::ControlFlow,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{Backend, Cancel, Location};

use super::{About, Builder};
use crate::api::{Content, Cost, Fail, FileKind, Provider, Reach, Request, Tier};

/// Folders. Quick tier: the items directly inside. Full tier: everything below, counted while you wait.
///
/// Only folders on this computer are counted: over a network it would take minutes and cost the server.
pub struct Folders;

/// Between two times the UI hears about it.
const PROGRESS: Duration = Duration::from_millis(100);

/// Folders that take longer to count than this are left at what was found: the Storage tab is for those.
const LONGEST: Duration = Duration::from_secs(20);

/// Items below the first level that are listed too. The rest is only counted.
const MOST_BELOW: usize = 5_000;

impl Provider for Folders {
    fn name(&self) -> &'static str {
        "folder"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Folder
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        match (tier, req.source.reach()) {
            (Tier::Quick, Reach::Local) => Some(Cost::Fast),
            (Tier::Full, Reach::Local) => Some(Cost::Heavy),
            (Tier::Quick, _) => None,
            (Tier::Full, _) => Some(Cost::Slow),
        }
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let (backend, at) = req.source.folder().ok_or(Fail::Unsupported)?;
        let mut tree = Builder::default();
        let deep = tier == Tier::Full && req.source.reach() == Reach::Local;
        tree.totals.shallow = tier == Tier::Full && !deep;
        let mut told = Instant::now();
        let mut waiting = list(&**backend, at, None, &mut tree, &req.cancel, &mut |tree| {
            if !deep && told.elapsed() > PROGRESS {
                emit(Content::Tree(Arc::new(tree.snapshot(false))));
                told = Instant::now();
            }
        })?;
        emit(Content::Tree(Arc::new(
            tree.snapshot(!deep && tier == Tier::Full),
        )));
        if !deep {
            return Ok(());
        }
        // Level by level, so that the sizes of all folders grow together.
        let start = Instant::now();
        let mut pause = PROGRESS;
        let mut next = 0;
        while let Some((folder, id)) = waiting.get(next).cloned() {
            next += 1;
            if next > 10_000 {
                waiting.drain(..next); // what is done
                next = 0;
            }
            req.cancel.check()?;
            // A folder that can't be opened counts as empty, as it does in Explorer.
            match list(
                &**backend,
                &folder,
                Some(id),
                &mut tree,
                &req.cancel,
                &mut |_| {},
            ) {
                Ok(more) => waiting.extend(more),
                Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                Err(_) => {}
            }
            if start.elapsed() > LONGEST {
                tree.totals.cut = true;
                break;
            }
            if told.elapsed() > pause {
                let now = Instant::now();
                emit(Content::Tree(Arc::new(tree.snapshot(false))));
                told = Instant::now();
                // Never more than a tenth of the time.
                pause = PROGRESS.max((told - now) * 10);
            }
        }
        emit(Content::Tree(Arc::new(tree.snapshot(true))));
        Ok(())
    }
}

/// Lists one folder into the tree. Returns the folders in it, each with the item its size belongs to.
fn list(
    backend: &dyn Backend,
    at: &Location,
    parent: Option<u32>,
    tree: &mut Builder,
    cancel: &Cancel,
    batch: &mut dyn FnMut(&Builder),
) -> Result<Vec<(Location, u32)>, Fail> {
    let mut folders = Vec::new();
    backend.list(at, cancel, &mut |entries| {
        for entry in entries {
            let folder = entry.kind.is_container();
            let about = About {
                folder,
                size: entry.size,
                packed: None,
                modified: entry.modified,
                ..About::default()
            };
            let listed = parent.is_none() || tree.nodes.len() < MOST_BELOW;
            let id = if listed {
                tree.add(parent, &entry.name.display(), about)
            } else {
                tree.add_size(parent, about);
                None
            };
            // Links can lead in circles, and listing what is only in the cloud asks the provider for it.
            if folder
                && !entry.attrs.is_link()
                && entry.attrs.can_read_unasked()
                && let Some(below) = at.child(entry.name.as_ref(), entry.kind)
            {
                match id.or(parent) {
                    Some(id) => folders.push((below, id)),
                    // Too many at the top to list, so nothing would say how much is in this one.
                    None => tree.totals.cut |= !tree.totals.shallow,
                }
            }
        }
        batch(tree);
        ControlFlow::Continue(())
    })?;
    Ok(folders)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::TreeDoc, source::FolderSource, testing::request_for, tree::draw};
    use bex_core::{
        Attrs,
        testing::{MemBackend, at},
    };

    fn load(disk: &MemBackend, tier: Tier, reach: Reach) -> Vec<Arc<dyn TreeDoc>> {
        let source = FolderSource {
            backend: Arc::new(disk.clone()),
            at: at(r"C:\top"),
            reach,
        };
        let req = request_for(Arc::new(source), FileKind::Folder, "top", (1, 1));
        let mut got = Vec::new();
        Folders
            .load(tier, &req, &mut |content| match content {
                Content::Tree(tree) => got.push(tree),
                other => panic!("{other:?}"),
            })
            .unwrap();
        got
    }

    fn sample() -> MemBackend {
        let disk = MemBackend::new();
        for folder in [
            r"C:\top",
            r"C:\top\a",
            r"C:\top\a\b",
            r"C:\top\cloud",
            r"C:\top\loop",
        ] {
            disk.add_dir(&at(folder));
        }
        disk.edit(&at(r"C:\top\cloud"), |e| e.attrs |= Attrs::DEHYDRATED);
        disk.add_file(&at(r"C:\top\cloud\5.txt"), vec![0; 1000]);
        disk.edit(&at(r"C:\top\loop"), |e| e.attrs |= Attrs::JUNCTION);
        disk.add_file(&at(r"C:\top\1.txt"), vec![0; 10]);
        disk.add_file(&at(r"C:\top\a\2.txt"), vec![0; 20]);
        disk.add_file(&at(r"C:\top\a\b\3.txt"), vec![0; 30]);
        disk.add_file(&at(r"C:\top\loop\4.txt"), vec![0; 1000]);
        disk
    }

    #[test]
    fn counts_what_is_below() {
        let docs = load(&sample(), Tier::Full, Reach::Local);
        assert!(!docs[0].summary().complete);
        assert_eq!(docs[0].children(None).len(), 4);
        let last = docs.last().unwrap();
        assert_eq!(
            draw(&**last),
            [
                "a/ 50",
                "a/b/ 30",
                "a/b/3.txt 30",
                "a/2.txt 20",
                "cloud/ 0",
                "loop/ 0",
                "1.txt 10"
            ]
        );
        let summary = last.summary();
        assert_eq!((summary.files, summary.folders, summary.size), (3, 4, 60));
        assert!(summary.complete && !summary.cut && !summary.shallow);
    }

    #[test]
    fn only_the_first_level_when_far_or_quick() {
        let far = load(&sample(), Tier::Full, Reach::Remote);
        assert_eq!(far.len(), 1);
        assert_eq!(far[0].summary().files, 1);
        assert!(far[0].summary().complete && far[0].summary().shallow);
        let quick = load(&sample(), Tier::Quick, Reach::Local);
        assert_eq!(quick[0].children(None).len(), 4);
        assert!(!quick[0].summary().complete);
    }

    #[test]
    fn many_files_below_are_counted() {
        let disk = sample();
        for i in 0..MOST_BELOW + 100 {
            disk.add_file(&at(&format!(r"C:\top\a\b\n{i}")), vec![0; 2]);
        }
        let docs = load(&disk, Tier::Full, Reach::Local);
        let summary = docs.last().unwrap().summary();
        assert_eq!(summary.files, 3 + MOST_BELOW as u64 + 100);
        assert_eq!(summary.size, 60 + 2 * (MOST_BELOW as u64 + 100));
        assert!(summary.complete && !summary.cut);
        let a = &docs.last().unwrap().children(None)[0];
        assert_eq!((&*a.name, a.size), ("a", summary.size - 10));
    }
}
