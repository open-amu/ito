//! A clone changes only where bytes are stored. The expected length and
//! digest always come from the caller's separately verified byte stream.

mod cancel;
#[cfg(all(test, unix))]
mod tests;

use super::{
    Digest, ExportProof, ExportTarget, File, FileIdentity, Result, Sha256, StoreFailure, os,
};
use crate::{Root, object::Object};
use ito_ports::files::{FileId, ManagedRead, Manifest, Payload, PayloadRoot, ReadHandle};
use std::io::Write;

/// One private sibling held until finish or cancellation. Drop closes
/// the descriptor and leaves the spelling untouched, even on interruption.
/// Only a successful finish can issue a proof for independent inspection.
///
/// ```
/// use ito_fs::ExportStage;
/// fn cancel(stage: ExportStage<'_>) { stage.cancel().expect("discard"); }
/// ```
/// ```compile_fail
/// use ito_fs::ExportStage;
/// fn replace(stage: &mut ExportStage<'_>) { stage.length = 42; }
/// ```
#[must_use]
pub struct ExportStage<'a> {
    target: &'a ExportTarget,
    token: FileIdentity,
    file: File,
    object: Object,
    length: u64,
    expected: Option<u64>,
    cloned: bool,
    digest: Option<Sha256>,
}

impl ExportTarget {
    /// Exclusively create a new sibling. Never open or truncate a previous
    /// attempt, even with the same token.
    pub fn stage(&self, token: FileIdentity) -> Result<ExportStage<'_>> {
        self.reserve(token, None)
    }

    /// Try a data clone under shared writer exclusion. The caller must
    /// still append every verified byte, including on a streaming fallback.
    /// A live writer must use [Self::stage] with verified driver replies.
    pub fn stage_from(
        &self,
        token: FileIdentity,
        root: &Root,
        base: &Manifest,
        payloads: &[Payload],
        file: FileId,
        expected_length: u64,
    ) -> Result<ExportStage<'_>> {
        Payload::check_group(base, payloads)?;
        let selected = payloads
            .iter()
            .find(|p| p.file_id == file)
            .ok_or(StoreFailure::Unauthorized)?;
        let group = root.read_group(base, std::slice::from_ref(selected))?;
        let result = (|| {
            if group.payload_length(file)? != expected_length || expected_length > i64::MAX as u64 {
                return Err(StoreFailure::Unauthorized);
            }
            #[cfg(unix)]
            let source = Some(group.clone_source(file)?);
            #[cfg(windows)]
            let source = None;
            let mut stage = self.reserve(token, source.as_ref())?;
            stage.expected = Some(expected_length);
            Ok(stage)
        })();
        #[cfg(all(test, unix))]
        tests::before_close();
        if let Err(error) = group.close() {
            // The caller never received the stage. Preserve the source
            // refusal even when the sibling can no longer be identified.
            if let Ok(stage) = result {
                let _ = stage.cancel();
            }
            return Err(error);
        }
        result
    }

    fn reserve(&self, token: FileIdentity, source: Option<&File>) -> Result<ExportStage<'_>> {
        let name = self.temporary.as_str();
        if name.len() > self.lineage.payload_bytes() || name.len() > self.lineage.payload_units() {
            return Err(StoreFailure::OutOfRange);
        }
        let parent = self.directory()?;
        if os::entry_exists(parent, &self.leaf)? || os::entry_exists(parent, name)? {
            return Err(StoreFailure::RequestConflict);
        }
        // A killed cancellation may still occupy its private slot. Do
        // not accumulate additional copies or infer permission to erase.
        #[cfg(unix)]
        if os::entry_exists(parent, &self.cancelling)? {
            return Err(StoreFailure::RequestConflict);
        }
        let (file, cloned) = match source {
            #[cfg(unix)]
            Some(source) => os::clone_or_create(parent, name, source)?,
            #[cfg(windows)]
            Some(_) => return Err(StoreFailure::InvalidPlan),
            None => (os::create_file(parent, name)?, false),
        };
        let object = os::identity(&file)?;
        let stage = ExportStage {
            target: self,
            token,
            file,
            object,
            length: 0,
            expected: None,
            cloned,
            digest: Some(Sha256::new()),
        };
        stage.check()?;
        Ok(stage)
    }
}

impl ExportStage<'_> {
    fn check(&self) -> Result<()> {
        let parent = self.target.directory()?;
        let current = os::open_file(parent, &self.target.temporary, os::OpenMode::Audit)?;
        os::check_identity(&current, self.object)
    }

    /// Supply the next authenticated bytes in file order. A failed append
    /// permanently invalidates the stream, including a partially written block.
    pub fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let mut digest = self.digest.take().ok_or(StoreFailure::InvalidPlan)?;
        let length = self
            .length
            .checked_add(bytes.len() as u64)
            .filter(|&n| n <= self.expected.unwrap_or(i64::MAX as u64))
            .ok_or(StoreFailure::OutOfRange)?;
        self.check()?;
        if !self.cloned {
            self.file.write_all(bytes).map_err(os::write_failure)?;
        }
        digest.update(bytes);
        self.length = length;
        self.digest = Some(digest);
        Ok(())
    }

    /// Sync the complete stamped sibling and close it. The proof records
    /// the expected bytes. Inspect it before committing a publication right.
    pub fn finish(mut self) -> Result<ExportProof> {
        let digest = self.digest.take().ok_or(StoreFailure::InvalidPlan)?;
        self.check()?;
        if self.expected.is_some_and(|length| length != self.length)
            || self
                .file
                .metadata()
                .map_err(|_| StoreFailure::Unavailable)?
                .len()
                != self.length
            || self.object.inode() == 0
        {
            return Err(StoreFailure::Unauthorized);
        }
        let proof = ExportProof {
            token: self.token,
            inode: self.object.inode(),
            length: self.length,
            digest: digest.finalize().into(),
        };
        self.target.stamp(&proof).install(&self.file)?;
        self.file.sync_all().map_err(os::write_failure)?;
        os::sync_directory(self.target.directory()?)?;
        self.check()?;
        Ok(proof)
    }
}
