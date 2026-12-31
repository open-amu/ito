//! The client keeps the original grant across calls. Only the application
//! key for an addition survives a change of storage history.

mod add;
mod intent;
#[cfg(test)]
mod names;
mod request;
mod selection;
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
pub struct ProfileClient {
    pub(crate) shared: Arc<Shared>,
    pub(crate) scope: Scope,
}

impl ProfileClient {
    /// Grant under which all operations are checked again by the store.
    pub fn scope(&self) -> Scope {
        self.scope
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
