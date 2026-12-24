//! No raw file offsets or job identities cross the observation boundary.

use super::{NativeError, Torrent, status};
use crate::DiskStats;

// SAFETY: DiskStats matches the fixed-width output in ito_lt.h. The
// implementation neither retains the pointer nor propagates exceptions.
unsafe extern "C" {
    fn ito_lt_torrent_disk_stats(session: u64, output: *mut DiskStats) -> u32;
}

impl Torrent {
    pub(crate) fn disk_stats(&mut self) -> Result<DiskStats, NativeError> {
        let mut output = DiskStats::default();
        // SAFETY: Exclusive, aligned, initialized storage lives across this call.
        status(unsafe { ito_lt_torrent_disk_stats(self.0.get(), &mut output) })?;
        if output.queued > output.queue_peak {
            return Err(NativeError::Protocol);
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_outputs_and_stale_generations_never_publish_counters() {
        assert_eq!(size_of::<DiskStats>(), 19 * size_of::<u64>());
        assert_eq!(core::mem::offset_of!(DiskStats, inspections), 136);
        assert_eq!(core::mem::offset_of!(DiskStats, collections), 144);
        let mut output = DiskStats {
            queued: 7,
            ..DiskStats::default()
        };
        let sentinel = output;
        // SAFETY: A null output is explicitly rejected before dereference.
        let null = unsafe { ito_lt_torrent_disk_stats(0, core::ptr::null_mut()) };
        assert_eq!(status(null), Err(NativeError::Invalid));
        // SAFETY: Exclusive aligned storage. Zero does not name a live slot.
        let stale = unsafe { ito_lt_torrent_disk_stats(0, &mut output) };
        assert_eq!(status(stale), Err(NativeError::Stale));
        assert_eq!(output, sentinel);
    }
}
