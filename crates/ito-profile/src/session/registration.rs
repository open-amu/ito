//! The store chooses the identity. Old sessions are never addressed using
//! the replacement driver. A registration alone confers no transfer rights.

use super::*;
use crate::{Metainfo, client::manifest, shared::RegistrationPath};

// Close can start after the worker exits but before the coordinator
// joins it. Carry proof of a returned reservation across that gap.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SessionExit {
    Finished,
    Unused(DriverError),
}

impl SessionWorker<'_> {
    pub(crate) fn run(
        shared: &Arc<Shared>,
        task_id: TaskId,
        signal: &Signal,
    ) -> Result<SessionExit, ProfileError> {
        let cleanup = Cleanup(shared, task_id);
        // Close can also start this worker to settle a proven old exit.
        // Keep its slot until the initial read can classify the reservation.
        let task = reread(shared, || shared.task(task_id))?;
        if task.is_released() {
            return Ok(SessionExit::Finished);
        }
        let root = reread(shared, || shared.output(task_id))?.root;
        let session = match shared.registration_path(&task) {
            RegistrationPath::Skip => return Ok(SessionExit::Finished),
            RegistrationPath::SettleExit => {
                let session = shared.registration(&task)?;
                reserved::settle(shared, &task, session, &root)?;
                shared.registered(task_id)?;
                return Ok(SessionExit::Finished);
            }
            RegistrationPath::Driver => shared.registration(&task)?,
        };
        let history = shared.store.history();
        // Loading the largest envelope reserves the entire metainfo budget.
        // Keep this place through a refusal. An inherited binding cannot
        // give it to a new download before settling its own registration.
        let bytes = reread(shared, || {
            if shared.task(task_id)? != task {
                return Ok(None);
            }
            let bytes = shared
                .files(&root)
                .registration_metainfo(task.execution())?
                .ok_or(ProfileError::Missing)?;
            Ok(Some(bytes))
        })?
        .ok_or(StoreFailure::StalePlan)?;
        let (info, _) = Metainfo::extract(bytes.bytes())?;
        if info.metainfo_bytes().content_id() != bytes.content_id() {
            return Err(StoreFailure::Corrupt.into());
        }
        drop(bytes);
        let private = info.is_private();
        let privacy = if private {
            SourcePrivacy::Private
        } else {
            SourcePrivacy::Public
        };
        let manifest = manifest(shared, &task)?;
        let build = if private {
            Driver::with_private_trackers
        } else {
            Driver::with_trackers
        };
        let discover = !private;
        #[cfg(test)]
        let (build, discover) = if shared.offline_v2
            && !private
            && matches!(
                info.metainfo_bytes().content_id(),
                ito_ports::sources::ContentId::V2(_)
            ) {
            // The playback fixture supplies pieces directly to an offline driver.
            (Driver::new as _, false)
        } else {
            (build, discover)
        };
        shared.lock.register(session)?;
        let driver = match build(
            session,
            history,
            task.download(),
            manifest,
            info.into_bytes(),
            256,
        )
        .and_then(|driver| {
            if discover {
                driver.with_discovery(shared.discovery.config())
            } else {
                Ok(driver)
            }
        }) {
            Ok(driver) => Arc::new(driver),
            Err(error) => {
                shared.lock.retire(session)?;
                if matches!(error, DriverError::Native | DriverError::Pending) {
                    return Ok(SessionExit::Unused(error));
                }
                return Err(error.into());
            }
        };
        let result = run(shared, &task, signal, &driver, &root, privacy);
        drain(shared, task_id)?;
        drop(cleanup);
        let owner = Arc::try_unwrap(driver).map_err(|_| ProfileError::Thread)?;
        // A retryable audit stays with the live worker above. Once close
        // consumes the owner, an unproven join must keep its reservation.
        owner.close()?;
        shared.lock.retire(session)?;
        // A failed worker can still join its own driver. A skipped restart
        // cannot speak for an older registration of the same task.
        shared
            .configuration
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .joined(session);
        result.map(|()| SessionExit::Finished)
    }
}

fn run(
    shared: &Arc<Shared>,
    task: &Task,
    signal: &Signal,
    driver: &Arc<Driver>,
    root: &Root,
    privacy: SourcePrivacy,
) -> Result<(), ProfileError> {
    let task_id = task.execution().task;
    let checkpoints = Checkpoints::new(
        &*shared.store,
        shared.store.history(),
        &**driver,
        &shared.scheduler,
        &shared.clock,
    );
    let owner = SessionWorker {
        shared,
        driver,
        root,
        task_id,
        privacy,
        signal,
        checkpoints,
        received: 0,
        checked: false,
        inspection: None,
        waiter: None,
        transfer: Transfer::Idle,
        hold: Hold::default(),
        sharing: None,
        flow: None,
        network: network::Route::default(),
    };
    if task.execution().session != driver.session() {
        let mut delay = Duration::from_millis(10);
        loop {
            match owner.checkpoints.restart(task_id, driver.session(), root) {
                Ok(_) => break,
                Err(WorkerError::Storage(
                    StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::OutcomeUnknown,
                )) => {
                    let current = reread(shared, || shared.task(task_id))?;
                    if current.execution().session == driver.session() {
                        // The grant committed. Recover on this exact driver.
                        break;
                    }
                    // An admitted legacy binding still owes a verified close.
                    // A sibling may have taken the proposed execution number.
                    // Retry this registration only with the same snapshot.
                    if current != *task || shared.abandoned.load(Ordering::Acquire) {
                        return Err(StoreFailure::StalePlan.into());
                    }
                    std::thread::park_timeout(delay);
                    delay = delay.saturating_mul(2).min(Duration::from_secs(1));
                }
                Err(error) => return Err(error.into()),
            }
        }
        shared.registered(task_id)?;
    }
    shared.playback.register(task_id, driver.clone())?;
    owner.drive()
}

struct Cleanup<'a>(&'a Shared, TaskId);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.0.demand.session_ended(self.1);
        if std::thread::panicking() {
            let _ = self.0.announcers.stop(self.1);
            let _ = self.0.playback.stop(self.1);
        }
    }
}

pub(super) fn drain(shared: &Shared, task_id: TaskId) -> Result<(), ProfileError> {
    loop {
        match shared
            .announcers
            .stop(task_id)
            .and_then(|()| shared.playback.stop(task_id))
        {
            Err(ProfileError::Storage(StoreFailure::Busy)) => {
                std::thread::park_timeout(Duration::from_millis(10))
            }
            result => return result,
        }
    }
}
