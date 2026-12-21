//! All native calls and descriptor transfers run on one bounded owner thread.
//! Registration grants neither a binding nor permission to submit data.

mod attachment;
mod control;
mod delivery;
mod owner;
mod peer;
mod transfer;

use ito_domain::{Download, ManifestId, Session};
use ito_lt_sys::{NativeError, TorrentSlot};
use ito_ports::{
    files::ManagedWrite,
    session::DriverSession,
    store::{History, StoreFailure},
};
use std::{
    sync::mpsc::{SyncSender, sync_channel},
    thread::{self, JoinHandle},
};

use owner::Lifetime;

struct Owner<W: ManagedWrite> {
    history: History,
    lifetime: Lifetime<W>,
    control: control::Control<W::Payload>,
}
pub use peer::LoopbackPeer;
pub use transfer::{Observation, PieceState};

type Job<W> = Box<dyn FnOnce(&mut Owner<W>) + Send>;
type Result<T> = std::result::Result<T, DriverError>;

/// Local supervision failure. Never translate a failed observation into
/// proof that a previously issued action did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverError {
    /// The owner stopped. Reconcile the binding before replacing the session.
    Closed,
    /// Resolve the original session, history, binding or confirmed selection.
    Unauthorized,
    /// Correct the metadata, block length or request budget before retrying.
    Invalid,
    /// Registration needs a free slot. In a live session, pump or inspect before retrying.
    Pending,
    /// A native call failed or the ABI disagrees. Retire the session.
    Native,
    /// A physical operation failed. Check the original group before recovery.
    Storage(StoreFailure),
}

impl From<NativeError> for DriverError {
    fn from(value: NativeError) -> Self {
        match value {
            NativeError::Invalid => Self::Invalid,
            NativeError::Busy => Self::Pending,
            NativeError::Stale => Self::Closed,
            // Piece operations map the recheck signal with their original index.
            // No other native operation may produce it.
            NativeError::PieceRecheckRequired
            | NativeError::Failed
            | NativeError::Protocol
            | NativeError::Version(_) => Self::Native,
        }
    }
}

fn failure(error: DriverError) -> StoreFailure {
    match error {
        DriverError::Closed => StoreFailure::Closed,
        DriverError::Unauthorized => StoreFailure::Unauthorized,
        DriverError::Invalid => StoreFailure::OutOfRange,
        DriverError::Pending => StoreFailure::Busy,
        DriverError::Native => StoreFailure::Unavailable,
        DriverError::Storage(cause) => cause,
    }
}

/// A single authenticated instance epoch serves one managed execution.
/// Calls rendezvous with a private worker without queueing other jobs or
/// waiting for alerts. At most one granted command waits for readiness.
/// The host pumps transfers and inspects pending actions. Closing cancels
/// any unsent command, drops its pins and retires one of eight slots.
/// Close explicitly to observe flush errors. Drop joins as a fallback.
/// A closed instance epoch must never be reused.
///
/// ```
/// use ito_libtorrent::Libtorrent;
/// use ito_ports::files::ManagedWrite;
/// fn retire<W:ManagedWrite>(driver:Libtorrent<W>){let _=driver.close();}
/// ```
/// ```compile_fail
/// use ito_libtorrent::Libtorrent;
/// use ito_ports::files::ManagedWrite;
/// fn retire<W:ManagedWrite>(driver:Libtorrent<W>){let _=driver.close();let _=driver.close();}
/// ```
pub struct Libtorrent<W: ManagedWrite> {
    session: Session,
    sender: Option<SyncSender<Job<W>>>,
    worker: Option<JoinHandle<Result<()>>>,
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Bind host-authenticated metainfo to immutable source and layout IDs.
    /// Use a fresh epoch per registration. Limit metadata to 4 MiB and the
    /// alert threshold to 1..=1024. No torrent is added until managed dispatch.
    pub fn new(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        metadata: Vec<u8>,
        queue_limit: usize,
    ) -> Result<Self> {
        if !(1..=1024).contains(&queue_limit) || !(1..=4 << 20).contains(&metadata.len()) {
            return Err(DriverError::Invalid);
        }
        let slot = TorrentSlot::reserve(queue_limit)?;
        Self::spawn(
            session,
            history,
            delivery::Registration::new(
                download,
                manifest,
                delivery::Source::Metainfo(metadata),
                slot,
            ),
        )
    }

    fn spawn(
        session: Session,
        history: History,
        registration: delivery::Registration,
    ) -> Result<Self> {
        let (sender, receiver) = sync_channel::<Job<W>>(0);
        let worker = thread::Builder::new()
            .name("ito-libtorrent".into())
            .spawn(move || {
                Owner {
                    history,
                    lifetime: Lifetime::new(registration),
                    control: control::Control::Idle,
                }
                .run(receiver)
            })
            .map_err(|_| DriverError::Closed)?;
        Ok(Self {
            session,
            sender: Some(sender),
            worker: Some(worker),
        })
    }

    fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Owner<W>) -> T + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = sync_channel(1);
        self.sender
            .as_ref()
            .ok_or(DriverError::Closed)?
            .send(Box::new(move |owner| {
                let _ = tx.send(f(owner));
            }))
            .map_err(|_| DriverError::Closed)?;
        rx.recv().map_err(|_| DriverError::Closed)
    }

    /// Cancel outstanding jobs, join native workers and close every pin.
    /// This does not fabricate a durable stop report for the host.
    pub fn close(mut self) -> Result<()> {
        self.join()
    }

    fn join(&mut self) -> Result<()> {
        self.sender.take();
        self.worker
            .take()
            .ok_or(DriverError::Closed)?
            .join()
            .map_err(|_| DriverError::Closed)?
    }
}

impl<W: ManagedWrite> Drop for Libtorrent<W> {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

impl<W: ManagedWrite> DriverSession for Libtorrent<W> {
    fn session(&self) -> Session {
        self.session
    }
}
