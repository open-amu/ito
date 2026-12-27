//! The largest file group and source batch must fit alongside one full
//! envelope without consuming the stop reserve.

use super::Scheduler;
use ito_ports::{sources::MAX_METAINFO_BYTES, store::StoreFailure};
use std::sync::atomic::Ordering;

/// Held by a live admission or read through handoff. Dropping on cancellation,
/// refusal or success returns the bytes to the same profile immediately.
pub(crate) struct MetainfoReservation<'a> {
    scheduler: &'a Scheduler,
    bytes: usize,
}

impl Scheduler {
    pub(crate) fn metainfo(&self, bytes: usize) -> Result<MetainfoReservation<'_>, StoreFailure> {
        if bytes > MAX_METAINFO_BYTES {
            return Err(StoreFailure::OutOfRange);
        }
        self.0
            .metainfo
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|&total| total <= MAX_METAINFO_BYTES)
            })
            .map_err(|_| StoreFailure::Busy)?;
        Ok(MetainfoReservation {
            scheduler: self,
            bytes,
        })
    }
}

impl Drop for MetainfoReservation<'_> {
    fn drop(&mut self) {
        self.scheduler
            .0
            .metainfo
            .fetch_sub(self.bytes, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_envelope_blocks_only_other_envelopes_and_releases_on_drop() {
        let scheduler = Scheduler::default();
        let other = scheduler.clone();
        let initial = scheduler.usage().expect("open");
        assert!(matches!(
            scheduler.metainfo(MAX_METAINFO_BYTES + 1),
            Err(StoreFailure::OutOfRange)
        ));
        let partial = scheduler.metainfo(MAX_METAINFO_BYTES - 1).expect("reserve");
        let tail = other.metainfo(1).expect("last byte");
        assert!(matches!(other.metainfo(1), Err(StoreFailure::Busy)));
        assert_eq!(scheduler.usage(), Ok(initial));
        let _stop = scheduler.urgent(512 * 1024).expect("full stop reserve");
        drop(tail);
        drop(partial);
        assert!(other.metainfo(MAX_METAINFO_BYTES).is_ok());
    }
}
