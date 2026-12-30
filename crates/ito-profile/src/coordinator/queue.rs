//! A scan keeps just the next eight places, including any urgent reader
//! on a later page. No snapshots or permits survive admission.

#[cfg(test)]
mod tests;

use super::{ProfileError, Shared, Task, TaskId};
use ito_domain::ControlVersion;
use ito_engine::drive::queue::{Cooldown, QueuePosition, YieldOrder};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SlotPressure {
    pub(super) task: TaskId,
    intent: ControlVersion,
    position: QueuePosition,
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
            && (!self.needs_reader() || shared.demand.reader_pending(task, shared.demand.now())))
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
        }
    }
}

struct Turn {
    intent: ControlVersion,
    arrived: Instant,
    returned: Duration,
    cooldown: Cooldown,
}

impl Turn {
    fn new(intent: ControlVersion) -> Self {
        Self {
            intent,
            arrived: Instant::now(),
            returned: Duration::ZERO,
            cooldown: Cooldown::None,
        }
    }
}

/// The coordinator owns one position per queued intent. A running download
/// keeps only its previous delay. A command, release or shutdown forgets it.
#[derive(Default)]
pub(super) struct SessionQueue(BTreeMap<u64, Turn>);

impl SessionQueue {
    pub(super) fn forget(&mut self, task: TaskId) {
        self.0.remove(&task.get());
    }

    fn turn(&mut self, task: &Task) -> &mut Turn {
        let intent = task.control_version();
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

    // Only a joined worker can put its successor at the tail. A control
    // committed between handoff and join cancels the delay.
    pub(super) fn yielded(
        &mut self,
        task: &Task,
        intent: ControlVersion,
        order: YieldOrder,
        advanced: bool,
        now: Duration,
    ) {
        if task.control_version() != intent || advanced {
            self.forget(task.execution().task);
        }
        if task.control_version() == intent && order == YieldOrder::Stalled {
            let turn = self.turn(task);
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
        now: Duration,
    ) {
        let turn = self.turn(task);
        let cooling = turn.cooldown.active(now.saturating_sub(turn.returned));
        let waiter = SlotPressure {
            task: task.execution().task,
            intent: turn.intent,
            position: priority.unwrap_or_else(|| QueuePosition::new(playback, cooling)),
        };
        scan.insert(turn.arrived, waiter);
    }
}

/// Temporary coordinator ranking. A replacement scan or shutdown drops every
/// key. No more than one waiter per potential session slot can affect a scan.
#[derive(Default)]
pub(super) struct Scan {
    returned: Vec<SlotPressure>,
    places: Vec<(Instant, SlotPressure)>,
}

impl Scan {
    // At most eight joins. A delayed restart cannot consume a place won
    // specifically by playback. An expired or edited request no longer
    // matches, and assignment checks the live demand one last time.
    pub(super) fn returned(&mut self, reader: SlotPressure) {
        self.returned.push(reader);
    }

    fn insert(&mut self, arrival: Instant, waiter: SlotPressure) {
        let limit = usize::from(crate::SESSIONS.get());
        let key = |entry: SlotPressure, at: Instant| {
            (
                !self.returned.contains(&entry),
                entry.position,
                at,
                entry.task.get(),
            )
        };
        let index = self
            .places
            .partition_point(|(other, place)| key(*place, *other) < key(waiter, arrival));
        if index < limit {
            if self.places.len() == limit {
                self.places.pop();
            }
            self.places.insert(index, (arrival, waiter));
        }
    }

    pub(super) fn waiting(self) -> impl Iterator<Item = SlotPressure> {
        self.places.into_iter().map(|(_, waiter)| waiter)
    }
}
