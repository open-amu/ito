//! The caller commits one publication right between inspections. Never
//! replace a winner or undo a rename whose directory flush failed.

use super::{Digest, ExportProof, ExportTarget, File, Result, Sha256, StoreFailure, os};
use ito_ports::export::ExportLocation;
use std::io::{ErrorKind, Read};

// Changed metadata can reject a stale scan. It can never substitute for
// reading every byte, even if the filesystem has coarse timestamp precision.
fn changed(before: &std::fs::Metadata, after: &std::fs::Metadata) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
            return Ok(true);
        }
    }
    Ok(before.modified().map_err(os::read_failure)?
        != after.modified().map_err(os::read_failure)?)
}

impl ExportTarget {
    fn member(&self, file: File, proof: &ExportProof) -> Result<File> {
        let object = os::identity(&file)?;
        if proof.inode == 0
            || object.inode() != proof.inode
            || file
                .metadata()
                .map_err(|_| StoreFailure::Unavailable)?
                .len()
                != proof.length
        {
            return Err(StoreFailure::Unauthorized);
        }
        self.stamp(proof).verify(&file)?;
        Ok(file)
    }

    fn locate(&self, proof: &ExportProof) -> Result<Option<(ExportLocation, File)>> {
        let parent = self.directory()?;
        let stage = self.temporary.as_str();
        let (location, name) = match (
            os::entry_exists(parent, stage)?,
            os::entry_exists(parent, &self.leaf)?,
        ) {
            (true, false) => (ExportLocation::Prepared, stage),
            (false, true) => (ExportLocation::Published, self.leaf.as_str()),
            _ => return Ok(None),
        };
        match os::open_file(parent, name, os::OpenMode::Read)
            .and_then(|file| self.member(file, proof))
        {
            Ok(file) => Ok(Some((location, file))),
            Err(StoreFailure::Unauthorized) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Reopen independently for read only and hash bounded blocks. Check
    /// cancellation and authority before I/O, between blocks and at delivery.
    /// A conflict or an error preserves both names for later inspection.
    pub fn inspect(
        &self,
        proof: &ExportProof,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<ExportLocation> {
        check()?;
        let Some((location, mut file)) = self.locate(proof)? else {
            return Ok(ExportLocation::Conflict);
        };
        let before = file.metadata().map_err(os::read_failure)?;
        if !matches_copy(&mut file, proof, &mut check)? {
            return Ok(ExportLocation::Conflict);
        }
        os::sync_directory(self.directory()?).map_err(|_| StoreFailure::OutcomeUnknown)?;
        check()?;
        let Some((current, reopened)) = self.locate(proof)? else {
            return Ok(ExportLocation::Conflict);
        };
        if current != location
            || os::identity(&file)? != os::identity(&reopened)?
            || changed(&before, &reopened.metadata().map_err(os::read_failure)?)?
        {
            return Ok(ExportLocation::Conflict);
        }
        Ok(location)
    }

    /// Use one previously committed right to publish the inspected object.
    /// Always inspect again. An uncertain result never permits another rename.
    /// Check for interruption between blocks, then confirm authority
    /// under the final pin. Refusal leaves the staging name intact.
    pub fn publish(
        &self,
        proof: &ExportProof,
        mut check: impl FnMut() -> Result<()>,
        authorize: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        check()?;
        let parent = self.directory()?;
        if os::entry_exists(parent, &self.leaf)? || !os::entry_exists(parent, &self.temporary)? {
            return Err(StoreFailure::RequestConflict);
        }
        // Inspection precedes a durable commit and possibly an entire
        // source recheck. It cannot prove what this pin now contains.
        let mut file = self.member(os::publish::publication(parent, &self.temporary)?, proof)?;
        let before = file.metadata().map_err(os::read_failure)?;
        if !matches_copy(&mut file, proof, &mut check)? {
            return Err(StoreFailure::RequestConflict);
        }
        authorize()?;
        check()?;
        let file = self.member(file, proof)?;
        if changed(&before, &file.metadata().map_err(os::read_failure)?)? {
            return Err(StoreFailure::RequestConflict);
        }
        let parent = self.directory()?;
        os::publish::rename(&file, parent, &self.temporary, parent, &self.leaf)?;
        self.stamp(proof)
            .verify(&file)
            .map_err(|_| StoreFailure::OutcomeUnknown)?;
        drop(file);
        os::sync_directory(parent).map_err(|_| StoreFailure::OutcomeUnknown)?;
        match self.locate(proof) {
            Ok(Some((ExportLocation::Published, _))) => Ok(()),
            _ => Err(StoreFailure::OutcomeUnknown),
        }
    }
}

fn matches_copy(
    file: &mut File,
    proof: &ExportProof,
    mut check: impl FnMut() -> Result<()>,
) -> Result<bool> {
    let mut remaining = proof.length;
    let mut digest = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    while remaining != 0 {
        check()?;
        let count = remaining.min(bytes.len() as u64) as usize;
        if let Err(error) = file.read_exact(&mut bytes[..count]) {
            if error.kind() == ErrorKind::UnexpectedEof {
                return Ok(false);
            }
            return Err(os::read_failure(error));
        }
        digest.update(&bytes[..count]);
        remaining -= count as u64;
    }
    if <[u8; 32]>::from(digest.finalize()) != proof.digest {
        return Ok(false);
    }
    Ok(true)
}
