//! How a folder is shown: order, filter, hidden items.

use memchr::memmem;

use super::group::Grouping;
use crate::{entry::Attrs, name::NameRef, wtf8};

/// The column that decides the order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortBy {
    /// Names, with numbers in them compared as numbers.
    #[default]
    Name,
    /// Date modified.
    Modified,
    /// Date created.
    Created,
    /// Size. Folders whose size nobody counted come last, in both directions.
    Size,
    /// The text in the Type column, not the extension.
    Type,
    /// The order in which items arrived: relevance, when a search pushes its best hits first.
    Arrival,
    /// The folder an item is in, for search results. In an ordinary folder this is name order.
    Folder,
    /// The storage class of S3 objects, by its name. Items without one come last.
    StorageClass,
}

/// A complete sort order. Items that are equal in the chosen column are always in name order, A to Z.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sort {
    /// The column.
    pub by: SortBy,
    /// Largest, newest or Z first.
    pub descending: bool,
    /// All folders before all files, in both directions.
    pub folders_first: bool,
}

impl Sort {
    /// The order a first click on a column header gives (ux-spec.md, sections 4 and 10): names and types from A to Z
    /// with folders first, dates and sizes from the top with folders in between, because a new or big folder is what
    /// people look for then. The order of arrival is kept as it is, and so is what lies in one folder.
    pub fn new(by: SortBy) -> Self {
        let from_the_top = matches!(by, SortBy::Modified | SortBy::Created | SortBy::Size);
        Self {
            by,
            descending: from_the_top,
            folders_first: matches!(by, SortBy::Name | SortBy::Type | SortBy::StorageClass),
        }
    }

    /// The other direction: a second click on the header.
    pub fn reversed(self) -> Self {
        Self {
            descending: !self.descending,
            ..self
        }
    }
}

impl Default for Sort {
    fn default() -> Self {
        Self::new(SortBy::Name)
    }
}

/// Everything that decides which items are shown, and in which order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewOptions {
    /// The order.
    pub sort: Sort,
    /// Rows under headers. Each group is in the order of `sort`.
    pub group: Option<Grouping>,
    /// Show only names that contain every word of this text, in any order, ignoring case and accents. A word with `*`
    /// or `?` must match the whole name instead, so `*.pdf` finds PDF files. Empty: no filter.
    pub filter: String,
    /// Show hidden items.
    pub show_hidden: bool,
    /// Show items that are hidden *and* system: Windows' own protected files. Needs `show_hidden` as well.
    pub show_protected: bool,
}

impl ViewOptions {
    /// Whether the attributes keep an item out of the view.
    pub fn hides(&self, attrs: Attrs) -> bool {
        attrs.contains(Attrs::HIDDEN)
            && (!self.show_hidden || (attrs.contains(Attrs::SYSTEM) && !self.show_protected))
    }
}

/// A filter text, prepared for running over many names. See [`ViewOptions::filter`] for what it means. Searching below
/// a folder uses the same one, so that both find the same names.
pub struct Matcher(Vec<Word>);

/// How well a name matches a filter. The better one is the greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Fit {
    /// Every word is somewhere in the name.
    Contains,
    /// The name starts with the first word.
    Starts,
}

enum Word {
    Contains(memmem::Finder<'static>),
    Wildcard(Vec<u8>),
}

impl Matcher {
    /// `None` if the text filters nothing.
    pub fn new(text: &str) -> Option<Self> {
        let words: Vec<_> = text
            .split_whitespace()
            .map(|word| {
                let word = wtf8::plain(word.as_bytes());
                if word.contains(&b'*') || word.contains(&b'?') {
                    Word::Wildcard(word)
                } else {
                    Word::Contains(memmem::Finder::new(&word).into_owned())
                }
            })
            .collect();
        (!words.is_empty()).then_some(Self(words))
    }

    /// Whether and how well a name matches. `plain` is a buffer to reuse between names.
    pub fn fit(&self, name: NameRef<'_>, plain: &mut Vec<u8>) -> Option<Fit> {
        plain.clear();
        wtf8::push_plain(name.as_bytes(), plain);
        self.matches(plain).then(|| match self.0.first() {
            Some(Word::Contains(first)) if plain.starts_with(first.needle()) => Fit::Starts,
            _ => Fit::Contains,
        })
    }

