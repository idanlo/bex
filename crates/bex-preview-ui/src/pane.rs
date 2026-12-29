//! The preview pane: name, content, and what the list does not say about the file.

use bex_core::{Entry, Location};
use bex_preview::pipeline::State;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, IconButton, IconName, Label, Shorten, Theme,
    TooltipPlacement, TypeExt as _, metrics,
};
use bex_workbench::{
    AppSettings, Pane, PreviewView, ShellLayout, TabHandle, Workbench, actions::ListStep,
};
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    actions,
    previews::{self, Place, Previews, Subject},
    stage::{Kind, PADDING, Stage, item_icon},
    words,
};

const HEADER: Pixels = px(44.);
const FACT_HEIGHT: Pixels = px(22.);
/// More facts than this are scrolled to.
const MOST_LINES: usize = 8;

pub(crate) struct PreviewPane {
    workbench: WeakEntity<Workbench>,
    previews: Entity<Previews>,
    stage: Entity<Stage>,
    focus: FocusHandle,
    /// What is below the content, and the kind of that content. Until something of the next file is there both stay, so that
    /// the pane does not change its shape twice for every step through the list.
    last: (Kind, Vec<Row>, Option<Location>),
    /// How many lines there is room for below the content.
    lines: usize,
    _follow: [Subscription; 5],
}

type Row = (SharedString, SharedString);

impl PreviewPane {
    pub fn new(workbench: &Entity<Workbench>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let previews = Previews::of(workbench, window, cx);
        let stage = cx.new(|cx| Stage::new(Place::Pane, previews.clone(), cx));
        let follow = [
            cx.observe(&previews, |_, _, cx| cx.notify()),
            cx.observe(&stage, |_, _, cx| cx.notify()),
            // The details are switched in another window too.
            cx.observe_global::<AppSettings>(|_, cx| cx.notify()),
            // Switched off, or no room: the workbench says it by not drawing the pane any more.
            cx.observe_global_in::<ShellLayout>(window, Self::look),
            cx.observe_window_bounds(window, Self::look),
        ];
        let focus = cx.focus_handle().tab_index(0).tab_stop(true);
        let mut this = Self {
            workbench: workbench.downgrade(),
            previews,
            stage,
            focus,
            last: (Kind::Nothing, Vec::new(), None),
            lines: 0,
            _follow: follow,
        };
        this.look(window, cx);
        this
    }

    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workbench) = self.workbench.upgrade() else {
            return;
        };
        let shown = workbench.read(cx).is_preview_shown(window, cx);
        self.previews.update(cx, |previews, cx| {
            previews.set_visible(Place::Pane, shown, cx)
        });
    }

    fn on_stage<A>(
        change: impl Fn(&mut Stage, &mut Context<Stage>) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this: &mut Self, _: &A, _, cx| {
            this.stage.update(cx, |stage, cx| change(stage, cx));
        })
    }

    /// A key that goes through the rows of a folder, and scrolls everything else.
    fn on_rows<A>(
        step: ListStep,
        change: impl Fn(&mut Stage, &mut Context<Stage>) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this: &mut Self, _: &A, window, cx| {
            this.stage.update(cx, |stage, cx| {
                if !stage.step_row(step, window, cx) {
                    change(stage, cx);
                }
            });
        })
    }

    fn header(
        &self,
        name: SharedString,
        entry: Option<&Entry>,
        page: Option<(usize, usize)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let icon = item_icon(&self.previews, entry, metrics::ICON_SIZE, window, cx);
        let can_open = entry.is_some();
        div()
            .flex_none()
            .h(HEADER)
            .pl(px(12.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .type_body_strong(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_primary)
                    .child(Label::new(name.clone()).shorten(Shorten::Middle))
                    .control("preview.name", Role::Label, name),
            )
            .children(page.map(|(page, count)| {
                div()
                    .flex_none()
                    .type_list(&theme.fonts)
                    .tabular_digits()
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(format!("{} of {count}", page + 1))
                    .control(
                        "preview.page",
                        Role::Label,
                        format!("Page {} of {count}", page + 1),
                    )
            }))
            // By the name, so that it doesn't come and go while the file is read. A list has its total above it.
            .when(
                entry.is_some_and(|it| !it.kind.is_container() && !words::is_archive(it)),
                |header| {
                    header.child(
                        IconButton::new("preview.details", IconName::Info, "Details")
                            .tooltip_placement(TooltipPlacement::Above)
                            .toggled(AppSettings::get(cx).preview_details)
                            .on_press(|_, _, cx| {
                                AppSettings::update(cx, |settings| {
                                    settings.preview_details = !settings.preview_details;
                                });
                            }),
                    )
                },
            )
            .when(can_open, |header| {
                let previews = self.previews.clone();
                header.child(
                    IconButton::new("preview.open", IconName::OpenNew, "Open")
                        // Below it the browser control could be, which nothing of ours can cover.
                        .tooltip_placement(TooltipPlacement::Above)
                        .on_press(move |_, window, cx| open(&previews, window, cx)),
                )
            })
    }
}

