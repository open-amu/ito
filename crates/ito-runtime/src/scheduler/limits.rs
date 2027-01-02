//! Derive the ordinary ceiling from the total, never add a reserve to the budget.

use ito_ports::store::StoreFailure;

use super::{CONTROL_BYTES, Lane, MAX_CONTROL_BYTES, REQUEST_BYTES};

/// Maximum number and total payload bytes of outstanding messages.
/// The queue includes calls waiting for storage and replies awaiting handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct Capacity {
    /// Count of messages, including calls still in flight.
    pub messages: usize,
    /// Combined request and response bytes.
    pub bytes: usize,
}

/// Profile limits. Even at ordinary saturation one removal and one stop
/// must each fit the reserve. A single-thread driver never permits overlap.
///
/// ```
/// use ito_runtime::scheduler::Limits;
/// let limits = Limits::default();
/// ```
///
/// ```compile_fail
/// use ito_runtime::scheduler::Limits;
/// let limits = Limits::default();
/// let unlimited = Limits { per_instance: usize::MAX, ..limits };
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub(super) total: Capacity,
    pub(super) ordinary: Capacity,
    pub(super) bulk: Capacity,
    pub(super) per_instance: usize,
}

impl Limits {
    // Waiting for a slot cannot make a single oversized reservation fit.
    pub(super) fn check_bytes(self, lane: Lane, bytes: usize) -> Result<(), StoreFailure> {
        let ceiling = match lane {
            Lane::Ordinary => self.ordinary.bytes,
            Lane::Urgent => self.total.bytes,
        };
        if bytes > ceiling.max(self.bulk.bytes) {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(())
    }

    pub(super) fn large(self, bytes: usize) -> bool {
        self.bulk.messages != 0 && bytes > self.ordinary.bytes
    }

    // A single emergency reply must fit when all ordinary bytes are held.
    // Prepay for its worst case before authorizing a driver call.
    pub(super) fn control_bytes(self) -> usize {
        let reserve = self.total.bytes - self.ordinary.bytes;
        reserve.min(self.ordinary.bytes).min(MAX_CONTROL_BYTES)
    }

    /// Reserve a subset of the total for stops, evidence and recovery.
    /// The desktop defaults are ceilings. Hosts can lower all three limits.
    /// If concurrent calls are supported, reserve the last one per instance
    /// for stop or read-only investigation. Never exceed a serial driver's cap.
    pub fn new(
        total: Capacity,
        reserve: Capacity,
        per_instance: usize,
    ) -> Result<Self, StoreFailure> {
        let desktop = Self::default();
        let ordinary = Capacity {
            messages: total.messages.saturating_sub(reserve.messages),
            bytes: total.bytes.saturating_sub(reserve.bytes),
        };
        if !(1..=desktop.per_instance).contains(&per_instance)
            || total.messages > desktop.total.messages
            || total.bytes > desktop.total.bytes + desktop.bulk.bytes
            || reserve.messages == 0
            || reserve.bytes < CONTROL_BYTES.max(REQUEST_BYTES)
            || ordinary.messages == 0
            || ordinary.bytes < CONTROL_BYTES.max(REQUEST_BYTES)
        {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(Self {
            total,
            ordinary,
            bulk: Capacity::default(),
            per_instance,
        })
    }
}

impl Default for Limits {
    fn default() -> Self {
        // Keep the original byte ceiling for normal messages. Requests that
        // exceed it share space for one envelope including every path and
        // both snapshots. Eight rechecks can coexist with one new operation.
        let bytes = (5 << 20) + 3 * ito_ports::checkpoint::MAX_PIECES;
        let envelope = super::control::selection_dispatch_bytes(crate::files::ENVELOPE_TOKENS)
            .unwrap_or(usize::MAX);
        Self {
            bulk: Capacity {
                messages: usize::from(ito_domain::Session::MAX_DOWNLOADS.get()) + 1,
                bytes: envelope.min(usize::MAX - bytes - 1),
            },
            total: Capacity {
                messages: 1024,
                bytes,
            },
            ordinary: Capacity {
                messages: 1024 - 64,
                bytes: bytes - 512 * 1024,
            },
            per_instance: 32,
        }
    }
}
