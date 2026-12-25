//! A pinned descriptor is the only I/O destination. A path audit detects
//! drift but cannot make a namespace lookup atomic with the next syscall.

#[cfg(target_os = "macos")]
mod writeback;

use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::FileExt,
    time::{Duration, Instant},
};

use ito_ports::{files::Artifact, store::StoreFailure};

use crate::{
    Result,
    container::{Access, Container, Member},
    object::Object,
    os::{check_identity, identity, lock_error, verified_length},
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
    file: File,
    object: Object,
    artifact: Artifact,
    member: K,
    audit: Option<(Instant, usize)>,
    #[cfg(target_os = "macos")]
    writeback: writeback::Writeback,
}

impl<K: Copy + Into<Member>> Pin<K> {
    pub(super) fn open(
        container: &Container,
        member: K,
        artifact: &Artifact,
        access: Access,
    ) -> Result<Self> {
        let file = container.lookup(member.into(), artifact, access)?;
        file.try_lock_shared().map_err(lock_error)?;
        Ok(Self {
            object: identity(&file)?,
            file,
            artifact: artifact.clone(),
            member,
            audit: None,
            #[cfg(target_os = "macos")]
            writeback: writeback::Writeback::new(member.into()),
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
        let length = verified_length(&self.file, self.object)?;
        let current = container.lookup(self.member.into(), &self.artifact, Access::Read)?;
        check_identity(&current, self.object)?;
        Ok(length)
    }

    // Take the permit first. An error leaves the next operation due for a
    // complete audit. A single oversized transfer always starts with one.
    fn before(&mut self, container: &Container, bytes: usize) -> Result<u64> {
        let (start, remaining, length) = match self.audit.take() {
            Some((start, remaining))
                if remaining >= bytes && remaining > 0 && start.elapsed() < AUDIT_INTERVAL =>
            {
                (start, remaining, verified_length(&self.file, self.object)?)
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
        self.file.write_all(bytes).map_err(|_| {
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
        self.file.read_exact_at(bytes, offset).map_err(|_| {
            self.audit = None;
            StoreFailure::Unavailable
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
        #[cfg(target_os = "macos")]
        self.writeback
            .written(offset, bytes.len(), || {
                ito_volume_sys::request_writeback(&self.file)
            })
            .inspect_err(|_| self.audit = None)?;
        Ok(())
    }

    fn store_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        self.file.write_all_at(bytes, offset).map_err(|_| {
            self.audit = None;
            StoreFailure::OutcomeUnknown
        })
    }

    pub(super) fn read(&mut self, container: &Container, bytes: &mut [u8]) -> io::Result<usize> {
        self.before(container, bytes.len())
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        self.file.read(bytes).inspect_err(|_| self.audit = None)
    }

    pub(super) fn flush(&mut self, container: &Container) -> Result<()> {
        self.audit = None;
        let sync = self
            .file
            .sync_all()
            .map_err(|_| StoreFailure::OutcomeUnknown);
        #[cfg(target_os = "macos")]
        if sync.is_ok() {
            self.writeback.synced();
        }
        sync.and(self.verify(container))
    }
}

#[cfg(test)]
mod tests;
