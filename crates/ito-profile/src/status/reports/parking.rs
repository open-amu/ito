//! Only a settled writer can yield its slot. Its successor must still
//! pass the file audit, even after a busy read of the same intent.

use super::{Completion, Task, TaskBlocker};
use ito_domain::{Creation, Desired, SelectionStatus};

pub(super) fn idle(
    task: &Task,
    blocker: Option<TaskBlocker>,
    completion: Option<Completion>,
) -> bool {
    if !matches!(task.creation(), Creation::Bound(..))
        || task.is_frozen()
        || matches!(task.selection(), Some(SelectionStatus::Pending(_)))
    {
        return false;
    }
    if task.rechecking() {
        // An active scan also holds its writer paused.
        return blocker == Some(TaskBlocker::MetainfoUnconfirmed)
            && task.desired() != Desired::Removed
            && task.confirmed_selection().is_some()
            && task.writers().all_paused();
    }
    // A refused choice or a writer held on a failed file audit cannot
    // transfer. Retirement still needs the original writer's proof.
    let blocked = task.latest_selection().is_some() && blocker == Some(TaskBlocker::Files);
    match task.desired() {
        Desired::Run => blocked || completion.is_some_and(Completion::wanted_complete),
        Desired::Paused => task.writers().all_paused(),
        Desired::Removed => false,
    }
}

pub(super) fn blocker(
    task: &Task,
    previous: Option<TaskBlocker>,
    current: Option<TaskBlocker>,
) -> Option<TaskBlocker> {
    if task.inherited_selection()
        && previous == Some(TaskBlocker::Files)
        && current == Some(TaskBlocker::Retry)
    {
        return previous;
    }
    current
}
