//! An open deck: its slide list, and the parts slides share, each read once when first needed.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use super::{
    color::Palette,
    package::{Package, Rel, rels_name, resolve},
    paint::EMU,
    theme::Theme,
    xml::{Doc, El},
};
use crate::api::{ByteSource, Cancel, Fail};

/// XML larger than this is not a slide. Parsing it would hold a worker for seconds.
const MAX_XML: usize = 128 << 20;

/// A parsed XML part with its links.
pub struct Part {
    pub doc: Doc,
    rels: Vec<Rel>,
}

impl Part {
    /// The link with this id.
    pub fn rel(&self, id: &str) -> Option<&Rel> {
        self.rels.iter().find(|rel| &*rel.id == id)
    }

    /// The first link of this kind that stays inside the file.
    pub fn rel_of(&self, kind: &str) -> Option<&Rel> {
        self.rels
            .iter()
            .find(|rel| &*rel.kind == kind && !rel.external)
    }

    fn byte_len(&self) -> usize {
        self.doc.byte_len() + self.rels.len() * 128
    }
}

/// A slide with everything it inherits from.
pub struct Sheets {
    pub slide: Arc<Part>,
    pub layout: Option<Arc<Part>>,
    pub master: Option<Arc<Part>>,
    pub theme: Arc<Theme>,
    /// The theme's colours as this slide sees them.
    pub palette: Palette,
}

/// An open deck.
pub struct Deck {
    pub package: Package,
    pub presentation: Arc<Part>,
    /// The slides' parts, in order.
    slides: Vec<Arc<str>>,
    /// The size of every slide, in points.
    pub size: (f32, f32),
    /// What the first slide is numbered.
    pub first_number: i64,
    /// Layouts, masters and other parts that several slides use. Slides themselves are not kept: reading one again
    /// takes a fraction of a millisecond.
    shared: Mutex<HashMap<Arc<str>, Arc<Part>>>,
    themes: Mutex<HashMap<Arc<str>, Arc<Theme>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // The maps are never left half changed, so a panic elsewhere does not spoil them.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Deck {
    /// Opens a deck: the zip directory, the presentation part and nothing else.
    pub fn open(source: Arc<dyn ByteSource>, cancel: &Cancel) -> Result<Deck, Fail> {
        let package = Package::open(source, cancel)?;
        let main = main_part(&package, cancel)?;
        let presentation = Arc::new(read_part(&package, &main, cancel)?);
        let root = presentation.doc.root();
        if root.name() != "presentation" {
            // A Word or Excel file under the wrong name.
            return Err(Fail::Unsupported);
        }
        let slides = root
            .child("sldIdLst")
            .into_iter()
            .flat_map(El::children)
            .filter_map(|el| presentation.rel(el.attr("r:id")?))
            .filter(|rel| !rel.external)
            .map(|rel| rel.target.clone())
            .collect();
        let size = slide_size(root);
        let first_number = root
            .attr("firstSlideNum")
            .and_then(|text| text.parse().ok())
            .unwrap_or(1);
        Ok(Deck {
            package,
            slides,
            size,
            first_number,
            presentation,
            shared: Mutex::default(),
            themes: Mutex::default(),
        })
    }

    pub fn slide_count(&self) -> usize {
        self.slides.len()
    }

    /// Reads a slide and finds its layout, master and theme.
    pub fn sheets(&self, index: usize, cancel: &Cancel) -> Result<Sheets, Fail> {
        let name = self.slides.get(index).ok_or(Fail::Damaged)?;
        let slide = Arc::new(read_part(&self.package, name, cancel)?);
        // A slide whose layout is damaged is still worth showing.
        let follow = |part: Option<&Arc<Part>>, kind| -> Result<Option<Arc<Part>>, Fail> {
            match part.and_then(|part| part.rel_of(kind)) {
                Some(rel) => self.shared(&rel.target, cancel),
                None => Ok(None),
            }
        };
        let layout = follow(Some(&slide), "slideLayout")?;
        let master = match follow(layout.as_ref(), "slideMaster")? {
            None => follow(Some(&self.presentation), "slideMaster")?,
            found => found,
        };
        let theme = match master.as_ref().and_then(|part| part.rel_of("theme")) {
            Some(rel) => self.theme(&rel.target, cancel)?,
            None => Arc::new(Theme::new(None)),
        };
        let mut palette = theme.palette.clone();
        if let Some(map) = master.as_ref().and_then(|m| m.doc.root().child("clrMap")) {
            palette.read_map(map);
        }
        // The slide's own colour map counts, then its layout's.
        let over = [Some(&slide), layout.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|part| {
                let own = part.doc.root().child("clrMapOvr")?;
                own.child("overrideClrMapping")
            });
        if let Some(map) = over {
            palette.read_map(map);
        }
        Ok(Sheets {
            slide,
            layout,
            master,
            theme,
            palette,
        })
    }

