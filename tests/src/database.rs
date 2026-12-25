//! The database and its clock must outlive each host so restarts preserve test conditions.

mod workers;

use std::{
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ito_domain::{InstanceEpoch, InstanceId, Session, Task, TaskId};
use ito_ports::{
    acceptance::{EngineService, PrincipalId, Scope},
    clock::Clock,
    store::{History, ProfileId, StoreEpoch},
};
use ito_runtime::{Service, scheduler::Scheduler};
use ito_sqlite::{OpenMode, SqliteStore, StoreError};
#[cfg(not(windows))]
use tempfile::TempDir;

use crate::Client;
#[cfg(windows)]
use crate::ManagedDir as TempDir;

/// Fixed profile shared by the original database and restored copies.
fn profile() -> ProfileId {
    ProfileId::new(41).expect("profile")
}

/// The first generation of each isolated database.
fn epoch() -> StoreEpoch {
    StoreEpoch::new(7).expect("initial store epoch")
}

#[derive(Clone)]
struct TestClock(Arc<AtomicU64>);

impl TestClock {
    fn initial() -> Self {
        Self(Arc::new(AtomicU64::new(1_800_000_000)))
    }
}

impl Clock for TestClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// An isolated file and clock that survive closing and recreating the host.
pub struct Database {
    directory: TempDir,
    clock: TestClock,
}

impl Database {
    /// Create an empty directory. Only the host initializes SQLite.
    pub fn temporary() -> Self {
        Self {
            directory: TempDir::new().expect("isolated directory"),
            clock: TestClock::initial(),
        }
    }

    /// Keep the fixture and every SQLite sidecar on the specified test
    /// volume without changing the process-wide temporary directory.
    pub fn temporary_in(volume: &Path) -> Self {
        Self {
            directory: TempDir::new_in(volume).expect("isolated test volume"),
            clock: TestClock::initial(),
        }
    }

    /// File used by the host, independent readers and fault injection.
    pub fn path(&self) -> PathBuf {
        self.directory.path().join("ito.db")
    }

    /// Move time deterministically across window boundaries.
    pub fn advance(&self, seconds: u64) {
        self.clock.0.fetch_add(seconds, Ordering::SeqCst);
    }

    /// Simulate a backwards wall-clock correction without waiting in real time.
    pub fn rewind(&self, seconds: u64) {
        self.clock
            .0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |now| {
                now.checked_sub(seconds)
            })
            .expect("test clock underflow");
    }

    /// Initialize a profile in an empty directory.
    pub fn create(&self) -> Host {
        self.open(OpenMode::Create {
            profile: profile(),
            epoch: epoch(),
        })
    }

    /// Restart without rotating the store epoch.
    pub fn reopen(&self) -> Host {
        self.reopen_at(epoch())
    }

    /// Restart a killed fixture after its exclusive profile lock is released.
    pub fn reopen_after_kill(&self) -> Host {
        self.reopen_after_kill_at(epoch())
    }

    /// Restart a killed host of an already activated backup.
    pub fn reopen_after_kill_at(&self, epoch: StoreEpoch) -> Host {
        Host::open_after_kill(&self.path(), epoch, self.clock.clone())
    }

    /// Restart an activated backup using its current storage epoch.
    pub fn reopen_at(&self, epoch: StoreEpoch) -> Host {
        self.open(OpenMode::Existing {
            profile: profile(),
            epoch,
        })
    }

    /// Activate a backup of this fixture, rotating its storage identity.
    pub fn restore(&self) -> Host {
        self.open(OpenMode::Restore {
            profile: profile(),
            previous: epoch(),
            epoch: StoreEpoch::new(epoch().get() + 1).expect("replacement epoch"),
        })
    }

    fn open(&self, mode: OpenMode) -> Host {
        Host::open(&self.path(), mode, self.clock.clone())
    }
}

/// Lifetime of the writer thread and service endpoints.
pub struct Host {
    /// Identity to attach to plans computed for this store.
    pub history: History,
    /// Backend identity supplied when preparing commands outside the service.
    pub session: Session,
    /// Concrete adapter for provisioning and storing checked internal transitions.
    pub store: Arc<SqliteStore>,
    /// One shared profile budget across every session.
    pub scheduler: Scheduler,
    elapsed: ito_runtime::ElapsedClock,
    /// Public submission and query endpoint.
    pub service: Service<SqliteStore>,
}

impl Host {
    /// Reopen a fixture owned by the parent process, at the initial test time.
    pub fn attach(path: &Path) -> Self {
        Self::open(
            path,
            OpenMode::Existing {
                profile: profile(),
                epoch: epoch(),
            },
            TestClock::initial(),
        )
    }

    /// Attach a replacement process after its predecessor was killed.
    pub fn attach_after_kill(path: &Path) -> Self {
        Self::open_after_kill(path, epoch(), TestClock::initial())
    }

    fn open_after_kill(path: &Path, epoch: StoreEpoch, clock: TestClock) -> Self {
        let mode = OpenMode::Existing {
            profile: profile(),
            epoch,
        };
        crate::crash::retry_busy(
            || Self::try_open(path, mode, clock.clone()),
            |error| matches!(error, StoreError::Busy),
        )
        .expect("open database after forced exit")
    }

    fn open(path: &Path, mode: OpenMode, clock: TestClock) -> Self {
        Self::try_open(path, mode, clock).expect("open database")
    }

    fn try_open(path: &Path, mode: OpenMode, clock: TestClock) -> Result<Self, StoreError> {
        let history = match mode {
            OpenMode::Create { profile, epoch }
            | OpenMode::Existing { profile, epoch }
            | OpenMode::Restore { profile, epoch, .. } => History { profile, epoch },
        };
        let store = Arc::new(SqliteStore::open(path, mode, clock)?);
        let session = Session {
            instance: InstanceId::new(5).expect("instance"),
            epoch: InstanceEpoch::new(6).expect("session"),
        };
        let scheduler = Scheduler::default();
        Ok(Host {
            history,
            session,
            service: Service::new(Arc::clone(&store), session, &scheduler),
            scheduler,
            elapsed: ito_runtime::ElapsedClock::default(),
            store,
        })
    }

    /// Authorize a principal and issue a window lasting ten clock seconds.
    pub fn client(&self, principal: u64) -> Client {
        let principal = PrincipalId::new(principal).expect("principal");
        let scope = self
            .store
            .authorize(principal)
            .expect("authorize principal");
        let window = self
            .store
            .issue_window(scope, NonZeroU32::new(10).expect("duration"))
            .expect("issue request window");
        Client { scope, window }
    }

    /// Read an existing task through the service authorization boundary.
    pub fn snapshot(&self, scope: Scope, id: TaskId) -> Task {
        self.service
            .task(scope, id)
            .expect("authorized read")
            .expect("task exists")
    }

    /// Drain the writer before the test reopens the same file.
    pub fn close(self) {
        self.store.close().expect("close writer");
    }
}
