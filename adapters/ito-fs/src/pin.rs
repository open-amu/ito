//! Only the original pin transfers file contents. A path audit detects
//! drift but cannot make a namespace lookup atomic with the next syscall.

mod ownership;
mod parking;
mod reservation;
mod retirement;
#[cfg(test)]
pub(crate) mod tests;
mod window;

use ownership::Binding;
pub(super) use window::{Place, Window};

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
pub(super) fn check_range(offset: u64, bytes: usize) -> Result<()> {
    let count = u64::try_from(bytes).map_err(|_| StoreFailure::OutOfRange)?;
    let end = offset.checked_add(count).ok_or(StoreFailure::OutOfRange)?;
    if bytes == 0 || end > i64::MAX as u64 {
        return Err(StoreFailure::OutOfRange);
    }
    Ok(())
}

// A failed sync can leave bytes on disk. Only lack of space permits a
// second attempt. Keep the original descriptor for retirement either way.
enum Changes {
    Clean,
    Dirty,
    Unknown,
}

// Base pins use ordinals. Payloads keep their file IDs for the same stamp check.
pub(super) struct Pin<K = usize> {
    file: Option<os::PinnedFile>,
    charge: Option<parking::Charge>,
    changes: Changes,
    binding: Binding,
    artifact: Artifact,
    member: K,
    saved: Option<SavedFile>,
    audit: Option<(Instant, usize)>,
    #[cfg(windows)]
    since_writeback: usize,
}

impl<K: Copy + Into<Member>> Pin<K> {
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
        if !bytes.is_empty() {
            self.changes = Changes::Dirty;
        }
        os::append(self.current_mut()?, bytes).map_err(|error| {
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
        os::read_at(self.current()?, offset, bytes).map_err(|error| {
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
        os::written(self.current_mut()?, offset, bytes.len()).inspect_err(|_| self.audit = None)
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
        Ok((total >= BATCH).then_some(self.object()?))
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
        self.changes = Changes::Dirty;
        os::write_at(self.current()?, offset, bytes).map_err(|error| {
            self.audit = None;
            os::write_failure(error)
        })
    }

    pub(super) fn read(&mut self, container: &Container, bytes: &mut [u8]) -> io::Result<usize> {
        self.before(container, bytes.len())
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        os::read(
            self.current_mut()
                .map_err(|_| io::ErrorKind::PermissionDenied)?,
            bytes,
        )
        .inspect_err(|_| self.audit = None)
    }

    pub(super) fn sync(&mut self) -> Result<()> {
        self.invalidate_audit();
        match self.changes {
            Changes::Clean => return Ok(()),
            Changes::Unknown => return Err(StoreFailure::OutcomeUnknown),
            Changes::Dirty => {}
        }
        let result = self.sync_dirty();
        self.changes = match result {
            Ok(()) => Changes::Clean,
            Err(StoreFailure::OutputFull) => Changes::Dirty,
            Err(_) => Changes::Unknown,
        };
        result
    }

    fn sync_dirty(&mut self) -> Result<()> {
        #[cfg(test)]
        tests::before_sync()?;
        os::sync_writer(self.current_mut()?)
    }
}
