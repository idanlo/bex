//! What could not be done, in one list, with what helps against each.
//!
//! While the job is still there, every answer is carried out at once and its row goes away; when the last one is gone the
//! dialog closes. One problem alone gets the buttons that fit it. For a job that is over the same list only says what
//! happened.

use bex_core::NameRef;
use bex_ops::{Answer, Ask, JobId, JobKind, Problem, ProblemKind, QuestionId};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, Icon, IconName, Scrollbar, TypeExt as _, metrics,
};
use bex_workbench::{OverlayId, OverlayOptions, actions, context, show_overlay};
use gpui::{
    App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{actions::ask_name, clipboard, flyout::OpenedBy, model::Operations, status, text};

/// About five problems with their buttons. More of them scroll.
const LIST_HEIGHT: Pixels = px(300.);

/// Room for "Continue as administrator" beside a button of the same width.
const WIDTH_FOR_LONG_BUTTONS: Pixels = px(448.);
/// Letters that fit on a button of the narrowest dialog.
const SHORT_BUTTON: usize = 12;

/// What a button does about one problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Help {
    TryAgain,
    Skip,
    AsAdministrator,
    ChangeAnyway,
    DeletePermanently,
    KeepBoth,
    Rename,
    CancelJob,
}

impl Help {
    fn id(self) -> &'static str {
        match self {
            Self::TryAgain => "again",
            Self::Skip => "skip",
            Self::AsAdministrator => "administrator",
            Self::ChangeAnyway => "change",
            Self::DeletePermanently => "delete",
            Self::KeepBoth => "keepboth",
            Self::Rename => "rename",
            Self::CancelJob => "cancel",
        }
    }

    fn name(self, problem: &Problem, kind: JobKind) -> SharedString {
        let lost = problem.kind == ProblemKind::ConnectionLost;
        match self {
            Self::TryAgain if lost => "Resume".into(),
            Self::TryAgain => "Try again".into(),
            Self::Skip => "Skip".into(),
            Self::AsAdministrator => "Continue as administrator".into(),
            Self::ChangeAnyway => match kind {
                JobKind::Recycle | JobKind::Delete => "Delete it anyway".into(),
                _ => "Change it anyway".into(),
            },
            Self::DeletePermanently => "Delete permanently".into(),
            Self::KeepBoth => "Keep both".into(),
            Self::Rename => "Rename".into(),
            Self::CancelJob if lost => "Stop".into(),
            Self::CancelJob => format!("Cancel {}", text::plain_verb(kind)).into(),
        }
    }
}

/// The buttons of the table in the UX spec: the one that helps first.
fn helps(problem: &Problem) -> Vec<Help> {
    use ProblemKind as P;
    match problem.kind {
        P::NoPermission if problem.can_elevate => vec![Help::AsAdministrator, Help::Skip],
        P::DiskFull | P::ConnectionLost | P::SignIn => vec![Help::TryAgain, Help::CancelJob],
        P::TooLarge => vec![Help::Skip, Help::CancelJob],
        P::SourceGone | P::IntoItself | P::Link | P::Changed => vec![Help::Skip],
        P::BadName => vec![Help::Rename, Help::Skip],
        P::FolderAndFile => vec![Help::KeepBoth, Help::Skip],
        P::ReadOnly => vec![Help::ChangeAnyway, Help::Skip],
        P::NoRecycleBin => vec![Help::DeletePermanently, Help::Skip],
        P::InUse | P::NoPermission | P::NameTaken | P::Other => vec![Help::TryAgain, Help::Skip],
    }
}

struct Row {
    /// `None` for a job that is over.
    id: Option<QuestionId>,
    problem: Problem,
    stops: [FocusHandle; 2],
}

struct ProblemsDialog {
    operations: Entity<Operations>,
    job: JobId,
    kind: JobKind,
    rows: Vec<Row>,
    /// How many there are, when a finished job had more than it keeps.
    count: usize,
    buttons: [FocusHandle; 3],
    /// The questions that wait for an administrator. One answer goes for all of them, because Windows asks once for what
    /// is answered together. When nothing else is asked, they are one row.
    locked: Vec<QuestionId>,
    scroll: ScrollHandle,
    _changed: Subscription,
}

impl EventEmitter<DismissEvent> for ProblemsDialog {}

impl Focusable for ProblemsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.buttons[self.first_stop()].clone()
    }
}

