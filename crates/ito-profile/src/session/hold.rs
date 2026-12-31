//! The local obstacle and the driver's physical state have different
//! lifetimes. A database space failure can mask an outstanding file audit.

use super::*;
use ito_domain::ControlVersion;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Local {
    #[default]
    Clear,
    Files,
    Metainfo,
    Announcer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Hold {
    Normal(Local),
    Space(ControlVersion, Local),
}

impl Default for Hold {
    fn default() -> Self {
        Self::Normal(Local::Clear)
    }
}

impl Hold {
    pub(crate) fn local(self) -> Local {
        match self {
            Self::Normal(cause) | Self::Space(_, cause) => cause,
        }
    }

    pub(crate) fn full(self) -> bool {
        matches!(self, Self::Space(..))
    }

    pub(super) fn files(self) -> bool {
        self.local() == Local::Files
    }

    pub(super) fn set(&mut self, cause: Local) {
        match self {
            Self::Normal(current) | Self::Space(_, current) => *current = cause,
        }
    }

    pub(super) fn changed(&mut self, current: ControlVersion) -> bool {
        if let Self::Space(previous, cause) = *self
            && previous != current
        {
            *self = Self::Normal(cause);
            return true;
        }
        false
    }

    pub(crate) fn idle(self, task: &Task, completion: Option<Completion>) -> bool {
        if !matches!(task.creation(), Creation::Bound(..))
            || task.is_frozen()
            || matches!(task.selection(), Some(SelectionStatus::Pending(_)))
        {
            return false;
        }
        if task.rechecking() {
            // An active scan also holds the writer paused.
            return self == Self::Normal(Local::Metainfo)
                && task.desired() != Desired::Removed
                && task.confirmed_selection().is_some()
                && task.writers().all_paused();
        }
        match task.desired() {
            Desired::Run => {
                (task.latest_selection().is_some() && self == Self::Normal(Local::Files))
                    || completion.is_some_and(Completion::wanted_complete)
            }
            Desired::Paused => task.writers().all_paused(),
            Desired::Removed => false,
        }
    }
}

impl SessionWorker<'_> {
    pub(super) fn review_hold(&mut self, task: &Task, pending: bool) -> Result<(), ProfileError> {
        // The original failure can precede publication. Check our own
        // version as well as the version last visible to a resume.
        if let Hold::Space(previous, cause) = self.hold
            && previous != task.control_version()
        {
            let store = &self.shared.store;
            if store.sharing_edits(store.history(), task, previous)? {
                self.hold = Hold::Space(task.control_version(), cause);
            }
        }
        if self.hold.changed(task.control_version()) {
            self.network.invalidate();
        } else if self.hold.full()
            && !pending
            && self.inspection.is_none()
            && (!task.rechecking() || self.transfer == Transfer::WaitingForSpace)
            && self.shared.parking.take_retry(task)
        {
            // The failed transfer still blocks the route. The original
            // worker must retire with a fresh sync before replacement.
            self.hold = Hold::Normal(self.hold.local());
            self.network.invalidate();
        }
        Ok(())
    }
}
