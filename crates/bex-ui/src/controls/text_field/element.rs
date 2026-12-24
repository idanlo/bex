//! Draws the line of text with its selection and its caret, and scrolls it sideways to keep the caret in view.

use gpui::{
    App, Bounds, ContentMask, DispatchPhase, Element, ElementId, ElementInputHandler, Entity,
    Focusable as _, GlobalElementId, Hsla, InspectorElementId, LayoutId, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, ShapedLine, Style, TextAlign, TextRun, TruncateFrom,
    UnderlineStyle, Window, fill, point, px, relative, size,
};

use super::{Drawn, FieldLook, TextField, letters::Letters};
use crate::{ActiveTheme as _, ShowAs, name_from_left};

const CARET_WIDTH: Pixels = px(1.);

pub(super) struct TextLine {
    field: Entity<TextField>,
}

impl TextLine {
    pub(super) fn new(field: Entity<TextField>) -> Self {
        Self { field }
    }

    /// The text as it is drawn, cut into runs where the selection and a composition begin and end, and how many bytes the
    /// line has in front of it.
    ///
    /// The line runs from left to right, as in every field of Windows: a name that is typed looks as it does in the list.
    /// Text moves sideways where it is wider than `width`; the placeholder doesn't, so it is shortened at the end.
    pub(super) fn shape(
        &self,
        width: Pixels,
        window: &mut Window,
        cx: &App,
    ) -> (ShapedLine, usize) {
        let field = self.field.read(cx);
        let colors = cx.theme().colors;
        let style = window.text_style();
        let shown = field.shown();
        let empty = shown.is_empty();
        let text = if empty {
            field.placeholder.clone()
        } else {
            shown
        };
        let color: Hsla = if empty && !field.disabled {
            colors.text_fill_color_secondary
        } else {
            style.color
        };
        let nothing = 0..0;
        let selection = if field.selection_shows(window) && !empty {
            let selection = field.buffer.selection();
            field.to_shown(selection.start)..field.to_shown(selection.end)
        } else {
            nothing.clone()
        };
        let marked = match field.buffer.marked() {
            Some(marked) if !empty => field.to_shown(marked.start)..field.to_shown(marked.end),
            _ => nothing,
        };
        let mut cuts = [
            0,
            selection.start,
            selection.end,
            marked.start,
            marked.end,
            text.len(),
        ];
        cuts.sort_unstable();
        let mut runs: Vec<TextRun> = cuts
            .windows(2)
            .filter(|cut| cut[0] < cut[1])
            .map(|cut| {
                let color = if selection.contains(&cut[0]) {
                    colors.text_on_accent_fill_color_selected_text
                } else {
                    color
                };
                TextRun {
                    len: cut[1] - cut[0],
                    font: style.font(),
                    color,
                    background_color: None,
                    underline: marked.contains(&cut[0]).then_some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    strikethrough: None,
                }
            })
            .collect();
        let len = text.len();
        let text = name_from_left(text);
        let in_front = text.len() - len;
        if let Some(first) = runs.first_mut() {
            first.len += in_front;
        }
        let font_size = style.font_size.to_pixels(window.rem_size());
        let (text, runs) = if empty {
            let mut wrapper = cx.text_system().line_wrapper(style.font(), font_size);
            let end = TruncateFrom::End;
            let (text, runs) = wrapper.truncate_line(text, width, "\u{2026}", &runs, end);
            (text, runs.into_owned())
        } else {
            (text, runs)
        };
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);
        (line, in_front)
    }
}

impl TextField {
    /// Selected text is marked only where the keyboard is, as everywhere in Windows.
    fn selection_shows(&self, window: &Window) -> bool {
        match self.show_as {
            ShowAs::Live => self.focus_handle.is_focused(window),
            state => state == ShowAs::Focused,
        }
    }
}

impl Element for TextLine {
    type RequestLayoutState = ();
    type PrepaintState = (ShapedLine, Letters);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = if self.field.read(cx).look == FieldLook::Rename {
            // The box over a name grows with it, until the column ends.
            (self.shape(Pixels::MAX, window, cx).0.width().ceil() + CARET_WIDTH).into()
        } else {
            relative(1.).into()
        };
        style.min_size.width = px(0.).into();
        style.flex_shrink = 1.;
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> (ShapedLine, Letters) {
        let (line, in_front) = self.shape(bounds.size.width - CARET_WIDTH, window, cx);
        // The placeholder has no places for a caret.
        let shown = self.field.read(cx).shown();
        let letters = if shown.is_empty() {
            Letters::default()
        } else {
            Letters::new(&shown, &line, in_front)
        };
        self.field.update(cx, |field, _| {
            let hidden = line.width() + CARET_WIDTH - bounds.size.width;
            field.scroll = if hidden <= px(0.) {
                px(0.)
            } else if !field.focus_handle.is_focused(window) {
                // The beginning of the text, which in Hebrew is at the right end of the first words.
                (letters.caret(0) + CARET_WIDTH - bounds.size.width).clamp(px(0.), hidden)
            } else {
                let caret = letters.caret(field.to_shown(field.buffer.caret()));
                field
                    .scroll
                    .min(caret)
                    .max(caret + CARET_WIDTH - bounds.size.width)
                    .clamp(px(0.), hidden)
            };
            field.drawn = Some(Drawn {
                letters: letters.clone(),
                bounds,
            });
        });
        (line, letters)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        (line, letters): &mut (ShapedLine, Letters),
        window: &mut Window,
        cx: &mut App,
    ) {
        let field = self.field.read(cx);
        let colors = cx.theme().colors;
        let left = bounds.left() - field.scroll;
        let focus_handle = field.focus_handle(cx);
        let selection = field.buffer.selection();
        let selected: Vec<_> = if field.selection_shows(window) && !selection.is_empty() {
            letters
                .cover(&(field.to_shown(selection.start)..field.to_shown(selection.end)))
                .into_iter()
                .map(|part| {
                    fill(
                        Bounds::from_corners(
                            point(left + part.start, bounds.top()),
                            point(left + part.end, bounds.bottom()),
                        ),
                        colors.system_accent_color,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let caret = (selection.is_empty()
            && field.caret_on
            && focus_handle.is_focused(window)
            && window.is_window_active())
        .then(|| {
            // On a whole device pixel, or the line is blurred over two.
            let scale = window.scale_factor();
            let x = left + letters.caret(field.to_shown(field.buffer.caret()));
            let x = px((f32::from(x) * scale).round() / scale);
            fill(
                Bounds::new(
                    point(x, bounds.top()),
                    size(CARET_WIDTH, bounds.size.height),
                ),
                colors.text_fill_color_primary,
            )
        });
        let selecting = field.selecting.is_some();

        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        let line_height = window.line_height();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for part in selected {
                window.paint_quad(part);
            }
            line.paint(
                point(left, bounds.top()),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            )
            .unwrap_or_else(|error| log::warn!("cannot draw the text of a field: {error:#}"));
            if let Some(caret) = caret {
                window.paint_quad(caret);
            }
        });

        if selecting {
            // Listeners of the window and not of the element: a selection goes on when the pointer leaves the field.
            window.on_mouse_event({
                let field = self.field.clone();
                move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        field.update(cx, |field, cx| field.on_drag(event, cx));
                        cx.stop_propagation();
                    }
                }
            });
            window.on_mouse_event({
                let field = self.field.clone();
                move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        field.update(cx, |field, cx| {
                            field.selecting = None;
                            cx.notify();
                        });
                    }
                }
            });
        }
    }
}
