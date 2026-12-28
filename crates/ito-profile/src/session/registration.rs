//! The store chooses the identity. Old sessions are never addressed using
//! the replacement driver. A registration alone confers no transfer rights.

use super::*;
use crate::{Metainfo, client::manifest};
use ito_ports::{recovery::RecoverySurvey, sources::ContentId};

impl SessionWorker<'_> {
    pub(crate) fn run(
        shared: &Arc<Shared>,
        task_id: TaskId,
        signal: &Signal,
    ) -> Result<(), ProfileError> {
        let root = shared.root()?;
        // Close can also start this worker to settle a proven old exit.
        // Keep its slot until the initial read can classify the reservation.
        let task = reread(shared, || shared.task(task_id))?;
        if task.is_released() {
            return Ok(());
        }
        // Removal can win after admission. Return the slot for the
        // coordinator's file drain unless a writer may still need proof.
        if task.desired() == Desired::Removed {
            match task.creation() {
                Creation::Ready | Creation::Superseded | Creation::Rejected(..) => return Ok(()),
                Creation::Dispatching(_)
                | Creation::Uncertain(_)
                | Creation::Bound(..)
                | Creation::Quarantined { .. } => {}
            }
        }
        let history = shared.store.history();
        let session = shared.registration(&task)?;
        if session != task.execution().session
            && shared
                .lock
                .after_execution_exit(history, task.execution())
                .is_some()
        {
            reserved::settle(shared, &task, session, &root)?;
            return shared.registered(task_id);
        }
        let bytes = shared
            .files(&root)
            .registration_metainfo(task.execution())?
            .ok_or(ProfileError::Missing)?;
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
        let build = match info.metainfo_bytes().content_id() {
            ContentId::V2(_) => Driver::new,
            ContentId::V1(_) | ContentId::Hybrid { .. } if private => Driver::with_private_trackers,
            ContentId::V1(_) | ContentId::Hybrid { .. } => Driver::with_trackers,
        };
        shared.lock.register(session)?;
        let driver = match build(
            session,
            history,
            task.download(),
            manifest,
            info.into_bytes(),
            256,
        ) {
            Ok(driver) => Arc::new(driver),
            Err(error) => {
                shared.lock.retire(session)?;
                return Err(error.into());
            }
        };
        let cleanup = Cleanup(shared, task_id);
        let result = run(shared, &task, signal, &driver, &root, privacy);
        drain(shared, task_id)?;
        drop(cleanup);
        let owner = Arc::try_unwrap(driver).map_err(|_| ProfileError::Thread)?;
        // A retryable audit stays with the live worker above. Once close
        // consumes the owner, an unproven join must keep its reservation.
        owner.close()?;
        shared.lock.retire(session)?;
        result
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
        checked: false,
        full: None,
        inspection: None,
        waiter: None,
        transfer: Transfer::Idle,
        blocker: None,
        completion: None,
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
                    if current != *task || shared.closing.load(Ordering::Acquire) {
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
