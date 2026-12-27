//! Only the original pin transfers file contents. A path audit detects
//! drift but cannot make a namespace lookup atomic with the next syscall.

use std::{
    fs::File,
    io,
    time::{Duration, Instant},
};

use ito_ports::{files::Artifact, store::StoreFailure};

use crate::{
    Result,
    container::{Access, Container, Member},
    object::Object,
    os::{self, OpenMode, identity, lock_member, pinned_length},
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

// Keep the lookup key and the key used to recheck the stamp identical.
// Immutable base pins use ordinals. A payload pin carries its stable file ID.
pub(super) struct Pin<K = usize> {
    file: os::PinnedFile,
    object: Object,
    artifact: Artifact,
    member: K,
    audit: Option<(Instant, usize)>,
    #[cfg(windows)]
    since_writeback: usize,
}

impl<K: Copy + Into<Member>> Pin<K> {
    pub(super) fn open(
        container: &Container,
        member: K,
        artifact: &Artifact,
        access: Access,
    ) -> Result<Self> {
        let file = container.lookup(member.into(), artifact, access)?;
        lock_member(&file)?;
        Ok(Self {
            object: identity(&file)?,
            file: os::pin_file(file, member.into()),
            artifact: artifact.clone(),
            member,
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

    fn audit_length(&self, container: &Container) -> Result<u64> {
        container.check()?;
        let length = pinned_length(&self.file, self.object)?;
        self.reopen(container, OpenMode::Audit)?;
        Ok(length)
    }

    // The original pin keeps sharing protection. A narrower reopen must
    // still match both the stamp and the original file identity.
    fn reopen(&self, container: &Container, mode: OpenMode) -> Result<File> {
        let file = container.lookup_mode(self.member.into(), &self.artifact, mode)?;
        os::check_identity(&file, self.object)?;
        Ok(file)
    }

    // Take the permit first. An error leaves the next operation due for a
    // complete audit. A single oversized transfer always starts with one.
    fn before(&mut self, container: &Container, bytes: usize) -> Result<u64> {
        let (start, remaining, length) = match self.audit.take() {
            Some((start, remaining))
                if remaining >= bytes && remaining > 0 && start.elapsed() < AUDIT_INTERVAL =>
            {
                (start, remaining, pinned_length(&self.file, self.object)?)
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
        self.member
            .into()
            .supports_offsets(self.artifact.target.kind)
    }

    pub(super) fn append(&mut self, container: &Container, bytes: &[u8]) -> Result<()> {
        let end = self.before(container, bytes.len())?;
        // This handle is exclusively borrowed under the sole writer lock.
        // A preceding positional write can extend EOF without moving a cursor.
        if self.supports_offsets() && !bytes.is_empty() {
            check_range(end, bytes.len()).inspect_err(|_| self.audit = None)?;
            return self.store_at(end, bytes);
        }
        os::append(&mut self.file, bytes).map_err(|_| {
            self.audit = None;
            StoreFailure::OutcomeUnknown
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
        os::write_at(&self.file, offset, bytes).map_err(|_| {
            self.audit = None;
            StoreFailure::OutcomeUnknown
        })
    }

    pub(super) fn read(&mut self, container: &Container, bytes: &mut [u8]) -> io::Result<usize> {
        self.before(container, bytes.len())
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        os::read(&mut self.file, bytes).inspect_err(|_| self.audit = None)
    }

    pub(super) fn flush(&mut self, container: &Container) -> Result<()> {
        self.audit = None;
        // Even a failed sync must run the final ownership audit.
        os::sync_writer(&mut self.file).and(self.verify(container))
    }
}

#[cfg(test)]
mod tests;
