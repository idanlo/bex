//! "Replace or skip files": the one question about all files whose names are taken.
//!
//! Nothing is replaced before "Continue". The buttons above the table only set the choices in it, so a wrong press can be
//! taken back. Esc never decides anything: the copy waits in the flyout.

use std::collections::HashSet;

use bex_ops::{Age, Answer, Ask, Conflict, JobId, JobKind, OnConflict, QuestionId};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, Button, ControlExt as _, FocusExt as _,
    Icon, IconName, Label, Scrollbar, Shorten, TypeExt as _, metrics,
};
use bex_workbench::{
    MenuEntry, MenuItem, MenuItemKind, MenuOptions, OverlayId, OverlayOptions, Placement, actions,
    context, show_menu, show_overlay,
};
use gpui::{
    App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, HighlightStyle, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledText, Subscription, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::{flyout::OpenedBy, model::Operations, status, text};

/// The conflict table is the one dialog that is wider than the others.
const WIDTH: Pixels = px(680.);
const ROW_HEIGHT: Pixels = px(52.);
const HEADER_HEIGHT: Pixels = px(28.);
/// The columns with a date and a size, and the one with the choice.
const SIDE_COLUMN: Pixels = px(140.);
const CHOICE_COLUMN: Pixels = px(118.);
/// Rows before the table scrolls.
const ROWS: usize = 6;

/// What happens to one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Replace,
    Skip,
    KeepBoth,
}

impl Choice {
    const ALL: [Self; 3] = [Self::Replace, Self::Skip, Self::KeepBoth];

    fn name(self) -> &'static str {
        match self {
            Self::Replace => "Replace",
            Self::Skip => "Skip",
            Self::KeepBoth => "Keep both",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Skip => "skip",
            Self::KeepBoth => "keepboth",
        }
    }

    fn answer(self) -> Answer {
        match self {
            Self::Replace => Answer::Replace,
            Self::Skip => Answer::Skip,
            Self::KeepBoth => Answer::KeepBoth,
        }
    }

    /// What is safest: only a newer file replaces. One from an archive never does by itself: what it replaces is gone
    /// for good, and the dates in archives are often local times of nobody knows where.
    fn suggested(conflict: &Conflict, kind: JobKind) -> Self {
        let is_empty = conflict.old.size == 0 && !conflict.old.kind.is_container();
        match conflict.is_worth_replacing() {
            _ if conflict.from_this_job => Self::KeepBoth,
            true if kind == JobKind::Extract && !is_empty => Self::KeepBoth,
            true => Self::Replace,
            false => Self::Skip,
        }
    }
}

struct Row {
    id: QuestionId,
    conflict: Conflict,
    choice: Choice,
}

struct ConflictDialog {
    operations: Entity<Operations>,
    job: JobId,
    kind: JobKind,
    rows: Vec<Row>,
    /// "Apply to all" was pressed last, and no single choice was changed after it. Then it is also the answer to
    /// conflicts that only show up while the copy goes on.
    all: Option<OnConflict>,
    /// Continue, later, cancel.
    buttons: [FocusHandle; 3],
    apply: [FocusHandle; 4],
    choices: Vec<FocusHandle>,
    scroll: UniformListScrollHandle,
    _changed: Subscription,
}

impl EventEmitter<DismissEvent> for ConflictDialog {}

impl Focusable for ConflictDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.buttons[0].clone()
    }
}

pub(crate) fn show(
    operations: &Entity<Operations>,
    job: JobId,
    window: &mut Window,
    cx: &mut App,
) -> OverlayId {
    let view = cx.new(|cx| ConflictDialog::new(operations, job, cx));
    show_overlay(view, OverlayOptions::dialog(), window, cx)
}

fn stop(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_index(0).tab_stop(true)
}

