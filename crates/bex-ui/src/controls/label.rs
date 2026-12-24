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
pub(super) const LEFT_TO_RIGHT: char = '\u{200E}';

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