    /// `name` must come from [`wtf8::push_plain`].
    pub fn matches(&self, name: &[u8]) -> bool {
        self.0.iter().all(|word| match word {
            Word::Contains(finder) => finder.find(name).is_some(),
            Word::Wildcard(pattern) => wildcard(pattern, name),
        })
    }
}

/// `*` stands for any text and `?` for one character. Runs in at most pattern times name steps.
fn wildcard(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(b'?') => {
                p += 1;
                n += char_len(name[n]);
            }
            Some(&b) if b == name[n] => {
                p += 1;
                n += 1;
            }
            // Let the last star take one more character and try again.
            _ => match star {
                Some((at, from)) => {
                    let from = from + char_len(name[from]);
                    star = Some((at, from));
                    (p, n) = (at + 1, from);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&b| b == b'*')
}

fn char_len(first: u8) -> usize {
    match first {
        0..0xC0 => 1,
        0xC0..0xE0 => 2,
        0xE0..0xF0 => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(filter: &str, name: &str) -> bool {
        Matcher::new(filter).is_none_or(|m| m.matches(&wtf8::plain(name.as_bytes())))
    }

    #[test]
    fn words_in_any_order() {
        assert!(matches("report 2026", "2026 Q3 Report.pdf"));
        assert!(matches("REP", "report.pdf"));
        assert!(!matches("report 2025", "2026 Q3 Report.pdf"));
        assert!(matches(".pdf", "a.PDF"));
        assert!(matches("חשבונית", "חשבונית מס 2019.pdf"));
        assert!(matches("É", "café.txt") && matches("caf", "CAFÉ"));
        assert!(matches("resume", "Mon Résumé.pdf") && matches("résumé", "resume.pdf"));
        assert!(Matcher::new("   ").is_none());
    }

    #[test]
    fn wildcards() {
        assert!(matches("*.pdf", "Report.PDF"));
        assert!(!matches("*.pdf", "report.pdf.txt"));
        assert!(matches("*report*.pdf", "my report (2).pdf"));
        assert!(matches("img_????.jpg", "IMG_0042.JPG") && !matches("img_????.jpg", "IMG_42.jpg"));
        assert!(matches("caf?", "café") && matches("*é", "café"));
        assert!(matches("*", "") && matches("a*b*c", "aXbYbZc") && !matches("a*b*c", "aXbYbZ"));
        assert!(matches("2026 *.pdf", "a 2026.pdf"));
    }

    #[test]
    fn how_well_a_name_fits() {
        let fit = |filter: &str, name: &str| {
            Matcher::new(filter)?.fit(NameRef::new(name), &mut b"left over".to_vec())
        };
        assert_eq!(fit("rep 26", "Report 2026.pdf"), Some(Fit::Starts));
        assert_eq!(fit("26 rep", "Report 2026.pdf"), Some(Fit::Contains));
        assert_eq!(fit("*.pdf", "Report 2026.pdf"), Some(Fit::Contains));
        assert_eq!(fit("rep 25", "Report 2026.pdf"), None);
        assert!(Fit::Starts > Fit::Contains);
    }

    #[test]
    fn hidden_items() {
        let show = |hidden, protected| ViewOptions {
            show_hidden: hidden,
            show_protected: protected,
            ..Default::default()
        };
        let (hidden, system, both) = (Attrs::HIDDEN, Attrs::SYSTEM, Attrs::HIDDEN | Attrs::SYSTEM);
        let hides = |v: ViewOptions| [Attrs::empty(), hidden, system, both].map(|a| v.hides(a));
        assert_eq!(hides(show(false, false)), [false, true, false, true]);
        assert_eq!(hides(show(true, false)), [false, false, false, true]);
        assert_eq!(hides(show(true, true)), [false; 4]);
        assert_eq!(hides(show(false, true)), [false, true, false, true]);
    }
}
