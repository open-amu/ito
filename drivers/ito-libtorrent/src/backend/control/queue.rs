//! Keep one authorized but unsent command while the native worker is
//! checking or surveying. Only this worker sends it, never a lookup.

use super::super::transfer::{Change, Step};
use ito_ports::{
    control::{Action, ActionKind, Outcome},
    files::{ManagedPayload, ManagedWrite},
};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Duration,
};

use super::super::{Job, Result};
use super::{ActionState, Control, DriverError, Owner};

pub(in crate::backend) enum Queued<P> {
    Motion(Action),
    Selection(Action, Box<Change<P>>),
}

impl<P: ManagedPayload> Queued<P> {
    fn action(&self) -> Action {
        match self {
            Self::Motion(action) | Self::Selection(action, ..) => *action,
        }
    }

    pub(in crate::backend) fn cancel(self) -> Result<()> {
        match self {
            Self::Motion(_) => Ok(()),
            Self::Selection(_, change) => change.cancel(),
        }
    }
}

impl<W: ManagedWrite> Owner<W> {
    pub(in crate::backend) fn run(mut self, receiver: Receiver<Job<W>>) -> Result<()> {
        loop {
            let delay = if matches!(self.control, Control::Waiting(_)) {
                self.advance().1
            } else {
                None
            };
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
        let cancelled = match self.control {
            Control::Waiting(command) => command.cancel(),
            Control::Sent(_, ActionState::Failed(error)) => Err(error),
            Control::Idle
            | Control::Sent(
                _,
                ActionState::Inspect
                | ActionState::Applied
                | ActionState::PauseRequired
                | ActionState::NotApplied
                | ActionState::Sealed(_),
            ) => Ok(()),
        };
        cancelled.and(self.lifetime.close())
    }

    pub(super) fn schedule(&mut self, command: Queued<W::Payload>) -> Outcome {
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
            Queued::Motion(action) => {
                let result = self
                    .lifetime
                    .attachment(action.binding)
                    .and_then(|group| group.motion(action.kind == ActionKind::Pause));
                match result {
                    Ok(()) => Ok(Step::Inspect),
                    Err(DriverError::Pending) => Ok(Step::Wait),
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
