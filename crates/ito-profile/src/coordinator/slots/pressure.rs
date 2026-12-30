//! Never offer two writers the same place. A claim still occupies its
//! position during the final seal, exclusive drain and worker join.

use super::super::{SlotPressure, TaskId};
use super::Slots;
use ito_domain::ControlVersion;

impl Slots {
    pub(in crate::coordinator) fn withdraw(&self) {
        for slot in self.active.values() {
            slot.signal.withdraw();
        }
    }

    pub(in crate::coordinator) fn request_capacity(
        &self,
        waiting: impl IntoIterator<Item = SlotPressure>,
        idle: impl Fn(TaskId, ControlVersion) -> bool,
    ) {
        self.withdraw();
        let mut waiting = waiting
            .into_iter()
            .take(usize::from(crate::SESSIONS.get()))
            .collect::<Vec<_>>();
        // Match each claim to its own caller before spending spare exits.
        // Two workers may have started closing in the opposite order.
        let mut spare = 0;
        for claim in self
            .active
            .values()
            .filter_map(|slot| slot.signal.reserved())
        {
            if let Some(index) = waiting.iter().position(|request| *request == claim) {
                waiting.remove(index);
            } else {
                spare += 1;
            }
        }
        let mut offers = self
            .active
            .values()
            .filter_map(|slot| {
                let offer = slot.signal.offer()?;
                idle(slot.task_id, offer.intent).then_some((slot, offer))
            })
            .collect::<Vec<_>>();
        offers.sort_unstable_by_key(|(slot, offer)| (offer.order, slot.task_id.get()));
        for waiter in waiting.into_iter().skip(spare) {
            // A restart may need to wait even though playback can
            // interrupt a download. Consume only successful requests.
            if let Some(index) = offers
                .iter()
                .position(|(slot, offer)| slot.signal.request(*offer, waiter))
            {
                offers.remove(index);
            }
        }
    }
}
