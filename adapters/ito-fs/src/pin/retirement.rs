//! A missing name can end custody only after the original descriptors
//! synced. Keep checking the other pins so one loss cannot hide an alias.

use super::{Container, Member, Pin, Result, StoreFailure};

impl<K: Copy + Into<Member>> Pin<K> {
    pub(crate) fn has_missing_members(files: &[Self], container: &Container) -> Result<bool> {
        let mut missing = false;
        for pin in files {
            match pin.verify(container) {
                Ok(()) => continue,
                Err(StoreFailure::Unauthorized)
                    if match &pin.saved {
                        Some(saved) => container.saved_missing(saved)?,
                        None => container.member_missing(&pin.artifact)?,
                    } => {}
                Err(error) => return Err(error),
            }
            missing = true;
            pin.verify_displaced()?;
        }
        Ok(missing)
    }

    // An unlinked Unix pin has no remaining name. A moved pin must still
    // pass the ordinary identity and single-link check, even in a moved folder.
    pub(crate) fn verify_displaced(&self) -> Result<()> {
        #[cfg(unix)]
        if self.current()?.unlinked()? {
            return Ok(());
        }
        self.length().map(drop)
    }
}
