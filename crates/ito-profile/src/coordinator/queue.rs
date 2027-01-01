//! A scan keeps just the next eight places, including any urgent reader
//! on a later page. No snapshots or permits survive admission.

mod scan;
pub(super) use scan::Scan;

#[cfg(test)]
mod tests;

use super::{ProfileError, Shared, Task, TaskId};
use ito_domain::ControlVersion;
use ito_engine::drive::queue::{Cooldown, QueuePosition, YieldOrder};
use ito_ports::delivery::QueueRank;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SlotPressure {
    pub(super) task: TaskId,
    intent: ControlVersion,
    position: QueuePosition,
    rank: Option<QueueRank>,
    deferred: bool,
}

impl SlotPressure {
    pub(super) fn allows(self, order: YieldOrder) -> bool {
        self.position.can_displace(order)
    }

    pub(crate) fn current(self, shared: &Shared) -> Result<bool, ProfileError> {
        let Some(snapshot) = super::observed(shared.delivery_snapshot(self.task))? else {
            return Ok(false);
        };
        let task = &snapshot.task;
        Ok(!snapshot.recovery_required
            && !task.is_released()
            && !task.is_frozen()
            && self.same_intent(task)
            && self.same_order(shared)?
            && (!self.needs_reader() || shared.demand.reader_pending(task, shared.demand.now())))
    }

    pub(super) fn same_order(self, shared: &Shared) -> Result<bool, ProfileError> {
        let Some(rank) = self.rank else {
            return Ok(true);
        };
        let current = super::observed(
            shared
                .store
                .queue_rank(shared.store.history(), self.task)
                .map_err(Into::into),
        )?;
        Ok(current == Some(rank))
    }

    pub(super) fn same_intent(self, task: &Task) -> bool {
        self.task == task.execution().task && self.intent == task.control_version()
    }

    pub(super) fn needs_reader(self) -> bool {
        self.position == QueuePosition::Playback
    }

    #[cfg(test)]
    pub(super) fn test_request(
        task: TaskId,
        intent: ControlVersion,
        position: QueuePosition,
    ) -> Self {
        Self {
            task,
            intent,
            position,
            rank: None,
            deferred: false,
        }
    }
}

struct Turn {
    intent: ControlVersion,
    arrived: Instant,
    returned: Duration,
    cooldown: Cooldown,
    deferred: bool,
}

impl Turn {
    fn new(intent: ControlVersion) -> Self {
        Self {
            intent,
            arrived: Instant::now(),
            returned: Duration::ZERO,
            cooldown: Cooldown::None,
            deferred: false,
        }
    }
}

/// The coordinator owns one position per queued intent. A running download
/// keeps only its previous delay. A new run intent or release forgets it.
#[derive(Default)]
pub(super) struct SessionQueue(BTreeMap<u64, Turn>);

impl SessionQueue {
    pub(super) fn forget(&mut self, task: TaskId) {
        self.0.remove(&task.get());
    }

    // A setting changes the receipt version, but cannot promote a stalled
    // download or bypass a failed probe's delay. Check before ranking.
    pub(super) fn carry_settings(
        &mut self,
        shared: &Shared,
        task: &Task,
        retry: Option<&mut ControlVersion>,
    ) -> Result<(), ProfileError> {
        let waiting = self.0.get_mut(&task.execution().task.get());
        for previous in [waiting.map(|turn| &mut turn.intent), retry]
            .into_iter()
            .flatten()
        {
            if *previous != task.control_version()
                && shared
                    .store
                    .setting_edits(shared.store.history(), task, *previous)?
            {
                *previous = task.control_version();
            }
        }
        Ok(())
    }

    fn turn(&mut self, task: &Task, intent: ControlVersion) -> &mut Turn {
        let turn = self
            .0
            .entry(task.execution().task.get())
            .or_insert_with(|| Turn::new(intent));
        if turn.intent != intent {
            *turn = Turn::new(intent);
        }
        turn
    }

    // A failed probe must not keep taking a place on the bounded list
    // every time its retry becomes due.
    pub(super) fn defer(&mut self, task: TaskId) {
        if let Some(turn) = self.0.get_mut(&task.get()) {
            turn.deferred = true;
            turn.arrived = Instant::now();
        }
    }

    pub(super) fn admitted(&mut self, task: TaskId) {
        if self
            .0
            .get(&task.get())
            .is_some_and(|turn| turn.cooldown == Cooldown::None)
        {
            self.forget(task);
        }
    }

    // Save the yielding intent. Admission checks intervening settings
    // against it, even for an edit accepted just before join.
    pub(super) fn yielded(
        &mut self,
        task: &Task,
        intent: ControlVersion,
        order: YieldOrder,
        advanced: bool,
        now: Duration,
    ) {
        if advanced {
            self.forget(task.execution().task);
        }
        if order == YieldOrder::Stalled {
            let turn = self.turn(task, intent);
            turn.deferred = true;
            turn.arrived = Instant::now();
            turn.returned = now;
            turn.cooldown = turn.cooldown.next();
        }
    }

    pub(super) fn offer(
        &mut self,
        scan: &mut Scan,
        task: &Task,
        priority: Option<QueuePosition>,
        playback: bool,
        rank: Option<QueueRank>,
        now: Duration,
    ) {
        let turn = self.turn(task, task.control_version());
        let cooling = turn.cooldown.active(now.saturating_sub(turn.returned));
        let position = priority.unwrap_or_else(|| QueuePosition::new(playback, cooling));
        let waiter = SlotPressure {
            task: task.execution().task,
            intent: turn.intent,
            position,
            rank: rank.filter(|_| position == QueuePosition::Waiting),
            deferred: position == QueuePosition::Waiting && turn.deferred,
        };
        scan.insert(turn.arrived, waiter);
    }
}
