//! Keep admission and observation separate from session ownership. The
//! configuration lock serializes policy commits, never driver calls.

mod admission;
mod discovery;
use discovery::PublicDiscovery;
mod keys;
mod ports;
mod shares;
pub(crate) use shares::NetworkShares;
mod waiting;
pub(crate) use admission::RegistrationPath;
pub(crate) use waiting::retry;
#[cfg(test)]
mod tests;
use crate::announce::Announcers;
use crate::options::roots::{OutputRoot, OutputRoots};
use crate::{
    ProfileError, ProfileOptions, Task, TaskId, coordinator::Parking, options::Provider,
    playback::Demand, playback::Readers,
};
use ito_fs::Root;
use ito_ports::{
    delivery::{DeliverySnapshot, DeliveryStore},
    files::FileStore,
    store::StoreFailure,
    watch::WatchStore,
};
use ito_runtime::{ElapsedClock, Files, NetworkSnapshot, Service, scheduler::Scheduler};
use ito_sqlite::{ProcessLock, SqliteStore};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
#[cfg(test)]
use std::sync::{OnceLock, mpsc::Sender};

pub(crate) struct Shared {
    #[cfg(test)]
    pub(crate) offline_v2: bool,
    #[cfg(all(test, unix))]
    pub(crate) before_create: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(all(test, unix))]
    pub(crate) before_upload_sample: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(all(test, unix))]
    pub(crate) before_yield: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    #[cfg(test)]
    pub(crate) queue_time: Mutex<Option<std::time::Duration>>,
    #[cfg(test)]
    pub(crate) refuse_replacement: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) paused_capture:
        Mutex<Option<std::sync::mpsc::SyncSender<ito_domain::CheckpointSerial>>>,
    #[cfg(test)]
    pub(crate) before_selection: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) hold_recheck: Mutex<Option<(TaskId, u64)>>,
    #[cfg(test)]
    pub(crate) refused_dispatch: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) before_retire: OnceLock<Sender<(TaskId, Sender<()>)>>,
    #[cfg(test)]
    pub(crate) output_full: Mutex<Option<TaskId>>,
    #[cfg(test)]
    pub(crate) after_admission: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) cleanup_check: OnceLock<Box<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub(crate) before_retry: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(crate) wait_budget: std::time::Duration,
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
    pub(crate) discovery: PublicDiscovery,
    pub(crate) tracker: ito_tracker::Client,
    resolver: Option<Arc<crate::resolver::Cache>>,
    first_port: Option<u16>,
    pub(crate) free_handles: Option<u32>,
    pub(crate) configuration: Mutex<NetworkShares>,
    pub(crate) network: Mutex<Option<NetworkSnapshot>>,
    pub(crate) database: std::path::PathBuf,
    pub(crate) roots: Mutex<Option<Arc<OutputRoots>>>,
    pub(crate) failure: Mutex<Option<ProfileError>>,
    provisional: Mutex<std::collections::BTreeMap<u64, ito_domain::InstanceEpoch>>,
    replacement_owner: Mutex<Option<crate::PrincipalId>>,
    editing: Mutex<std::collections::BTreeSet<u64>>,
    pub(crate) announcers: Announcers,
    keys: Option<Provider>,
}

impl Shared {
    pub(crate) fn new(
        store: SqliteStore,
        lock: ProcessLock,
        roots: OutputRoots,
        options: ProfileOptions,
        tracker: ito_tracker::Client,
        announcers: Announcers,
    ) -> Result<Self, ProfileError> {
        let scheduler = Scheduler::default();
        let store = Arc::new(store);
        // Survey once, after opening all roots, locks and the database.
        let free_handles = ito_network_sys::free_handles(u32::MAX).unwrap_or(Some(0));
        if let Err(error) = roots.configure_files(store.clone(), free_handles) {
            store.close()?;
            lock.cancel_startup()?;
            return Err(error.into());
        }
        let service = Service::per_task(store.clone(), &scheduler);
        let keys = options.keys.clone().or_else(|| keys::platform(&options));
        let (tracker, resolver, bootstrap_dns) =
            crate::resolver::Cache::attach(tracker, options.dns, options.resolver);
        Ok(Self {
            #[cfg(all(test, unix))]
            before_create: Mutex::default(),
            #[cfg(all(test, unix))]
            before_upload_sample: Mutex::default(),
            #[cfg(all(test, unix))]
            before_yield: Mutex::default(),
            #[cfg(test)]
            offline_v2: options.offline_v2,
            #[cfg(test)]
            queue_time: Mutex::default(),
            #[cfg(test)]
            refuse_replacement: Default::default(),
            #[cfg(test)]
            paused_capture: Mutex::default(),
            #[cfg(test)]
            before_selection: Mutex::default(),
            #[cfg(test)]
            hold_recheck: Mutex::default(),
            #[cfg(test)]
            refused_dispatch: Mutex::default(),
            #[cfg(test)]
            before_retire: OnceLock::new(),
            #[cfg(test)]
            output_full: Mutex::default(),
            #[cfg(test)]
            after_admission: Mutex::default(),
            #[cfg(test)]
            cleanup_check: OnceLock::new(),
            #[cfg(test)]
            before_retry: Mutex::default(),
            wait_budget: options.wait_budget,
            store,
            scheduler,
            lock,
            service,
            tracker,
            resolver,
            first_port: options.first_port,
            discovery: PublicDiscovery::new(options.bootstrap, bootstrap_dns),
            provisional: Mutex::default(),
            replacement_owner: Mutex::default(),
            editing: Mutex::default(),
            announcers,
            database: options.database,
            roots: Mutex::new(Some(Arc::new(roots))),
            keys,
            free_handles,
            configuration: Mutex::default(),
            network: Mutex::new(None),
            parking: Parking::default(),
            demand: Demand::default(),
            failure: Mutex::new(None),
            playback: Readers::default(),
            closing: Arc::default(),
            abandoned: AtomicBool::new(false),
            clock: ElapsedClock::default(),
        })
    }

    pub(crate) fn queue_time(&self) -> std::time::Duration {
        use ito_ports::clock::MonotonicClock;
        #[cfg(test)]
        if let Some(elapsed) = *self
            .queue_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            return elapsed;
        }
        self.clock.elapsed()
    }

    pub(crate) fn roots(&self) -> Result<Arc<OutputRoots>, ProfileError> {
        self.roots
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone()
            .ok_or(ProfileError::Closed)
    }

    // This host-only lookup does not confer read authority. Callers with
    // an application scope must establish task visibility first.
    pub(crate) fn output(&self, task: TaskId) -> Result<OutputRoot, ProfileError> {
        let header = self.store.manifest_header(self.store.history(), task)?;
        Ok(self.roots()?.by_token(header.root)?.clone())
    }

    pub(crate) fn files<'a>(&'a self, root: &'a Root) -> Files<'a, SqliteStore, Root> {
        Files::per_task(&*self.store, self.store.history(), root, &self.scheduler)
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
        if let Some(cache) = &self.resolver {
            cache.close();
        }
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
