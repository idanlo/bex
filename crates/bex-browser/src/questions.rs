//! Dialogs for what a job can't decide, until the operations flyout asks (see [`crate::set_operations_ui`]).

use bex_ops::{Answer, Ask, Conflict, Job, OnConflict, Problem, ProblemKind, QuestionId};
use bex_ui::{ActiveTheme as _, ControlExt as _, Icon, IconName, TypeExt as _, metrics};
use bex_workbench::{Dialog, DialogAnswer, context, show_dialog};
use gpui::{
    App, AppContext as _, Context, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _,
};

use crate::{commands::owner_of, words};

/// Names that a dialog lists. The rest is counted.
const LISTED: usize = 5;

/// Asks about a job that waits. `answered` runs when the dialog is gone. Returns whether there was something to ask.
pub(crate) fn ask(
    job: &Job,
    answered: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let mut conflicts: Vec<Conflict> = Vec::new();
    let mut problems: Vec<(QuestionId, Problem)> = Vec::new();
    for question in job.questions() {
        match question.ask {
            Ask::Conflict(conflict) => conflicts.push(conflict),
            Ask::Problem(problem) => problems.push((question.id, problem)),
            // They only come from work that asks for them, and none of it does yet.
            Ask::Password { .. } | Ask::Large { .. } => {}
        }
    }
    if !conflicts.is_empty() {
        ask_conflicts(job, &conflicts, answered, window, cx);
        return true;
    }
    let Some((_, first)) = problems.first().cloned() else {
        return false;
    };
    // The same answer goes for all that have the same problem.
    let same: Vec<QuestionId> = problems
        .iter()
        .filter(|(_, problem)| {
            problem.kind == first.kind && problem.can_elevate == first.can_elevate
        })
        .map(|(id, _)| *id)
        .collect();
    ask_problem(job, &first, same, answered, window, cx);
    true
}

fn ask_problem(
    job: &Job,
    problem: &Problem,
    same: Vec<QuestionId>,
    answered: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let about = job.about();
    let title = match problem.kind {
        ProblemKind::NoRecycleBin => "Delete permanently?",
        ProblemKind::NoPermission => "Permission needed",
        ProblemKind::InUse => "File in use",
        ProblemKind::DiskFull => "Not enough space",
        ProblemKind::ConnectionLost => "Connection lost",
        ProblemKind::BeingDeleted => "Item is being deleted",
        ProblemKind::SourceGone => "Item not found",
        ProblemKind::ReadOnly => "Read-only file",
        _ => "Something went wrong",
    };
    let (button, answer) = match problem.kind {
        ProblemKind::NoRecycleBin => ("Delete permanently", Answer::DeletePermanently),
        ProblemKind::NoPermission if problem.can_elevate => (
            "Continue as administrator",
            Answer::AsAdministrator(owner_of(window)),
        ),
        ProblemKind::ReadOnly => ("Change it anyway", Answer::ChangeAnyway),
        ProblemKind::LosesData => ("Move it anyway", Answer::GoOn),
        ProblemKind::FolderAndFile | ProblemKind::MayNotReplace => ("Keep both", Answer::KeepBoth),
        ProblemKind::ConnectionLost => ("Resume", Answer::TryAgain),
        // Trying again can't help with these.
        ProblemKind::SourceGone
        | ProblemKind::TooLarge
        | ProblemKind::BadName
        | ProblemKind::IntoItself
        | ProblemKind::WholeDrive
        | ProblemKind::Link => ("Skip", Answer::Skip),
        ProblemKind::BeingDeleted if problem.goes_later => ("OK", Answer::Skip),
        ProblemKind::BeingDeleted if !problem.target_is_going() => ("Skip", Answer::Skip),
        _ => ("Try again", Answer::TryAgain),
    };
    let can_skip = answer != Answer::Skip
        && !matches!(
            problem.kind,
            ProblemKind::DiskFull | ProblemKind::ConnectionLost
        );
    let mut text = words::problem(&about, problem);
    if same.len() > 1 {
        text = format!(
            "{text}\nThe same goes for {}.",
            words::items(same.len() as u64 - 1)
        );
    }
    let job = job.clone();
    let mut dialog = Dialog::new("problem", title, button)
        .message(text)
        .on_answer(move |chosen, _, cx| {
            let answer = match chosen {
                DialogAnswer::Primary => Some(answer),
                DialogAnswer::Secondary => Some(Answer::Skip),
                DialogAnswer::Cancel => None,
            };
            match answer {
                Some(answer) => {
                    job.answer_many(same.iter().map(|id| (*id, answer.clone())));
                }
                None => job.cancel(),
            }
            answered(cx);
        });
    if can_skip {
        dialog = dialog.secondary("Skip");
    }
    if problem.kind == ProblemKind::NoRecycleBin {
        dialog = dialog.start_on_cancel();
    }
    show_dialog(dialog, window, cx);
}

