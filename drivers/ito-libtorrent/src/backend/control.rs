//! One monotonic command stream per binding. Only the original action
//! can inspect an outstanding effect. A lookup never repeats a mutation.

mod queue;
use queue::Queued;
mod selection;
mod stop;

use super::{DriverError, Libtorrent, Owner};
use ito_ports::{
    control::{Action, ActionKind, ControlDriver, Outcome, Report, StopPageRequest},
    files::ManagedWrite,
    store::StoreFailure,
};

pub(super) enum Control<P> {
    Idle,
    Waiting(Queued<P>),
    Sent(Action, ActionState),
}

#[derive(Clone, Copy)]
pub(super) enum ActionState {
    Inspect,
    Applied,
    NotApplied,
    PauseRequired,
    Sealed(usize),
    InterruptedSelection(StoreFailure),
    Failed(DriverError),
}

impl<P> Control<P> {
    pub(super) fn waiting_for_space(&self) -> bool {
        matches!(self, Self::Waiting(Queued::Selection(_, change)) if change.waiting_for_space())
    }

    /// Native I/O can be idle between two retained pieces. Report work
    /// still owned by the control thread, including any terminal failure.
    pub(super) fn settled(&self) -> super::Result<bool> {
        match self {
            Self::Waiting(_) => Ok(false),
            Self::Sent(_, ActionState::InterruptedSelection(cause)) => {
                Err(DriverError::Storage(*cause))
            }
            Self::Sent(_, ActionState::Failed(error)) => Err(*error),
            Self::Idle
            | Self::Sent(
                _,
                ActionState::Inspect
                | ActionState::Applied
                | ActionState::PauseRequired
                | ActionState::NotApplied
                | ActionState::Sealed(_),
            ) => Ok(true),
        }
    }

    pub(super) fn blocks_payload(&self) -> bool {
        match self {
            Self::Idle
            | Self::Sent(
                _,
                ActionState::Applied | ActionState::PauseRequired | ActionState::NotApplied,
            ) => false,
            Self::Waiting(_)
            | Self::Sent(
                _,
                ActionState::Inspect
                | ActionState::Sealed(_)
                | ActionState::InterruptedSelection(_)
                | ActionState::Failed(_),
            ) => true,
        }
    }
}

impl<W: ManagedWrite> Owner<W> {
    fn accepts(&self, action: Action) -> bool {
        !self.shutdown.fenced()
            && self.history == action.history
            && self.lifetime.owns(action.binding)
            && action.legacy_stop_attempt.is_none()
            && self.control.permits(action)
    }

    fn inspect(&mut self, action: Action, page: StopPageRequest) -> Outcome {
        let Control::Sent(original, receipt) = self.control else {
            return Outcome::Unknown;
        };
        if original != action {
            return Outcome::Unknown;
        }
        match receipt {
            ActionState::PauseRequired => return Outcome::PauseRequired,
            ActionState::NotApplied => return Outcome::NotApplied,
            ActionState::InterruptedSelection(_) | ActionState::Failed(_) => {
                return Outcome::Unknown;
            }
            ActionState::Sealed(total) => return stop::page(total, page),
            ActionState::Applied if !matches!(action.kind, ActionKind::Select(_)) => {
                return Outcome::Applied;
            }
            ActionState::Applied | ActionState::Inspect => {}
        }
        if matches!(action.kind, ActionKind::Pause | ActionKind::Resume) {
            let observed = self
                .lifetime
                .attachment(action.binding)
                .and_then(|group| group.observed_pause());
            if observed != Ok(action.kind == ActionKind::Pause) {
                return Outcome::Unknown;
            }
            self.control = Control::Sent(action, ActionState::Applied);
            return Outcome::Applied;
        }
        let Ok(live) = self.lifetime.access(action.binding) else {
            return Outcome::Unknown;
        };
        let Ok(snapshot) = live.pump() else {
            return Outcome::Unknown;
        };
        if !snapshot.checked || !snapshot.idle {
            return Outcome::Unknown;
        }
        let outcome = match action.kind {
            ActionKind::Select(key) if live.selected(key, &snapshot) => Outcome::Selected {
                enabled: snapshot.files.iter().map(|f| f.enabled).collect(),
            },
            ActionKind::Stop | ActionKind::Select(_) | ActionKind::Pause | ActionKind::Resume => {
                return Outcome::Unknown;
            }
        };
        self.control = Control::Sent(action, ActionState::Applied);
        outcome
    }
}

impl<W: ManagedWrite> ControlDriver for Libtorrent<W> {
    fn control(&self, action: Action, page: StopPageRequest) -> Report {
        let outcome = self
            .call(move |owner| {
                if matches!(action.kind, ActionKind::Select(_)) {
                    return Outcome::Unknown;
                }
                if owner.accepts(action) {
                    if action.kind == ActionKind::Stop {
                        // Always retire the native session, even if a candidate
                        // group cannot prove closure. Both proofs are required.
                        let stop = owner.control.stop();
                        owner.schedule(Queued::Stop(action, Box::new(stop)));
                    } else {
                        return owner.schedule(Queued::Motion(action));
                    }
                }
                owner.inspect(action, page)
            })
            .unwrap_or(Outcome::Unknown);
        Report { action, outcome }
    }

    fn inspect_control(&self, action: Action, page: StopPageRequest) -> Report {
        let outcome = self
            .call(move |owner| owner.inspect(action, page))
            .unwrap_or(Outcome::Unknown);
        Report { action, outcome }
    }
}
