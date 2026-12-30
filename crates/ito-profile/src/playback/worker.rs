//! One worker owns all readers for a single binding and selection. Transfer
//! notifications wake it, but only the session may hold a transfer waiter.

mod direct;
mod lease;
#[cfg(test)]
mod tests;

use super::{
    Driver, FileId, Group, PlaybackReader, PlaybackWake, PlaybackWorker, ProfileClient,
    ProfileError, Readers, Shared, StoreFailure, WorkerSlot, wake,
};
use lease::Lease;
use std::{
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

// A panic or setup failure must disconnect even opens queued behind the
// failed call. The session still owns the join handle and sees the error.
struct Exit(Arc<PlaybackWake>);

impl Drop for Exit {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn run(
    shared: Arc<Shared>,
    driver: Option<Arc<Driver>>,
    group: Group,
    wake: Arc<PlaybackWake>,
) -> Result<(), ProfileError> {
    let _exit = Exit(Arc::clone(&wake));
    let root = shared.root()?;
    let files = shared.files(&root);
    use ito_runtime::playback::PlaybackInput;
    let input = match driver.as_deref() {
        Some(driver) => PlaybackInput::Writer(driver),
        None => PlaybackInput::direct::<ito_libtorrent::sources::PieceHashes>(),
    };
    let mut owner = files.playback(group.scope, group.task, group.selection, input)?;
    let client = ProfileClient {
        shared: Arc::clone(&shared),
        scope: group.scope,
    };
    let mut leases: Vec<Lease> = Vec::new();
    let direct = group
        .direct
        .then(|| direct::Review::new(&shared, group, &wake));
    let mut checked = Instant::now();
    loop {
        let now = Instant::now();
        let review = Duration::from_secs(1).saturating_sub(now.saturating_duration_since(checked));
        let wait = leases
            .iter()
            .map(|lease| lease.wait(&owner, now))
            .fold(review, Duration::min);
        let Some(batch) = wake.take(leases.is_empty(), wait) else {
            break;
        };
        if shared.closing.load(Ordering::Acquire) {
            break;
        }
        // Idle readers still hold drain guards. A pause or removal cannot
        // depend on a future application read to retire those guards.
        if checked.elapsed() >= Duration::from_secs(1) {
            if !current(client.task(group.task), group.control_version)? {
                break;
            }
            checked = Instant::now();
        }
        for open in batch {
            let reader = open.check().and_then(|()| {
                let (lease, reader) = Lease::open(&mut owner, &wake, open.file)?;
                leases.push(lease);
                // A caller can abandon the open while the file system
                // is blocked. Its reply must not consume newer demand.
                open.check()?;
                // A late client reply could otherwise consume a request
                // for a successor that kept this same control version.
                shared
                    .demand
                    .reader_opened(group.task, group.control_version);
                Ok(reader)
            });
            if let Some(review) = &direct {
                review.opened(open.file, reader.as_ref().err());
            }
            let _ = open.reply.try_send(reader);
        }
        #[cfg(test)]
        let advance = wake.advance.lock().expect("test clock").take();
        leases.retain_mut(|lease| {
            let now = Instant::now();
            #[cfg(test)]
            let now = advance.as_ref().map_or(now, |(fixed, _)| *fixed);
            lease.service(&mut owner, now, direct.as_ref())
        });
        #[cfg(test)]
        if let Some((_, done)) = advance {
            done.send(()).expect("expiry turn");
        }
    }
    for lease in leases {
        lease.release(&mut owner);
    }
    owner.close()?;
    Ok(())
}

fn current(
    task: Result<crate::Task, ProfileError>,
    expected: crate::ControlVersion,
) -> Result<bool, ProfileError> {
    match task {
        Ok(task) => Ok(task.control_version() == expected),
        // This review only retires idle readers. A missed review cannot
        // authorize a seek or delivery. Those always consult the store.
        Err(ProfileError::Storage(StoreFailure::Busy)) => Ok(true),
        Err(
            ProfileError::Closed
            | ProfileError::Missing
            | ProfileError::Storage(StoreFailure::Unauthorized),
        ) => Ok(false),
        Err(error) => Err(error),
    }
}

impl Readers {
    pub(super) fn enqueue(
        &self,
        shared: &Arc<Shared>,
        group: Group,
        file: FileId,
        deadline: std::time::Instant,
        reader: Option<&PlaybackReader>,
    ) -> Result<wake::OpenReply, ProfileError> {
        let mut sessions = self.0.lock().map_err(|_| ProfileError::Thread)?;
        if shared.closing.load(Ordering::Acquire) {
            return Err(ProfileError::Closed);
        }
        if group.direct {
            Self::admit_direct(&mut sessions, group.task)?;
        }
        let session = sessions
            .get_mut(&group.task.get())
            .ok_or(StoreFailure::Busy)?;
        if session.driver.is_none() != group.direct {
            return Err(StoreFailure::Busy.into());
        }
        session.worker.reap()?;
        let result = match &session.worker {
            WorkerSlot::Failed => return Err(ProfileError::Thread),
            WorkerSlot::Stopping => return Err(StoreFailure::Busy.into()),
            WorkerSlot::Active(worker) => {
                if worker.group != group {
                    worker
                        .wake
                        .supersede(worker.group.control_version, group.control_version);
                    return Err(StoreFailure::Busy.into());
                }
                worker.wake.open(file, deadline, reader)?
            }
            WorkerSlot::Idle => {
                let wake = Arc::new(PlaybackWake::default());
                let waiter = wake.open(file, deadline, reader)?;
                let owner = Arc::clone(shared);
                let driver = session.driver.clone();
                let signal = Arc::clone(&wake);
                let join = thread::Builder::new()
                    .name("ito-playback".into())
                    .spawn(move || run(owner, driver, group, signal))
                    .map_err(|_| ProfileError::Thread)?;
                session.worker = WorkerSlot::Active(PlaybackWorker { group, wake, join });
                waiter
            }
        };
        Ok(result)
    }
}
