//! Opens the dialog that fits what a job asks, or that says what went wrong with one that is over.

use bex_ops::{Ask, JobId};
use gpui::{App, Entity, Window};

use crate::{conflict, model::Operations, problems, status};

/// Shows the open questions of a job, conflicts before problems, or the problems of a finished one. `by_itself` when the
/// person hasn't pressed anything for it.
pub(crate) fn show(
    operations: &Entity<Operations>,
    id: JobId,
    by_itself: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(row) = operations.read(cx).row(id) else {
        return;
    };
    let questions = row.job.questions();
    let has_conflicts = questions
        .iter()
        .any(|question| matches!(question.ask, Ask::Conflict(_)));
    let has_problems = !questions.is_empty() || row.has_problems();
    let opened = if has_conflicts {
        conflict::show(operations, id, window, cx)
    } else if has_problems {
        problems::show(operations, id, window, cx)
    } else {
        // Answered in another window a moment ago.
        return;
    };
    status::question_opened(id, opened, by_itself, window, cx);
}
