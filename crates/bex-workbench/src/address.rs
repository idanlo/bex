//! What text in the address bar means, and the list below the address while it is edited.

use bex_core::{Location, Name};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Icon, IconSource, Label,
    TypeExt as _, metrics,
};
use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, prelude::FluentBuilder as _,
    relative,
};

use crate::{TabRequest, registry::Registry};

/// Turns what a person types into the address bar into places. Register one with
/// [`crate::register_address_resolver`].
///
/// The window does everything that can be seen: the field, the list, the message. The resolver knows what `..\releases`,
/// `%TEMP%`, `shell:downloads`, `s3://` and `pwsh` mean (`docs/design/ux-spec.md` section 5).
///
/// All three are called on the main thread. Looking at a disk belongs into the task. A task that is not needed any more
/// is dropped: after another letter, or when the person leaves the address.
pub trait AddressResolver: 'static {
    /// Enter was pressed. `base` is where the current tab is, for relative paths.
    ///
    /// The error is a whole sentence. It appears below the field, and the text stays to be corrected.
    fn resolve(
        &self,
        text: &str,
        base: Option<&Location>,
        cx: &mut App,
    ) -> Task<Result<Destination, SharedString>>;

    /// What could be meant, best first: folders below what has been typed, then places from the history. Asked after
    /// every letter.
    fn suggest(
        &self,
        _text: &str,
        _base: Option<&Location>,
        _cx: &mut App,
    ) -> Task<Vec<Suggestion>> {
        Task::ready(Vec::new())
    }

    /// Asked right after [`suggest`](Self::suggest) has answered: what it did not wait for, because a server was slow. The
    /// answer replaces the first one. `None` when nothing is missing.
    fn suggest_later(&self, _text: &str, _cx: &mut App) -> Option<Task<Vec<Suggestion>>> {
        None
    }

    /// The last places that were typed or visited, newest first, for F4 and the chevron at the end of the address. From
    /// memory.
    ///
    /// A resolver that remembers visited places subscribes to the [`crate::WorkbenchEvent`]s of each window.
    fn recent(&self, _cx: &App) -> Vec<Suggestion> {
        Vec::new()
    }
}

/// What some text in the address bar leads to.
#[derive(Clone, Debug)]
pub enum Destination {
    /// A place, and the item to select there. The path of a file leads to its folder, with the file selected.
    Place {
        /// Where to go. The tab kind that serves it shows it.
        location: Location,
        /// What to select.
        select: Option<Name>,
    },
    /// A tab that is not only a place: `storage`, or `pwsh` for a terminal in this folder.
    Tab(TabRequest),
    /// Nowhere in Bex: the resolver has started the program or opened the web page itself. The address stays.
    Elsewhere,
}

/// A line of the list below the address.
#[derive(Clone)]
pub struct Suggestion {
    /// What the field would say: a whole path that [`AddressResolver::resolve`] understands.
    pub text: SharedString,
    /// What the line says: "Downloads".
    pub name: SharedString,
    /// Its icon.
    pub icon: IconSource,
    /// Greyed, at the right: where it is, for a place from the history.
    pub detail: Option<SharedString>,
}

/// What the address bar does until somebody registers a resolver: words of other crates, whole paths, no suggestions.
pub(crate) struct PlainAddresses;

impl AddressResolver for PlainAddresses {
    fn resolve(
        &self,
        text: &str,
        base: Option<&Location>,
        cx: &mut App,
    ) -> Task<Result<Destination, SharedString>> {
        let words = Registry::get(cx).address_words.clone();
        if let Some(answer) = words.iter().find_map(|words| words(text, base, cx)) {
            return answer;
        }
        Task::ready(match Location::parse(text) {
            Ok(location) => Ok(Destination::Place {
                location,
                select: None,
            }),
            Err(_) => Err(not_found(text)),
        })
    }
}

/// The sentence for text that leads nowhere.
pub fn not_found(text: &str) -> SharedString {
    format!(
        "Bex can't find \u{201C}{}\u{201D}. Check the spelling and try again.",
        text.trim()
    )
    .into()
}

/// A line was clicked.
pub(crate) struct SuggestionChosen(pub(crate) usize);

/// The list below the address: suggestions, recent places, or what is wrong with the text.
///
/// The keyboard stays in the field. The navigation row moves the highlight here and asks for it when Enter is pressed.
pub(crate) struct AddressList {
    content: ListContent,
    highlighted: Option<usize>,
    width: Pixels,
    scroll: ScrollHandle,
    focus_handle: FocusHandle,
    /// Where it was drawn. A press in here is not a press beside the address.
    pub(crate) bounds: BoundsProbe,
}