    /// A part that others will want again. `None` if it is missing or damaged.
    pub fn shared(&self, name: &Arc<str>, cancel: &Cancel) -> Result<Option<Arc<Part>>, Fail> {
        if let Some(part) = lock(&self.shared).get(name) {
            return Ok(Some(part.clone()));
        }
        match self.part(name, cancel)? {
            Some(part) => {
                lock(&self.shared).insert(name.clone(), part.clone());
                Ok(Some(part))
            }
            None => Ok(None),
        }
    }

    /// A part that only one slide uses. `None` if it is missing or damaged.
    pub fn part(&self, name: &str, cancel: &Cancel) -> Result<Option<Arc<Part>>, Fail> {
        match read_part(&self.package, name, cancel) {
            Ok(part) => Ok(Some(Arc::new(part))),
            Err(Fail::Cancelled) => Err(Fail::Cancelled),
            Err(error) => {
                log::debug!("pptx: {name}: {error}");
                Ok(None)
            }
        }
    }

    fn theme(&self, name: &Arc<str>, cancel: &Cancel) -> Result<Arc<Theme>, Fail> {
        if let Some(theme) = lock(&self.themes).get(name) {
            return Ok(theme.clone());
        }
        let theme = Arc::new(Theme::new(self.part(name, cancel)?));
        lock(&self.themes).insert(name.clone(), theme.clone());
        Ok(theme)
    }

    /// The styles tables name, if the deck stores any.
    pub fn table_styles(&self, cancel: &Cancel) -> Result<Option<Arc<Part>>, Fail> {
        match self.presentation.rel_of("tableStyles") {
            Some(rel) => self.shared(&rel.target, cancel),
            None => Ok(None),
        }
    }

    /// The size of a deck's slides without opening the deck. `None` if that cannot be read.
    pub fn slide_size(package: &Package, cancel: &Cancel) -> Option<(f32, f32)> {
        let main = main_part(package, cancel).ok()?;
        let doc = Doc::parse(&package.read(&main, cancel).ok()?, cancel).ok()?;
        Some(slide_size(doc.root()))
    }

    /// The small picture of the first slide that PowerPoint saves with a deck.
    pub fn thumbnail(package: &Package, cancel: &Cancel) -> Option<Arc<str>> {
        read_rels(package, "", cancel)
            .ok()?
            .into_iter()
            .find(|rel| &*rel.kind == "thumbnail" && !rel.external)
            .map(|rel| rel.target)
            .filter(|name| package.has(name))
    }

    /// Bytes this holds.
    pub fn byte_len(&self) -> usize {
        let shared: usize = lock(&self.shared)
            .values()
            .map(|part| part.byte_len())
            .sum();
        self.package.byte_len() + self.presentation.byte_len() + shared
    }
}

/// The name of the part that lists the slides.
fn main_part(package: &Package, cancel: &Cancel) -> Result<Arc<str>, Fail> {
    let main = read_rels(package, "", cancel)?
        .into_iter()
        .find(|rel| &*rel.kind == "officeDocument" && !rel.external);
    Ok(main.map_or_else(|| "ppt/presentation.xml".into(), |rel| rel.target))
}

/// What a presentation says about the size of its slides, in points.
fn slide_size(presentation: El<'_>) -> (f32, f32) {
    let size = presentation.child("sldSz");
    let side = |name, default| {
        let side = size.and_then(|el| el.num(name)).unwrap_or(default);
        // PowerPoint allows 1 to 56 inches.
        (side * EMU).clamp(36.0, 8064.0)
    };
    (side("cx", 9_144_000.0), side("cy", 6_858_000.0))
}

fn read_part(package: &Package, name: &str, cancel: &Cancel) -> Result<Part, Fail> {
    let bytes = package.read(name, cancel)?;
    if bytes.len() > MAX_XML {
        return Err(Fail::TooLarge(bytes.len() as u64));
    }
    Ok(Part {
        doc: Doc::parse(&bytes, cancel)?,
        rels: read_rels(package, name, cancel)?,
    })
}

/// A part's links. None at all if the list is missing or damaged, which only loses pictures and inheritance. Fails
/// only when cancelled, so that a part without its links is never kept by mistake.
fn read_rels(package: &Package, part: &str, cancel: &Cancel) -> Result<Vec<Rel>, Fail> {
    let name = rels_name(part);
    if !package.has(&name) {
        return Ok(Vec::new());
    }
    let doc = match package
        .read(&name, cancel)
        .and_then(|bytes| Doc::parse(&bytes, cancel))
    {
        Ok(doc) => doc,
        Err(Fail::Cancelled) => return Err(Fail::Cancelled),
        Err(_) => return Ok(Vec::new()),
    };
    let rels = doc
        .root()
        .all("Relationship")
        .filter_map(|el| {
            let target = el.attr("Target")?;
            let external = el.attr("TargetMode") == Some("External");
            Some(Rel {
                id: el.attr("Id")?.into(),
                kind: el.attr("Type")?.rsplit('/').next()?.into(),
                target: if external {
                    target.into()
                } else {
                    resolve(part, target).into()
                },
                external,
            })
        })
        .collect();
    Ok(rels)
}
