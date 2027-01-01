//! Keep one authorized but unsent command while the native worker is
//! checking or surveying. Only this worker sends it, never a lookup.

use super::super::transfer::{Change, Step};
use ito_ports::{
    control::{Action, ActionKind, Outcome},
    files::{ManagedPayload, ManagedWrite},
    store::StoreFailure,
};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use super::super::{Job, Result};
use super::{ActionState, Control, DriverError, Owner, stop::Stop};

pub(in crate::backend) enum Queued<P> {
    Motion(Action),
    Selection(Action, Box<Change<P>>),
    Stop(Action, Box<Stop<P>>),
}

impl<P: ManagedPayload> Queued<P> {
    pub(super) fn action(&self) -> Action {
        match self {
            Self::Motion(action) | Self::Selection(action, ..) | Self::Stop(action, _) => *action,
        }
    }

    pub(in crate::backend) fn cancel(self) -> Result<()> {
        match self {
            Self::Motion(_) => Ok(()),
            Self::Selection(_, change) => change
                .into_pins()
                .map_or(Ok(()), ManagedPayload::close)
                .map_err(DriverError::Storage),
            Self::Stop(_, stop) => stop.cancel(),
        }
    }
}

impl<P: ManagedPayload> Control<P> {
    pub(super) fn permits(&self, next: Action) -> bool {
        let previous = match self {
            Self::Idle => return true,
            Self::Waiting(command) => command.action(),
            Self::Sent(action, _) => *action,
        };
        if next.id <= previous.id
            || next.binding != previous.binding
            || next.history != previous.history
        {
            return false;
        }
        !self.blocks_payload()
            || (next.kind == ActionKind::Stop && matches!(previous.kind, ActionKind::Select(_)))
    }
}

impl<W: ManagedWrite> Owner<W> {
    pub(in crate::backend) fn run(mut self, receiver: Receiver<Job<W>>) -> Result<()> {
        loop {
            let busy = self.service_disk();
            let mut delay = if matches!(self.control, Control::Waiting(_)) {
                self.advance().1
            } else {
                None
            };
            // An otherwise idle transfer still owns a renewable gateway
            // lease. Wake only its existing owner and preserve faster work.
            if self.lifetime.service_listener(self.shutdown.fenced()) {
                let tick = Duration::from_millis(100);
                delay = Some(delay.map_or(tick, |other| other.min(tick)));
            }
            // A request published since the drain is served before waiting.
            if busy || self.disk.raised() {
                delay = Some(Duration::ZERO);
            }
            let job = if let Some(delay) = delay {
                match receiver.recv_timeout(delay) {
                    Ok(job) => job,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(job) = receiver.recv() else { break };
                job
            };
            job(&mut self);
        }
        self.control.cancel().and(self.lifetime.close())
    }

    // Start the bound transfer's watcher once, then drain the tickets it
    // reported. Between jobs this equals a host pump of disk tickets only.
    // True if a full page suggests more tickets are waiting.
    fn service_disk(&mut self) -> bool {
        // Consume first, so a signal outliving its transfer cannot spin.
        let raised = self.disk.take();
        let Some(live) = self.lifetime.ready() else {
            return false;
        };
        let started = live.watch(&self.disk);
        (raised || started) && live.drain()
    }

    pub(super) fn schedule(&mut self, command: Queued<W::Payload>) -> Outcome {
        if let Some(live) = self.lifetime.ready() {
            live.retire_listener_choice();
        }
        self.control = Control::Waiting(command);
        self.advance().0
    }

    // Yield to any waiting owner job between pieces. Only an outstanding
    // native operation needs a timer before the next poll.
    fn advance(&mut self) -> (Outcome, Option<Duration>) {
        let Control::Waiting(mut command) = std::mem::replace(&mut self.control, Control::Idle)
        else {
            return (Outcome::Unknown, None);
        };
        let action = command.action();
        let result = match &mut command {
            Queued::Stop(_, stop) => {
                match stop.poll(Instant::now(), || self.lifetime.stop_writes(action.binding)) {
                    Err(DriverError::Pending) => Ok(Step::Wait),
                    result => {
                        let receipt = match result {
                            Ok(total) => ActionState::Sealed(total),
                            Err(error) => ActionState::Failed(error),
                        };
                        self.control = Control::Sent(action, receipt);
                        return (Outcome::Unknown, None);
                    }
                }
            }
            Queued::Motion(action) => {
                let result = self
                    .lifetime
                    .attachment(action.binding)
                    .and_then(|group| group.motion(action.kind == ActionKind::Pause));
                match result {
                    Ok(()) => Ok(Step::Inspect),
                    Err(DriverError::Pending) => Ok(Step::Wait),
                    // The failed ticket is observed before native.pause.
                    // A later inspection failure cannot take this path.
                    Err(DriverError::Storage(
                        StoreFailure::Unauthorized
                        | StoreFailure::Unavailable
                        | StoreFailure::OutputFull,
                    )) if self.lifetime.ready().is_some_and(|live| live.lost_access()) => {
                        Ok(Step::Refused)
                    }
                    Err(error) => Err(error),
                }
            }
            Queued::Selection(_, change) => match self.lifetime.access(action.binding) {
                Ok(live) => change.advance(live),
                Err(DriverError::Pending) => Ok(Step::Refused),
                Err(error) => Err(error),
            },
        };
        let (state, outcome) = match result {
            Ok(step @ (Step::Wait | Step::Continue)) => {
                self.control = Control::Waiting(command);
                let delay = if matches!(step, Step::Wait) {
                    Duration::from_millis(10)
                } else {
                    Duration::ZERO
                };
                return (Outcome::Unknown, Some(delay));
            }
            Ok(Step::Inspect) => (ActionState::Inspect, Outcome::Unknown),
            Ok(Step::InterruptedSelection(cause)) => {
                (ActionState::InterruptedSelection(cause), Outcome::Unknown)
            }
            Ok(step @ (Step::Refused | Step::PauseRequired)) => match command.cancel() {
                Ok(()) if matches!(step, Step::PauseRequired) => {
                    (ActionState::PauseRequired, Outcome::PauseRequired)
                }
                Ok(()) => (ActionState::NotApplied, Outcome::NotApplied),
                Err(error) => (ActionState::Failed(error), Outcome::Unknown),
            },
            Err(error) => {
                let _ = command.cancel();
                (ActionState::Failed(error), Outcome::Unknown)
            }
        };
        self.control = Control::Sent(action, state);
        (outcome, None)
    }
}
