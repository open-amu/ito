//! All native calls and descriptor transfers run on one bounded owner thread.
//! Registration grants neither a binding nor permission to submit data.

mod attachment;
mod audit;
mod control;
mod delivery;
mod discovery;
mod error;
mod listener;
mod local;
pub use listener::ListenerConfig;
pub mod mapping;
mod owner;
mod peer;
mod shutdown;
mod signal;
mod transfer;

use ito_domain::{Download, ManifestId, Session};
use ito_lt_sys::TorrentSlot;
use ito_ports::{files::ManagedWrite, session::DriverSession, sources::ContentId, store::History};
use std::{
    sync::{
        Arc,
        mpsc::{SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
};

use owner::Lifetime;

struct Owner<W: ManagedWrite> {
    history: History,
    lifetime: Lifetime<W>,
    control: control::Control<W::Payload>,
    shutdown: Arc<shutdown::Fence>,
    disk: Arc<signal::DiskSignal>,
}
pub use peer::{LoopbackPeer, LoopbackSwarm};
pub use transfer::{Observation, OwnerTurns, PieceState, TransferSnapshot, TransferWaiter};

type Job<W> = Box<dyn FnOnce(&mut Owner<W>) + Send>;
type Result<T> = std::result::Result<T, DriverError>;

pub use discovery::{DhtStatus, DiscoveryConfig};
pub use error::DriverError;
use error::failure;

fn admission_metadata(
    metadata: Vec<u8>,
    queue_limit: usize,
    validate: fn(&[u8]) -> bool,
) -> Result<Vec<u8>> {
    if !(1..=1024).contains(&queue_limit) {
        return Err(DriverError::Invalid);
    }
    let native = crate::sources::native_metadata(metadata.into()).ok_or(DriverError::Invalid)?;
    if !validate(&native) {
        return Err(DriverError::Invalid);
    }
    Ok(native.into_owned())
}

/// A single authenticated instance epoch serves one managed execution.
/// Calls rendezvous with a private worker without queueing other jobs or
/// waiting for alerts. At most one granted command waits for readiness.
/// The owner services disk requests as the native worker publishes them.
/// The host pumps to observe transfers, advance discovery and inspect
/// pending actions. [TransferWaiter] can pace these observations without
/// blocking the owner or moving payload. Closing cancels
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
    mode: delivery::Mode,
    content_id: Option<ContentId>,
    discovery: Option<Arc<DiscoveryConfig>>,
    listener: listener::ListenerSlot,
    proxy: Option<ito_ports::network::ProxyEndpoint>,
    shutdown: Arc<shutdown::Fence>,
    sender: Option<Arc<SyncSender<Job<W>>>>,
    worker: Option<JoinHandle<Result<()>>>,
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Bind host-authenticated, routing-free metainfo to immutable source and layout IDs.
    /// Use [crate::sources::Metainfo::extract] before registering an external file.
    /// Supply all required v2 piece layers before registration.
    /// Use a fresh epoch per registration. Limit metadata to [ito_ports::sources::MAX_METAINFO_BYTES] and the
    /// alert threshold to 1..=1024. No torrent is added until managed dispatch.
    pub fn new(
        session: Session,
        history: History,
        download: Download,
        manifest: ManifestId,
        metadata: Vec<u8>,
        queue_limit: usize,
    ) -> Result<Self> {
        let metadata = admission_metadata(metadata, queue_limit, ito_lt_sys::validate_metainfo)?;
        let slot = TorrentSlot::reserve(queue_limit)?;
        Self::spawn(
            session,
            history,
            delivery::Registration::new(
                download,
                manifest,
                delivery::Source::ManagedMetainfo(metadata),
                slot,
            ),
        )
    }

    fn spawn(
        session: Session,
        history: History,
        mut registration: delivery::Registration,
    ) -> Result<Self> {
        let (mode, content_id) = match registration.prepare() {
            Ok(details) => details,
            Err(error) => {
                registration.close()?;
                return Err(error);
            }
        };
        let (sender, receiver) = sync_channel::<Job<W>>(0);
        let sender = Arc::new(sender);
        let disk = signal::DiskSignal::new(&sender);
        let shutdown = Arc::new(shutdown::Fence::new(history));
        let fence = Arc::clone(&shutdown);
        let worker = thread::Builder::new()
            .name("ito-libtorrent".into())
            .spawn(move || {
                Owner {
                    history,
                    shutdown: fence,
                    lifetime: Lifetime::new(registration),
                    control: control::Control::Idle,
                    disk,
                }
                .run(receiver)
            })
            .map_err(|_| DriverError::Closed)?;
        Ok(Self {
            session,
            mode,
            content_id,
            discovery: None,
            listener: listener::ListenerSlot::default(),
            proxy: None,
            shutdown,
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
