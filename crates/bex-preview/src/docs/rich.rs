//! Building formatted text.

use crate::{
    model::{Rich, RunStyle},
    pdf::is_rtl,
};

/// Whether the first letter of a text belongs to a script that runs from right to left.
pub fn starts_rtl(text: &str) -> bool {
    text.chars().find(|c| c.is_alphabetic()).is_some_and(is_rtl)
}

impl Rich {
    /// Adds text, joined to what stands before it if that looks the same.
    pub(super) fn push(&mut self, text: &str, style: &RunStyle) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len() as u32;
        self.text.push_str(text);
        let end = self.text.len() as u32;
        if *style == RunStyle::default() {
            return;
        }
        match self.runs.last_mut() {
            Some((range, last)) if range.end == start && last == style => range.end = end,
            _ => self.runs.push((start..end, style.clone())),
        }
    }

    /// Adds another text at the end.
    pub(super) fn append(&mut self, other: &Rich) {
        let mut at = 0;
        for (range, style) in &other.runs {
            self.push(&other.text[at..range.start as usize], &RunStyle::default());
            self.push(&other.text[range.start as usize..range.end as usize], style);
            at = range.end as usize;
        }
        self.push(&other.text[at..], &RunStyle::default());
    }

    /// Removes white space from both ends.
    pub(super) fn trim(&mut self) {
        let end = self.text.trim_end().len();
        let start = self.text[..end].len() - self.text[..end].trim_start().len();
        if start == 0 && end == self.text.len() {
            return;
        }
        self.text.truncate(end);
        self.text.drain(..start);
        let (start, end) = (start as u32, end as u32);
        self.runs.retain_mut(|(range, _)| {
            range.start = range.start.clamp(start, end) - start;
            range.end = range.end.clamp(start, end) - start;
            range.start < range.end
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_join_and_move() {
        let bold = RunStyle {
            bold: true,
            ..Default::default()
        };
        let mut a = Rich::default();
        a.push("  x", &RunStyle::default());
        a.push("yy", &bold);
        a.push("z", &bold);
        a.push("  ", &bold);
        assert_eq!(a.runs, [(3..8, bold.clone())]);
        a.trim();
        assert_eq!(
            (&*a.text, &a.runs[..]),
            ("xyyz", &[(1..4, bold.clone())][..])
        );
        let mut b = Rich::default();
        b.push("q", &bold);
        b.append(&a);
        assert_eq!((&*b.text, b.runs.len()), ("qxyyz", 2));
        assert_eq!(b.runs[1].0, 2..5);
        let mut blank = Rich::default();
        blank.push(" \n ", &bold);
        blank.trim();
        assert_eq!(blank, Rich::default());
    }

    #[test]
    fn direction() {
        assert!(starts_rtl("12. שלום world"));
        assert!(!starts_rtl("World שלום"));
        assert!(!starts_rtl("12.5"));
    }
}