/// Opens the shown item as the tab's own list does, which also remembers that the file was opened.
pub(crate) fn open(previews: &Entity<Previews>, window: &mut Window, cx: &mut App) {
    let Some(item) = previews.read(cx).item().cloned() else {
        return;
    };
    let workbench = crate::workbench(window, cx);
    let tab = workbench
        .as_ref()
        .and_then(|workbench| Some(workbench.read(cx).active_tab()?.boxed_clone()));
    if let Some(tab) = tab
        && previews::open_in_tab(&*tab, item.clone(), window, cx)
    {
        return;
    }
    if item.entry.kind.is_container() {
        if let Some(workbench) = workbench {
            workbench.update(cx, |workbench, cx| {
                let here = bex_workbench::OpenIn::Here;
                workbench.open_location(item.location, None, here, window, cx);
            });
        }
        return;
    }
    let Some(path) = item.location.local().cloned() else {
        log::warn!(
            "{} is not on a disk, and opening it has to be done by its tab",
            item.entry.name.display()
        );
        return;
    };
    let owner = bex_platform::Owner(previews.read(cx).web.owner());
    let shell = Previews::environment(cx).services.shell.clone();
    let how = bex_platform::OpenAs::Default;
    shell.open(
        owner,
        path,
        how,
        Box::new(|answer| {
            if let Err(error) = answer {
                log::warn!("could not open a file from the preview: {error}");
            }
        }),
    );
}

