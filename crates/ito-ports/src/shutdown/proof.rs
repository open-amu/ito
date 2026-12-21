//! A driver's statement alone cannot certify shutdown. Keep the original
//! exclusive group guard borrowed until the watermark commit returns.

use super::StoppedWriter;
use crate::{
    files::{DrainLease, FileRoot, Manifest},
    store::StoreFailure,
};
use alloc::sync::Arc;
use ito_domain::{CheckpointSerial, Revision};

/// The final revision and serial must also match the writer transaction.
///
/// ```
/// use ito_ports::shutdown::{ShutdownProof, StoppedWriter};
/// fn inspect(proof: &ShutdownProof<'_>) -> StoppedWriter { proof.stopped() }
/// ```
/// ```compile_fail
/// use ito_ports::shutdown::{ShutdownProof, StoppedWriter};
/// fn inspect(proof: &ShutdownProof<'_>) -> StoppedWriter { proof.stopped() }
/// fn replace(proof: &mut ShutdownProof<'_>, other: StoppedWriter) { proof.stopped = other; }
/// ```
pub struct ShutdownProof<'a> {
    stopped: StoppedWriter,
    revision: Revision,
    serial: Option<CheckpointSerial>,
    group: &'a Arc<Manifest>,
}

impl<'a> ShutdownProof<'a> {
    /// Bind closure to the exclusive physical group. A writer with a
    /// confirmed selection must supply its latest flushed serial.
    pub fn new<F: FileRoot>(
        stopped: StoppedWriter,
        revision: Revision,
        serial: Option<CheckpointSerial>,
        lease: &'a DrainLease<F>,
    ) -> Result<Self, StoreFailure> {
        let (profile, group) = lease.verified();
        if profile != stopped.history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(Self {
            stopped,
            revision,
            serial,
            group,
        })
    }

    /// Statement from the original session.
    pub fn stopped(&self) -> StoppedWriter {
        self.stopped
    }
    /// Task revision at the fence.
    pub fn revision(&self) -> Revision {
        self.revision
    }
    /// Latest sealed serial, absent before the first selection.
    pub fn serial(&self) -> Option<CheckpointSerial> {
        self.serial
    }
    /// Ordered file identities under the guard.
    pub fn group(&self) -> &Arc<Manifest> {
        self.group
    }
}
