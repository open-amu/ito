//! One worker owns all readers for a single binding and selection. Transfer
//! notifications wake it, but only the session may hold a transfer waiter.

mod lease;
#[cfg(test)]
mod tests;

use super::{Driver, Group, PlaybackWake, ProfileClient, ProfileError, Shared, StoreFailure};
use lease::Lease;
use std::{
    sync::{Arc, atomic::Ordering},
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

pub(super) fn run(
    shared: Arc<Shared>,
    driver: Arc<Driver>,
    group: Group,
    wake: Arc<PlaybackWake>,
) -> Result<(), ProfileError> {
    let _exit = Exit(Arc::clone(&wake));
    let root = shared.root()?;
    let files = shared.files(&root);
    let mut owner = files.playback(group.scope, group.task, group.selection, &*driver)?;
    let client = ProfileClient {
        shared: Arc::clone(&shared),
        scope: group.scope,
    };
    let mut leases: Vec<Lease> = Vec::new();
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
            let _ = open.reply.try_send(reader);
        }
        #[cfg(test)]
        let advance = wake.advance.lock().expect("test clock").take();
        leases.retain_mut(|lease| {
            let now = Instant::now();
            #[cfg(test)]
            let now = advance.as_ref().map_or(now, |(fixed, _)| *fixed);
            lease.service(&mut owner, now)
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