impl ConflictDialog {
    fn new(operations: &Entity<Operations>, job: JobId, cx: &mut Context<Self>) -> Self {
        let kind = operations
            .read(cx)
            .row(job)
            .map_or(JobKind::Copy, |row| row.about.kind);
        let mut dialog = Self {
            operations: operations.clone(),
            job,
            kind,
            rows: Vec::new(),
            all: None,
            buttons: [(); 3].map(|()| stop(cx)),
            apply: [(); 4].map(|()| stop(cx)),
            choices: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            _changed: cx.observe(operations, |dialog: &mut Self, _, cx| dialog.follow(cx)),
        };
        dialog.follow(cx);
        dialog
    }

    /// Takes in what the job asks now. It can find more while the dialog is open, and another window can have answered.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let operations = self.operations.read(cx);
        let questions = operations
            .row(self.job)
            .map(|row| row.job.questions())
            .unwrap_or_default();
        let open: Vec<_> = questions
            .into_iter()
            .filter_map(|question| match question.ask {
                Ask::Conflict(conflict) => Some((question.id, conflict)),
                _ => None,
            })
            .collect();
        let ids: HashSet<_> = open.iter().map(|(id, _)| *id).collect();
        if ids.len() == self.rows.len() && self.rows.iter().all(|row| ids.contains(&row.id)) {
            return;
        }
        if open.is_empty() {
            cx.emit(DismissEvent);
            return;
        }
        // Files are copied side by side, so the questions come in any order. What is on the screen stays where it is,
        // because somebody may be about to press it. The rest comes after it, sorted.
        self.rows.retain(|row| ids.contains(&row.id));
        let shown: HashSet<_> = self.rows.iter().map(|row| row.id).collect();
        let mut new: Vec<_> = open
            .into_iter()
            .filter(|(id, _)| !shown.contains(id))
            .map(|(id, conflict)| Row {
                id,
                choice: self.first_choice(&conflict),
                conflict,
            })
            .collect();
        new.sort_by_cached_key(|row| text::order(&row.conflict.to));
        self.rows.append(&mut new);
        while self.choices.len() < self.rows.len() {
            self.choices.push(stop(cx));
        }
        cx.notify();
    }

    fn first_choice(&self, conflict: &Conflict) -> Choice {
        match self.all {
            // Two of the items that are being copied have this name. The engine doesn't replace one by the other either.
            Some(OnConflict::Replace) if conflict.from_this_job => Choice::KeepBoth,
            Some(OnConflict::Replace) => Choice::Replace,
            Some(OnConflict::Skip) => Choice::Skip,
            Some(OnConflict::KeepBoth) => Choice::KeepBoth,
            _ => Choice::suggested(conflict, self.kind),
        }
    }

    fn apply_to_all(&mut self, rule: OnConflict, cx: &mut Context<Self>) {
        self.all = Some(rule);
        for index in 0..self.rows.len() {
            self.rows[index].choice = self.first_choice(&self.rows[index].conflict);
        }
        cx.notify();
    }

    fn choose(&mut self, id: QuestionId, choice: Choice, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            row.choice = choice;
            self.all = None;
            cx.notify();
        }
    }

    /// "Continue".
    fn answer(&mut self, cx: &mut Context<Self>) {
        let answers: Vec<_> = self
            .rows
            .iter()
            .map(|row| (row.id, row.choice.answer()))
            .collect();
        let (job, all) = (self.job, self.all);
        self.operations.update(cx, |operations, cx| {
            operations.touch(job);
            if let Some(row) = operations.row(job) {
                let job = row.job.clone();
                // What is in the table first, exactly as it is in the table.
                job.answer_many(answers);
                if let Some(rule) = all {
                    job.answer_conflicts(rule);
                }
            }
            operations.refresh(cx);
        });
        cx.emit(DismissEvent);
    }

    /// "Decide later", and Esc.
    fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
        let job = self.job;
        self.operations.update(cx, |operations, _| {
            if let Some(row) = operations.row_mut(job) {
                row.put_off();
            }
        });
        // So that it is clear where the question went. The keyboard goes back to the list.
        window.defer(cx, |window, cx| {
            status::show_flyout(OpenedBy::Answer, window, cx)
        });
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.operations.read(cx).row(self.job) {
            row.job.cancel();
        }
        cx.emit(DismissEvent);
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let words = &self.operations.read(cx).words;
        let row = &self.rows[index];
        let conflict = &row.conflict;
        let name = text::name(&conflict.to);
        let (new, old) = text::ages(conflict);
        let side = |entry: &bex_core::Entry, age: Option<&'static str>, strong: bool| {
            let size = words.size(entry.size);
            let second = age.map_or(size.clone(), |age| format!("{size}, {age}"));
            div()
                .w(SIDE_COLUMN)
                .flex_none()
                .flex()
                .flex_col()
                .child(
                    div()
                        .when(strong, |date| date.font_weight(FontWeight::SEMIBOLD))
                        .child(Label::new(words.date_time(entry.modified))),
                )
                .child(
                    div()
                        .text_color(colors.text_fill_color_secondary)
                        .child(Label::new(second)),
                )
        };
        let age = conflict.age();
        let item = format!("conflict.row:{index}");
        let description = format!(
            "Copying: {}, {}{}. Already there: {}, {}{}",
            words.date_time(conflict.new.modified),
            words.size(conflict.new.size),
            new.map_or_else(String::new, |age| format!(", {age}")),
            words.date_time(conflict.old.modified),
            words.size(conflict.old.size),
            old.map_or_else(String::new, |age| format!(", {age}")),
        );
        let folder = self
            .operations
            .read(cx)
            .row(self.job)
            .and_then(|row| row.about.to.clone())
            .and_then(|top| {
                let parent = conflict.to.parent()?;
                let below = parent.names_below(&top)?;
                let parts: Vec<_> = below
                    .iter()
                    .map(|name| name.display().into_owned())
                    .collect();
                (!parts.is_empty()).then(|| parts.join("\\"))
            });
        div()
            .control(item.clone(), Role::ListItem, name.clone())
            .aria_description(description)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(self.rows.len())
            // The list gives its rows the width of what is in them.
            .w_full()
            .flex()
            .items_center()
            .gap(metrics::SPACE_M)
            .h(ROW_HEIGHT)
            .border_t_1()
            .border_color(colors.divider_stroke_color_default)
            .type_list(&theme.fonts)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(metrics::SPACE_S)
                    .child(
                        Icon::new(IconName::Copy)
                            .size(metrics::ICON_SIZE)
                            .color(colors.text_fill_color_secondary),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(Label::new(name.clone()).shorten(Shorten::Middle))
                            // Two files called README.md are only told apart by where they are.
                            .when_some(folder, |cell, folder| {
                                cell.child(
                                    div()
                                        .text_color(colors.text_fill_color_secondary)
                                        .child(Label::new(folder).shorten(Shorten::Middle)),
                                )
                            }),
                    ),
            )
            .child(side(&conflict.new, new, age == Age::Newer))
            .child(side(&conflict.old, old, age == Age::Older))
            .child(self.render_choice(index, format!("{item}.choice"), &name, cx))
    }

    /// The combo box at the end of a row.
    fn render_choice(
        &self,
        index: usize,
        id: String,
        name: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let row = &self.rows[index];
        let (question, choice) = (row.id, row.choice);
        let probe = BoundsProbe::new();
        let bounds = probe.clone();
        let label: SharedString = format!("Choice for {name}").into();
        div()
            .control(id, Role::ComboBox, label.clone())
            .aria_value(choice.name())
            .track_focus(&self.choices[index])
            .focus_ring(&theme)
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .w(CHOICE_COLUMN)
            .h(theme.sizes.control_height)
            .px(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .bg(colors.control_fill_color_default)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .hover(|style| style.bg(colors.control_fill_color_secondary))
            .active(|style| style.bg(colors.control_fill_color_tertiary))
            .type_body(&theme.fonts)
            .child(Label::new(choice.name()))
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(metrics::CHEVRON_SIZE)
                    .color(colors.text_fill_color_secondary),
            )
            .probe_bounds(&probe)
            // Up and Down change the value without opening it, as in every combo box of Windows.
            .on_key_down(cx.listener(move |dialog, event: &KeyDownEvent, _, cx| {
                let at = Choice::ALL
                    .iter()
                    .position(|one| *one == choice)
                    .unwrap_or(0);
                let next = match event.keystroke.key.as_str() {
                    "up" => at.checked_sub(1),
                    "down" => Some(at + 1).filter(|next| *next < Choice::ALL.len()),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(next) = next {
                    dialog.choose(question, Choice::ALL[next], cx);
                }
            }))
            .on_click({
                let this = cx.weak_entity();
                move |event, window, cx| {
                    let entries: Vec<MenuEntry> = Choice::ALL
                        .into_iter()
                        .map(|one| {
                            let this = this.clone();
                            MenuItem::new(one.id(), one.name())
                                .kind(MenuItemKind::Radio(one == choice))
                                .on_choose(move |_, cx| {
                                    this.update(cx, |dialog, cx| dialog.choose(question, one, cx))
                                        .ok();
                                })
                                .into()
                        })
                        .collect();
                    show_menu(
                        entries,
                        MenuOptions {
                            name: label.clone(),
                            placement: Placement::Below(bounds.bounds()),
                            by_keyboard: matches!(event, gpui::ClickEvent::Keyboard(_)),
                        },
                        window,
                        cx,
                    );
                }
            })
    }
}

