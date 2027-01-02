//! One worker owns all readers for a single binding and selection. Transfer
//! notifications wake it, but only the session may hold a transfer waiter.

mod admission;
mod direct;
mod lease;
#[cfg(test)]
mod tests;

use super::{
    Driver, Group, PlaybackReader, PlaybackWake, PlaybackWorker, ProfileClient, ProfileError,
    Readers, Shared, StoreFailure, WorkerSlot, wake,
};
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

fn run(
    shared: Arc<Shared>,
    driver: Option<Arc<Driver>>,
    group: Group,
    wake: Arc<PlaybackWake>,
) -> Result<(), ProfileError> {
    let _exit = Exit(Arc::clone(&wake));
    let root = crate::reading::reread(&shared, || shared.output(group.task))?.root;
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
    let mut recheck = direct::Check::default();
    let mut delay = Duration::ZERO;
    let result = loop {
        let now = Instant::now();
        let review = Duration::from_secs(1).saturating_sub(now.saturating_duration_since(checked));
        let wait = leases
            .iter()
            .map(|lease| lease.wait(&owner, now))
            .fold(review, Duration::min);
        let checking = wake.rechecking() && !recheck.finished();
        let wait = if checking { wait.min(delay) } else { wait };
        let Some(batch) = wake.take(leases.is_empty() && !checking, wait) else {
            break Ok(());
        };
        if shared.closing.load(Ordering::Acquire) {
            break Ok(());
        }
        // Idle readers still hold drain guards. A pause or removal cannot
        // depend on a future application read to retire those guards.
        if checked.elapsed() >= Duration::from_secs(1) {
            match current(client.task(group.task), group.control_version) {
                Ok(true) => {}
                Ok(false) => break Ok(()),
                Err(error) => break Err(error),
            }
            checked = Instant::now();
        }
        for open in batch {
            let reader = open.check().and_then(|()| {
                let (lease, reader) = Lease::open(&mut owner, &wake, open.file.file_id())?;
                leases.push(lease);
                // A caller can abandon the open while the file system
                // is blocked. Its reply must not consume newer demand.
                open.check()?;
                if let super::ReaderFile::Export(grant) = open.file {
                    client.check_export(grant)?;
                    // No piece alert exists for an empty member. Audit the
                    // live writer's actual pins as direct open already does.
                    if grant.file.length() == 0
                        && let Some(driver) = driver.as_ref()
                    {
                        let task = client.task(group.task)?;
                        if grant.execution() != task.execution()
                            || grant.control_version != task.control_version()
                        {
                            return Err(ProfileError::ReaderClosed);
                        }
                        driver.check_transfer_files(&task)?;
                    }
                } else {
                    // Consume demand here, before a late reply can displace
                    // a successor's request. Exports have no such demand.
                    shared.demand.reader_opened(
                        group.task,
                        group.control_version,
                        open.file.file_id(),
                    );
                }
                Ok(reader)
            });
            if let Some(review) = &direct {
                review.opened(open.file.file_id(), reader.as_ref().err());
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
        if let Some(review) = &direct
            && wake.rechecking()
            && !recheck.finished()
            && wake.termination().is_none()
        {
            delay = match review.check(&mut recheck, &mut owner) {
                Ok(wait) => wait,
                Err(error) => break Err(error),
            };
        }
        #[cfg(test)]
        if let Some((_, done)) = advance {
            done.send(()).expect("expiry turn");
        }
    };
    for lease in leases {
        lease.release(&mut owner);
    }
    result.and(owner.close().map_err(ProfileError::from))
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