pub(crate) fn show(
    operations: &Entity<Operations>,
    job: JobId,
    window: &mut Window,
    cx: &mut App,
) -> OverlayId {
    let view = cx.new(|cx| ProblemsDialog::new(operations, job, cx));
    show_overlay(view, OverlayOptions::dialog(), window, cx)
}

fn stop(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_index(0).tab_stop(true)
}

impl ProblemsDialog {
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
            count: 0,
            buttons: [(); 3].map(|()| stop(cx)),
            locked: Vec::new(),
            scroll: ScrollHandle::new(),
            _changed: cx.observe(operations, |dialog: &mut Self, _, cx| dialog.follow(cx)),
        };
        dialog.follow(cx);
        dialog
    }

    fn is_open_question(&self) -> bool {
        self.rows.iter().any(|row| row.id.is_some())
    }

    /// Deleting for good is never where the keyboard starts.
    fn first_stop(&self) -> usize {
        let risky = |row: &Row| {
            matches!(
                helps(&row.problem).first(),
                Some(Help::DeletePermanently | Help::ChangeAnyway)
            )
        };
        match self.rows.as_slice() {
            _ if !self.is_open_question() => 0,
            [only] => usize::from(risky(only)),
            // Without "Try again", "Skip all" is the first button.
            _ => usize::from(!self.can_retry()),
        }
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let operations = self.operations.read(cx);
        let Some(row) = operations.row(self.job) else {
            cx.emit(DismissEvent);
            return;
        };
        let mut open: Vec<(Option<QuestionId>, Problem)> = row
            .job
            .questions()
            .into_iter()
            .filter_map(|question| match question.ask {
                Ask::Problem(problem) => Some((Some(question.id), problem)),
                Ask::Conflict(_) => None,
            })
            .collect();
        let mut count = open.len();
        if let Some(outcome) = row.outcome.as_ref().filter(|_| open.is_empty()) {
            if self.is_open_question() {
                // The last answer ended the job. There is nothing left to ask.
                cx.emit(DismissEvent);
                return;
            }
            count = outcome.problem_count;
            open = outcome
                .problems
                .iter()
                .map(|problem| (None, problem.clone()))
                .collect();
        }
        if open.is_empty() {
            cx.emit(DismissEvent);
            return;
        }
        self.locked = open
            .iter()
            .filter(|(_, problem)| problem.can_elevate)
            .filter_map(|(id, _)| *id)
            .collect();
        if self.locked.len() == open.len()
            && let Some(problem) = text::one_lock(open.iter().map(|(_, problem)| problem))
        {
            open = vec![(self.locked.first().copied(), problem)];
        }
        // The engine tells them in the order its threads get to them. What is on the screen stays where it is, because
        // its buttons act at once and somebody may be about to press one. The rest comes after it, sorted.
        let shown = |id: &QuestionId| self.rows.iter().position(|row| row.id == Some(*id));
        open.sort_by_cached_key(|(id, problem)| {
            let place = id.as_ref().and_then(shown).unwrap_or(usize::MAX);
            (place, text::order(&problem.at))
        });
        let same = open.len() == self.rows.len()
            && open
                .iter()
                .zip(&self.rows)
                .all(|((id, _), row)| *id == row.id);
        self.count = count;
        if same {
            return;
        }
        let mut old = std::mem::take(&mut self.rows);
        self.rows = open
            .into_iter()
            .map(|(id, problem)| {
                let known = id.and_then(|_| old.iter().position(|row| row.id == id));
                Row {
                    id,
                    problem,
                    stops: match known {
                        Some(at) => old.swap_remove(at).stops,
                        None => [stop(cx), stop(cx)],
                    },
                }
            })
            .collect();
        cx.notify();
    }

    fn help(&mut self, index: usize, help: Help, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let Some(id) = row.id else { return };
        let answer = match help {
            Help::TryAgain => Answer::TryAgain,
            Help::Skip => Answer::Skip,
            Help::ChangeAnyway => Answer::ChangeAnyway,
            Help::DeletePermanently => Answer::DeletePermanently,
            Help::KeepBoth => Answer::KeepBoth,
            Help::AsAdministrator => Answer::AsAdministrator(clipboard::owner(window)),
            Help::CancelJob => {
                self.cancel_job(cx);
                return;
            }
            Help::Rename => {
                self.ask_for_name(index, id, window, cx);
                return;
            }
        };
        let ids = match help {
            Help::AsAdministrator => self.locked.clone(),
            _ if self.rows.len() == 1 && self.locked.contains(&id) => self.locked.clone(),
            _ => vec![id],
        };
        self.with_job(cx, |job| {
            job.answer_many(ids.into_iter().map(|id| (id, answer.clone())));
        });
    }

    fn ask_for_name(
        &self,
        index: usize,
        id: QuestionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let problem = &self.rows[index].problem;
        let name = text::name(problem.to.as_ref().unwrap_or(&problem.at));
        let end = name.len();
        let (operations, job) = (self.operations.clone(), self.job);
        // A dialog over the dialog: closing it without an answer comes back to the list.
        window.defer(cx, move |window, cx| {
            let title = format!("Rename “{name}”");
            ask_name(
                &title,
                "Rename",
                name,
                end,
                window,
                cx,
                move |name, _, cx| {
                    operations.update(cx, |operations, cx| {
                        operations.touch(job);
                        if let Some(row) = operations.row(job) {
                            let name = NameRef::new(name).to_name();
                            row.job.answer(id, Answer::Rename(name));
                        }
                        operations.refresh(cx);
                    });
                },
            );
        });
    }

    fn with_job(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&bex_ops::Job)) {
        let id = self.job;
        self.operations.update(cx, |operations, cx| {
            operations.touch(id);
            if let Some(row) = operations.row(id) {
                act(&row.job.clone());
            }
            operations.refresh(cx);
        });
    }

    /// Whether trying again is an answer to any of these.
    fn can_retry(&self) -> bool {
        self.rows
            .iter()
            .any(|row| helps(&row.problem).contains(&Help::TryAgain))
    }

    /// "Try again" for all: only for those that offer it. Above all not for what the Recycle Bin has refused, because
    /// Windows can take a second try as leave to delete it for good.
    fn retry(&mut self, cx: &mut Context<Self>) {
        let answers: Vec<_> = self
            .rows
            .iter()
            .filter(|row| helps(&row.problem).contains(&Help::TryAgain))
            .filter_map(|row| Some((row.id?, Answer::TryAgain)))
            .collect();
        self.with_job(cx, |job| {
            job.answer_many(answers);
        });
    }

    fn cancel_job(&mut self, cx: &mut Context<Self>) {
        self.with_job(cx, bex_ops::Job::cancel);
        cx.emit(DismissEvent);
    }

    fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
        if self.is_open_question() {
            window.defer(cx, |window, cx| {
                status::show_flyout(OpenedBy::Answer, window, cx)
            });
        }
    }

    /// Enter: the button that has the accent.
    fn main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.as_slice() {
            _ if !self.is_open_question() => cx.emit(DismissEvent),
            [only] => {
                let help = helps(&only.problem)[0];
                self.help(0, help, window, cx);
            }
            _ if self.can_retry() => self.retry(cx),
            _ => {}
        }
    }

    fn title(&self, cx: &App) -> String {
        let words = &self.operations.read(cx).words;
        let verb = text::plain_verb(self.kind);
        match (self.rows.as_slice(), self.count) {
            ([only], 1) => match only.problem.kind {
                ProblemKind::DiskFull => format!(
                    "Not enough space to {verb} {}",
                    match self.operations.read(cx).row(self.job) {
                        Some(row) if row.about.items != 1 => "everything".to_owned(),
                        _ => text::quoted(&only.problem.at),
                    }
                ),
                ProblemKind::ConnectionLost => "The connection was lost".into(),
                _ => format!("Couldn't {verb} {}", text::quoted(&only.problem.at)),
            },
            (_, count) => format!("Couldn't {verb} {}", text::items(count as u64, words)),
        }
    }

    fn render_row(
        &self,
        index: usize,
        alone: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let row = &self.rows[index];
        let operations = self.operations.read(cx);
        let progress = operations
            .row(self.job)
            .map(|row| row.status.progress)
            .unwrap_or_default();
        let sentence: SharedString =
            text::problem(&row.problem, self.kind, progress, &operations.words).into();
        let item = format!("problems.row:{index}");
        let buttons = (!alone && row.id.is_some()).then(|| {
            div().flex().flex_none().gap(metrics::SPACE_S).children(
                helps(&row.problem)
                    .into_iter()
                    // It ends all of them, so it is below the list.
                    .filter(|help| *help != Help::CancelJob)
                    .zip(&row.stops)
                    .map(|(help, stop)| {
                        Button::new(
                            format!("{item}.{}", help.id()),
                            help.name(&row.problem, self.kind),
                        )
                        .track_focus(stop)
                        .on_press(cx.listener(
                            move |dialog, _, window, cx| {
                                dialog.help(index, help, window, cx);
                            },
                        ))
                    }),
            )
        });
        div()
            .control(item, Role::ListItem, sentence.clone())
            .flex()
            .items_center()
            .gap(metrics::SPACE_M)
            .py(metrics::SPACE_S)
            .when(!alone, |row| {
                row.border_t_1()
                    .border_color(colors.divider_stroke_color_default)
            })
            .when(!alone, |row| {
                row.child(
                    Icon::new(IconName::Warning)
                        .size(metrics::ICON_SIZE)
                        .color(colors.system_fill_color_caution),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .type_body(&theme.fonts)
                    .child(sentence),
            )
            .children(buttons)
    }
}

impl Render for ProblemsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let title: SharedString = self.title(cx).into();
        let asks = self.is_open_question();
        let alone = self.rows.len() == 1;
        let button = |id: &'static str, name: SharedString, stop: usize| {
            Button::new(id, name)
                .fill_width()
                .track_focus(&self.buttons[stop])
        };
        let long = asks
            && alone
            && helps(&self.rows[0].problem).iter().any(|help| {
                let name = help.name(&self.rows[0].problem, self.kind);
                name.chars().count() > SHORT_BUTTON
            });
        const IDS: [&str; 3] = ["dialog.primary", "dialog.secondary", "dialog.cancel"];
        let mut buttons = Vec::new();
        if !asks {
            buttons.push(
                button("dialog.cancel", "Close".into(), 0)
                    .on_press(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            );
        } else if alone {
            let problem = &self.rows[0].problem;
            for (stop, help) in helps(problem).into_iter().enumerate() {
                buttons.push(
                    button(IDS[stop], help.name(problem, self.kind), stop)
                        .accent(stop == 0)
                        .on_press(cx.listener(move |dialog, _, window, cx| {
                            dialog.help(0, help, window, cx);
                        })),
                );
            }
        } else {
            if self.can_retry() {
                buttons.push(
                    button(IDS[0], "Try again".into(), 0)
                        .accent(true)
                        .on_press(cx.listener(|dialog, _, _, cx| dialog.retry(cx))),
                );
            }
            buttons.push(button(IDS[1], "Skip all".into(), 1).on_press(cx.listener(
                |dialog, _, _, cx| {
                    dialog.with_job(cx, bex_ops::Job::skip_problems);
                },
            )));
            buttons.push(
                button(IDS[2], "Decide later".into(), 2)
                    .on_press(cx.listener(|dialog, _, window, cx| dialog.later(window, cx))),
            );
        }
        let rows: Vec<_> = (0..self.rows.len())
            .map(|index| self.render_row(index, alone, cx))
            .collect();
        let hidden = self.count.saturating_sub(self.rows.len());

        div()
            .control("dialog.problems", Role::Dialog, title.clone())
            .key_context(context::DIALOG)
            .on_action(
                cx.listener(|dialog, _: &actions::ConfirmDialog, window, cx| {
                    dialog.main(window, cx);
                }),
            )
            .on_action(cx.listener(|dialog, _: &actions::Dismiss, window, cx| {
                dialog.later(window, cx);
            }))
            .flex()
            .flex_col()
            .min_w(if long {
                WIDTH_FOR_LONG_BUTTONS
            } else {
                metrics::DIALOG_MIN_WIDTH
            })
            .when(!alone, |dialog| {
                dialog.w(metrics::DIALOG_MAX_WIDTH
                    .min(window.viewport_size().width - metrics::OVERLAY_WINDOW_MARGIN * 2.))
            })
            .max_w(
                metrics::DIALOG_MAX_WIDTH
                    .min(window.viewport_size().width - metrics::OVERLAY_WINDOW_MARGIN * 2.),
            )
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
                            .pb(metrics::SPACE_XS)
                            .type_subtitle(&theme.fonts)
                            .child(title),
                    )
                    .child(
                        div()
                            .relative()
                            .mr(-metrics::SPACE_L)
                            .child(
                                div()
                                    .id("problems.list")
                                    .max_h(LIST_HEIGHT)
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .pr(metrics::SPACE_L)
                                    .children(rows),
                            )
                            .child(Scrollbar::vertical("problems.scrollbar", &self.scroll)),
                    )
                    .when(hidden > 0 && !alone, |body| {
                        body.child(
                            div()
                                .pt(metrics::SPACE_S)
                                .type_list(&theme.fonts)
                                .text_color(colors.text_fill_color_secondary)
                                .child(SharedString::from(format!("and {hidden} more"))),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(metrics::SPACE_S)
                    .p(metrics::SPACE_XL)
                    .children(buttons),
            )
    }
}
