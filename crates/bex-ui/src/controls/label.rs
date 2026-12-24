use gpui::{
    App, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div,
};

/// Where a [`Label`] gives up letters when there is no room for all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shorten {
    /// "Quarterly repo…". For everything except file names.
    #[default]
    End,
    /// "Quarterly…final.xlsx". For file names, so that the extension survives. They run from left to right as a whole, as
    /// in File Explorer, also when they begin with Hebrew or Arabic.
    Middle,
}

/// The mark that says "from left to right". It has no width.
const LEFT_TO_RIGHT: char = '\u{200E}';

/// A file name as it is drawn. Without this the first letter decides the direction, and a Hebrew name has its extension at
/// the left. Only for drawing: what is copied or read aloud is the name itself.
pub fn name_from_left(name: SharedString) -> SharedString {
    if name.is_ascii() {
        return name;
    }
    format!("{LEFT_TO_RIGHT}{name}").into()
}

/// One line of text that never wraps and never pushes its neighbours away.
///
/// It takes size and colour from the element around it. It has no id and no role: put the full text in the
/// accessible name of the control it is in, or in a tooltip.
#[derive(IntoElement)]
pub struct Label {
    text: SharedString,
    shorten: Shorten,
}

impl Label {
    /// A label that shortens at the end.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            shorten: Shorten::End,
        }
    }

    /// Changes where the text is shortened.
    pub fn shorten(mut self, shorten: Shorten) -> Self {
        self.shorten = shorten;
        self
    }
}

impl RenderOnce for Label {
    fn render(mut self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // Tabs, breadcrumbs, menus and the navigation pane show names too, and give up their last letters.
        if self.shorten == Shorten::End {
            self.text = name_from_left(self.text);
        }
        // `min_w_0` lets a flex row make the label narrower than its text; without it nothing is shortened.
        let line = div().min_w_0().overflow_hidden().whitespace_nowrap();
        match self.shorten {
            Shorten::End => line.text_ellipsis().child(self.text),
            Shorten::Middle => line.text_ellipsis_middle().child(name_from_left(self.text)),
        }
    }
}

/// The same for a text of several lines, because each line has its own direction: a message or a tooltip with names in it.
pub(super) fn lines_from_left(text: SharedString) -> SharedString {
    if text.is_ascii() || !text.contains('\n') {
        return name_from_left(text);
    }
    let lines = text
        .split('\n')
        .map(|line| name_from_left(line.to_owned().into()));
    lines.collect::<Vec<_>>().join("\n").into()
}

#[cfg(test)]
mod tests {
    use unicode_bidi::{Direction, get_base_direction};

    use super::*;

    #[test]
    fn names_run_from_left_to_right() {
        for name in [
            "חוזה שכירות (סופי) v2",
            "דוח 2026.pdf",
            "תقرير.txt",
            "(סופי) דוח.docx",
            "Report 2026 דוח v2.txt",
            "2024",
            "",
        ] {
            let drawn = name_from_left(name.into());
            assert_ne!(get_base_direction(drawn.as_ref()), Direction::Rtl, "{name}");
            // What stands in front is all there is besides the name, so that a mark on some of its letters can move by it.
            assert!(drawn.ends_with(name), "{name}");
        }
        assert_eq!(name_from_left("report.pdf".into()), "report.pdf");
    }

    #[test]
    fn each_line_has_its_own_direction() {
        let drawn = lines_from_left("חוזה.txt\nabc.txt\nדוח.pdf".into());
        assert_eq!(drawn.lines().count(), 3);
        for line in drawn.lines() {
            assert_ne!(get_base_direction(line), Direction::Rtl, "{line}");
        }
        assert_eq!(lines_from_left("a\nb".into()), "a\nb");
    }
}
