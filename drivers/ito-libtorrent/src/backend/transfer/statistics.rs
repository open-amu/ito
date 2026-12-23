//! A sample belongs to a single live binding. Readback does not pump,
//! change authorization or consume a pending native disk request.

use super::{Binding, Libtorrent, ManagedWrite, Result};
use ito_lt_sys::DiskStats;

impl<W: ManagedWrite> Libtorrent<W> {
    /// Enable cumulative disk counters on first use. Sampling work already in
    /// progress can omit its start. Observe before the first transfer for a
    /// complete interval. Closing the writer discards all diagnostics.
    pub fn disk_stats(&self, binding: Binding) -> Result<DiskStats> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            Ok(live.native.disk_stats()?)
        })?
    }
}
