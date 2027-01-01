//! Only the original pin transfers file contents. A path audit detects
//! drift but cannot make a namespace lookup atomic with the next syscall.

mod retirement;
#[cfg(test)]
mod tests;

use std::{
    fs::File,
    io,
    time::{Duration, Instant},
};

use ito_ports::{
    files::{Artifact, FileId, Payload, SavedFile},
    store::StoreFailure,
};

use crate::{
    Result,
    container::{Access, Container, Member},
    object::Object,
    os::{self, OpenMode, identity, lock_member},
};

const AUDIT_BYTES: usize = 4 * 1024 * 1024;
const AUDIT_INTERVAL: Duration = Duration::from_millis(250);

// Every byte offset and the exclusive end must fit a signed file offset.
fn check_range(offset: u64, bytes: usize) -> Result<()> {
    let count = u64::try_from(bytes).map_err(|_| StoreFailure::OutOfRange)?;
    let end = offset.checked_add(count).ok_or(StoreFailure::OutOfRange)?;
    if bytes == 0 || end > i64::MAX as u64 {
        return Err(StoreFailure::OutOfRange);
    }
    Ok(())
}

// Base pins use ordinals. Payloads keep their file IDs for the same stamp check.
pub(super) struct Pin<K = usize> {
    file: os::PinnedFile,
    object: Object,
    artifact: Artifact,
    member: K,
    saved: Option<SavedFile>,
    audit: Option<(Instant, usize)>,
    #[cfg(windows)]
    since_writeback: usize,
}

impl Pin<FileId> {
    pub(super) fn payload(
        container: &Container,
        payload: &Payload,
        access: Access,
    ) -> Result<Self> {
        let Some(saved) = &payload.saved else {
            return Self::open(container, payload.file_id, &payload.artifact, access);
        };
        let mode = match access {
            Access::Read => OpenMode::Read,
            Access::Write => OpenMode::Positioned,
        };
        // Adoption is possible only on first pin. An installed writer must
        // audit exactly the same spelling through its last close.
        let path = container.locate(payload)?;
        let file = container.open_saved(&path, payload.file_id, &payload.artifact, saved, mode)?;
        if identity(&file)?.inode() != saved.inode {
            return Err(StoreFailure::Unauthorized);
        }
        let mut pin = Self::hold(file, payload.file_id, &payload.artifact)?;
        pin.saved = Some(SavedFile { path, ..*saved });
        Ok(pin)
    }
}

impl<K: Copy + Into<Member>> Pin<K> {
    pub(super) fn open(
        container: &Container,
        member: K,
        artifact: &Artifact,
        access: Access,
    ) -> Result<Self> {
        let file = container.lookup(member.into(), artifact, access)?;
        Self::hold(file, member, artifact)
    }

    fn hold(file: File, member: K, artifact: &Artifact) -> Result<Self> {
        lock_member(&file)?;
        Ok(Self {
            object: identity(&file)?,
            file: os::pin_file(file, member.into()),
            artifact: artifact.clone(),
            member,
            saved: None,
            audit: None,
            #[cfg(windows)]
            since_writeback: 0,
        })
    }

    pub(super) fn member(&self) -> K {
        self.member
    }

    pub(super) fn verify(&self, container: &Container) -> Result<()> {
        self.audit_length(container).map(drop)
    }

    // This checks the pinned object without renewing its path audit.
    pub(super) fn length(&self) -> Result<u64> {
        os::pinned_length(&self.file, self.object)
    }

    pub(super) fn audit_length(&self, container: &Container) -> Result<u64> {
        container.check()?;
        let length = self.length()?;
        self.reopen(container, OpenMode::Audit)?;
        Ok(length)
    }

    // An audit reopen must match the stamp and the original pin.
    pub(super) fn reopen(&self, container: &Container, mode: OpenMode) -> Result<File> {
        let file = match (&self.saved, self.member.into()) {
            (Some(saved), Member::Payload(file_id)) => {
                container.open_saved(&saved.path, file_id, &self.artifact, saved, mode)?
            }
            (None, member) => container.lookup_mode(member, &self.artifact, mode)?,
            (Some(_), Member::Base(_)) => return Err(StoreFailure::InvalidPlan),
        };
        os::check_identity(&file, self.object)?;
        Ok(file)
    }

