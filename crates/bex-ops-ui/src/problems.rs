//! What could not be done, in one list, with what helps against each.
//!
//! While the job is still there, every answer is carried out at once and its row goes away; when the last one is gone the
//! dialog closes. One problem alone gets the buttons that fit it. For a job that is over the same list only says what
//! happened.
//!
//! When all of it is that there is no Recycle Bin, there is one question and no list: whether to delete it for good.

use std::collections::HashMap;

use bex_core::{Location, NameRef, Reason};
use bex_ops::{
    About, Answer, Ask, Direction, Job, JobId, JobKind, Problem, ProblemKind, QuestionId,
};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, DialogFrame, Icon, IconName, Scrollbar,
    TypeExt as _, metrics,
};
use bex_workbench::{
    OpenIn, OverlayId, OverlayOptions, TabRequest, Workbench, actions, context, has_tab_kind,
    show_overlay,
};
use gpui::{
    App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{actions::ask_name, clipboard, flyout::OpenedBy, model::Operations, status, text};

/// About five problems with their buttons. More of them scroll.
const LIST_HEIGHT: Pixels = px(300.);
/// Nobody goes through more of them one by one. The rest is a number below the list, and "Skip all" is for them too.
const MOST_ROWS: usize = 100;

/// Room for "Continue as administrator" beside a button of the same width.
const WIDTH_FOR_LONG_BUTTONS: Pixels = px(448.);
/// Letters that fit on a button of the narrowest dialog.
const SHORT_BUTTON: usize = 12;

/// The place of the button that closes a program among the buttons of a row, and of the dialog. No problem that has it
/// has three others.
const CLOSE: usize = 2;

/// What a button does about one problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Help {
    ShowInStorage,
    TryAgain,
    Skip,
    /// There is nothing to decide.
    Ok,
    AsAdministrator,
    ChangeAnyway,
    MoveAnyway,
    DeletePermanently,
    KeepBoth,
    Rename,
    CancelJob,
}

impl Help {
    fn id(self) -> &'static str {
        match self {
            Self::ShowInStorage => "storage",
            Self::TryAgain => "again",
            Self::Skip => "skip",
            Self::Ok => "ok",
            Self::AsAdministrator => "administrator",
            Self::ChangeAnyway => "change",
            Self::MoveAnyway => "move",
            Self::DeletePermanently => "delete",
            Self::KeepBoth => "keepboth",
            Self::Rename => "rename",
            Self::CancelJob => "cancel",
        }
    }

    fn name(self, problem: &Problem, about: &About) -> SharedString {
        let lost = problem.kind == ProblemKind::ConnectionLost;
        match self {
            Self::ShowInStorage => "Scan storage".into(),
            Self::TryAgain if lost => "Resume".into(),
            Self::TryAgain => "Try again".into(),
            Self::Skip => "Skip".into(),
            Self::Ok => "OK".into(),
            Self::AsAdministrator => "Continue as administrator".into(),
            Self::ChangeAnyway => match about.kind {
                JobKind::Recycle | JobKind::Delete => "Delete it anyway".into(),
                _ => "Change it anyway".into(),
            },
            Self::MoveAnyway => "Move it anyway".into(),
            Self::DeletePermanently => "Delete permanently".into(),
            Self::KeepBoth => "Keep both".into(),
            Self::Rename => "Rename".into(),
            Self::CancelJob if lost => "Stop".into(),
            Self::CancelJob => text::cancel(about).into(),
        }
    }
}

/// The kind of tab that shows what fills a disk.
const STORAGE: &str = "storage";

/// The full disk, when there is a tab that can show what is on it.
fn full_disk(problem: &Problem, cx: &App) -> Option<Location> {
    let on = problem.to.as_ref().unwrap_or(&problem.at).local()?;
    (problem.kind == ProblemKind::DiskFull && has_tab_kind(STORAGE, cx))
        .then(|| Location::Local(on.root()))
}

