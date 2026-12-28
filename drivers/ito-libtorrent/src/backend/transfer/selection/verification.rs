//! Submit each staged piece to the fresh paused picker exactly once.
//! Retained bytes have no authority until native verification.

use super::*;
use ito_lt_sys::TorrentLayout;

impl<W: ManagedWrite> Live<W> {
    pub(super) fn recheck(
        &mut self,
        previous: &mut Option<u32>,
        snapshot: &TorrentLayout,
    ) -> Result<Step> {
        if let Some(index) = previous.take() {
            self.verified_ingest(index, snapshot)?;
        }
        let Some(index) = self.disk.next_staged() else {
            return Ok(Step::Inspect);
        };
        let bytes = self.disk.read_staged(index).map_err(DriverError::Storage)?;
        self.native.recheck(index, &bytes)?;
        *previous = Some(index);
        Ok(Step::Continue)
    }
}
