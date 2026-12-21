//! Transfer exactly one bounded work page. Physical coverage is private
//! to the disk. Only the native piece picker can report hash acceptance.

mod checkpoint;
mod gate;
mod ingest;
mod playback;
mod selection;
pub use ingest::PieceState;
pub(super) use selection::{Change, Step};

use super::{DriverError, Libtorrent, Result, failure};
use crate::disk::ManagedDisk;
use ito_domain::{Binding, FileManifest, Selection, SelectionKey};
use ito_lt_sys::{DiskRequest, Priorities, TorrentLayout, TorrentSession};
use ito_ports::files::ManagedWrite;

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
    /// Disk and control work settled.
    pub idle: bool,
    /// Paused with all earlier disk operations fenced.
    pub paused: bool,
    /// State of the latest piece submission.
    pub piece: PieceState,
}

pub(super) struct Live<W: ManagedWrite> {
    native: TorrentSession,
    disk: ManagedDisk<W>,
    layout: FileManifest,
    installed: Option<Selection>,
    reads: playback::Requests,
    restart: checkpoint::Restart,
    lifetimes: usize,
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn new(native: TorrentSession, disk: ManagedDisk<W>, layout: FileManifest) -> Self {
        Self {
            native,
            lifetimes: disk.base_count(),
            disk,
            layout,
            installed: None,
            reads: playback::Requests::default(),
            restart: checkpoint::Restart::Fresh,
        }
    }

    pub(super) fn has_selection(&self) -> bool {
        self.installed.is_some()
    }

    pub(super) fn retire(mut self) -> Result<usize> {
        let joined = self.native.close().map_err(DriverError::from);
        let closed = self.disk.close().map_err(DriverError::Storage);
        joined.and(closed).map(|_| self.lifetimes)
    }

    pub(super) fn pause(&mut self, paused: bool) -> Result<()> {
        self.cancel_reads()?;
        let snapshot = self.pump()?;
        if !snapshot.checked || (!snapshot.idle && !snapshot.transferring) {
            return Err(DriverError::Pending);
        }
        self.native.pause(paused)?;
        if !paused {
            self.restart.retire();
        }
        Ok(())
    }

    pub(super) fn observed_pause(&mut self) -> Result<bool> {
        let snapshot = self.pump()?;
        if !snapshot.checked || (!snapshot.idle && !snapshot.transferring) {
            return Err(DriverError::Pending);
        }
        Ok(self.native.paused()?)
    }

    pub(super) fn selected(&self, key: SelectionKey, snapshot: &TorrentLayout) -> bool {
        self.installed.as_ref().is_some_and(|s| s.key() == key) && self.matches(snapshot)
    }

    pub(super) fn pump(&mut self) -> Result<TorrentLayout> {
        self.service_page().map(|(snapshot, _)| snapshot)
    }

    // Progress warrants another bounded turn after giving queued controls
    // a chance to run. Back off only if the native side produced no work.
    fn service_page(&mut self) -> Result<(TorrentLayout, bool)> {
        let mut progress = false;
        let width = self.layout.piece_length();
        let total = self.layout.total_bytes();
        let disk = &mut self.disk;
        for _ in 0..64 {
            let mut peer_read = false;
            let operation = self.native.service(|request| match request {
                DiskRequest::UploadRead { offset, bytes } => {
                    peer_read = true;
                    disk.read(offset, bytes)
                }
                DiskRequest::Read { offset, bytes } => disk.read(offset, bytes),
                DiskRequest::Write { offset, bytes } => disk.write(offset, bytes),
                DiskRequest::Clear { offset, length } => {
                    if !offset.is_multiple_of(width)
                        || total.checked_sub(offset).map(|n| n.min(width)) != Some(length.into())
                    {
                        return Err(ito_ports::store::StoreFailure::OutOfRange);
                    }
                    disk.clear(offset / width)
                }
                DiskRequest::Flush => disk.flush(),
            })?;
            let Some(result) = operation else { break };
            // Native completion has already rejected this block. Its own
            // worker revokes the grant and flags the piece for recheck.
            // A failed upload cannot turn a racing pause into an unknown.
            if !peer_read {
                result.map_err(DriverError::Storage)?;
            }
            progress = true;
        }
        Ok((self.observe()?, progress))
    }

    fn observe(&mut self) -> Result<TorrentLayout> {
        let snapshot = self.native.inspect()?;
        if !snapshot.checked {
            // A background pump can observe and then reconcile a gap
            // before the next playback poll. Never resurrect those reads.
            self.reads.invalidate();
        }
        Ok(snapshot)
    }

    fn matches(&self, snapshot: &TorrentLayout) -> bool {
        snapshot.checked
            && self.disk.has_payloads()
            && matches!(
                snapshot.priorities,
                Priorities::Confirmed | Priorities::Surveyed
            )
            && self.installed.as_ref().is_some_and(|selection| {
                selection.priorities(&self.layout).is_ok_and(|flags| {
                    flags
                        .into_iter()
                        .eq(snapshot.files.iter().map(|slot| slot.enabled))
                })
            })
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Service at most 64 requests including initial flushes. Poll again
    /// on a later host step while verification is pending. [DriverError::Pending]
    /// means discovery has not yet received a complete layout.
    pub fn pump(&self, binding: Binding) -> Result<Observation> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            let snapshot = live.pump()?;
            Ok(Observation {
                manifest: live.layout.clone(),
                checked: snapshot.checked,
                needs_recheck: snapshot.needs_recheck,
                loss_epoch: snapshot.loss_epoch,
                network_bytes: snapshot.payload_bytes,
                transferring: snapshot.transferring,
                idle: owner.control.settled()? && snapshot.idle,
                paused: snapshot.paused,
                piece: PieceState::observed(snapshot.ingest),
            })
        })?
    }

    /// Query native possession after verification. Never authorizes a read.
    pub fn have(&self, binding: Binding, index: u32) -> Result<bool> {
        self.call(move |owner| Ok(owner.lifetime.access(binding)?.native.have(index)?))?
    }

    /// Schedule one diagnostic sample. Pump after at most 64 posts.
    pub fn post_stats(&self, binding: Binding) -> Result<()> {
        self.call(move |owner| Ok(owner.lifetime.access(binding)?.native.post_stats()?))?
    }
}
