//! A pass holds only the candidates that can win an admission.

use super::{Instant, SlotPressure};

/// Temporary coordinator ranking. A replacement scan or shutdown drops every
/// key. No more than one waiter per potential session slot can affect a scan.
#[derive(Default)]
pub(crate) struct Scan {
    order_changed: bool,
    returned: Vec<SlotPressure>,
    places: Vec<(Instant, SlotPressure)>,
}

impl Scan {
    // At most eight joins. A delayed restart cannot consume a place won
    // specifically by playback. An expired or edited request no longer
    // matches, and assignment checks the live demand one last time.
    pub(in crate::coordinator) fn returned(&mut self, reader: SlotPressure) {
        self.returned.push(reader);
    }

    pub(super) fn insert(&mut self, arrival: Instant, waiter: SlotPressure) {
        if let Some(rank) = waiter.rank {
            self.order_changed |= self
                .places
                .iter()
                .filter_map(|(_, entry)| entry.rank)
                .any(|other| other.latest != rank.latest);
        }
        let limit = usize::from(crate::SESSIONS.get());
        let key = |entry: SlotPressure, at: Instant| {
            (
                !self.returned.contains(&entry),
                entry.position,
                entry.deferred,
                entry
                    .rank
                    .filter(|_| !entry.deferred)
                    .map(|rank| rank.place),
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

    pub(in crate::coordinator) fn waiting(self) -> impl Iterator<Item = SlotPressure> {
        self.places
            .into_iter()
            .map(|(_, waiter)| waiter)
            .filter(move |entry| !self.order_changed || entry.rank.is_none())
    }
}
