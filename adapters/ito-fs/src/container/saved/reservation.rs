//! A path reservation alone cannot receive bytes. Bind the stamped, empty
//! object to its claim durably before returning a writable file.

use super::{Container, OpenMode, Payload, Result, SavedFile, StoreFailure, identity, os};
use std::num::NonZeroU128;

impl Container {
    pub(crate) fn materialize(
        &self,
        payload: &Payload,
        writing: bool,
    ) -> Result<Option<SavedFile>> {
        let mut saved = payload.saved.clone().ok_or(StoreFailure::InvalidPlan)?;
        let store = self
            .guard
            .anchor()
            .file_store()
            .ok_or(StoreFailure::Unauthorized)?;
        if let Some(inode) = store.materialize(&self.manifest, payload, None)? {
            saved.inode = Some(inode);
            return Ok(Some(saved));
        }
        if !writing {
            return Ok(None);
        }
        self.check()?;
        let output = self.output();
        let (parent, leaf, token) = output.parent(&saved.path)?;
        if saved.parent != token {
            return Err(StoreFailure::Unauthorized);
        }
        if !os::entry_exists(&parent, leaf)? {
            saved = output.create(&parent, saved.path.clone(), leaf, payload, saved.identity)?;
        }
        // A lost result or an exit after creating the stamp can leave the
        // right empty file behind. No other occupant can be adopted.
        let file = output.open(
            &saved.path,
            payload.file_id,
            &payload.artifact,
            &saved,
            OpenMode::Positioned,
        )?;
        os::lock_member(&file)?;
        let object = identity(&file)?;
        os::check_identity(&file, object)?;
        let observed = NonZeroU128::new(object.inode()).ok_or(StoreFailure::Unauthorized)?;
        if os::record_length(&file)? != 0 || saved.inode.is_some_and(|prior| prior != observed) {
            return Err(StoreFailure::Unauthorized);
        }
        if saved.inode.is_none() {
            os::sync_file(&file)?;
            os::sync_directory(&parent)?;
        }
        self.check()?;
        saved.inode = store.materialize(&self.manifest, payload, Some(observed))?;
        if saved.inode != Some(observed) {
            return Err(StoreFailure::Unauthorized);
        }
        #[cfg(test)]
        super::tests::reservations::before_write();
        Ok(Some(saved))
    }
}