/// The buttons of the table in the UX spec: the one that helps first.
fn helps(problem: &Problem, cx: &App) -> Vec<Help> {
    use ProblemKind as P;
    match problem.kind {
        P::DiskFull if full_disk(problem, cx).is_some() => {
            vec![Help::ShowInStorage, Help::TryAgain, Help::CancelJob]
        }
        P::NoPermission if problem.can_elevate => vec![Help::AsAdministrator, Help::Skip],
        P::DiskFull | P::ConnectionLost | P::SignIn => vec![Help::TryAgain, Help::CancelJob],
        P::TooLarge => vec![Help::Skip, Help::CancelJob],
        P::BeingDeleted if problem.goes_later => vec![Help::Ok],
        P::BeingDeleted if !problem.target_is_going() => vec![Help::Skip],
        P::SourceGone | P::IntoItself | P::Link | P::Changed | P::WholeDrive => vec![Help::Skip],
        P::BadName => vec![Help::Rename, Help::Skip],
        P::FolderAndFile | P::MayNotReplace => vec![Help::KeepBoth, Help::Skip],
        P::ReadOnly => vec![Help::ChangeAnyway, Help::Skip],
        P::LosesData => vec![Help::MoveAnyway, Help::Skip],
        P::NoRecycleBin => vec![Help::DeletePermanently, Help::Skip],
        P::InUse | P::BeingDeleted | P::NoPermission | P::NameTaken | P::Other => {
            vec![Help::TryAgain, Help::Skip]
        }
    }
}

struct Row {
    /// `None` for a job that is over.
    id: Option<QuestionId>,
    problem: Problem,
    /// The last is for the button that closes a program.
    stops: [FocusHandle; 3],
}

struct ProblemsDialog {
    operations: Entity<Operations>,
    job: JobId,
    about: About,
    rows: Vec<Row>,
    /// Of the words the sentences were made with: the name of a disk can come later.
    words: usize,
    /// How many there are, when a finished job had more than it keeps.
    count: usize,
    buttons: [FocusHandle; 3],
    /// The questions that wait for an administrator. One answer goes for all of them, because Windows asks once for what
    /// is answered together. When nothing else is asked, they are one row. Without any, those that a server refuses for
    /// the same reason: a folder there that takes nothing refuses thousands of files.
    locked: Vec<QuestionId>,
    scroll: ScrollHandle,
    _changed: Subscription,
}

impl EventEmitter<DismissEvent> for ProblemsDialog {}

impl Focusable for ProblemsDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.buttons[self.first_stop(cx)].clone()
    }
}

pub(crate) fn show(
    operations: &Entity<Operations>,
    job: JobId,
    window: &mut Window,
    cx: &mut App,
) -> OverlayId {
    let view = cx.new(|cx| ProblemsDialog::new(operations, job, window, cx));
    show_overlay(view, OverlayOptions::dialog(), window, cx)
}

fn stop(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_index(0).tab_stop(true)
}

impl ProblemsDialog {
    fn new(
        operations: &Entity<Operations>,
        job: JobId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let row = operations.read(cx).row(job);
        let about = row.map_or_else(
            || About {
                kind: JobKind::Copy,
                direction: Direction::Forward,
                items: 0,
                first: None,
                to: None,
            },
            |row| row.about.clone(),
        );
        let mut dialog = Self {
            operations: operations.clone(),
            job,
            about,
            rows: Vec::new(),
            words: 0,
            count: 0,
            buttons: [(); 3].map(|()| stop(cx)),
            locked: Vec::new(),
            scroll: ScrollHandle::new(),
            _changed: cx.observe_in(operations, window, |dialog: &mut Self, _, window, cx| {
                dialog.follow(window, cx);
            }),
        };
        dialog.follow(window, cx);
        dialog
    }

    fn is_open_question(&self) -> bool {
        self.rows.iter().any(|row| row.id.is_some())
    }

