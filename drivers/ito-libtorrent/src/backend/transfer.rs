//! Transfer exactly one bounded work page. Physical coverage is private
//! to the disk. Only the native piece picker can report hash acceptance.

mod checkpoint;
mod gate;
mod ingest;
mod network;
mod observation;
mod playback;
mod retirement;
mod selection;
mod sharing;
mod statistics;
pub use ingest::PieceState;
pub use observation::Observation;
pub(super) use retirement::{Retirement, Sealed};
pub(super) use selection::{Change, Step};
pub use statistics::{OwnerTurns, TransferSnapshot};

use super::{DriverError, Libtorrent, Result, failure};
use crate::disk::ManagedDisk;
use ito_domain::{Binding, FileManifest, Selection, SelectionKey};
use ito_lt_sys::{DiskRequest, Priorities, TorrentLayout, TorrentSession};
use ito_ports::files::ManagedWrite;

pub(super) struct Live<W: ManagedWrite> {
    native: TorrentSession,
    turns: Option<Box<statistics::Accumulator>>,
    disk: ManagedDisk<W>,
    layout: FileManifest,
    installed: Option<Selection>,
    reads: playback::Requests,
    sharing: sharing::Grant,
    route: network::Route,
    cooldown: network::Cooldown,
    ingress: network::Ingress,
    proxy: Option<ito_ports::network::ProxyEndpoint>,
    discovery: network::Discovery,
    restart: checkpoint::Restart,
    lifetimes: usize,
}

impl<W: ManagedWrite> Live<W> {
    pub(super) fn new(native: TorrentSession, disk: ManagedDisk<W>, layout: FileManifest) -> Self {
        Self {
            native,
            turns: None,
            lifetimes: disk.base_count(),
            disk,
            layout,
            installed: None,
            reads: playback::Requests::default(),
            sharing: sharing::Grant::default(),
            route: network::Route::default(),
            cooldown: network::Cooldown::default(),
            ingress: network::Ingress::default(),
            proxy: None,
            discovery: network::Discovery::default(),
            restart: checkpoint::Restart::Fresh,
        }
    }

    pub(super) fn has_selection(&self) -> bool {
        self.installed.is_some()
    }

    pub(super) fn pause(&mut self, paused: bool) -> Result<()> {
        if paused {
            // An unconfirmed gateway deletion bars another route. The
            // local pause still needs every native and discovery fence.
            self.withdraw_local()?;
            self.revoke_sharing()?;
        }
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
        self.advance_listener()?;
        let started = self.turns.as_ref().map(|_| std::time::Instant::now());
        let mut batch = 0;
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
            batch += 1;
        }
        let snapshot = self.observe()?;
        if snapshot.transferring
            && !snapshot.paused
            && !snapshot.needs_recheck
            && self.matches(&snapshot)
        {
            self.discover()?;
        }
        if let (Some(turns), Some(started)) = (&mut self.turns, started) {
            turns.observe(started, std::time::Instant::now(), batch);
        }
        Ok((snapshot, batch > 0))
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
