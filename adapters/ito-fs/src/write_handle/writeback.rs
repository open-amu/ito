//! Give Windows a head start on dirty data without sharing the driver's
//! file position or treating early writeback as a durability barrier.

#[cfg(test)]
mod tests;
mod worker;

use std::{
    fs::File,
    io, mem,
    sync::{
        Mutex,
        mpsc::{Receiver, SyncSender, TryRecvError, sync_channel},
    },
    thread::{self, JoinHandle},
};

use ito_ports::store::StoreFailure::{OutcomeUnknown, OutputFull};

use crate::{Result, object::Object};

/// One writer starts at most one worker on demand. It lends a single
/// independently opened file to each flush. The next batch must collect
/// that file before reuse or replacement. A running flush cannot be
/// cancelled. Selection changes and close call stop, with Drop as fallback.
#[derive(Default)]
pub(super) struct Writeback {
    phase: Phase,
    #[cfg(test)]
    flush: Option<Flush>,
}

#[cfg(test)]
type Flush = std::sync::Arc<dyn Fn(&File) -> io::Result<()> + Send + Sync>;

#[derive(Default)]
enum Phase {
    #[default]
    Stopped,
    Running(Worker),
    Failed,
}

/// The worker and its writer exchange one file through two single-slot
/// channels. Only success returns the file. A panic closes the reply
/// channel. Stop drains the reply, closes the file and command,
/// then joins the thread even when the last flush failed.
struct Worker {
    command: SyncSender<File>,
    // Preserve Sync. Only the writer touches the receiver, through &mut.
    reply: Mutex<Receiver<Result<File>>>,
    thread: JoinHandle<()>,
    slot: Slot,
}

enum Slot {
    Empty,
    Cached(Object, File),
    Pending(Object),
    Full,
    Failed,
}

impl Writeback {
    #[cfg(test)]
    pub(super) fn with_flush(
        flush: impl Fn(&File) -> io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            phase: Phase::Stopped,
            flush: Some(std::sync::Arc::new(flush)),
        }
    }

    pub(super) fn check(&mut self) -> Result<()> {
        self.collect(false)
    }

    pub(super) fn request(
        &mut self,
        object: Object,
        open: impl FnOnce() -> Result<File>,
    ) -> Result<()> {
        self.drain()?;
        if matches!(self.phase, Phase::Stopped) {
            // The foreground write has already happened, even if starting
            // the worker or opening the extra handle now fails.
            self.phase = Phase::Failed;
            self.phase = Phase::Running(self.start()?);
        }
        let Phase::Running(worker) = &mut self.phase else {
            return Err(OutcomeUnknown);
        };
        worker.submit(object, open)
    }

    fn start(&self) -> Result<Worker> {
        #[cfg(test)]
        if let Some(flush) = self.flush.clone() {
            return Worker::start(move |file| flush(file));
        }
        Worker::start(File::sync_all)
    }

    pub(super) fn drain(&mut self) -> Result<()> {
        self.collect(true)
    }

    fn collect(&mut self, wait: bool) -> Result<()> {
        match &mut self.phase {
            Phase::Stopped => Ok(()),
            Phase::Running(worker) => worker.collect(wait),
            Phase::Failed => Err(OutcomeUnknown),
        }
    }

    pub(super) fn stop(&mut self) -> Result<()> {
        let result = self.drain();
        match mem::replace(&mut self.phase, Phase::Failed) {
            Phase::Stopped => (),
            Phase::Running(worker) => worker.close()?,
            Phase::Failed => return Err(OutcomeUnknown),
        }
        if matches!(result, Ok(()) | Err(OutputFull)) {
            self.phase = Phase::Stopped;
        }
        result
    }
}

impl Drop for Writeback {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
