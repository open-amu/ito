//! One caller's local readers share verified piece requests. The host
//! serializes this object with its controls and polls while work is pending.

mod demand;
mod direct;
use direct::Direct;
mod input;
pub use input::PlaybackInput;
mod lease;
mod owned;
mod reader;
#[cfg(test)]
mod tests;
mod window;

use crate::{
    WorkerError,
    scheduler::{Registration, Scheduler},
};
use demand::Flights;
use ito_domain::{ByteRange, SelectionKey, TaskId};
use ito_ports::{
    acceptance::Scope,
    files::PayloadRoot,
    playback::{PlaybackDriver, PlaybackStore, ReadId},
    session::DriverResolver,
    store::StoreFailure,
};
pub use owned::{OwnedRangeStatus, PlaybackBuffer};
use reader::Reader;
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

/// The caller's opaque local file lease. It cannot name a different reader
/// after close, including in another playback group in this process.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ReaderId(NonZeroU64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WindowGeneration(NonZeroU64);

/// A particular seek. Replacing a window invalidates all copies immediately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadTicket {
    reader: ReaderId,
    window_generation: WindowGeneration,
}

impl ReadTicket {
    fn issue(reader: ReaderId, previous: Option<WindowGeneration>) -> Result<Self, StoreFailure> {
        let last = previous.map_or(0, |generation| generation.0.get());
        let next = last
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(StoreFailure::OutOfRange)?;
        Ok(Self {
            reader,
            window_generation: WindowGeneration(next),
        })
    }
}

/// A complete borrow or the first still-missing file-local slice. Ready data
/// stays charged to the owner until replacement, cancellation or close.
#[derive(Debug, Eq, PartialEq)]
pub enum RangeStatus<'a> {
    /// Continue polling the same ticket, without issuing another seek.
    Waiting(ByteRange),
    /// The old window has stopped requesting data. Seek again to retry.
    TimedOut(ByteRange),
    /// Only the authorized interval. Copy or consume before the next call.
    Ready(&'a [u8]),
}

// Readers and driver requests must remain unique across replacement workers.
// try_update returns the previous value. The last valid serial is issued
// exactly once, then the counter stays exhausted.
fn issue_serial(last: &AtomicU64) -> Option<u64> {
    let increment = |value: u64| value.checked_add(1);
    last.try_update(Ordering::Relaxed, Ordering::Relaxed, increment)
        .ok()
        .and_then(increment)
}

fn next_read_id() -> Result<ReadId, StoreFailure> {
    static LAST_READ: AtomicU64 = AtomicU64::new(0);
    issue_serial(&LAST_READ)
        .and_then(ReadId::new)
        .ok_or(StoreFailure::OutOfRange)
}

impl ReaderId {
    fn issue() -> Result<Self, StoreFailure> {
        static LAST_READER: AtomicU64 = AtomicU64::new(0);
        issue_serial(&LAST_READER)
            .and_then(NonZeroU64::new)
            .map(Self)
            .ok_or(StoreFailure::OutOfRange)
    }
}

// Registration excludes competing owners even during the final file audit.
// A direct registration always owns exactly one shared proof and cache.
enum Active<H> {
    Writer {
        _registration: Registration,
    },
    Direct {
        state: Box<Direct<H>>,
        _registration: Registration,
    },
}

/// A single task's playback owner. Construct through [crate::Files::playback].
/// Readers of a direct source share one pinned group. Each reader has a 30-second lease.
/// A successful owned delivery renews that lease for another 30 seconds. Each
/// has at most one 8 MiB window. At most eight native requests are outstanding
/// here. The profile scheduler shares one delivery budget across all tasks.
/// Close readers explicitly. Drop revokes remaining interests synchronously.
#[must_use]
pub struct Playback<
    'a,
    S: PlaybackStore,
    F: PayloadRoot,
    R: DriverResolver<Driver: PlaybackDriver> + ?Sized,
> {
    store: &'a S,
    root: &'a F,
    scheduler: &'a Scheduler,
    input: PlaybackInput<'a, R>,
    active: Option<Active<F::ReadGroup>>,
    scope: Scope,
    task: TaskId,
    selection: SelectionKey,
    readers: BTreeMap<ReaderId, Reader<Option<F::PayloadGuard>>>,
    flights: Flights,
}

impl<'a, S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'a, S, F, R>
{
    pub(crate) fn new(
        store: &'a S,
        root: &'a F,
        scheduler: &'a Scheduler,
        input: PlaybackInput<'a, R>,
        scope: Scope,
        task: TaskId,
        selection: SelectionKey,
    ) -> Self {
        Self {
            store,
            root,
            scheduler,
            input,
            active: None,
            scope,
            task,
            selection,
            readers: BTreeMap::new(),
            flights: Flights::default(),
        }
    }

    /// Cancel all pending windows and give up every physical lease. If a
    /// driver is unavailable it still owns cleanup of its bounded requests.
    pub fn close(mut self) -> Result<(), WorkerError> {
        self.clear()
    }

    fn clear(&mut self) -> Result<(), WorkerError> {
        self.readers.clear();
        let result = self.refresh();
        if self.flights.is_empty() {
            self.release_group()?;
        }
        result
    }
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized> Drop
    for Playback<'_, S, F, R>
{
    fn drop(&mut self) {
        let _ = self.clear();
    }
}