    pub(super) fn invalidate_audit(&mut self) {
        self.audit = None;
    }

    // Taking the permit first forces a full audit after any failure.
    fn before(&mut self, container: &Container, bytes: usize) -> Result<u64> {
        let (start, remaining, length) = match self.audit.take() {
            Some((start, remaining))
                if remaining >= bytes && remaining > 0 && start.elapsed() < AUDIT_INTERVAL =>
            {
                (start, remaining, self.length()?)
            }
            _ => {
                let length = self.audit_length(container)?;
                (Instant::now(), AUDIT_BYTES, length)
            }
        };
        self.audit = Some((start, remaining.saturating_sub(bytes)));
        Ok(length)
    }

    pub(super) fn supports_offsets(&self) -> bool {
        let target = self.artifact.target.kind;
        self.member.into().supports_offsets(target)
    }

    pub(super) fn append(&mut self, container: &Container, bytes: &[u8]) -> Result<()> {
        let end = self.before(container, bytes.len())?;
        // This handle is exclusively borrowed under the sole writer lock.
        // A preceding positional write can extend EOF without moving a cursor.
        if self.supports_offsets() && !bytes.is_empty() {
            check_range(end, bytes.len()).inspect_err(|_| self.audit = None)?;
            return self.store_at(end, bytes);
        }
        os::append(&mut self.file, bytes).map_err(|error| {
            self.audit = None;
            os::write_failure(error)
        })
    }

    fn before_at(&mut self, container: &Container, offset: u64, bytes: usize) -> Result<()> {
        if !self.supports_offsets() {
            self.audit = None;
            return Err(StoreFailure::Unauthorized);
        }
        check_range(offset, bytes).inspect_err(|_| self.audit = None)?;
        self.before(container, bytes).map(drop)
    }

    pub(super) fn read_at(
        &mut self,
        container: &Container,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<()> {
        self.before_at(container, offset, bytes.len())?;
        os::read_at(&self.file, offset, bytes).map_err(|error| {
            self.audit = None;
            os::read_failure(error)
        })
    }

    pub(super) fn write_at(
        &mut self,
        container: &Container,
        offset: u64,
        bytes: &[u8],
    ) -> Result<()> {
        self.before_at(container, offset, bytes.len())?;
        self.store_at(offset, bytes)?;
        os::written(&mut self.file, offset, bytes.len()).inspect_err(|_| self.audit = None)
    }

    // Count per file across audits. A large transfer needs one early flush.
    #[cfg(windows)]
    pub(super) fn take_batch(&mut self, length: usize) -> Result<Option<Object>> {
        const BATCH: usize = 8 * 1024 * 1024;
        let total = self
            .since_writeback
            .checked_add(length)
            .ok_or(StoreFailure::OutcomeUnknown)?;
        self.since_writeback = total % BATCH;
        Ok((total >= BATCH).then_some(self.object))
    }

    #[cfg(windows)]
    pub(super) fn open_for_writeback(&self, container: &Container) -> Result<File> {
        // Duplicating the writer handle would share its synchronous file object.
        container.check()?;
        let file = self.reopen(container, OpenMode::Writeback)?;
        lock_member(&file)?;
        Ok(file)
    }

    fn store_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        os::write_at(&self.file, offset, bytes).map_err(|error| {
            self.audit = None;
            os::write_failure(error)
        })
    }

    pub(super) fn read(&mut self, container: &Container, bytes: &mut [u8]) -> io::Result<usize> {
        self.before(container, bytes.len())
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        os::read(&mut self.file, bytes).inspect_err(|_| self.audit = None)
    }

    pub(super) fn sync(&mut self) -> Result<()> {
        self.invalidate_audit();
        os::sync_writer(&mut self.file)
    }
}
