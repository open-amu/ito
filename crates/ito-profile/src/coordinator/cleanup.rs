//! Revisit deferred members without blocking session admission on a busy file.

use super::{Coordinator, Ordering, ProfileError, Shared, StoreFailure};

impl Coordinator {
    // A cursor keeps a busy first file from starving unrelated tasks.
    // Complete one member between scheduling turns. Wait after a full pass.
    pub(super) fn clean_one(&mut self, shared: &Shared) -> Result<bool, ProfileError> {
        if shared.closing.load(Ordering::Acquire) {
            return Ok(false);
        }
        let roots = shared.roots()?;
        let store = &*shared.store;
        let entry = ito_runtime::Deletion::new(store, store.history(), &shared.scheduler);
        let before = self.cleanup;
        match entry.step(
            |token| Ok(roots.by_token(token)?.root.as_ref()),
            &mut self.cleanup,
            || {
                #[cfg(test)]
                if let Some(check) = shared.cleanup_check.get() {
                    check();
                }
                shared.ensure_open().is_ok()
            },
        ) {
            Ok(more) => Ok(more),
            Err(
                StoreFailure::Busy
                | StoreFailure::StalePlan
                | StoreFailure::Full
                | StoreFailure::OutputFull
                | StoreFailure::OutcomeUnknown
                | StoreFailure::Unauthorized
                | StoreFailure::Unavailable
                | StoreFailure::RequestConflict,
            ) => Ok(before != self.cleanup),
            Err(error) => Err(error.into()),
        }
    }
}
