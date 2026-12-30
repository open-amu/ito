//! Keep admission and observation separate from session ownership. No
//! backend call or database transaction holds a profile mutex.

mod admission;
pub(crate) use admission::RegistrationPath;
#[cfg(test)]
mod tests;
use crate::announce::Announcers;
use crate::{
    ProfileError, ProfileOptions, Task, TaskId, coordinator::Parking, options::Provider,
    playback::Demand, playback::Readers,
};
use ito_credentials::{KeyVersion, Vault};
use ito_fs::Root;
use ito_ports::{
    delivery::{DeliverySnapshot, DeliveryStore},
    sources::SourceError,
    store::StoreFailure,
    watch::WatchStore,
};
use ito_runtime::{
    ElapsedClock, Files, NetworkSnapshot, Service, SystemClock, scheduler::Scheduler,
};
use ito_sqlite::{ProcessLock, SqliteStore};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct Shared {
    #[cfg(all(test, unix))]
    pub(crate) before_create: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(all(test, unix))]
    pub(crate) before_yield: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    #[cfg(test)]
    pub(crate) before_selection: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(crate) store: Arc<SqliteStore>,
    pub(crate) service: Service<SqliteStore>,
    pub(crate) scheduler: Scheduler,
    pub(crate) clock: ElapsedClock,
    pub(crate) lock: ProcessLock,
    pub(crate) playback: Readers,
    pub(crate) parking: Parking,
    pub(crate) demand: Demand,
    pub(crate) closing: Arc<AtomicBool>,
    pub(crate) abandoned: AtomicBool,
    pub(crate) tracker: ito_tracker::Client,
    pub(crate) network: Mutex<Option<NetworkSnapshot>>,
    pub(crate) root: Mutex<Option<Arc<Root>>>,
    pub(crate) failure: Mutex<Option<ProfileError>>,
    provisional: Mutex<std::collections::BTreeMap<u64, ito_domain::InstanceEpoch>>,
    editing: Mutex<std::collections::BTreeSet<u64>>,
    pub(crate) announcers: Announcers,
    keys: Option<(Provider, KeyVersion)>,
}

impl Shared {
    pub(crate) fn new(
        store: SqliteStore,
        lock: ProcessLock,
        root: Root,
        options: ProfileOptions,
        tracker: ito_tracker::Client,
        announcers: Announcers,
    ) -> Self {
        let scheduler = Scheduler::default();
        let store = Arc::new(store);
        let service = Service::per_task(store.clone(), &scheduler);
        Self {
            #[cfg(all(test, unix))]
            before_create: Mutex::default(),
            #[cfg(all(test, unix))]
            before_yield: Mutex::default(),
            #[cfg(test)]
            before_selection: Mutex::default(),
            store,
            scheduler,
            lock,
            service,
            tracker,
            provisional: Mutex::default(),
            editing: Mutex::default(),
            announcers,
            root: Mutex::new(Some(Arc::new(root))),
            keys: options.keys,
            network: Mutex::new(None),
            parking: Parking::default(),
            demand: Demand::default(),
            failure: Mutex::new(None),
            playback: Readers::default(),
            closing: Arc::default(),
            abandoned: AtomicBool::new(false),
            clock: ElapsedClock::default(),
        }
    }

    pub(crate) fn root(&self) -> Result<Arc<Root>, ProfileError> {
        self.root
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone()
            .ok_or(ProfileError::Closed)
    }

    pub(crate) fn vault(&self) -> Result<Vault<'_>, ProfileError> {
        let (keys, key_version) = self.keys.as_ref().ok_or(SourceError::KeyUnavailable)?;
        Ok(Vault::new(
            &**keys,
            self.store.history().profile,
            *key_version,
        ))
    }

    pub(crate) fn files<'a>(&'a self, root: &'a Root) -> Files<'a, SqliteStore, Root> {
        Files::per_task(
            &*self.store,
            self.store.history(),
            root,
            &self.scheduler,
            &SystemClock,
        )
    }

    pub(crate) fn task(&self, task_id: TaskId) -> Result<Task, ProfileError> {
        Ok(self.delivery_snapshot(task_id)?.task)
    }

    pub(crate) fn delivery_snapshot(
        &self,
        task_id: TaskId,
    ) -> Result<DeliverySnapshot, ProfileError> {
        self.store
            .delivery_snapshot(self.store.history(), task_id)?
            .ok_or(ProfileError::Missing)
    }

    pub(crate) fn ensure_open(&self) -> Result<(), ProfileError> {
        self.check_admission()?;
        // Shutdown can release the lifetime lock while the caller is
        // checking it. That release must not turn a clean exit into failure.
        let checked = self.lock.check();
        self.check_admission()?;
        checked.map_err(|cause| self.lock_failure(cause))
    }

    pub(crate) fn check_admission(&self) -> Result<(), ProfileError> {
        if let Some(cause) = self
            .failure
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone()
        {
            return Err(cause);
        }
        if self.closing.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        Ok(())
    }

    pub(crate) fn verify_lock(&self) -> Result<(), ProfileError> {
        self.lock.check().map_err(|cause| self.lock_failure(cause))
    }

    fn lock_failure(&self, cause: ito_sqlite::StoreError) -> ProfileError {
        let error = ProfileError::from(cause);
        self.fail(error.clone());
        error
    }

    pub(crate) fn stop(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.announcers.close();
        self.playback.close();
        self.store.wake();
    }

    pub(crate) fn fail(&self, error: ProfileError) {
        self.abandoned.store(true, Ordering::Release);
        if let Ok(mut guard) = self.failure.lock() {
            guard.get_or_insert(error);
        }
        self.stop();
    }

    pub(crate) fn terminal(error: &ProfileError) -> bool {
        matches!(
            error,
            ProfileError::Storage(
                StoreFailure::Corrupt | StoreFailure::Closed | StoreFailure::WrongEpoch
            )
        )
    }
}
