//! Each write determines both the counters used to rebuild intent
//! and whether a suspended inventory has new facts to investigate.

use ito_domain::{Desired, Task};
use ito_ports::store::Write;
use rusqlite::{Connection, params};

use super::{number, one};
use crate::Result;

/// A write can begin a dispatch cycle, advance one counter, renew a
/// lookup or leave all three alone. Creation uses the initial row instead.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Change {
    Dispatch,
    Handoff,
    Verification,
    PauseObservation,
    PauseRequest,
    ResumeRequest,
    RenewInventory,
    PreserveCounters,
    OtherRequest,
    RecheckObservation,
}

impl Change {
    pub(crate) fn for_write(write: &Write) -> Self {
        match write {
            Write::Restart(..) | Write::Retire(_) => Self::Handoff,
            Write::Dispatch(_) => Self::Dispatch,
            Write::RestoreVerified => Self::Verification,
            Write::ObservedPause(..) => Self::PauseObservation,
            Write::Recheck(_) | Write::ConfigureSharing(..) => Self::OtherRequest,
            Write::FinishRecheck | Write::ReplaceMissing => Self::RecheckObservation,
            Write::Pause(_) => Self::PauseRequest,
            Write::Resume(_) => Self::ResumeRequest,
            // A timeout invalidates a lookup begun in flight. Removal alone
            // must preserve a suspension until new evidence is available.
            Write::Reconcile(_) | Write::Quarantine { .. } | Write::HistoricalWriter(..) => {
                Self::RenewInventory
            }
            Write::Checkpoint(_)
            | Write::InvalidateCompletion(_)
            | Write::Sharing(..)
            | Write::Select(..)
            | Write::SelectionConfirmed(..)
            | Write::SelectionRejected(..)
            | Write::Create(..)
            | Write::Remove(..)
            | Write::Bind(_)
            | Write::Reject(_)
            | Write::NotApplied(_)
            | Write::RestoreHold
            | Write::Release => Self::PreserveCounters,
        }
    }

    pub(super) fn persist(
        self,
        db: &Connection,
        previous: &Task,
        next: &Task,
        sequence: i64,
    ) -> Result<()> {
        let desired = match next.desired() {
            Desired::Run => "run",
            Desired::Paused => "paused",
            Desired::Removed => "removed",
        };
        let cancel_paused = self == Self::PauseRequest && previous.desired() == Desired::Paused;
        let check = match next.recheck() {
            ito_domain::Recheck::Idle => "idle",
            ito_domain::Recheck::Retiring => "retiring",
            ito_domain::Recheck::Queued => "queued",
            ito_domain::Recheck::Scanning => "scanning",
        };
        one(db.execute(
            "UPDATE tasks SET desired=?1, control_version=?2, revision=?3, updated_seq=?4, frozen_after_restore=?8,
                 verified_cycles=CASE WHEN ?9 THEN 0 ELSE verified_cycles+?10 END,
                 pause_changes=CASE WHEN ?15 THEN 0 ELSE pause_changes+?11 END, released=?12,
                 pause_requests=CASE WHEN ?9 THEN 0 ELSE pause_requests+?13 END,
                 resume_requests=CASE WHEN ?9 THEN 0 ELSE resume_requests+?14 END,
                 recheck=?16,other_commands=CASE WHEN ?9 THEN 0 ELSE other_commands+?17 END,
                 check_changes=CASE WHEN ?9 THEN 0 ELSE check_changes+?18 END
             WHERE task_id=?5 AND control_version=?6 AND revision=?7",
            params![
                desired,
                number(next.control_version().get())?,
                number(next.revision().get())?,
                sequence,
                number(next.execution().task.get())?,
                number(previous.control_version().get())?,
                number(previous.revision().get())?,
                next.frozen_after_restore(),
                matches!(self,Self::Dispatch|Self::Handoff),
                self == Self::Verification,
                self == Self::PauseObservation,
                next.is_released(),
                self == Self::PauseRequest && !cancel_paused,
                self == Self::ResumeRequest, self == Self::Handoff, check,
                self==Self::OtherRequest || cancel_paused, self==Self::RecheckObservation
            ],
        )?)?;
        if previous.recheck_requested() && !next.recheck_requested() {
            super::required(db.execute(
                "UPDATE recheck_requests SET finished_seq=?1 WHERE task_id=?2 AND control_version=?3 AND finished_seq IS NULL",
                params![sequence,next.execution().task.get(),previous.control_version().get()],
            )?)?;
        }
        Ok(())
    }
}
