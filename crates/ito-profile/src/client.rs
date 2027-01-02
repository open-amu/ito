//! The client keeps the original grant across calls. Only the application
//! key for an addition survives a change of storage history.

mod add;
mod edit;
pub use edit::TaskEdit;
mod intent;
mod trackers;

#[cfg(test)]
mod names;
mod request;
pub(crate) use request::Submission;
mod selection;
mod sharing;
pub use add::{AddOptions, AddReceipt, FileChoice};
pub(crate) use selection::manifest;

use crate::{ProfileError, Shared, Task, TaskId};
use ito_ports::acceptance::{EngineService, Scope};
use std::sync::Arc;

/// A copyable grant to one principal's local profile. Clone to share
/// the same authorization. Acquiring another grant revokes the old one.
/// Dropping this handle never removes a task or closes the host.
///
/// ```
/// use ito_profile::ProfileClient;
/// fn grant(client: &ProfileClient) -> ProfileClient { client.clone() }
/// ```
/// ```compile_fail
/// use ito_profile::ProfileClient;
/// fn replace(client: &mut ProfileClient, other: &ProfileClient) { client.scope = other.scope(); }
/// ```
#[derive(Clone)]
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct ProfileClient {
    pub(crate) shared: Arc<Shared>,
    pub(crate) scope: Scope,
}

impl ProfileClient {
    /// Grant under which all operations are checked again by the store.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Return a pending exit question or the latest verified diagnostic
    /// for this task. The previous lock holder can be later than the writer.
    /// Missing evidence cannot be reconstructed from a task or a free lock.
    pub fn exit_review(&self, task: TaskId) -> Result<Option<crate::ExitReview>, ProfileError> {
        self.shared.call(|| {
            let result = self.shared.store.exit_review(self.scope, task)?;
            self.shared.ensure_open()?;
            Ok(result)
        })
    }

    /// Request independent observation after confirming the old host has
    /// stopped and the volume is exclusively attached. Returning a question
    /// alone never supplies proof. True records the confirmation. The
    /// coordinator must still settle the execution and obtain file custody.
    pub fn verify_exit(&self, review: &crate::ExitReview) -> Result<bool, ProfileError> {
        self.shared.call(|| {
            self.task(review.execution.task)?;
            let _edit = self.shared.exclusive(review.execution.task)?;
            Ok(self.shared.store.verify_exit(self.scope, *review)?)
        })
    }

    /// Read one visible task. Missing and unauthorized task IDs are indistinguishable.
    pub(crate) fn task(&self, task: TaskId) -> Result<Task, ProfileError> {
        self.shared.ensure_open()?;
        self.shared
            .service
            .task(self.scope, task)?
            .ok_or(ProfileError::Missing)
    }
}
