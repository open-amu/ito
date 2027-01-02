//! Direct workers have no session thread to join them. The coordinator
//! harvests completed owners and joins every outstanding one at shutdown.

use super::{
    BTreeMap, PlaybackRegistration, PoisonError, ProfileError, Readers, StoreFailure, TaskId,
    WorkerSlot,
};

impl Readers {
    pub(super) fn admit_direct(
        sessions: &mut BTreeMap<u64, PlaybackRegistration>,
        task: TaskId,
    ) -> Result<(), ProfileError> {
        if sessions.contains_key(&task.get()) {
            return Ok(());
        }
        // Bound thread creation before even the first lease is admitted.
        if sessions.values().filter(|s| s.driver.is_none()).count()
            >= usize::from(crate::SESSIONS.get())
        {
            return Err(StoreFailure::Busy.into());
        }
        sessions.insert(
            task.get(),
            PlaybackRegistration {
                driver: None,
                inhibiting: false,
                worker: WorkerSlot::Idle,
            },
        );
        Ok(())
    }

    pub(crate) fn reading_direct(&self, task: TaskId) -> bool {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .get(&task.get())
            .is_some_and(|session| session.driver.is_none())
    }

    // Publish lease expiry before the worker can disconnect an in-flight
    // reply. Every retry must acquire a new grant under the original intent.
    pub(crate) fn handoff(&self, task: TaskId) {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(WorkerSlot::Active(worker)) = sessions.get(&task.get()).map(|s| &s.worker) {
            worker.wake.finish(StoreFailure::Busy);
        }
    }

    pub(crate) fn reap_direct(&self) -> Result<(), ProfileError> {
        self.finish_direct(false)?;
        #[cfg(test)]
        {
            let hook = self.1.after_sweep.lock().expect("sweep gate").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        Ok(())
    }

    pub(crate) fn join_direct(&self) -> Result<(), ProfileError> {
        self.finish_direct(true)
    }

    fn finish_direct(&self, closing: bool) -> Result<(), ProfileError> {
        let mut sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let direct = sessions
            .extract_if(.., |_, session| {
                session.driver.is_none()
                    && (closing
                        || match &session.worker {
                            WorkerSlot::Active(worker) => worker.join.is_finished(),
                            WorkerSlot::Idle | WorkerSlot::Failed => true,
                            WorkerSlot::Stopping => false,
                        })
            })
            .map(|(_, session)| session.worker)
            .collect::<Vec<_>>();
        drop(sessions);
        let mut failure = None;
        for worker in direct {
            if let Err(error) = worker.retire() {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