fn ask_conflicts(
    job: &Job,
    conflicts: &[Conflict],
    answered: impl FnOnce(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let about = job.about();
    let place = about
        .to
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let doing = match about.kind {
        bex_ops::JobKind::Move => "moving",
        bex_ops::JobKind::Extract => "extracting",
        _ => "copying",
    };
    let text = match conflicts {
        [one] => format!("{place} already has a file named “{}”.", one.to.title()),
        many => format!(
            "{} files in {place} have the same names as files you're {doing}.",
            many.len()
        ),
    };
    let choices = cx.new(|cx| Choices::new(conflicts, cx));
    let (job, chosen) = (job.clone(), choices.clone());
    let dialog = Dialog::new("conflict", "Replace or skip files", "Continue")
        .message(text)
        .content(choices)
        .on_answer(move |answer, _, cx| {
            if answer == DialogAnswer::Primary {
                job.answer_conflicts(CHOICES[chosen.read(cx).chosen].1);
            } else {
                job.cancel();
            }
            answered(cx);
        });
    show_dialog(dialog, window, cx);
}

/// What can be done with all of them. The first is what the full dialog starts with, file by file.
const CHOICES: [(&str, OnConflict, &str); 4] = [
    (
        "older",
        OnConflict::ReplaceOlder,
        "Replace older files, skip the others",
    ),
    ("replace", OnConflict::Replace, "Replace"),
    ("skip", OnConflict::Skip, "Skip"),
    ("keepboth", OnConflict::KeepBoth, "Keep both"),
];

struct Choices {
    names: Vec<SharedString>,
    more: usize,
    chosen: usize,
    stops: [FocusHandle; CHOICES.len()],
}

impl Choices {
    fn new(conflicts: &[Conflict], cx: &mut Context<Self>) -> Self {
        let names = conflicts.iter().take(LISTED).map(|conflict| {
            let age = match conflict.age() {
                bex_ops::Age::Newer => "yours is newer",
                bex_ops::Age::Older => "yours is older",
                bex_ops::Age::Identical => "identical",
                bex_ops::Age::SameDate => "same date, another size",
            };
            format!("{}, {age}", conflict.to.title()).into()
        });
        Self {
            names: names.collect(),
            more: conflicts.len().saturating_sub(LISTED),
            chosen: 0,
            stops: CHOICES.map(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
        }
    }
}

impl Render for Choices {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let by_keyboard = window.last_input_was_keyboard();
        let rows = CHOICES.iter().enumerate().map(|(index, (id, _, name))| {
            let ring = by_keyboard && self.stops[index].is_focused(window);
            div()
                .control(format!("conflict.all.{id}"), Role::RadioButton, *name)
                .aria_selected(self.chosen == index)
                .track_focus(&self.stops[index])
                // Enter is "Continue", as on the radio buttons of `bex-ui`. Space chooses.
                .key_context(context::CHOICE)
                .flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .h(metrics::CONTROL_HEIGHT)
                .px(metrics::SPACE_S)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .border_1()
                .border_color(gpui::transparent_black())
                .when(ring, |row| {
                    row.border_color(colors.focus_stroke_color_outer)
                })
                .when(self.chosen == index, |row| {
                    row.bg(colors.subtle_fill_color_secondary)
                })
                .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                .on_click(cx.listener(move |choices, _, _, cx| {
                    choices.chosen = index;
                    cx.notify();
                }))
                .child(
                    div()
                        .size(metrics::ICON_SIZE)
                        .when(self.chosen == index, |mark| {
                            mark.child(Icon::new(IconName::Radio).size(metrics::ICON_SIZE))
                        }),
                )
                .child(*name)
        });
        div()
            .flex()
            .flex_col()
            .type_body(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .pb(metrics::SPACE_S)
                    .text_color(colors.text_fill_color_secondary)
                    .children(
                        self.names
                            .iter()
                            .map(|name| div().child(bex_ui::Sentence::new(name.clone()))),
                    )
                    .when(self.more > 0, |list| {
                        list.child(format!("and {}", words::items(self.more as u64)))
                    }),
            )
            .children(rows)
    }
}
