//! A missed heartbeat is a diagnostic only. A panicked worker never
//! releases or silently replaces its original registration.

mod pressure;
mod signal;
use super::queue::SessionQueue;
pub(crate) use signal::Signal;
#[cfg(test)]
mod tests;

use super::{
    Arc, Duration, Instant, Ordering, Parked, ProfileError, Report, SessionWorker, Shared, Task,
    TaskId, finish, observed,
};
use crate::session::SessionExit;
use ito_domain::ControlVersion;
use ito_ports::store::StoreFailure;
use ito_ports::watch::WatchStore;
use std::{
    collections::{BTreeMap, HashMap},
    thread::{self, JoinHandle},
};

struct Slot {
    task_id: TaskId,
    signal: Arc<Signal>,
    worker: JoinHandle<Result<SessionExit, ProfileError>>,
}

#[derive(Default)]
pub(super) struct Slots {
    pub(super) queue: SessionQueue,
    // Ordinary memory pays for one group through store contention. This
    // never holds the global retirement workspace between scans.
    pub(super) replacement: Option<Box<ito_runtime::Replacement<ito_fs::Root>>>,
    active: BTreeMap<u64, Slot>,
    failed: HashMap<TaskId, Option<ControlVersion>>,
    retry: BTreeMap<u64, (ControlVersion, Instant)>,
}

impl Slots {
    pub(super) fn active(&self, task_id: TaskId) -> bool {
        self.active.contains_key(&task_id.get()) || self.failed.contains_key(&task_id)
    }

    pub(super) fn full(&self) -> bool {
        self.active.len() + self.failed.len() >= usize::from(crate::SESSIONS.get())
    }

    pub(super) fn carry_settings(
        &mut self,
        shared: &Shared,
        task: &Task,
    ) -> Result<(), ProfileError> {
        let retry = self
            .retry
            .get_mut(&task.execution().task.get())
            .map(|(version, _)| version);
        self.queue.carry_settings(shared, task, retry)
    }

    pub(super) fn retrying(
        &mut self,
        task_id: TaskId,
        control_version: ControlVersion,
        now: Instant,
    ) -> bool {
        let Some(&(previous, at)) = self.retry.get(&task_id.get()) else {
            return false;
        };
        if previous == control_version && now.saturating_duration_since(at) < Duration::from_secs(1)
        {
            return true;
        }
        self.retry.remove(&task_id.get());
        false
    }

    pub(super) fn defer(&mut self, shared: &Shared, task: &Task, reason: Parked) {
        let task_id = task.execution().task;
        if task.is_released() {
            return self.forget(shared, task_id);
        }
        self.queue.defer(task_id);
        shared.parking.set(task, Report::Waiting(reason));
        self.retry
            .insert(task_id.get(), (task.control_version(), Instant::now()));
    }

    pub(super) fn forget(&mut self, shared: &Shared, task_id: TaskId) {
        self.retry.remove(&task_id.get());
        self.queue.forget(task_id);
        shared.parking.forget(task_id);
        shared.demand.forget(task_id);
    }

    pub(super) fn spawn(
        &mut self,
        shared: &Arc<Shared>,
        task_id: TaskId,
    ) -> Result<(), ProfileError> {
        let signal = Arc::new(Signal::new());
        let worker_shared = shared.clone();
        let running = signal.clone();
        let worker = thread::Builder::new()
            .name("ito-session".into())
            .spawn(move || {
                let result = SessionWorker::run(&worker_shared, task_id, &running);
                worker_shared.store.wake();
                result
            })
            .map_err(|_| ProfileError::Thread)?;
        self.queue.admitted(task_id);
        self.active.insert(
            task_id.get(),
            Slot {
                task_id,
                signal,
                worker,
            },
        );
        self.retry.remove(&task_id.get());
        Ok(())
    }

    pub(super) fn reap(&mut self, shared: &Shared) -> Result<super::Scan, ProfileError> {
        let mut scan = super::Scan::default();
        let mut completed = Vec::new();
        for (&key, slot) in &self.active {
            if slot.worker.is_finished() {
                // A released row can disappear before the next scan. Keep
                // the bounded handle until this last read can be checked.
                if let Some(task) = observed(shared.task(slot.task_id))? {
                    completed.push((key, task));
                }
            } else if slot
                .signal
                .heartbeat
                .lock()
                .is_ok_and(|at| at.elapsed() > Duration::from_secs(60))
                && !slot.signal.retiring()
                && let Some(task) = observed(shared.task(slot.task_id))?
            {
                slot.signal.clear();
                shared
                    .parking
                    .set(&task, Report::Waiting(Parked::Unavailable));
            }
        }
        for (key, task) in completed {
            let slot = self.active.remove(&key).ok_or(ProfileError::Thread)?;
            let reserved = slot.signal.reserved();
            self.finish(slot, shared, Some(task))?;
            if let Some(reader) = reserved.filter(|request| request.needs_reader()) {
                scan.returned(reader);
            }
        }
        // A command can commit between the last read and join. These
        // slots skip admission, so refresh their report here once per intent.
        for (&task_id, reported) in &mut self.failed {
            if let Some(version) = reported
                && let Some(task) = observed(shared.task(task_id))?
                && *version != task.control_version()
            {
                shared.parking.lost_worker(task_id, Some(&task));
                *version = task.control_version();
            }
        }
        Ok(scan)
    }

    fn finish(
        &mut self,
        slot: Slot,
        shared: &Shared,
        latest: Option<Task>,
    ) -> Result<(), ProfileError> {
        let task_id = slot.task_id;
        let joined = slot.worker.join();
        let closing = shared.closing.load(Ordering::Acquire);
        let error = match joined {
            Ok(Ok(SessionExit::Finished)) => {
                if let Some(task) = latest {
                    if task.is_released() {
                        self.forget(shared, task_id);
                    } else if let Some((intent, order, advanced)) = slot.signal.claimed() {
                        self.queue
                            .yielded(&task, intent, order, advanced, shared.queue_time());
                    }
                }
                return Ok(());
            }
            // Native failures after a grant or during owner close carry
            // no such proof, even if the task now looks ready.
            Ok(Ok(SessionExit::Unused(cause))) => ProfileError::from(cause),
            Ok(Err(
                error @ ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan),
            )) => error,
            Ok(Err(error)) if closing || Shared::terminal(&error) => return Err(error),
            Ok(Err(error)) => error,
            Err(_) => {
                self.failed
                    .insert(task_id, latest.as_ref().map(Task::control_version));
                shared.parking.lost_worker(task_id, latest.as_ref());
                return Ok(());
            }
        };
        if closing {
            return finish::check_reservation(shared, task_id, error);
        }
        let Some(task) = latest else {
            return Err(error);
        };
        let reason = match error {
            ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan)
            | ProfileError::Driver(ito_libtorrent::DriverError::Pending) => Parked::Retry,
            error => Parked::Failed(error),
        };
        self.defer(shared, &task, reason);
        Ok(())
    }

    pub(super) fn join(&mut self, shared: &Shared) -> Result<(), ProfileError> {
        self.replacement = None;
        let mut failure = None;
        while let Some((_, slot)) = self.active.pop_first() {
            if let Err(error) = self.finish(slot, shared, None) {
                failure.get_or_insert(error);
            }
        }
        if !self.failed.is_empty() {
            return Err(ProfileError::Thread);
        }
        failure.map_or(Ok(()), Err)
    }
}
