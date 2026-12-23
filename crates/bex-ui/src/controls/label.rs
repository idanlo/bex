use gpui::{
    App, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div,
};

/// Where a [`Label`] gives up letters when there is no room for all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shorten {
    /// "Quarterly repo…". For everything except file names.
    #[default]
    End,
    /// "Quarterly…final.xlsx". For file names, so that the extension survives.
    Middle,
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
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // `min_w_0` lets a flex row make the label narrower than its text; without it nothing is shortened.
        let line = div().min_w_0().overflow_hidden().whitespace_nowrap();
        match self.shorten {
            Shorten::End => line.text_ellipsis(),
            Shorten::Middle => line.text_ellipsis_middle(),
        }
        .child(self.text)
    }
}
