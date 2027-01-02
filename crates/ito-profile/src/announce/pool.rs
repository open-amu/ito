//! At most one borrowed driver per task. Neither a key lookup nor a
//! network wait can hold a queue lock or block another task's stop.

#[cfg(test)]
mod tests;

use crate::ProfileError;
use ito_domain::TaskId;
use ito_ports::store::StoreFailure;
use std::{
    collections::VecDeque,
    mem,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

const WORKERS: usize = 4;
const TASKS: usize = crate::SESSIONS.get() as usize;

type Work = Box<dyn FnOnce(&AtomicBool, usize) -> usize + Send>;

/// A profile owns four workers and at most eight queued or running tasks
/// combined. Stop cancels one borrow. Close discards pending work, signals
/// running calls and wakes all workers. Join reclaims them after cancellation.
pub(crate) struct Announcers {
    queue: Arc<Queue>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Default)]
struct Queue {
    work: Mutex<Worklist>,
    ready: Condvar,
}

#[derive(Default)]
struct Worklist {
    closed: bool,
    pending: VecDeque<(TaskId, Work)>,
    running: Vec<(TaskId, Arc<AtomicBool>)>,
    // A failed worker is never replaced, so at most WORKERS tasks are here.
    failed: Vec<TaskId>,
    // Keep only a rotation offset across turns, never grants or endpoints.
    cursors: VecDeque<(TaskId, usize)>,
}

fn active(work: &Worklist, task: TaskId) -> bool {
    work.pending.iter().any(|x| x.0 == task) || work.running.iter().any(|x| x.0 == task)
}

impl Announcers {
    pub(crate) fn new() -> Result<Self, ProfileError> {
        let mut pool = Self {
            queue: Arc::default(),
            workers: Mutex::default(),
        };
        let workers = pool.workers.get_mut().map_err(|_| ProfileError::Thread)?;
        for _ in 0..WORKERS {
            let queue = pool.queue.clone();
            let worker = thread::Builder::new()
                .name("ito-announce".into())
                .spawn(move || queue.run())
                .map_err(|_| ProfileError::Thread)?;
            workers.push(worker);
        }
        Ok(pool)
    }

    // The caller holds the same per-task edit as submit. A queued job
    // retains its place until a worker takes it or stop cancels it.
    pub(crate) fn idle(&self, task: TaskId) -> Result<(), ProfileError> {
        let work = self.queue.work.lock().map_err(|_| ProfileError::Thread)?;
        match (work.closed, active(&work, task)) {
            (true, _) => Err(ProfileError::Closed),
            (false, true) => Err(StoreFailure::Busy.into()),
            (false, false) => Ok(()),
        }
    }

    pub(super) fn enqueue(
        &self,
        task: TaskId,
        announce: impl FnOnce(&AtomicBool, usize) -> usize + Send + 'static,
    ) -> Result<(), ProfileError> {
        let mut work = self.queue.work.lock().map_err(|_| ProfileError::Thread)?;
        if work.closed {
            return Err(ProfileError::Closed);
        }
        if work.failed.len() == WORKERS || work.failed.contains(&task) {
            return Err(ProfileError::Thread);
        }
        if active(&work, task) {
            return Ok(());
        }
        if work.pending.len() + work.running.len() >= TASKS {
            return Err(StoreFailure::Busy.into());
        }
        work.pending.push_back((task, Box::new(announce)));
        self.queue.ready.notify_one();
        Ok(())
    }

    pub(crate) fn stop(&self, task: TaskId) -> Result<(), ProfileError> {
        let mut work = self.queue.work.lock().map_err(|_| ProfileError::Thread)?;
        if let Some((_, cancel)) = work.running.iter().find(|x| x.0 == task) {
            cancel.store(true, Ordering::Release);
            return Err(StoreFailure::Busy.into());
        }
        work.cursors.retain(|x| x.0 != task);
        let removed = work
            .pending
            .iter()
            .position(|x| x.0 == task)
            .and_then(|index| work.pending.remove(index));
        drop(work);
        drop(removed);
        Ok(())
    }

    pub(crate) fn close(&self) {
        let queue = &*self.queue;
        let mut work = queue.work.lock().unwrap_or_else(PoisonError::into_inner);
        work.closed = true;
        for (_, cancel) in &work.running {
            cancel.store(true, Ordering::Release);
        }
        let pending = mem::take(&mut work.pending);
        queue.ready.notify_all();
        drop(work);
        drop(pending);
    }

    pub(crate) fn join(&self) -> Result<(), ProfileError> {
        self.close();
        let workers = mem::take(&mut *self.workers.lock().map_err(|_| ProfileError::Thread)?);
        let mut result = Ok(());
        for worker in workers {
            // Fallback drop can run on the last borrower after abandonment.
            if worker.thread().id() != thread::current().id() && worker.join().is_err() {
                result = Err(ProfileError::Thread);
            }
        }
        result
    }
}

impl Drop for Announcers {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

impl Queue {
    fn run(&self) {
        loop {
            let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
            let (task, announce) = loop {
                if work.closed {
                    return;
                }
                if let Some(next) = work.pending.pop_front() {
                    break next;
                }
                work = self
                    .ready
                    .wait(work)
                    .unwrap_or_else(PoisonError::into_inner);
            };
            let cancel = Arc::new(AtomicBool::new(false));
            work.running.push((task, cancel.clone()));
            let cursor = work.cursors.iter().find(|x| x.0 == task).map_or(0, |x| x.1);
            drop(work);

            // A stop may only succeed once all captured driver references
            // have gone, including when a host-supplied callback panics.
            let result = catch_unwind(AssertUnwindSafe(|| announce(&cancel, cursor)));
            let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
            work.running.retain(|x| x.0 != task);
            let cursor = match result {
                Ok(next) => next,
                Err(payload) => {
                    work.failed.push(task);
                    drop(work);
                    resume_unwind(payload)
                }
            };
            work.cursors.retain(|x| x.0 != task);
            if !cancel.load(Ordering::Acquire) {
                if work.cursors.len() == TASKS {
                    work.cursors.pop_front();
                }
                work.cursors.push_back((task, cursor));
            }
        }
    }
}
