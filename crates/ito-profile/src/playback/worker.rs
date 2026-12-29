//! One worker owns all readers for a single binding and selection. Transfer
//! notifications wake it, but only the session may hold a transfer waiter.

use super::{
    Driver, Group, PlaybackReader, PlaybackWake, ProfileClient, ProfileError, Shared, StoreFailure,
    reader::ReadRequest,
};
use ito_domain::FileId;
use ito_fs::Root;
use ito_runtime::{
    Playback, WorkerError,
    playback::{OwnedRangeStatus, ReadTicket, ReaderId},
};
use ito_sqlite::SqliteStore;
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::{Duration, Instant},
};

type Owner<'a> = Playback<'a, SqliteStore, Root, Driver>;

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
            .map(|lease| lease.wait(now))
            .fold(review, Duration::min);
        let Some(batch) = wake.take(leases.is_empty(), wait) else {
            break;
        };
        if shared.closing.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        // Idle readers still hold drain guards. A pause or removal cannot
        // depend on a future application read to retire those guards.
        if checked.elapsed() >= Duration::from_secs(1) {
            let task = client.task(group.task);
            if matches!(
                task,
                Err(ProfileError::Closed
                    | ProfileError::Missing
                    | ProfileError::Storage(StoreFailure::Unauthorized))
            ) || task?.control_version() != group.control_version
            {
                break;
            }
            checked = Instant::now();
        }
        for open in batch {
            let reader =
                Lease::open(&mut owner, &shared, &wake, open.file).map(|(lease, reader)| {
                    leases.push(lease);
                    // A late client reply could otherwise consume a request
                    // for a successor that kept this same control version.
                    shared
                        .demand
                        .reader_opened(group.task, group.control_version);
                    reader
                });
            let _ = open.reply.try_send(reader);
        }
        leases.retain_mut(|lease| lease.service(&mut owner));
    }
    for lease in leases {
        lease.release(&mut owner);
    }
    owner.close()?;
    Ok(())
}

struct Lease {
    reader: ReaderId,
    expires: Instant,
    requests: Receiver<ReadRequest>,
    released: SyncSender<Result<(), ProfileError>>,
    pending: Option<(ReadTicket, ReadRequest)>,
}

impl Lease {
    fn open(
        owner: &mut Owner<'_>,
        shared: &Arc<Shared>,
        wake: &Arc<PlaybackWake>,
        file: FileId,
    ) -> Result<(Self, PlaybackReader), ProfileError> {
        let reader = owner.open(file)?;
        let expires = owner.lease_deadline(reader)?;
        let (send, requests) = mpsc::sync_channel(1);
        let (released, done) = mpsc::sync_channel(1);
        let lease = Self {
            reader,
            expires,
            requests,
            released,
            pending: None,
        };
        Ok((lease, PlaybackReader::new(shared, wake, send, done)))
    }

    fn wait(&self, now: Instant) -> Duration {
        let remaining = self.expires.saturating_duration_since(now);
        match &self.pending {
            Some((_, request)) => remaining
                .min(request.deadline.saturating_duration_since(now))
                .min(Duration::from_millis(25)),
            None => remaining,
        }
    }

    fn service(&mut self, owner: &mut Owner<'_>) -> bool {
        if Instant::now() >= self.expires || owner.lease_deadline(self.reader).is_err() {
            self.release(owner);
            return false;
        }
        match self.requests.try_recv() {
            Ok(request) => self.seek(owner, request),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.release(owner);
                return false;
            }
        }
        if let Some((ticket, request)) = self.pending.take() {
            if Instant::now() >= request.deadline {
                let _ = owner.cancel(ticket);
                let _ = request.reply.try_send(Ok(None));
                return true;
            }
            let response = match owner.poll_owned(ticket) {
                Ok(OwnedRangeStatus::Waiting(_))
                | Err(WorkerError::Storage(StoreFailure::Busy)) => {
                    self.pending = Some((ticket, request));
                    return true;
                }
                Ok(OwnedRangeStatus::TimedOut(_)) => Ok(None),
                Ok(OwnedRangeStatus::Ready(bytes)) => Ok(Some(bytes)),
                Err(error) => Err(error.into()),
            };
            let _ = request.reply.try_send(response);
        }
        true
    }

    fn seek(&mut self, owner: &mut Owner<'_>, request: ReadRequest) {
        // A caller can start another read as soon as its own wait times out.
        if let Some((ticket, old)) = self.pending.take() {
            let _ = owner.cancel(ticket);
            let _ = old.reply.try_send(Ok(None));
        }
        if Instant::now() >= request.deadline {
            let _ = request.reply.try_send(Ok(None));
            return;
        }
        match owner.seek(
            self.reader,
            request.offset,
            request.length,
            request.deadline,
        ) {
            Ok(ticket) => self.pending = Some((ticket, request)),
            Err(error) => {
                let _ = request.reply.try_send(Err(error.into()));
            }
        }
    }

    fn release(&self, owner: &mut Owner<'_>) {
        let _ = self
            .released
            .try_send(owner.close_reader(self.reader).map_err(Into::into));
    }
}
