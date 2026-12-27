//! Observe the exact post-commit stop handoff independently of the
//! eventual inventory receipt. The real driver still owns all I/O.

use crate::{
    Scenario, Stage, TIMEOUT,
    observed::{Barrier, Observed},
};
use ito_domain::{CreateAttempt, Download, Session};
use ito_fs::WriteHandle;
use ito_libtorrent::Libtorrent;
use ito_ports::{
    control::{Action, ActionKind, ControlDriver, Report, StopPageRequest},
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, Manifest},
    session::DriverSession,
};
use std::{
    cell::{Cell, OnceCell},
    sync::{
        Arc, OnceLock,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::Instant,
};

pub(super) struct Probe {
    pub(super) driver: Libtorrent<Observed>,
    scenario: Scenario,
    barrier: Cell<Option<Barrier>>,
    reached: Receiver<()>,
    release: SyncSender<()>,
    granted: OnceCell<Instant>,
    closed: Arc<OnceLock<Instant>>,
}

impl Probe {
    pub(super) fn new(driver: Libtorrent<Observed>, scenario: Scenario, target: Stage) -> Self {
        let (signal, reached) = sync_channel(1);
        let (release, gate) = sync_channel(1);
        let closed = Arc::new(OnceLock::new());
        let barrier = Cell::new(Some(Barrier {
            target,
            reached: signal,
            release: gate,
            closed: closed.clone(),
        }));
        Self {
            driver,
            scenario,
            barrier,
            reached,
            release,
            granted: OnceCell::new(),
            closed,
        }
    }

    pub(super) fn wait(&self) {
        self.reached
            .recv_timeout(TIMEOUT)
            .expect("physical I/O barrier");
    }

    pub(super) fn elapsed(&self, removed: Instant) -> (u128, u128) {
        let granted = *self.granted.get().expect("driver saw stop");
        let closed = *self.closed.get().expect("all pins closed");
        assert!(removed < granted && granted <= closed);
        (
            (granted - removed).as_nanos(),
            (closed - removed).as_nanos(),
        )
    }
}

impl DriverSession for Probe {
    fn session(&self) -> Session {
        self.driver.session()
    }
}

impl CreateDriver for Probe {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        self.driver.create(attempt, download)
    }
    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        self.driver.inventory(attempt)
    }
}

impl ManagedDriver<WriteHandle> for Probe {
    fn content_id(&self) -> Option<ito_ports::sources::ContentId> {
        self.driver.content_id()
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        writer: WriteHandle,
    ) -> CreateEvidence {
        let barrier = self.barrier.take().expect("dispatch once");
        self.driver.create_files(
            attempt,
            download,
            manifest,
            Observed::new(writer, barrier, self.scenario),
        )
    }
}

impl ControlDriver for Probe {
    fn control(&self, action: Action, page: StopPageRequest) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        self.granted.set(Instant::now()).expect("one stop");
        self.release.send(()).expect("release pending disk step");
        self.driver.control(action, page)
    }
    fn inspect_control(&self, action: Action, page: StopPageRequest) -> Report {
        self.driver.inspect_control(action, page)
    }
}
