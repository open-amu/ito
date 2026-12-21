//! Reject malformed pages as a unit. The loss epoch can precede the drop
//! notice by several pages and remains visible even on later empty polls.

use core::num::NonZeroU64;

use super::{NativeError, ffi};

/// One owned notice. No data borrows native storage or requires a callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeAlert {
    /// A session-wide sample. A later sample may supersede it.
    Stats {
        /// Delivery order within this session, starting at one.
        sequence: NonZeroU64,
        /// Cumulative libtorrent `net.recv_payload_bytes`.
        payload_bytes: u64,
    },
    /// Upstream discarded alerts. Reconcile before relying on further observations.
    Dropped {
        /// Position of the notice, which can follow the first incomplete page.
        sequence: NonZeroU64,
    },
}

impl NativeAlert {
    /// Ordering within one session only. Consecutive numbers do not prove completeness.
    pub fn sequence(&self) -> u64 {
        match self {
            Self::Stats { sequence, .. } | Self::Dropped { sequence } => sequence.get(),
        }
    }
}

/// At most 64 copied alerts. The caller may retain the page after polling
/// again or closing the session. Dropping it only frees Rust storage.
///
/// ```
/// use ito_lt_sys::AlertPage;
/// fn inspect(page: &mut AlertPage) {
///     let _ = page.loss_epoch();
/// }
/// ```
/// ```compile_fail
/// use ito_lt_sys::AlertPage;
/// fn inspect(page: &mut AlertPage) {
///     let _ = page.loss_epoch();
///     page.loss_epoch = 0;
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertPage {
    alerts: Vec<NativeAlert>,
    loss_epoch: u64,
    more: bool,
}

impl AlertPage {
    /// Ordered observations from one pull. An empty slice means none were ready.
    pub fn alerts(&self) -> &[NativeAlert] {
        &self.alerts
    }

    /// Sticky count of upstream loss reports. On any nonzero value, reconcile
    /// independently, drain the remaining copied pages and close the session.
    pub fn loss_epoch(&self) -> u64 {
        self.loss_epoch
    }

    /// More copied alerts can be polled immediately. A false value leaves
    /// outstanding requests intact and says nothing about future arrivals.
    pub fn more(&self) -> bool {
        self.more
    }
}

#[derive(Default)]
pub(super) struct AlertStream {
    last_sequence: u64,
    notices_seen: u64,
    continuation_epoch: Option<u64>,
}

impl AlertStream {
    pub(super) fn decode(
        &mut self,
        batch: ffi::Batch,
        output: &[ffi::Alert],
    ) -> Result<AlertPage, NativeError> {
        let count = usize::try_from(batch.count).map_err(|_| NativeError::Protocol)?;
        let records = output.get(..count).ok_or(NativeError::Protocol)?;
        if batch.loss_epoch < self.notices_seen || batch.more > 1 || (batch.more == 1 && count == 0)
        {
            return Err(NativeError::Protocol);
        }
        // A continuation consumes already copied items. The bridge cannot
        // observe more upstream loss until it has drained those items.
        if let Some(expected) = self.continuation_epoch
            && (count == 0 || batch.loss_epoch != expected)
        {
            return Err(NativeError::Protocol);
        }

        let mut last_sequence = self.last_sequence;
        let mut notices_seen = self.notices_seen;
        let mut alerts = Vec::with_capacity(count);
        for record in records {
            if record.reserved != 0 || last_sequence.checked_add(1) != Some(record.sequence) {
                return Err(NativeError::Protocol);
            }
            let sequence = NonZeroU64::new(record.sequence).ok_or(NativeError::Protocol)?;
            let alert = match record.kind {
                1 => NativeAlert::Stats {
                    sequence,
                    payload_bytes: record.payload_bytes,
                },
                2 if record.payload_bytes == 0 && notices_seen < batch.loss_epoch => {
                    notices_seen = notices_seen.checked_add(1).ok_or(NativeError::Protocol)?;
                    NativeAlert::Dropped { sequence }
                }
                _ => return Err(NativeError::Protocol),
            };
            alerts.push(alert);
            last_sequence = record.sequence;
        }

        // A loss report may follow its epoch but must be delivered before
        // the bridge claims the captured batch is exhausted.
        if batch.more == 0 && notices_seen != batch.loss_epoch {
            return Err(NativeError::Protocol);
        }

        self.last_sequence = last_sequence;
        self.notices_seen = notices_seen;
        self.continuation_epoch = (batch.more == 1).then_some(batch.loss_epoch);
        Ok(AlertPage {
            alerts,
            loss_epoch: batch.loss_epoch,
            more: batch.more == 1,
        })
    }
}

#[cfg(test)]
mod tests;
