//! Only the allocation handle can withdraw an unfinished copy. Neither
//! a file name nor an export proof can authorize this cleanup after handoff.

use super::{ExportStage, File, Result, StoreFailure, os};
#[cfg(windows)]
use crate::stamp;

impl ExportStage<'_> {
    /// Discard this attempt's private sibling before handing off a proof.
    /// An interruption can leave a private file. Never try to delete an
    /// occupant by name after a lost reply. Drop only closes the file.
    ///
    /// ```compile_fail
    /// use ito_fs::ExportStage;
    /// fn lost_reply(stage: ExportStage<'_>) {
    ///     let proof = stage.finish().expect("prepared");
    ///     stage.cancel().expect("no longer ours");
    /// }
    /// ```
    pub fn cancel(self) -> Result<()> {
        self.check()?;
        os::check_identity(&self.file, self.object)?;
        os::check_stamp_absent(&self.file, os::StampKind::Root)?;
        os::check_stamp_absent(&self.file, os::StampKind::Artifact)?;
        let parent = self.target.directory()?;
        let name = &self.target.temporary;
        self.discard(parent, name)
    }

    #[cfg(unix)]
    fn discard(self, parent: &File, name: &str) -> Result<()> {
        // Never unlink the name used by the next reservation.
        // Keep the original file pinned through the move and final recheck.
        os::lock_lease(&self.file, os::LeaseMode::Exclusive)?;
        let isolated = &self.target.cancelling;
        os::publish::rename(&self.file, parent, name, parent, isolated)?;
        os::publish::erase(&self.file, parent, isolated)
            .map_err(|_| StoreFailure::OutcomeUnknown)?;
        drop(self.file);
        confirm(parent, isolated)
    }

    #[cfg(windows)]
    fn discard(self, parent: &File, name: &str) -> Result<()> {
        // The creator denies delete sharing. Bind a one-use marker to its
        // exact file number before closing it, then require that marker on
        // the exclusive DELETE handle. Never borrow a publication stamp.
        let stamp = stamp::Stamp::discard(stamp::issue()?);
        stamp.install(&self.file)?;
        drop(self.file);
        let file = os::publish::open(parent, name)?;
        os::check_identity(&file, self.object)?;
        stamp.verify(&file)?;
        self.target.directory()?;
        os::publish::erase(&file, parent, name)?;
        drop(file);
        confirm(parent, name)
    }
}

fn confirm(parent: &File, name: &str) -> Result<()> {
    os::sync_directory(parent).map_err(|_| StoreFailure::OutcomeUnknown)?;
    if os::entry_exists(parent, name) != Ok(false) {
        return Err(StoreFailure::OutcomeUnknown);
    }
    Ok(())
}
