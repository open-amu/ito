//! A bounded owner turn yields a coherent observation. Neither the layout
//! nor a successful digest grants access to a playback window.

use super::{Binding, FileManifest, Libtorrent, ManagedWrite, PieceState, Result};

/// Read-only backend observations. Neither the layout nor a successful
/// hash is a client read lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// Immutable mapping. File IDs are one-based native slots, excluding padding.
    pub manifest: FileManifest,
    /// Initial verification complete and no unresolved alert gap.
    pub checked: bool,
    /// A read invalidated possession. Pause and recheck the selection.
    /// Use [Libtorrent::have] or [ito_ports::checkpoint::CheckpointDriver::capture]
    /// to exclude suspect pieces from completion and checkpoints.
    pub needs_recheck: bool,
    /// Alert loss count for this instance.
    pub loss_epoch: u64,
    /// Network payload bytes, excluding local submissions.
    pub network_bytes: u64,
    /// The peer is permitted to send selected payload bytes.
    pub transferring: bool,
    /// Latest shared service health, only while this writer holds a permit.
    pub dht: Option<crate::DhtStatus>,
    /// Disk and control work settled.
    pub idle: bool,
    /// Paused with all earlier disk operations fenced.
    pub paused: bool,
    /// State of the latest piece submission.
    pub piece: PieceState,
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Service at most 64 requests including initial flushes. Poll again
    /// on a later host step while verification is pending. [crate::DriverError::Pending]
    /// can mean discovery lacks a complete layout or an issued pause
    /// or recheck still needs its original disk request to finish.
    pub fn pump(&self, binding: Binding) -> Result<Observation> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            let snapshot = live.pump()?;
            // A queued exchange still owns both groups. Report its
            // obstacle without declaring the control settled or failed.
            if owner.control.waiting_for_space() {
                return Err(super::DriverError::Storage(
                    ito_ports::store::StoreFailure::OutputFull,
                ));
            }
            Ok(Observation {
                manifest: live.layout.clone(),
                checked: snapshot.checked,
                needs_recheck: snapshot.needs_recheck,
                loss_epoch: snapshot.loss_epoch,
                network_bytes: snapshot.payload_bytes,
                transferring: snapshot.transferring,
                dht: live.discovery.health(),
                idle: owner.control.settled()? && snapshot.idle,
                paused: snapshot.paused,
                piece: PieceState::observed(snapshot.ingest),
            })
        })?
    }

    /// Check for a failed disk ticket on this binding. Only an interrupted
    /// worker audits its original pins. A storage error means keep the
    /// binding and retry the audit later. False means no such interruption.
    /// True permits scheduling retirement, never another write or a seal.
    pub fn interrupted_transfer(&self, binding: Binding) -> Result<bool> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            if !live.lost_access() {
                return Ok(false);
            }
            live.disk
                .check_pins()
                .map_err(super::DriverError::Storage)?;
            Ok(true)
        })?
    }

    /// Query native possession after verification. Never authorizes a read.
    pub fn have(&self, binding: Binding, index: u32) -> Result<bool> {
        self.call(move |owner| Ok(owner.lifetime.access(binding)?.native.have(index)?))?
    }

    /// Schedule one diagnostic sample. Pump after at most 64 posts.
    pub fn post_stats(&self, binding: Binding) -> Result<()> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            live.native.post_stats()?;
            live.progress.notify();
            Ok(())
        })?
    }
}
