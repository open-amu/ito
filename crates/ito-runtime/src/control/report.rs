//! Only a bounded complete observation may enter the writer queue.
//! Spare capacity from the driver grants no additional budget.

use ito_ports::{
    control::{Action, ActionKind, Outcome, Report},
    files::MAX_SLOTS,
};

use super::{Scheduler, WorkerError};

pub(super) fn bounded(
    scheduler: &Scheduler,
    expected: Option<Action>,
    mut report: Report,
) -> Result<Report, WorkerError> {
    let action = expected.unwrap_or(report.action);
    match &mut report.outcome {
        Outcome::Stopping { children, .. } => {
            let limit = scheduler.stop_child_limit();
            if !fit(children, limit) {
                return Err(WorkerError::StopReportTooLarge {
                    action: Box::new(action),
                    actual: children.len(),
                    limit,
                });
            }
        }
        Outcome::Selected { enabled } => {
            let limit = match expected.map(|issued| issued.kind) {
                None | Some(ActionKind::Select(_)) => MAX_SLOTS,
                Some(ActionKind::Pause | ActionKind::Resume | ActionKind::Stop) => {
                    scheduler.unexpected_slot_limit().min(MAX_SLOTS)
                }
            };
            if !fit(enabled, limit) {
                return Err(WorkerError::SelectionReportTooLarge {
                    action: Box::new(action),
                    actual: enabled.len(),
                    limit,
                });
            }
        }
        Outcome::Applied | Outcome::NotApplied | Outcome::PauseRequired | Outcome::Unknown => {}
    }
    Ok(report)
}

pub(super) fn fit<T>(values: &mut Vec<T>, limit: usize) -> bool {
    if values.len() > limit {
        return false;
    }
    if values.capacity() > limit {
        *values = std::mem::take(values).into_boxed_slice().into_vec();
    }
    true
}