    /// Nothing went wrong except that there is no Recycle Bin. Then it is the question that Shift+Delete asks.
    fn is_about_the_bin(&self) -> bool {
        self.is_open_question()
            && self
                .rows
                .iter()
                .all(|row| row.problem.kind == ProblemKind::NoRecycleBin)
    }

    /// Deleting for good is never where the keyboard starts.
    fn first_stop(&self, cx: &App) -> usize {
        let risky = |row: &Row| {
            matches!(
                helps(&row.problem, cx).first(),
                Some(Help::DeletePermanently | Help::ChangeAnyway | Help::MoveAnyway)
            )
        };
        match self.rows.as_slice() {
            _ if !self.is_open_question() => 0,
            _ if self.is_about_the_bin() => 2,
            [only] => usize::from(risky(only)),
            // Without "Try again", "Skip all" is the first button.
            _ => usize::from(!self.can_retry(cx)),
        }
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let operations = self.operations.read(cx);
        let Some(row) = operations.row(self.job) else {
            cx.emit(DismissEvent);
            return;
        };
        let words = operations.words.version;
        self.about = row.about.clone();
        let mut open: Vec<(Option<QuestionId>, Problem)> = row
            .job
            .questions()
            .into_iter()
            .filter_map(|question| match question.ask {
                Ask::Problem(problem) => Some((Some(question.id), problem)),
                // The last two only come from work that asks for them, and none of it does yet.
                Ask::Conflict(_) | Ask::Password { .. } | Ask::Large { .. } => None,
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
        if self.locked.is_empty()
            && let Some((_, first)) = open.first()
            && first.on_server
        {
            self.locked = open
                .iter()
                .filter(|(_, problem)| problem.on_server && problem.kind == first.kind)
                .filter_map(|(id, _)| *id)
                .collect();
        }
        if self.locked.len() == open.len()
            && let Some(problem) = text::one_lock(open.iter().map(|(_, problem)| problem))
        {
            open = vec![(self.locked.first().copied(), problem)];
        }
        // The engine tells them in the order its threads get to them. What is on the screen stays where it is, because
        // its buttons act at once and somebody may be about to press one. The rest comes after it, sorted.
        let shown: HashMap<_, _> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(place, row)| Some((row.id?, place)))
            .collect();
        open.sort_by_cached_key(|(id, problem)| {
            let place = id.and_then(|id| shown.get(&id).copied());
            match place {
                Some(place) => (place, (None, Vec::new())),
                None => (usize::MAX, text::order(&problem.at)),
            }
        });
        let same = open.len() == self.rows.len()
            && open
                .iter()
                .zip(&self.rows)
                .all(|((id, _), row)| *id == row.id);
        self.count = count;
        if same {
            // Bex asks a program to close, or has given up waiting for it.
            let mut is_new = std::mem::replace(&mut self.words, words) != words;
            for ((_, problem), row) in open.into_iter().zip(&mut self.rows) {
                let old = (row.problem.closing, &row.problem.used_by);
                if (problem.closing, &problem.used_by) != old {
                    row.problem = problem;
                    is_new = true;
                }
            }
            if is_new {
                cx.notify();
            }
            return;
        }
        self.words = words;
        let mut old: HashMap<_, _> = std::mem::take(&mut self.rows)
            .into_iter()
            .enumerate()
            .filter_map(|(place, row)| Some((row.id?, (place, row.stops))))
            .collect();
        self.rows = open
            .into_iter()
            .map(|(id, problem)| Row {
                id,
                problem,
                stops: id
                    .and_then(|id| old.remove(&id))
                    .map_or_else(|| [(); 3].map(|()| stop(cx)), |(_, stops)| stops),
            })
            .collect();
        let had_keyboard = old.into_values().find_map(|(place, stops)| {
            let button = stops.iter().position(|stop| stop.is_focused(window))?;
            Some((place, button))
        });
        if let Some((place, button)) = had_keyboard {
            self.keep_keyboard(place, button, window, cx);
        }
        cx.notify();
    }

    /// The button with the keyboard is gone together with its row. The same button of the row that took its place has it
    /// now, so that a list can be answered with one key. A last problem has no row, and its buttons are below.
    fn keep_keyboard(&self, place: usize, button: usize, window: &mut Window, cx: &mut App) {
        let last = self.rows.len().min(MOST_ROWS).saturating_sub(1);
        let stop = match self.rows.get(place.min(last)) {
            Some(row) if last > 0 => {
                if button == CLOSE && text::close_programs(&row.problem).is_some() {
                    return window.focus(&row.stops[CLOSE], cx);
                }
                let buttons = self.row_helps(row, cx).len().max(1);
                &row.stops[button.min(buttons - 1)]
            }
            _ => &self.buttons[self.first_stop(cx)],
        };
        window.focus(stop, cx);
    }

    /// The buttons at the end of a row.
    fn row_helps(&self, row: &Row, cx: &App) -> Vec<Help> {
        let mut helps = helps(&row.problem, cx);
        // It ends all of them, so it is below the list.
        helps.retain(|help| *help != Help::CancelJob);
        // Three buttons leave no room for the sentence, and there is one to try all of them again below the list.
        if text::close_programs(&row.problem).is_some() {
            helps.retain(|help| *help != Help::TryAgain);
        }
        helps.truncate(CLOSE);
        helps
    }

    fn help(&mut self, index: usize, help: Help, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let Some(id) = row.id else { return };
        let answer = match help {
            Help::TryAgain => Answer::TryAgain,
            Help::Skip | Help::Ok => Answer::Skip,
            Help::ChangeAnyway => Answer::ChangeAnyway,
            Help::MoveAnyway => Answer::GoOn,
            Help::DeletePermanently => Answer::DeletePermanently,
            Help::KeepBoth => Answer::KeepBoth,
            Help::ShowInStorage => {
                self.show_in_storage(index, window, cx);
                return;
            }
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

    /// The button that asks the programs which hold the item to close. Then the item is done by itself.
    fn close_button(
        &self,
        index: usize,
        id: String,
        stop: &FocusHandle,
        cx: &Context<Self>,
    ) -> Option<Button> {
        let row = &self.rows[index];
        let question = row.id?;
        let name = text::close_programs(&row.problem)?;
        Some(
            Button::new(id, name)
                .disabled(row.problem.closing)
                .track_focus(stop)
                .on_press(cx.listener(move |dialog, _, _, cx| {
                    dialog.with_job(cx, |job| job.close_programs(question));
                })),
        )
    }

    /// Opens the full disk in the Storage tab. The copy waits in the flyout until there is room.
    fn show_in_storage(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(disk) = full_disk(&self.rows[index].problem, cx) else {
            return;
        };
        self.put_off(cx);
        window.defer(cx, move |window, cx| {
            if let Some(workbench) = Workbench::of(window, cx) {
                workbench.update(cx, |workbench, cx| {
                    let mut request = TabRequest::new(STORAGE);
                    request.location = Some(disk);
                    workbench.open(request, OpenIn::NewTab, window, cx);
                });
            }
        });
    }

    fn put_off(&mut self, cx: &mut Context<Self>) {
        let id = self.job;
        self.operations.update(cx, |operations, _| {
            if let Some(row) = operations.row_mut(id) {
                row.put_off();
            }
        });
        cx.emit(DismissEvent);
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

    fn with_job(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&Job)) {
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
    fn can_retry(&self, cx: &App) -> bool {
        self.rows
            .iter()
            .any(|row| helps(&row.problem, cx).contains(&Help::TryAgain))
    }

    /// "Try again" for all: only for those that offer it. Above all not for what the Recycle Bin has refused, because
    /// Windows can take a second try as leave to delete it for good.
    fn retry(&mut self, cx: &mut Context<Self>) {
        let answers: Vec<_> = self
            .rows
            .iter()
            .filter(|row| helps(&row.problem, cx).contains(&Help::TryAgain))
            .filter_map(|row| Some((row.id?, Answer::TryAgain)))
            .collect();
        self.with_job(cx, |job| {
            job.answer_many(answers);
        });
    }

    fn cancel_job(&mut self, cx: &mut Context<Self>) {
        self.with_job(cx, Job::cancel);
        cx.emit(DismissEvent);
    }

    /// "Delete permanently", for everything the question was about and nothing that came since.
    fn delete_for_good(&mut self, cx: &mut Context<Self>) {
        let answers: Vec<_> = self
            .rows
            .iter()
            .filter_map(|row| Some((row.id?, Answer::DeletePermanently)))
            .collect();
        self.with_job(cx, |job| {
            job.answer_many(answers);
        });
    }

    /// "Cancel" for the same question. What went to the Recycle Bin already stays there, and that is told. When nothing
    /// did, it is as if nobody had asked.
    fn keep_them(&mut self, cx: &mut Context<Self>) {
        let is_undo = self.about.direction != Direction::Forward;
        let answers: Vec<_> = self
            .rows
            .iter()
            .filter_map(|row| Some((row.id?, Answer::Skip)))
            .collect();
        self.with_job(cx, |job| {
            if is_undo || job.status().progress.items_done == 0 {
                job.cancel();
            } else {
                job.answer_many(answers);
            }
        });
        cx.emit(DismissEvent);
    }

    /// Esc, and "Decide later" where there is such a button.
    fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_open_question() {
            cx.emit(DismissEvent);
            return;
        }
        self.put_off(cx);
        window.defer(cx, |window, cx| {
            status::show_flyout(OpenedBy::Answer, window, cx)
        });
    }

    /// Enter: the button that has the accent.
    fn main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.as_slice() {
            _ if !self.is_open_question() => cx.emit(DismissEvent),
            [only] => {
                let help = helps(&only.problem, cx)[0];
                self.help(0, help, window, cx);
            }
            _ if self.can_retry(cx) => self.retry(cx),
            _ => {}
        }
    }

    fn title(&self, cx: &App) -> String {
        let words = &self.operations.read(cx).words;
        match (self.rows.as_slice(), self.count) {
            ([only], 1) => match only.problem.kind {
                ProblemKind::DiskFull => format!(
                    "Not enough space to {} {}",
                    text::plain_verb(self.about.kind),
                    match self.about.items {
                        0 | 1 => text::quoted(&only.problem.at),
                        _ => "everything".to_owned(),
                    }
                ),
                ProblemKind::ConnectionLost
                    if only.problem.error.reason() == Some(Reason::BadCertificate) =>
                {
                    "The certificate isn't trusted".into()
                }
                ProblemKind::ConnectionLost => "The connection was lost".into(),
                _ if only.problem.goes_later => {
                    format!("{} is not gone yet", text::quoted(&only.problem.at))
                }
                _ => text::could_not(&self.about, &text::quoted(&only.problem.at)),
            },
            (_, count) => text::could_not(&self.about, &text::items(count as u64, words)),
        }
    }

    /// The same dialog that Shift+Delete opens.
    fn render_bin_question(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let problems = self.rows.iter().map(|row| &row.problem);
        let words = &self.operations.read(cx).words;
        let (title, message) = text::no_bin_question(&self.about, problems, words);
        div()
            .key_context(context::DIALOG)
            .capture_any_mouse_down(|_, window, cx| status::question_used(window, cx))
            .on_action(cx.listener(|dialog, _: &actions::Dismiss, _, cx| dialog.keep_them(cx)))
            .child(
                DialogFrame::new("dialog.delete", title)
                    .message(message)
                    .button(
                        Button::new("dialog.primary", "Delete permanently")
                            .accent(true)
                            .track_focus(&self.buttons[0])
                            .on_press(cx.listener(|dialog, _, _, cx| dialog.delete_for_good(cx))),
                    )
                    .button(
                        Button::new("dialog.cancel", "Cancel")
                            .track_focus(&self.buttons[2])
                            .on_press(cx.listener(|dialog, _, _, cx| dialog.keep_them(cx))),
                    ),
            )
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
            text::problem(&row.problem, &self.about, progress, &operations.words).into();
        let item = format!("problems.row:{index}");
        let buttons = (!alone && row.id.is_some()).then(|| {
            let close =
                self.close_button(index, format!("{item}.closeprogram"), &row.stops[CLOSE], cx);
            div()
                .flex()
                .flex_none()
                .gap(metrics::SPACE_S)
                .children(close)
                .children(self.row_helps(row, cx).into_iter().zip(&row.stops).map(
                    |(help, stop)| {
                        Button::new(
                            format!("{item}.{}", help.id()),
                            help.name(&row.problem, &self.about),
                        )
                        .track_focus(stop)
                        .on_press(cx.listener(
                            move |dialog, _, window, cx| {
                                dialog.help(index, help, window, cx);
                            },
                        ))
                    },
                ))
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
                    .child(bex_ui::Sentence::new(sentence)),
            )
            .children(buttons)
    }
}

impl Render for ProblemsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.is_about_the_bin() {
            return self.render_bin_question(cx).into_any_element();
        }
        let theme = cx.theme();
        let colors = theme.colors;
        let asks = self.is_open_question();
        let alone = self.rows.len() == 1;
        let title: SharedString = self.title(cx).into();
        let button = |id: &'static str, name: SharedString, stop: usize| {
            Button::new(id, name)
                .fill_width()
                .track_focus(&self.buttons[stop])
        };
        let long = asks
            && alone
            && (text::close_programs(&self.rows[0].problem).is_some()
                || helps(&self.rows[0].problem, cx).iter().any(|help| {
                    let name = help.name(&self.rows[0].problem, &self.about);
                    name.chars().count() > SHORT_BUTTON
                }));
        const IDS: [&str; 3] = ["dialog.primary", "dialog.secondary", "dialog.cancel"];
        let mut buttons = Vec::new();
        if !asks {
            buttons.push(
                button("dialog.cancel", "Close".into(), 0)
                    .on_press(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            );
        } else if alone {
            let problem = &self.rows[0].problem;
            // In front, but the main button stays "Try again": nobody closes a program with a stray Enter.
            let close =
                self.close_button(0, "dialog.closeprogram".into(), &self.buttons[CLOSE], cx);
            buttons.extend(close); // as wide as the name needs, and the others share the rest
            for (stop, help) in helps(problem, cx).into_iter().enumerate() {
                buttons.push(
                    button(IDS[stop], help.name(problem, &self.about), stop)
                        .accent(stop == 0)
                        .on_press(cx.listener(move |dialog, _, window, cx| {
                            dialog.help(0, help, window, cx);
                        })),
                );
            }
        } else {
            if self.can_retry(cx) {
                buttons.push(
                    button(IDS[0], "Try again".into(), 0)
                        .accent(true)
                        .on_press(cx.listener(|dialog, _, _, cx| dialog.retry(cx))),
                );
            }
            let all = match self.rows.iter().all(|row| row.problem.goes_later) {
                true => "OK",
                false => "Skip all",
            };
            buttons.push(button(IDS[1], all.into(), 1).on_press(cx.listener(
                |dialog, _, _, cx| {
                    dialog.with_job(cx, Job::skip_problems);
                },
            )));
            buttons.push(
                button(IDS[2], "Decide later".into(), 2)
                    .on_press(cx.listener(|dialog, _, window, cx| dialog.later(window, cx))),
            );
        }
        let shown = self.rows.len().min(MOST_ROWS);
        let rows: Vec<_> = (0..shown)
            .map(|index| self.render_row(index, alone, cx))
            .collect();
        let hidden = self.count.saturating_sub(shown);

        div()
            .control("dialog.problems", Role::Dialog, title.clone())
            .key_context(context::DIALOG)
            .capture_any_mouse_down(|_, window, cx| status::question_used(window, cx))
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
                            .child(bex_ui::Sentence::new(title)),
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
            .into_any_element()
    }
}