/// Measures the pane and says how large a picture is made for it: for all that is below the header, whatever facts there
/// are. They arrive after the picture, and another size would mean that it is decoded once more.
fn measure(say: impl Fn((u16, u16), &mut App) + 'static) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let scale = window.scale_factor();
            let wide = (bounds.size.width - PADDING * 2.).max(px(16.));
            let high = (bounds.size.height - HEADER - PADDING * 2.).max(px(16.));
            let px = |side: Pixels| (side.as_f32() * scale).floor().min(16_000.) as u16;
            say((px(wide), px(high)), cx);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// How many lines there is room for below something that has `facts` facts so far, after there was room for `before`. A
/// picture or a page would move with every change, so until its facts are `complete` it keeps the room of the one before,
/// and at least the line that nearly all of them need.
fn lines(facts: usize, before: usize, kind: Kind, complete: bool) -> usize {
    let facts = facts.min(MOST_LINES);
    if complete || !kind.is_framed() {
        facts
    } else {
        facts.max(before).max(1)
    }
}

/// The strip below the content, which is there if the person wants it and it has a line.
fn below(details: bool, rows: &[Row], lines: usize, theme: &Theme) -> Option<impl IntoElement> {
    let height = FACT_HEIGHT * theme.fonts.scale * lines as f32 + PADDING * 2.;
    (details && lines > 0).then(|| {
        div()
            .id("preview.facts")
            .flex_none()
            .h(height)
            .p(PADDING)
            .overflow_y_scroll()
            .child(facts(rows, theme))
    })
}

/// The facts below the content.
fn facts(rows: &[Row], theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .children(rows.iter().map(|(name, value)| {
            let whole = format!("{name}: {value}");
            div()
                .flex_none()
                .h(FACT_HEIGHT * theme.fonts.scale)
                .flex()
                .items_center()
                .gap(px(8.))
                .type_list(&theme.fonts)
                .child(
                    div()
                        .flex_none()
                        .w(px(88.) * theme.fonts.scale)
                        .text_color(theme.colors.text_fill_color_secondary)
                        .child(Label::new(name.clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .tabular_digits()
                        .text_color(theme.colors.text_fill_color_primary)
                        .child(Label::new(value.clone())),
                )
                .control(
                    format!("preview.fact:{}", words::id_part(name)),
                    Role::Label,
                    whole,
                )
        }))
}

impl Focusable for PreviewPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PreviewView for PreviewPane {
    fn tab(&self, cx: &App) -> Option<Box<dyn TabHandle>> {
        self.stage.read(cx).picked_tab()
    }

    fn name(&self, cx: &App) -> SharedString {
        match self.previews.read(cx).item_in(Place::Pane) {
            Some(item) => format!("Preview of {}", item.entry.name.display()).into(),
            None => "Preview".into(),
        }
    }
}

impl Render for PreviewPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let format = Previews::environment(cx).services.format.clone();
        let previews = self.previews.read(cx);
        let entry = previews.item_in(Place::Pane).map(|item| item.entry.clone());
        let mut rows: Vec<Row> = Vec::new();
        let name: SharedString = match previews.subject() {
            // Quick Look is open and shows one of them.
            Subject::Several(several) => words::selected(several.count),
            Subject::One(item) => {
                if previews.kind() != Kind::Tree {
                    rows.extend(previews.facts(format.as_ref()));
                }
                item.entry.name.display().to_string().into()
            }
            Subject::Nothing => SharedString::default(),
        };
        let mut kind = match previews.subject() {
            Subject::One(_) => previews.kind(),
            _ => Kind::Nothing,
        };
        let nothing = matches!(previews.subject(), Subject::Nothing);
        let several = matches!(previews.subject(), Subject::Several(_));
        let one = !nothing && !several;
        let view = previews.view();
        let shown = view.preview_of.map(|item| &item.location);
        match view.state {
            // The picture is still the one before, and so are its facts: both go together. A photo that was only passed
            // comes without.
            State::Previous if one && shown == self.last.2.as_ref() => {
                rows.clone_from(&self.last.1);
            }
            State::Previous | State::Waiting | State::Slow if one => {
                kind = self.last.0;
                let names = self.last.1.iter().map(|(name, _)| name.clone());
                rows = names.map(|name| (name, SharedString::default())).collect();
            }
            state => {
                let complete = state != State::Loading || !view.facts.is_empty();
                self.lines = lines(rows.len(), self.lines, kind, complete);
                self.last = (kind, rows.clone(), shown.cloned());
            }
        }
        let framed = kind.is_framed();
        let previews = self.previews.read(cx);
        let page = self.stage.read(cx).page();
        let page = page.filter(|_| previews.kind() == Kind::Pages);

        let previews = self.previews.clone();
        let measure = measure(move |space, cx| {
            let changed = previews.update(cx, |previews, _| previews.set_box(Place::Pane, space));
            // Pages were laid out for the box before, and nothing else would draw them again.
            if changed {
                let previews = previews.clone();
                cx.defer(move |cx| previews.update(cx, |_, cx| cx.notify()));
            }
        });
        let details = AppSettings::get(cx).preview_details;
        let below = below(details, &rows, self.lines, &theme);
        let has_below = below.is_some();
        let header = one.then(|| {
            self.header(name, entry.as_ref(), page, window, cx)
                .into_any_element()
        });
        div()
            .key_context(actions::PANE)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .on_action(Self::on_rows::<actions::PageUp>(
                ListStep::PageUp,
                |stage, cx| stage.turn_page(-1, cx),
                cx,
            ))
            .on_action(Self::on_rows::<actions::PageDown>(
                ListStep::PageDown,
                |stage, cx| stage.turn_page(1, cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::Previous>(
                |stage, cx| stage.turn_page(-1, cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::Next>(
                |stage, cx| stage.turn_page(1, cx),
                cx,
            ))
            .on_action(Self::on_rows::<actions::First>(
                ListStep::First,
                |stage, cx| stage.go_to_end(false, cx),
                cx,
            ))
            .on_action(Self::on_rows::<actions::Last>(
                ListStep::Last,
                |stage, cx| stage.go_to_end(true, cx),
                cx,
            ))
            .on_action(Self::on_rows::<actions::LineUp>(
                ListStep::Up,
                |stage, cx| stage.lines(-2., cx),
                cx,
            ))
            .on_action(Self::on_rows::<actions::LineDown>(
                ListStep::Down,
                |stage, cx| stage.lines(2., cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::ZoomIn>(
                |stage, cx| stage.zoom(1., cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::ZoomOut>(
                |stage, cx| stage.zoom(-1., cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::ZoomToFit>(
                |stage, cx| stage.zoom_to_fit(cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::CopyText>(
                |stage, cx| stage.copy(cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::SelectAllText>(
                |stage, cx| stage.select_all(cx),
                cx,
            ))
            .on_action(cx.listener(|this, _: &actions::LeavePane, window, cx| {
                if let Some(workbench) = this.workbench.upgrade() {
                    workbench.update(cx, |workbench, cx| {
                        workbench.focus_pane(Pane::Content, window, cx);
                    });
                }
            }))
            .child(measure)
            .children(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .when(framed, |stage| {
                        stage.bg(theme.colors.layer_on_mica_base_alt_fill_color_secondary)
                    })
                    // Pages bring their own space at the edges, so that they can scroll through it.
                    .when(kind == Kind::Picture, |stage| stage.p(PADDING))
                    .when(kind != Kind::Nothing && !framed, |stage| {
                        stage
                            .border_t_1()
                            .when(has_below, |stage| stage.border_b_1())
                            .border_color(theme.colors.divider_stroke_color_default)
                    })
                    .child(self.stage.clone()),
            )
            .children(below)
            .child(focus_edge(&self.focus, &theme, window))
    }
}

/// Where the keyboard is, after F6. Over the content, which would hide a ring behind it.
fn focus_edge(focus: &FocusHandle, theme: &Theme, window: &Window) -> impl IntoElement {
    div().absolute().inset_0().when(
        focus.is_focused(window) && window.last_input_was_keyboard(),
        |edge| edge.shadow(bex_ui::focus_ring_shadows(theme)),
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{TestAppContext, VisualTestContext, size};

    use super::*;

    /// The pane without what is in it.
    struct Host {
        details: bool,
        facts: usize,
        space: Rc<Cell<(u16, u16)>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let rows: Vec<Row> = (0..self.facts)
                .map(|at| (format!("Fact {at}").into(), "Value".into()))
                .collect();
            let space = self.space.clone();
            let stage = div().flex_1().min_h_0();
            div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .child(measure(move |px, _| space.set(px)))
                .child(div().flex_none().h(HEADER))
                .child(stage.debug_selector(|| "stage".into()))
                .children(below(self.details, &rows, rows.len(), &cx.theme()))
        }
    }

    #[gpui::test]
    fn a_picture_is_made_for_the_same_box_whatever_facts_there_are(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(bex_ui::ThemeChoice::Light, cx));
        let mut look = |details, facts| {
            let space = Rc::new(Cell::default());
            let host = Host {
                details,
                facts,
                space: space.clone(),
            };
            let window = cx.add_window(|_, _| host);
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.simulate_resize(size(px(360.), px(700.)));
            let scale = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.scale_factor()
            });
            let (w, h) = space.get();
            let stage = cx.debug_bounds("stage").unwrap().size.height;
            (f32::from(w) / scale, f32::from(h) / scale, stage)
        };
        assert_eq!(look(true, 0), (336., 632., px(656.)));
        assert_eq!(look(true, 1), (336., 632., px(656. - 46.)));
        assert_eq!(look(true, 4), (336., 632., px(656. - 112.)));
        // Switched off, the picture has all of its box.
        assert_eq!(look(false, 4), (336., 632., px(656.)));
    }

    #[test]
    fn the_strip_waits_for_the_facts_of_a_picture() {
        // The first one, before its facts and with them.
        assert_eq!(lines(0, 0, Kind::Picture, false), 1);
        assert_eq!(lines(3, 1, Kind::Picture, true), 3);
        // The next one keeps that room until its own facts are there, or none have come.
        assert_eq!(lines(0, 3, Kind::Picture, false), 3);
        assert_eq!(lines(1, 3, Kind::Picture, true), 1);
        assert_eq!(lines(0, 3, Kind::Picture, true), 0);
        // The number of pages is known before the author.
        assert_eq!(lines(1, 3, Kind::Pages, false), 3);
        // A text does not stand in the middle.
        assert_eq!(lines(1, 3, Kind::Text, false), 1);
        assert_eq!(lines(20, 0, Kind::Card, true), MOST_LINES);
    }
}
