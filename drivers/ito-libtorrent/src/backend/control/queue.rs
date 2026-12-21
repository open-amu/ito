//! Keep one authorized but unsent command while the native worker is
//! checking or surveying. Only this worker sends it, never a lookup.

use ito_domain::Selection;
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
    Selection(Action, Selection, P),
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
            Self::Selection(_, _, pins) => pins.close().map_err(DriverError::Storage),
        }
    }
}

impl<W: ManagedWrite> Owner<W> {
    pub(in crate::backend) fn run(mut self, receiver: Receiver<Job<W>>) -> Result<()> {
        loop {
            if matches!(self.control, Control::Waiting(_)) {
                self.advance();
            }
            let job = if matches!(self.control, Control::Waiting(_)) {
                match receiver.recv_timeout(Duration::from_millis(10)) {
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
                | ActionState::NotApplied
                | ActionState::Sealed(_),
            ) => Ok(()),
        };
        cancelled.and(self.lifetime.close())
    }

    pub(super) fn schedule(&mut self, command: Queued<W::Payload>) -> Outcome {
        self.control = Control::Waiting(command);
        self.advance()
    }

    fn advance(&mut self) -> Outcome {
        let Control::Waiting(command) = std::mem::replace(&mut self.control, Control::Idle) else {
            return Outcome::Unknown;
        };
        let action = command.action();
        let result = match self.lifetime.access(action.binding).and_then(|live| {
            let observation = live.pump()?;
            Ok((live, observation.checked && observation.idle))
        }) {
            Ok((_, false)) => {
                self.control = Control::Waiting(command);
                return Outcome::Unknown;
            }
            Ok((live, true)) => match command {
                Queued::Motion(action) => {
                    live.pause(action.kind == ActionKind::Pause).map(|_| true)
                }
                Queued::Selection(_, selection, pins) => live.assign(&selection, pins),
            },
            Err(error) => {
                let _ = command.cancel();
                Err(error)
            }
        };
        let (state, outcome) = match result {
            Ok(true) => (ActionState::Inspect, Outcome::Unknown),
            Ok(false) => (ActionState::NotApplied, Outcome::NotApplied),
            Err(error) => (ActionState::Failed(error), Outcome::Unknown),
        };
        self.control = Control::Sent(action, state);
        outcome
    }
}
