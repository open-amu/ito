//! The coordinator owns shutdown across all caller deadlines. Only the
//! final watermark releases the process lock. Drop signals abandonment.

mod network;
mod quota;
mod shutdown;
mod startup;
#[cfg(test)]
mod tests;

use crate::{
    PrincipalId, ProfileClient, ProfileError, ProfileId, Shared, ShutdownState,
    coordinator::Coordinator,
};
use ito_ports::recovery::RecoverySurvey;
use ito_runtime::Recovery;
use std::{
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::Ordering,
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
};

/// The owner of one open profile. Calls block and must stay off UI
/// threads. Share it across threads with [Arc]. Dropping the last owner
/// without [Self::shutdown] requests an unclean shutdown. The owner
/// joins one coordinator through one final result slot. It owns at most
/// eight sessions, four announcement workers and one playback worker per
/// active session. Shutdown signals cancellation before awaiting their joins.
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
    coordinator: Mutex<CoordinatorState>,
    changed: Condvar,
}

enum CoordinatorState {
    Running {
        worker: JoinHandle<()>,
        finished: Receiver<Result<(), ProfileError>>,
    },
    Waiting,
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
            coordinator: Mutex::new(CoordinatorState::Running { worker, finished }),
            changed: Condvar::new(),
        })
    }

    /// Identity to compare with an optional expected value on later opens.
    pub fn profile_id(&self) -> ProfileId {
        self.shared.store.history().profile
    }

    /// Authorize a trusted host principal. Existing clients for this
    /// principal lose access. Clone the returned client to share a grant.
    pub fn client(&self, principal: PrincipalId) -> Result<ProfileClient, ProfileError> {
        self.shared.call(|| {
            let scope = self.shared.store.authorize(principal)?;
            Ok(ProfileClient {
                shared: self.shared.clone(),
                scope,
            })
        })
    }

    /// Revoke an existing authorization. A later grant has a new version.
    pub fn revoke(&self, principal: PrincipalId) -> Result<(), ProfileError> {
        self.shared
            .call(|| Ok(self.shared.store.revoke(principal)?))
    }

    /// Initialize the profile keys or replace the encryption key for future
    /// additions. Keep every old slot for current tasks and backups. A failed
    /// insertion may leave an unused key. Never remove or reuse that slot.
    /// On an unknown publication outcome, reopen before requesting a new rotation.
    pub fn rotate_key(&self) -> Result<crate::KeyVersion, ProfileError> {
        let mut inserted = None;
        self.shared.call(|| {
            let _admission = self.shared.scheduler.admit_metainfo()?;
            Ok(self.shared.rotate(&mut inserted)?)
        })
    }

    /// Take a local backup on a dedicated connection. Backups wait for each
    /// other while ordinary reads continue. A running backup cannot be
    /// cancelled. If [`Self::shutdown`] times out, retry it on this profile
    /// after backup finishes. Inspect the destination after a backup error.
    pub fn backup(&self, destination: &Path) -> Result<(), ProfileError> {
        self.shared
            .call(|| Ok(self.shared.store.backup(destination)?))
    }

    /// Supply independent evidence covering every restored session.
    /// False leaves the restore barrier in place for another survey.
    pub fn verify_restore(&self, survey: &dyn RecoverySurvey) -> Result<bool, ProfileError> {
        self.shared.call(|| {
            let shared = &self.shared;
            Ok(Recovery::new(
                &*shared.store,
                shared.store.history(),
                survey,
                &shared.scheduler,
            )
            .verify_restore()?)
        })
    }
}

impl Drop for ManagedProfile {
    fn drop(&mut self) {
        if !matches!(self.coordinator.get_mut(), Ok(CoordinatorState::Joined(_))) {
            self.shared.abandoned.store(true, Ordering::Release);
            self.shared.stop();
        }
    }
}
