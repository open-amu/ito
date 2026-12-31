//! A running task can retry a local suspension without changing durable
//! intent. Only the original worker can consume a space retry and drain.

use super::{Entry, Hold, Instant, Parked, Parking, PoisonError, Report, Task};
use ito_domain::Desired;

pub(super) fn held(report: &Report, task: &Task) -> bool {
    matches!(report,
        Report::Live(Hold::Space(control_version, _), _, observation)
        if *control_version == task.control_version() && observation.execution == task.execution().id
    )
}

impl Parking {
    // The caller holds this task's edit and just checked the grant.
    pub(crate) fn retry(&self, task: &Task) -> bool {
        if task.desired() != Desired::Run || task.is_frozen() {
            return false;
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(Entry::Intent {
            control_version,
            revision,
            report,
            damage,
            retry,
        }) = entries.get_mut(&task.execution().task.get())
        else {
            return false;
        };
        if *control_version != task.control_version() {
            return false;
        }
        if *report == Report::Waiting(Parked::Damaged) && *revision == task.revision() {
            // Only a completed retirement can have published this suspension.
            *damage = None;
            *report = Report::Waiting(Parked::Retry);
            self.recent().publish(task, report.clone(), Instant::now());
            return true;
        }
        if held(report, task) && !*retry {
            *retry = true;
            return true;
        }
        false
    }

    pub(crate) fn take_retry(&self, task: &Task) -> bool {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(Entry::Intent { report, retry, .. }) =
            entries.get_mut(&task.execution().task.get())
        else {
            return false;
        };
        if !*retry || !held(report, task) || task.is_frozen() {
            return false;
        }
        // A second resume before the next worker observation cannot also
        // release the next failure.
        *retry = false;
        *report = Report::Waiting(Parked::Retry);
        true
    }
}