/// What an [`AddressList`] shows.
#[derive(Clone)]
pub(crate) enum ListContent {
    Suggestions(Vec<Suggestion>),
    /// A line that cannot be chosen.
    Note(SharedString),
    /// The text leads nowhere.
    Error(SharedString),
}

impl EventEmitter<DismissEvent> for AddressList {}
impl EventEmitter<SuggestionChosen> for AddressList {}

impl Focusable for AddressList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl AddressList {
    pub(crate) fn new(content: ListContent, width: Pixels, cx: &mut Context<Self>) -> Self {
        Self {
            content,
            highlighted: None,
            width,
            scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            bounds: BoundsProbe::new(),
        }
    }

    pub(crate) fn set_content(&mut self, content: ListContent, cx: &mut Context<Self>) {
        self.content = content;
        self.highlighted = None;
        self.scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    /// Whether it lists something to choose, and not a sentence.
    pub(crate) fn has_suggestions(&self) -> bool {
        !self.suggestions().is_empty()
    }

    fn suggestions(&self) -> &[Suggestion] {
        match &self.content {
            ListContent::Suggestions(suggestions) => suggestions,
            _ => &[],
        }
    }

    pub(crate) fn suggestion(&self, index: usize) -> Option<&Suggestion> {
        self.suggestions().get(index)
    }

    pub(crate) fn highlighted(&self) -> Option<&Suggestion> {
        self.suggestion(self.highlighted?)
    }

    /// Down and Up. Above the first line is the field itself, so that the text can be taken as it is.
    pub(crate) fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.suggestions().len();
        self.highlighted = match (self.highlighted, down) {
            (None, true) => (count > 0).then_some(0),
            (None, false) => count.checked_sub(1),
            (Some(index), true) => (index + 1 < count).then_some(index + 1),
            (Some(index), false) => index.checked_sub(1),
        };
        if let Some(index) = self.highlighted {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    fn render_suggestion(
        &self,
        index: usize,
        suggestion: &Suggestion,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        div()
            .control(
                format!("address.suggestion:{index}"),
                Role::ListBoxOption,
                suggestion.name.clone(),
            )
            .aria_description(suggestion.text.clone())
            .flex()
            .flex_none()
            .items_center()
            .h(theme.sizes.menu_item_height - metrics::MENU_ITEM_MARGIN_Y * 2.)
            .mx(metrics::MENU_ITEM_MARGIN_X)
            .my(metrics::MENU_ITEM_MARGIN_Y)
            .px(metrics::MENU_ITEM_PADDING)
            .gap(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .when(self.highlighted == Some(index), |row| {
                row.bg(colors.subtle_fill_color_secondary)
                    .aria_selected(true)
            })
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| style.bg(colors.subtle_fill_color_tertiary))
            .child(Icon::new(suggestion.icon.clone()).size(metrics::ICON_SIZE))
            // A long path gives way to the name, which is what people look for.
            .child(
                div()
                    .flex_none()
                    .max_w(relative(if suggestion.detail.is_some() {
                        0.5
                    } else {
                        0.9
                    }))
                    .child(Label::new(suggestion.name.clone())),
            )
            .when_some(suggestion.detail.clone(), |row, detail| {
                row.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .justify_end()
                        .text_color(colors.text_fill_color_secondary)
                        .child(div().min_w_0().child(Label::new(detail))),
                )
            })
            // The keyboard stays in the field.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SuggestionChosen(index))))
    }
}

impl Render for AddressList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let row = theme.sizes.menu_item_height;
        let sentence = |id: &'static str, role, text: &SharedString| {
            div()
                .control(id, role, text.clone())
                .py(metrics::SPACE_S)
                .px(metrics::SPACE_M)
                .child(bex_ui::Sentence::new(text.clone()))
        };
        let content = match &self.content {
            ListContent::Suggestions(suggestions) => div()
                .control("address.suggestions", Role::ListBox, "Suggestions")
                .flex()
                .flex_col()
                .py(metrics::MENU_ITEM_MARGIN_Y)
                .max_h(row * metrics::SUGGESTION_ROWS as f32 + metrics::MENU_ITEM_MARGIN_Y * 2.)
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(
                    suggestions
                        .iter()
                        .enumerate()
                        .map(|(index, suggestion)| self.render_suggestion(index, suggestion, cx))
                        .collect::<Vec<_>>(),
                ),
            ListContent::Note(text) => sentence("address.note", Role::Label, text)
                .text_color(colors.text_fill_color_secondary),
            ListContent::Error(text) => sentence("address.error", Role::Alert, text)
                .text_color(colors.system_fill_color_critical),
        };
        div()
            .child(content)
            .probe_bounds(&self.bounds)
            .w(self.width)
            .type_list(&theme.fonts)
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_quarternary)
            .border_1()
            .border_color(colors.surface_stroke_color_flyout)
    }
}
