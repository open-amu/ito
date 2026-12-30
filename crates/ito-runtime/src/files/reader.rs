//! The host supplies one source of whole pieces for an entire task. Only
//! the store can grant that source access to an individual file.

use super::{FileRoot, FileStore, Files, StoreFailure, TaskId, WorkerError};
use crate::playback::PlaybackInput;

impl<'a, S: FileStore, F: FileRoot> Files<'a, S, F> {
    /// Group local readers for a single task, selection and caller.
    /// Opening a reader acquires the physical lock and original source grant.
    pub fn playback<R>(
        &self,
        scope: ito_ports::acceptance::Scope,
        task: TaskId,
        selection: ito_domain::SelectionKey,
        input: impl Into<PlaybackInput<'a, R>>,
    ) -> Result<crate::Playback<'a, S, F, R>, WorkerError>
    where
        S: ito_ports::playback::PlaybackStore,
        F: ito_ports::files::PayloadRoot,
        R: ito_ports::session::DriverResolver<Driver: ito_ports::playback::PlaybackDriver> + ?Sized,
    {
        if scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        Ok(crate::Playback::new(
            self.store,
            self.root,
            self.scheduler,
            input.into(),
            scope,
            task,
            selection,
        ))
    }
}
