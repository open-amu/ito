//! Transfer exactly one bounded work page. Physical coverage is private
//! to the disk. Only the native piece picker can report hash acceptance.

mod selection;

use super::{DriverError, Libtorrent, Result};
use crate::disk::ManagedDisk;
use ito_domain::{
    Binding, Creation, Desired, FileManifest, Selection, SelectionKey, SelectionStatus, Task,
};
use ito_lt_sys::{DiskRequest, Ingest, Priorities, TorrentLayout, TorrentSession};
use ito_ports::files::ManagedWrite;

/// Progress of a whole piece supplied by the trusted host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceState {
    /// No work outstanding. Query possession separately.
    Idle,
    /// Keep pumping. Do not supply another piece yet.
    Pending,
    /// Hash verification failed. The failed piece can be replaced.
    Rejected,
}

/// Read-only backend observations. Neither the layout nor a successful
/// hash is a client read lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// Immutable mapping. File IDs are one-based native slots, excluding padding.
    pub manifest: FileManifest,
    /// Initial verification complete and no unresolved alert gap.
    pub checked: bool,
    /// Alert loss count for this instance.
    pub loss_epoch: u64,
    /// Network payload bytes, excluding local submissions.
    pub network_bytes: u64,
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
        }
    }

    pub(super) fn retire(mut self) -> Result<usize> {
        let joined = self.native.close().map_err(DriverError::from);
        let closed = self.disk.close().map_err(DriverError::Storage);
        joined.and(closed).map(|_| self.lifetimes)
    }

    pub(super) fn pause(&mut self, paused: bool) -> Result<()> {
        Ok(self.native.pause(paused)?)
    }

    pub(super) fn selected(&self, key: SelectionKey, snapshot: &TorrentLayout) -> bool {
        self.installed.as_ref().is_some_and(|s| s.key() == key) && self.matches(snapshot)
    }

    pub(super) fn pump(&mut self) -> Result<TorrentLayout> {
        let width = self.layout.piece_length();
        let total = self.layout.total_bytes();
        let disk = &mut self.disk;
        for _ in 0..64 {
            let operation = self.native.service(|request| match request {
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
            result.map_err(DriverError::Storage)?;
        }
        Ok(self.native.inspect()?)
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
    /// on a later host step while verification is pending.
    pub fn pump(&self, binding: Binding) -> Result<Observation> {
        self.call(move |owner| {
            let live = owner.lifetime.access(binding)?;
            let snapshot = live.pump()?;
            Ok(Observation {
                manifest: live.layout.clone(),
                checked: snapshot.checked,
                loss_epoch: snapshot.loss_epoch,
                network_bytes: snapshot.payload_bytes,
                idle: snapshot.idle,
                paused: snapshot.paused,
                piece: match snapshot.ingest {
                    Ingest::Idle => PieceState::Idle,
                    Ingest::Pending => PieceState::Pending,
                    Ingest::Rejected => PieceState::Rejected,
                },
            })
        })?
    }

    /// Submit one exact logical piece (up to 4 MiB) for local verification.
    /// The trusted host supplies its latest committed projection, serialized
    /// with intent changes. Never infer authority from backend readback alone.
    pub fn submit_piece(&self, task: &Task, index: u32, data: Vec<u8>) -> Result<()> {
        let (Creation::Bound(number, id), Some(SelectionStatus::Confirmed(key))) =
            (task.creation(), task.selection())
        else {
            return Err(DriverError::Unauthorized);
        };
        let binding = Binding {
            attempt: ito_domain::CreateAttempt {
                execution: task.execution(),
                number,
            },
            id,
        };
        if task.is_frozen()
            || task.desired() != Desired::Run
            || task.writers().binding_paused(binding) != Some(false)
        {
            return Err(DriverError::Unauthorized);
        }
        if !(1..=4 << 20).contains(&data.len()) {
            return Err(DriverError::Invalid);
        }
        self.call(move |owner| {
            if owner.control.blocks_payload() {
                return Err(DriverError::Pending);
            }
            let live = owner.lifetime.access(binding)?;
            if live.installed.as_ref().map(|selection| selection.key()) != Some(key) {
                return Err(DriverError::Unauthorized);
            }
            let snapshot = live.pump()?;
            if !live.matches(&snapshot) || !snapshot.idle || snapshot.paused {
                return Err(DriverError::Pending);
            }
            Ok(live.native.submit_piece(index, &data)?)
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
