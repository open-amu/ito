//! Pressure uses the post-recheck seal and subsequent picker results on
//! this worker. Never infer progress or ownership from the public report.

use super::*;
use ito_engine::drive::queue::{Stall, YieldOrder};

#[derive(Default)]
pub(super) struct Eligibility {
    stall: Stall,
    order: Option<YieldOrder>,
    sampled: bool,
}

impl Eligibility {
    pub(super) fn changed(
        &mut self,
        shared: &Shared,
        task: &Task,
        previous: ito_domain::ControlVersion,
    ) -> Result<(), ProfileError> {
        // The sample must be fresh even when the inactivity clock survives.
        self.order = None;
        self.sampled = false;
        let store = &shared.store;
        if store.setting_edits(store.history(), task, previous)? {
            self.stall.carry_settings(task, previous);
        }
        Ok(())
    }

    pub(super) fn sampled(&mut self) {
        self.sampled = true;
    }

    pub(super) fn advanced(&self) -> bool {
        self.stall.advanced()
    }

    // Keep an offer visible between samples, but only act on a withdrawal
    // immediately after another successful observation of this same picker.
    pub(super) fn publish(
        &mut self,
        worker: &SessionWorker<'_>,
        task: &Task,
        work: &[DriveAction],
        pending: bool,
    ) -> bool {
        let sampled = std::mem::take(&mut self.sampled);
        let order =
            if work.contains(&DriveAction::Control) || !worker.can_retire(task, work, pending) {
                None
            } else if worker.idle(task) {
                Some(YieldOrder::Idle)
            } else {
                self.download(worker, task, sampled)
            };
        worker.signal.publish(task, order);
        sampled && order.is_some()
    }

    fn download(
        &mut self,
        worker: &SessionWorker<'_>,
        task: &Task,
        sampled: bool,
    ) -> Option<YieldOrder> {
        if task.desired() != Desired::Run
            || task.rechecking()
            || task.checkpoint_serial().is_none()
            || task.writers().all_paused()
            || !matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))
            || task.completion() != Some(Completion::Incomplete)
            || worker.hold != Hold::default()
            || !matches!(worker.transfer, Transfer::Idle | Transfer::Active)
        {
            self.order = None;
            return None;
        }
        // Start before the network can deliver the first new piece. A
        // successor's inherited progress never starts this clock.
        let now = worker.shared.queue_time();
        self.stall.observe(
            task,
            task.progress()?.verified_bytes(),
            worker.received,
            now,
        );
        let flow = worker.flow.as_ref().filter(|flow| flow.current(task))?;
        let verified = flow.verified(task)?;
        if verified.bytes >= verified.wanted {
            return None;
        }
        if sampled {
            self.order = Some(
                self.stall
                    .observe(task, verified.bytes, worker.received, now),
            );
        }
        if !worker.shared.playback.idle(worker.task_id) {
            return None;
        }
        self.order
    }
}
