//! `bex.exe --preview <folder>`: the files of one folder in a plain list, with the preview pane beside it.
//!
//! It is the real window, the real pane and the real Quick Look around a list that can do nothing but select. Testers use
//! it to try the previews without the rest of Bex.

use std::{path::PathBuf, sync::Arc};

use bex_core::{Entry, Location};
use bex_platform::compare_like_explorer;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, IconName, IconSource, Label, Scrollbar, Shorten,
    TypeExt as _, metrics,
};
use bex_workbench::{
    CommandBarLayout, SelectedItem, ShellLayout, StatusText, TabEvent, TabItem, TabKind,
    TabRequest, TabSelection, WindowRequest,
    actions::{ListMove, ListStep, MoveInList, Refresh},
    context, open_window, register_tab_kind, set_default_tab,
};
use gpui::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::Previews;

const KIND: &str = "preview-demo";

/// Opens the window. `bex_workbench::init` and [`crate::init`] have to be called before.
pub fn open(folder: PathBuf, cx: &mut App) {
    let name = folder.clone();
    register_tab_kind(
        TabKind::new(KIND, 0, move |_, _, _, cx| {
            let folder = name.clone();
            Ok(cx.new(|cx| Demo::new(folder, cx)))
        }),
        cx,
    );
    set_default_tab(TabRequest::new(KIND), cx);
    crate::provide_neighbours(
        |tab, offset, cx| {
            let demo = tab.view().downcast::<Demo>().ok()?;
            let demo = demo.read(cx);
            demo.item(demo.focused?.checked_add_signed(offset)?)
        },
        cx,
    );
    ShellLayout::update(cx, |layout| {
        layout.preview = true;
        layout.preview_width = px(440.);
    });
    let opening = open_window(WindowRequest::default(), cx);
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            log::error!("could not open the window: {error:#}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// The list.
struct Demo {
    folder: PathBuf,
    items: Arc<[SelectedItem]>,
    /// Why there is no list.
    problem: Option<SharedString>,
    focused: Option<usize>,
    /// The other end of a selection of several.
    anchor: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<TabEvent> for Demo {}

impl Demo {
    fn new(folder: PathBuf, cx: &mut Context<Self>) -> Self {
        let this = Self {
            folder,
            items: Arc::new([]),
            problem: None,
            focused: None,
            anchor: 0,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        };
        this.read(cx);
        this
    }

    /// Lists the folder. It is not watched: F5 lists it again.
    fn read(&self, cx: &mut Context<Self>) {
        let path = self.folder.clone();
        let read = cx.background_spawn(async move { list(&path) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                match read {
                    Ok(items) => {
                        log::info!("preview demo: {} items", items.len());
                        this.items = items.into();
                        if let Some(last) = this.items.len().checked_sub(1) {
                            this.focused = this.focused.map(|row| row.min(last));
                            this.anchor = this.anchor.min(last);
                            cx.emit(TabEvent::Selection);
                        } else {
                            this.focused = None;
                        }
                    }
                    Err(error) => this.problem = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn item(&self, at: usize) -> Option<SelectedItem> {
        self.items.get(at).cloned()
    }

    fn selected(&self) -> std::ops::Range<usize> {
        match self.focused {
            Some(focused) => focused.min(self.anchor)..focused.max(self.anchor) + 1,
            None => 0..0,
        }
    }

    fn go_to(&mut self, row: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(last) = self.items.len().checked_sub(1) else {
            return;
        };
        let row = row.min(last);
        if self.focused == Some(row) && (extend || self.anchor == row) {
            return;
        }
        self.focused = Some(row);
        if !extend {
            self.anchor = row;
        }
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    fn move_by_key(&mut self, step: &MoveInList, _: &mut Window, cx: &mut Context<Self>) {
        let page = 20;
        let row = match (step.to, self.focused) {
            (ListStep::First, _) => 0,
            (ListStep::Last, _) => usize::MAX,
            (_, None) => 0,
            (ListStep::Up | ListStep::Left, Some(row)) => row.saturating_sub(1),
            (ListStep::Down | ListStep::Right, Some(row)) => row + 1,
            (ListStep::PageUp, Some(row)) => row.saturating_sub(page),
            (ListStep::PageDown, Some(row)) => row + page,
        };
        self.go_to(row, step.how == ListMove::Extend, cx);
    }

    fn row(
        &self,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let entry = self.items[at].entry.clone();
        let selected = self.selected().contains(&at);
        let format = Previews::environment(cx).services.format.clone();
        let size = (!entry.kind.is_container()).then(|| format.size(entry.size));
        let icon = if entry.kind.is_container() {
            "\u{E8B7}"
        } else {
            "\u{E7C3}"
        };
        let name = entry.name.display().to_string();
        let ring = self.focused == Some(at)
            && self.focus.is_focused(window)
            && window.last_input_was_keyboard();
        div()
            .h(theme.sizes.row_height)
            .w_full()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_primary)
            .when(selected, |row| row.bg(theme.colors.bex_selection_fill))
            .hover(|style| {
                style.bg(if selected {
                    theme.colors.bex_selection_fill_hover
                } else {
                    theme.colors.subtle_fill_color_secondary
                })
            })
            .when(ring, |row| row.shadow(bex_ui::focus_ring_shadows(&theme)))
            .child(
                div()
                    .flex_none()
                    .font(theme.fonts.icons.clone())
                    .text_size(metrics::ICON_SIZE)
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(icon),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(name.clone()).shorten(Shorten::Middle)),
            )
            .children(size.map(|size| {
                div()
                    .flex_none()
                    .tabular_digits()
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(size)
            }))
            .control(format!("demo.row:{at}"), Role::ListItem, name)
            .aria_selected(selected)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.go_to(at, event.modifiers.shift, cx);
                }),
            )
    }
}

fn list(folder: &PathBuf) -> std::io::Result<Vec<SelectedItem>> {
    let mut items = Vec::new();
    for file in std::fs::read_dir(folder)? {
        let file = file?;
        // Something may be deleted between the two calls.
        let Ok(info) = file.metadata() else { continue };
        let name = file.file_name().to_string_lossy().into_owned();
        let Ok(location) = Location::parse(&file.path().to_string_lossy()) else {
            continue;
        };
        let mut entry = match info.is_dir() {
            true => Entry::folder(name.as_str()),
            false => Entry::file(name.as_str(), info.len()),
        };
        if let Ok(since) = info
            .modified()
            .unwrap_or(std::time::UNIX_EPOCH)
            .duration_since(std::time::UNIX_EPOCH)
        {
            let seconds = i64::try_from(since.as_secs()).unwrap_or(0);
            entry.modified = bex_core::entry::Time::from_unix(seconds, since.subsec_nanos());
        }
        items.push(SelectedItem { location, entry });
    }
    items.sort_by(|a, b| {
        let folders = b
            .entry
            .kind
            .is_container()
            .cmp(&a.entry.kind.is_container());
        folders.then_with(|| {
            let (a, b) = (&a.entry.name, &b.entry.name);
            compare_like_explorer(a.as_ref(), b.as_ref()).unwrap_or_else(|| a.cmp(b))
        })
    });
    Ok(items)
}

impl Focusable for Demo {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TabItem for Demo {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, _: &App) -> SharedString {
        match self.folder.file_name() {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None => self.folder.to_string_lossy().into_owned().into(),
        }
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Folder.into()
    }

    fn selection(&self, _: &App) -> TabSelection {
        let items = self.items.clone();
        let rows = self.selected();
        let count = rows.len();
        TabSelection::new(
            self.focused.and_then(|row| self.item(row)),
            count > 0,
            count,
            move || items.get(rows.clone()).unwrap_or_default().to_vec(),
        )
    }

    fn status(&self, _: &App) -> Vec<StatusText> {
        Vec::new()
    }

    fn command_bar(&self, _: &App) -> CommandBarLayout {
        CommandBarLayout::default()
    }
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = uniform_list(
            "demo.list",
            self.items.len(),
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                range.map(|at| this.row(at, window, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .p(px(4.));
        div()
            .size_full()
            .relative()
            .key_context(context::FILE_LIST)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::move_by_key))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.read(cx)))
            .child(rows)
            .child(Scrollbar::for_list("demo.scroll", &self.scroll))
            .children(self.problem.clone().map(|problem| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .items_center()
                    .justify_center()
                    .type_body(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(Icon::new(IconName::Warning))
                    .child(problem)
            }))
    }
}
