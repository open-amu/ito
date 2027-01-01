//! A running task can retry a local suspension without changing durable
//! intent. Only the original worker can consume a space retry and drain.

use super::{Entry, Hold, Instant, Parked, Parking, PoisonError, Report, Task};
use ito_domain::Desired;
use ito_ports::store::StoreFailure;
use ito_sqlite::SqliteStore;

pub(super) fn held(report: &Report, task: &Task) -> bool {
    matches!(report,
        Report::Live(Hold::Space(control_version, _), _, observation)
        if *control_version == task.control_version() && observation.execution == task.execution().id
    )
}

impl Parking {
    // A setting change never retries a suspended writer or clears the repair
    // window. Check the complete suffix of edits without holding the map.
    pub(crate) fn carry_settings(
        &self,
        store: &SqliteStore,
        task: &Task,
    ) -> Result<Report, StoreFailure> {
        let key = task.execution().task.get();
        let current = task.control_version();
        let previous = {
            let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(entry) = entries.get(&key) else {
                return Ok(Report::Idle);
            };
            let Entry::Intent {
                control_version,
                damage,
                report,
                ..
            } = entry
            else {
                return Ok(Report::LostWorker);
            };
            // Check and return the suspension under the same lock. A
            // late scan must never start a writer on a newer suspension.
            if *control_version == current {
                return Ok(report.clone());
            }
            if control_version.get() > current.get() {
                return Err(StoreFailure::StalePlan);
            }
            if damage.is_none() && !matches!(report, Report::Live(Hold::Space(..), ..)) {
                return Ok(Report::Idle);
            }
            *control_version
        };
        if !store.setting_edits(store.history(), task, previous)? {
            return Ok(Report::Idle);
        }
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(Entry::Intent {
            control_version,
            revision,
            report,
            ..
        }) = entries.get_mut(&key)
        else {
            return Err(StoreFailure::StalePlan);
        };
        if *control_version == current {
            return Ok(report.clone());
        }
        if *control_version != previous || revision.get() > task.revision().get() {
            // A competing observer can carry only a prefix of our edits.
            // Start over on its version before admitting a new writer.
            return Err(StoreFailure::StalePlan);
        }
        match report {
            Report::Live(Hold::Space(version, _), route, observed)
                if *version == previous && observed.execution == task.execution().id =>
            {
                *version = current;
                *route = super::RouteFact::Pending;
                observed.network = None;
                observed.sharing = false;
                observed.flow = None;
            }
            Report::Waiting(Parked::Damaged | Parked::Recheck { .. }) => {}
            // Preserve the repair window without promoting an old report.
            _ => *report = Report::Idle,
        }
        *control_version = current;
        *revision = task.revision();
        self.recent().publish(task, report.clone(), Instant::now());
        Ok(report.clone())
    }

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
