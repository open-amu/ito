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
mod tickets;
mod waiter;
pub use ingest::PieceState;
pub use observation::Observation;
pub(super) use retirement::{Retirement, Sealed};
pub(super) use selection::{Change, Step};
pub use statistics::{OwnerTurns, TransferSnapshot};
pub use waiter::TransferWaiter;

use super::{DriverError, Libtorrent, Result, failure, signal::Watch};
use crate::disk::ManagedDisk;
use ito_domain::{Binding, FileManifest, Selection, SelectionKey};
use ito_lt_sys::{Priorities, TorrentLayout, TorrentSession};
use ito_ports::files::ManagedWrite;
use std::rc::Rc;
use tickets::TicketPolicy;

pub(super) struct Live<W: ManagedWrite> {
    // Release the host before any potentially blocking native destructor.
    progress: waiter::Progress,
    native: TorrentSession,
    // Drains and host turns service the same outstanding native ticket.
    tickets: TicketPolicy,
    // Fields drop in order: a transfer dropped without retiring closes its
    // session first, which releases the watcher before Drop joins it.
    watch: Watch,
    turns: Option<Box<statistics::Accumulator>>,
    // The next pump or playback turn reports an earlier drain failure.
    deferred: Option<tickets::Deferred>,
    // Only the owner shares this snapshot. Reads can reuse its file vector
    // after native collection confirms the last inspection still applies.
    authority: Option<Rc<TorrentLayout>>,
    disk: ManagedDisk<W>,
    layout: FileManifest,
    installed: Option<Selection>,
    reads: playback::Requests,
    sharing: sharing::Grant,
    route: network::Route,
    // Native ranks survive transport withdrawal but not reselection.
    // Only the owner compares them with a new network installation.
    preference: Option<(SelectionKey, ito_ports::files::FilePreference)>,
    candidates: network::PublicCandidates,
    private_tracker: network::PrivateTracker,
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
            progress: waiter::Progress::default(),
            native,
            tickets: TicketPolicy::Ordinary,
            watch: Watch::Unstarted,
            turns: None,
            deferred: None,
            authority: None,
            lifetimes: disk.base_count(),
            disk,
            layout,
            installed: None,
            reads: playback::Requests::default(),
            sharing: sharing::Grant::default(),
            route: network::Route::default(),
            preference: None,
            candidates: network::PublicCandidates::default(),
            private_tracker: network::PrivateTracker::default(),
            cooldown: network::Cooldown::default(),
            ingress: network::Ingress::default(),
            proxy: None,
            discovery: network::Discovery::default(),
            restart: checkpoint::Restart::default(),
        }
    }

    pub(super) fn has_selection(&self) -> bool {
        self.installed.is_some()
    }

    pub(super) fn pause(&mut self, paused: bool) -> Result<()> {
        if self.lost_access() {
            return self.report_deferred();
        }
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
        self.tickets = if paused {
            TicketPolicy::Pause
        } else {
            TicketPolicy::Ordinary
        };
        self.progress.notify();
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
        let paused = self.read_pause()?;
        if paused {
            self.tickets = TicketPolicy::Ordinary;
        }
        Ok(paused)
    }

    fn read_pause(&mut self) -> Result<bool> {
        // This readback can become current without returning its priorities.
        self.authority = None;
        Ok(self.native.paused()?)
    }

    pub(super) fn selected(&self, key: SelectionKey, snapshot: &TorrentLayout) -> bool {
        self.installed.as_ref().is_some_and(|s| s.key() == key) && self.matches(snapshot)
    }

    pub(super) fn pump(&mut self) -> Result<Rc<TorrentLayout>> {
        self.service_page().map(|(snapshot, _)| snapshot)
    }

    // Progress warrants another bounded turn after giving queued controls
    // a chance to run. Back off only if the native side produced no work.
    fn service_page(&mut self) -> Result<(Rc<TorrentLayout>, bool)> {
        self.authority = None;
        self.report_deferred()?;
        self.advance_listener()?;
        self.service_tickets(|live| {
            let snapshot = live.observe()?;
            if snapshot.transferring
                && !snapshot.paused
                && !snapshot.needs_recheck
                && live.matches(&snapshot)
            {
                live.discover()?;
            }
            Ok(snapshot)
        })
    }

    fn observe(&mut self) -> Result<Rc<TorrentLayout>> {
        let snapshot = Rc::new(self.native.inspect()?);
        self.reads.observe(&snapshot);
        self.authority = Some(Rc::clone(&snapshot));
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
