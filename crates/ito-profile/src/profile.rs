//! The coordinator owns shutdown across all caller deadlines. Only the
//! final watermark releases the process lock. Drop signals abandonment.

mod network;
mod startup;

use crate::{
    PrincipalId, ProfileClient, ProfileError, ProfileId, Shared, ShutdownState,
    coordinator::Coordinator,
};
use ito_ports::recovery::RecoverySurvey;
use ito_runtime::Recovery;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// The owner of one open profile. Calls block and must stay off UI
/// threads. Dropping an unclosed owner requests an unclean shutdown.
/// Keep the object and retry [Self::close] after a timeout. The owner
/// joins one coordinator through one final result slot. It owns at most
/// eight sessions, four announcement workers and one playback worker per
/// active session. Close signals cancellation before awaiting their joins.
///
/// ```
/// use ito_profile::{ManagedProfile, ProfileId};
/// fn identity(profile: &ManagedProfile) -> ProfileId { profile.profile_id() }
/// ```
/// ```compile_fail
/// use ito_profile::ManagedProfile;
/// fn detach(profile: ManagedProfile) { drop(profile.coordinator); }
/// ```
pub struct ManagedProfile {
    shared: Arc<Shared>,
    coordinator: CoordinatorState,
}

enum CoordinatorState {
    Running {
        worker: JoinHandle<()>,
        finished: Receiver<Result<(), ProfileError>>,
    },
    Joined(Result<(), ProfileError>),
}

impl ManagedProfile {
    fn spawn(shared: Arc<Shared>) -> Result<Self, ProfileError> {
        let (send, finished) = mpsc::sync_channel(1);
        let worker_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("ito-profile".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Coordinator::run(&worker_shared)
                }))
                .unwrap_or(Err(ProfileError::Thread));
                if let Err(error) = &result {
                    worker_shared.fail(error.clone());
                }
                let _ = send.send(result);
            })
            .map_err(|_| ProfileError::Thread);
        let Ok(worker) = worker else {
            shared.store.close()?;
            shared.lock.cancel_startup()?;
            return Err(ProfileError::Thread);
        };
        Ok(Self {
            shared,
            coordinator: CoordinatorState::Running { worker, finished },
        })
    }

    /// Identity to compare with an optional expected value on later opens.
    pub fn profile_id(&self) -> ProfileId {
        self.shared.store.history().profile
    }

    /// Authorize a trusted host principal. Existing clients for this
    /// principal lose access. Clone the returned client to share a grant.
    pub fn client(&self, principal: PrincipalId) -> Result<ProfileClient, ProfileError> {
        self.shared.ensure_open()?;
        let scope = self.shared.store.authorize(principal)?;
        Ok(ProfileClient {
            shared: self.shared.clone(),
            scope,
        })
    }

    /// Revoke an existing authorization. A later grant has a new version.
    pub fn revoke(&self, principal: PrincipalId) -> Result<(), ProfileError> {
        self.shared.ensure_open()?;
        Ok(self.shared.store.revoke(principal)?)
    }

    /// Take an explicit local backup. The single reader is occupied until
    /// the copy finishes. Inspect the destination after an error.
    pub fn backup(&self, destination: &Path) -> Result<(), ProfileError> {
        self.shared.ensure_open()?;
        Ok(self.shared.store.backup(destination)?)
    }

    /// Supply independent evidence covering every restored session.
    /// False leaves the restore barrier in place for another survey.
    pub fn verify_restore(&self, survey: &dyn RecoverySurvey) -> Result<bool, ProfileError> {
        let shared = &self.shared;
        shared.ensure_open()?;
        Ok(Recovery::new(
            &*shared.store,
            shared.store.history(),
            survey,
            &shared.scheduler,
        )
        .verify_restore()?)
    }

    /// Stop admission and readers, then wait for all accepted work and
    /// the clean watermark. A timeout preserves the original coordinator.
    pub fn close(&mut self, timeout: Duration) -> Result<ShutdownState, ProfileError> {
        let finished = match &self.coordinator {
            CoordinatorState::Running { finished, .. } => finished,
            CoordinatorState::Joined(result) => {
                return result.clone().map(|()| ShutdownState::Clean);
            }
        };
        self.shared.stop();
        let result = match finished.recv_timeout(timeout) {
            Err(RecvTimeoutError::Timeout) => return Ok(ShutdownState::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(ProfileError::Thread),
            Ok(result) => result,
        };
        let previous = std::mem::replace(
            &mut self.coordinator,
            CoordinatorState::Joined(Err(ProfileError::Thread)),
        );
        let CoordinatorState::Running { worker, .. } = previous else {
            return Err(ProfileError::Thread);
        };
        worker.join().map_err(|_| ProfileError::Thread)?;
        self.coordinator = CoordinatorState::Joined(result.clone());
        result.map(|()| ShutdownState::Clean)
    }
}

impl Drop for ManagedProfile {
    fn drop(&mut self) {
        if matches!(self.coordinator, CoordinatorState::Running { .. }) {
            self.shared.abandoned.store(true, Ordering::Release);
            self.shared.stop();
        }
    }
}
