//! A task edit or grant change invalidates the entire read. No address,
//! secret, reply body or cadence key is included in these observations.

#[cfg(test)]
mod tests;

use crate::{
    Binding, ControlVersion, CreateAttempt, ProfileClient, ProfileError, StoreFailure, Task,
    TaskId, TrackerError, announce::tracker_sites,
};
use ito_domain::{Creation, SourcePrivacy};
use ito_ports::network::{NetworkSessionStore, TrackerSlot};
use ito_runtime::scheduler::TrackerTiming;
use std::{fmt, time::Duration};

/// One authenticated tracker in the task's current sources. Display only
/// on demand. A domain is untrusted text and grants no authority to send.
#[derive(Clone, Eq, PartialEq)]
pub struct TrackerStatus {
    /// Batch of origin and one-based ordinal, including non-tracker entries.
    pub slot: TrackerSlot,
    /// DNS name only. Empty for an address literal or single label.
    pub domain: String,
    /// Compare this version before editing a slot.
    pub control_version: ControlVersion,
    /// Last definite result in this writer lifetime. None until observed.
    pub last: Option<Result<(), TrackerError>>,
    /// Remaining interval or backoff. None when due, in flight or unscheduled.
    pub next: Option<Duration>,
}

impl fmt::Debug for TrackerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrackerStatus")
            .field("slot", &self.slot)
            .field("control_version", &self.control_version)
            .field("last", &self.last)
            .field("next", &self.next)
            .finish_non_exhaustive()
    }
}

impl ProfileClient {
    /// Authenticate tracker batches under the current grant. This may prompt
    /// for keys. It never sends an announcement or updates a deadline. A
    /// concurrent edit retries within the profile's wait budget. An expired
    /// grant or shutdown discards the whole page, even after a key lookup.
    pub fn trackers(&self, task: TaskId) -> Result<Vec<super::TrackerStatus>, ProfileError> {
        self.shared.call(|| {
            let shared = &self.shared;
            let before = self.task(task)?;
            let _workspace = shared.scheduler.admit_metainfo()?;
            let current = || -> Result<(), ProfileError> {
                let latest = self.task(task)?;
                if latest.execution() != before.execution()
                    || latest.creation() != before.creation()
                    || latest.control_version() != before.control_version()
                    || latest.is_released() != before.is_released()
                {
                    return Err(StoreFailure::Busy.into());
                }
                Ok(())
            };
            let sites = tracker_sites(shared, self.scope(), task, current)?;
            let writer = writer(self, &before)?;
            let mut rows = Vec::with_capacity(sites.slots.len());
            for (slot, site) in sites.slots {
                let timing = match writer {
                    Some((binding, privacy)) => {
                        let key = (privacy == SourcePrivacy::Public
                            && matches!(slot, TrackerSlot::Initial(_)))
                        .then_some(site.key);
                        shared
                            .scheduler
                            .tracker_timing(binding, slot, key, &shared.clock)?
                    }
                    None => TrackerTiming::default(),
                };
                rows.push(TrackerStatus {
                    slot,
                    domain: site.domain,
                    control_version: before.control_version(),
                    last: timing.last,
                    next: timing.next,
                });
            }
            current()?;
            Ok(rows)
        })
    }
}

fn writer(
    client: &ProfileClient,
    task: &Task,
) -> Result<Option<(Binding, SourcePrivacy)>, ProfileError> {
    let Creation::Bound(number, id) = task.creation() else {
        return Ok(None);
    };
    let binding = Binding {
        attempt: CreateAttempt {
            execution: task.execution(),
            number,
        },
        id,
    };
    let status = client
        .shared
        .store
        .network_status(client.scope().history(), binding)?;
    Ok(status
        .latest
        .map(|record| (binding, record.action.context.privacy)))
}