impl Render for ConflictDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let operations = self.operations.read(cx);
        let to = operations
            .row(self.job)
            .and_then(|row| row.about.to.clone())
            .or_else(|| self.rows.first()?.conflict.to.parent());
        let sentence = to.map(|to| {
            let [before, place, after] =
                text::conflicts(self.rows.len(), &to, self.kind, &operations.words);
            let bold = before.len()..before.len() + place.len();
            StyledText::new(format!("{before}{place}{after}")).with_highlights([(
                bold,
                HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..HighlightStyle::default()
                },
            )])
        });
        let apply = |id: &'static str, name: &'static str, stop: usize, rule: OnConflict| {
            Button::new(id, name)
                .track_focus(&self.apply[stop])
                .on_press(cx.listener(move |dialog, _, _, cx| dialog.apply_to_all(rule, cx)))
        };
        let head = |name: &'static str, width: Option<Pixels>| {
            div()
                .map(|cell| match width {
                    Some(width) => cell.w(width).flex_none(),
                    None => cell.flex_1().min_w_0(),
                })
                .child(name)
        };
        let count = self.rows.len();
        let shown = count.min(ROWS);
        let verb = text::plain_verb(self.kind);
        let button = |id: &'static str, name: SharedString, stop: usize| {
            Button::new(id, name)
                .fill_width()
                .track_focus(&self.buttons[stop])
        };
        let width = WIDTH.min(window.viewport_size().width - metrics::OVERLAY_WINDOW_MARGIN * 2.);

        div()
            .control("dialog.conflict", Role::Dialog, "Replace or skip files")
            .key_context(context::DIALOG)
            .on_action(cx.listener(|dialog, _: &actions::ConfirmDialog, _, cx| dialog.answer(cx)))
            .on_action(cx.listener(|dialog, _: &actions::Dismiss, window, cx| {
                dialog.later(window, cx);
            }))
            .flex()
            .flex_col()
            .w(width)
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_base)
            .border_1()
            .border_color(colors.surface_stroke_color_default)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(metrics::SPACE_XL)
                    .rounded_t(metrics::OVERLAY_CORNER_RADIUS - metrics::STROKE_WIDTH)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_b_1()
                    .border_color(colors.card_stroke_color_default)
                    .child(
                        div()
                            .type_subtitle(&theme.fonts)
                            .child("Replace or skip files"),
                    )
                    .child(
                        div()
                            .pt(metrics::SPACE_M)
                            .type_body(&theme.fonts)
                            .children(sentence),
                    )
                    .when(count > 1, |body| {
                        body.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics::SPACE_S)
                                .pt(metrics::SPACE_L)
                                .type_body(&theme.fonts)
                                .child(
                                    div()
                                        .pr(metrics::SPACE_XS)
                                        .text_color(colors.text_fill_color_secondary)
                                        .child("Apply to all"),
                                )
                                .child(apply(
                                    "conflict.all.replace",
                                    "Replace",
                                    0,
                                    OnConflict::Replace,
                                ))
                                .child(apply("conflict.all.skip", "Skip", 1, OnConflict::Skip))
                                .child(apply(
                                    "conflict.all.keepboth",
                                    "Keep both",
                                    2,
                                    OnConflict::KeepBoth,
                                ))
                                .child(apply(
                                    "conflict.all.older",
                                    "Replace older files",
                                    3,
                                    OnConflict::ReplaceOlder,
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics::SPACE_M)
                            .h(HEADER_HEIGHT)
                            .mt(metrics::SPACE_M)
                            .type_list(&theme.fonts)
                            .text_color(colors.text_fill_color_secondary)
                            .child(head("File", None))
                            .child(head(
                                match self.kind {
                                    JobKind::Move => "Moving",
                                    JobKind::Extract => "Extracting",
                                    _ => "Copying",
                                },
                                Some(SIDE_COLUMN),
                            ))
                            .child(head("Already there", Some(SIDE_COLUMN)))
                            .child(head("", Some(CHOICE_COLUMN))),
                    )
                    .child(
                        div()
                            .relative()
                            // The scroll bar has its own lane at the edge of the dialog.
                            .mr(-metrics::SPACE_L)
                            .pr(metrics::SPACE_L)
                            .child(
                                uniform_list(
                                    "conflict.rows",
                                    count,
                                    cx.processor(|dialog, range: std::ops::Range<usize>, _, cx| {
                                        range
                                            .filter(|index| *index < dialog.rows.len())
                                            .map(|index| {
                                                dialog.render_row(index, cx).into_any_element()
                                            })
                                            .collect()
                                    }),
                                )
                                .track_scroll(&self.scroll)
                                .w_full()
                                .h(ROW_HEIGHT * shown as f32),
                            )
                            .when(count > ROWS, |table| {
                                table.child(Scrollbar::for_list("conflict.scrollbar", &self.scroll))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(metrics::SPACE_S)
                    .p(metrics::SPACE_XL)
                    .child(
                        button("dialog.primary", "Continue".into(), 0)
                            .accent(true)
                            .on_press(cx.listener(|dialog, _, _, cx| dialog.answer(cx))),
                    )
                    .child(
                        button("dialog.secondary", "Decide later".into(), 1).on_press(
                            cx.listener(|dialog, _, window, cx| dialog.later(window, cx)),
                        ),
                    )
                    .child(
                        button("dialog.cancel", format!("Cancel {verb}").into(), 2)
                            .on_press(cx.listener(|dialog, _, _, cx| dialog.cancel(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use bex_core::{Entry, entry::Time, testing::at};

    use super::*;

    #[test]
    fn an_archive_replaces_nothing_by_itself() {
        let file = |day: i64, size| Entry {
            modified: Time::from_unix(day * 86_400, 0),
            ..Entry::file("a.csv", size)
        };
        let meets = |new, old| Conflict {
            from: at(r"C:\a.zip"),
            to: at(r"C:\out\a.csv"),
            new,
            old,
            from_this_job: false,
        };
        let first = |new, old, kind| Choice::suggested(&meets(new, old), kind);
        assert_eq!(
            first(file(20, 5), file(10, 5), JobKind::Copy),
            Choice::Replace
        );
        assert_eq!(
            first(file(20, 5), file(10, 5), JobKind::Extract),
            Choice::KeepBoth
        );
        for day in [10, 20] {
            assert_eq!(
                first(file(day, 5), file(20, 5), JobKind::Extract),
                Choice::Skip
            );
        }
        // Nothing is lost with an empty file.
        assert_eq!(
            first(file(20, 5), file(10, 0), JobKind::Extract),
            Choice::Replace
        );
    }
}
