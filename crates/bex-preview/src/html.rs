//! Web pages. Here it is only decided that a file is one; a browser control that the UI hosts draws it.

use std::{
    fs, io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};

use crate::{
    api::{Content, Cost, Fail, FileKind, Provider, Request, Tier},
    model::WebDoc,
    source::from_internet,
    text::Texts,
};

/// HTML. Quick tier: its source as text, which is there long before a browser has started. Full tier: [`Content::Web`].
pub struct WebPages;

/// A page that has to be copied to a temporary file first is no larger than this.
const MOST_COPIED: u64 = 32 << 20;

impl Provider for WebPages {
    fn name(&self) -> &'static str {
        "html"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Html
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        match tier {
            Tier::Quick => Texts.cost(tier, req),
            Tier::Full => Some(Cost::Heavy),
        }
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        if tier == Tier::Quick {
            return Texts.load(tier, req, emit);
        }
        let doc = match req.source.local_path() {
            Some(path) => WebDoc {
                file: path.to_path_buf(),
                from_internet: from_internet(path),
                temporary: None,
            },
            None => {
                let len = req.source.len();
                if len > MOST_COPIED {
                    return Err(Fail::TooLarge(len));
                }
                let bytes = req.source.read_up_to(0, len as usize, &req.cancel)?;
                let copy = Temporary::new(&bytes)?;
                WebDoc {
                    file: copy.0.clone(),
                    // Nobody knows where it is from.
                    from_internet: true,
                    temporary: Some(Arc::new(copy)),
                }
            }
        };
        emit(Content::Web(doc));
        Ok(())
    }
}

/// A file that is deleted when this goes away.
#[derive(Debug)]
struct Temporary(PathBuf);

impl Temporary {
    fn new(bytes: &[u8]) -> io::Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let folder = std::env::temp_dir().join("Bex").join("Preview");
        fs::create_dir_all(&folder)?;
        let id = std::process::id();
        loop {
            // Another Bex may have had the same number and crashed, so names can be taken.
            let path = folder.join(format!("{id}-{}.html", COUNT.fetch_add(1, Relaxed)));
            let mut file = match fs::File::create_new(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let copy = Self(path);
            io::Write::write_all(&mut file, bytes)?;
            return Ok(copy);
        }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.0) {
            log::debug!("a temporary page stays: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::request;

    #[test]
    fn a_page_without_a_path_is_copied_and_removed() {
        let req = request(*b"<html>hi", "a.html", (10, 10));
        let mut got = None;
        WebPages
            .load(Tier::Full, &req, &mut |content| got = Some(content))
            .unwrap();
        let Some(Content::Web(doc)) = got else {
            panic!()
        };
        assert!(doc.from_internet);
        assert_eq!(fs::read(&doc.file).unwrap(), b"<html>hi");
        let file = doc.file.clone();
        drop(doc);
        assert!(!file.exists());
    }
}
