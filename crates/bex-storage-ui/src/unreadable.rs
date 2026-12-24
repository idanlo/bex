//! The list of folders that couldn't be read.

use bex_core::ErrorKind;
use bex_platform::Format;
use bex_ui::{ActiveTheme as _, ControlExt as _, Label, Scrollbar, Shorten, TypeExt as _, metrics};
use bex_workbench::{Dialog, show_dialog};
use gpui::{
    App, AppContext as _, Context, FocusHandle, Focusable, IntoElement, ParentElement as _, Pixels,
    Render, Role, SharedString, Styled as _, UniformListScrollHandle, Window, div, px,
    uniform_list,
};

use crate::text;

/// As wide as a dialog can be: these are long paths, and their ends alone say little.
const WIDTH: Pixels = px(498.);
const MOST_VISIBLE: usize = 12;

struct Folders {
    rows: Vec<(SharedString, &'static str)>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

/// Shows them in a dialog.
pub fn show(
    folders: Vec<(String, ErrorKind)>,
    format: &dyn Format,
    window: &mut Window,
    cx: &mut App,
) {
    if folders.is_empty() {
        return;
    }
    let title = format!("{} couldn't be read", text::folders(folders.len(), format));
    let rows = folders
        .into_iter()
        .map(|(path, why)| (path.into(), text::why(why)))
        .collect();
    let list = cx.new(|cx| Folders {
        rows,
        scroll: UniformListScrollHandle::new(),
        focus: cx.focus_handle(),
    });
    let dialog = Dialog::new("unreadable", title, "Close")
        .message("What is in them is not counted.")
        .content(list)
        .without_cancel();
    show_dialog(dialog, window, cx);
}

impl Focusable for Folders {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Folders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.rows.len();
        let theme = cx.theme();
        let row_height = theme.sizes.row_height;
        div()
            .control("storage.unreadable", Role::List, "Folders")
            .relative()
            .w(WIDTH)
            .max_w_full()
            .h(row_height * count.min(MOST_VISIBLE) as f32)
            .type_list(&theme.fonts)
            .child(
                uniform_list(
                    "storage.unreadable.rows",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let colors = cx.theme().colors;
                        range
                            .filter_map(|at| {
                                let (path, why) = this.rows.get(at)?.clone();
                                let row = div()
                                    .control(
                                        format!("storage.unreadable.row:{at}"),
                                        Role::ListItem,
                                        format!("{path}, {why}"),
                                    )
                                    .h(row_height)
                                    .w_full()
                                    .pr(metrics::SCROLLBAR_LANE)
                                    .flex()
                                    .items_center()
                                    .gap(metrics::SPACE_M)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(colors.text_fill_color_primary)
                                            .child(Label::new(path).shorten(Shorten::Middle)),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(colors.text_fill_color_secondary)
                                            .child(why),
                                    );
                                Some(row)
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .child(Scrollbar::for_list(
                "storage.unreadable.scrollbar",
                &self.scroll,
            ))
    }
}
