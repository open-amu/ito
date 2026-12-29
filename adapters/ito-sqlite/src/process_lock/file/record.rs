//! The record checksum detects torn writes. Check the
//! owner before touching SQLite, even when that file is about to be restored.

use crate::{Result, StoreError};
use ito_process_sys::{OwnerState, ProcessIdentity};
use sha2::{Digest, Sha256};
use std::{fs::File, os::unix::fs::FileExt};

#[cfg(target_os = "linux")]
mod linux;

pub(super) type Mark = [u8; 16];
const OWNER: usize = 56;
const OWNER_END: usize = OWNER + 44;
const CHECK: usize = OWNER_END + if cfg!(target_os = "linux") { 32 } else { 0 };
const SIZE: usize = CHECK + 32;

#[derive(Eq, PartialEq)]
pub(super) struct Record([u8; SIZE]);

impl Record {
    pub(super) fn disk(_file: &File) -> Option<[u8; 32]> {
        #[cfg(target_os = "linux")]
        return linux::disk(_file);
        #[cfg(not(target_os = "linux"))]
        None
    }

    pub(super) fn new(
        floor: u64,
        mark: Mark,
        binding: [u8; 32],
        owner: ProcessIdentity,
        _disk: Option<[u8; 32]>,
    ) -> Self {
        let mut bytes = [0; SIZE];
        bytes[..8].copy_from_slice(&floor.to_be_bytes());
        bytes[8..24].copy_from_slice(&mark);
        bytes[24..OWNER].copy_from_slice(&binding);
        bytes[OWNER..72].copy_from_slice(&owner.boot);
        bytes[72..76].copy_from_slice(&owner.pid.to_be_bytes());
        bytes[76..84].copy_from_slice(&owner.start.to_be_bytes());
        bytes[84..92].copy_from_slice(&owner.pid_namespace.to_be_bytes());
        bytes[92..OWNER_END].copy_from_slice(&owner.boottime_offset_ns.to_be_bytes());
        #[cfg(target_os = "linux")]
        if let Some(disk) = _disk {
            bytes[OWNER_END..CHECK].copy_from_slice(&disk);
        }
        Self::seal(bytes)
    }

    fn seal(mut bytes: [u8; SIZE]) -> Self {
        let format = if cfg!(target_os = "linux") {
            b"ito-process-lock-v3"
        } else {
            b"ito-process-lock-v2"
        };
        let digest = Sha256::new()
            .chain_update(format)
            .chain_update(&bytes[..CHECK])
            .finalize();
        bytes[CHECK..].copy_from_slice(&digest);
        Self(bytes)
    }

    // A zero owner field is reserved for an explicitly released reservation.
    pub(super) fn released(&self) -> Self {
        let mut bytes = self.0;
        bytes[OWNER..CHECK].fill(0);
        Self::seal(bytes)
    }

    pub(super) fn read(file: &File) -> Result<Option<Self>> {
        if file.metadata()?.len() != SIZE as u64 {
            return Ok(None);
        }
        let mut bytes = [0; SIZE];
        file.read_exact_at(&mut bytes, 0)?;
        let record = Self::seal(bytes);
        Ok((record.0 == bytes).then_some(record))
    }

    pub(super) fn previous(file: &File) -> Result<Option<Self>> {
        let Some(record) = Self::read(file)? else {
            return Ok(None);
        };
        let bytes = &record.0;
        if bytes[OWNER..CHECK].iter().all(|&byte| byte == 0) {
            return Ok(Some(record));
        }
        let identity = ProcessIdentity {
            boot: bytes[OWNER..72]
                .try_into()
                .map_err(|_| StoreError::Corrupt)?,
            pid: u32::from_be_bytes(bytes[72..76].try_into().map_err(|_| StoreError::Corrupt)?),
            start: u64::from_be_bytes(bytes[76..84].try_into().map_err(|_| StoreError::Corrupt)?),
            pid_namespace: u64::from_be_bytes(
                bytes[84..92].try_into().map_err(|_| StoreError::Corrupt)?,
            ),
            boottime_offset_ns: i64::from_be_bytes(
                bytes[92..OWNER_END]
                    .try_into()
                    .map_err(|_| StoreError::Corrupt)?,
            ),
        };
        match identity.observe() {
            OwnerState::Alive => Err(StoreError::Busy),
            OwnerState::Gone => Ok(Some(record)),
            #[cfg(target_os = "linux")]
            OwnerState::Unknown
                if linux::continuous(
                    &identity,
                    &bytes[OWNER_END..CHECK],
                    ProcessIdentity::current(),
                    || Self::disk(file),
                ) =>
            {
                Ok(Some(record))
            }
            OwnerState::Unknown => Ok(None),
        }
    }

    pub(super) fn continued(&self, mark: Mark, binding: [u8; 32], last: u64) -> Option<u64> {
        let floor = u64::from_be_bytes(self.0[..8].try_into().ok()?);
        (self.0[8..24] == mark && self.0[24..OWNER] == binding && floor <= last).then_some(floor)
    }

    pub(super) fn write(&self, file: &File) -> Result<()> {
        // Keep a complete record until the replacement reaches the file.
        // The checksum rejects torn overwrites.
        if file.metadata()?.len() != SIZE as u64 {
            file.set_len(0)?;
        }
        #[cfg(test)]
        super::tests::cut(if *self == self.released() {
            "before-release"
        } else {
            "before-write"
        });
        file.write_all_at(&self.0, 0)?;
        #[cfg(test)]
        super::tests::cut("write");
        #[cfg(test)]
        let file = super::tests::sync_target(file, "record")?;
        file.sync_all()?;
        Ok(())
    }
}
