//! The record checksum detects torn writes. Check the
//! owner before touching SQLite, even when that file is about to be restored.

use crate::{Result, StoreError};
use ito_process_sys::{OwnerState, ProcessIdentity};
use sha2::{Digest, Sha256};
use std::fs::File;

#[cfg(unix)]
#[path = "record/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "record/windows.rs"]
mod platform;

#[cfg(target_os = "linux")]
mod linux;

pub(super) type Mark = [u8; 16];
const OWNER: usize = 56;
const OWNER_END: usize = OWNER + platform::OWNER_BYTES;
const CHECK: usize = OWNER_END + if cfg!(target_os = "linux") { 32 } else { 0 };
const SIZE: usize = CHECK + 32;

#[derive(Eq, PartialEq)]
pub(super) struct Record([u8; SIZE]);

pub(super) enum Previous {
    Qualified(Record),
    Pending(Record, ProcessIdentity),
}

impl Record {
    pub(super) fn marked(&self) -> bool {
        self.0[8..24] != [0; 16]
    }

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
        platform::encode(&mut bytes, owner);
        #[cfg(target_os = "linux")]
        if let Some(disk) = _disk {
            bytes[OWNER_END..CHECK].copy_from_slice(&disk);
        }
        Self::seal(bytes)
    }

    fn seal(mut bytes: [u8; SIZE]) -> Self {
        let digest = Sha256::new()
            .chain_update(platform::FORMAT)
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
        platform::read(file, &mut bytes)?;
        let record = Self::seal(bytes);
        Ok((record.0 == bytes).then_some(record))
    }

    pub(super) fn previous(file: &File) -> Result<Option<Previous>> {
        Self::observe(file, ProcessIdentity::observe, || Self::disk(file))
    }

    pub(super) fn observe(
        file: &File,
        inspect: impl FnOnce(&ProcessIdentity) -> OwnerState,
        _disk: impl FnOnce() -> Option<[u8; 32]>,
    ) -> Result<Option<Previous>> {
        let Some(record) = Self::read(file)? else {
            return Ok(None);
        };
        let bytes = &record.0;
        if bytes[OWNER..CHECK].iter().all(|&byte| byte == 0) {
            return Ok(Some(Previous::Qualified(record)));
        }
        let identity = platform::decode(bytes)?;
        match inspect(&identity) {
            OwnerState::Alive => Err(StoreError::Busy),
            OwnerState::Gone => Ok(Some(Previous::Qualified(record))),
            #[cfg(target_os = "linux")]
            OwnerState::Unknown
                if linux::continuous(
                    &identity,
                    &bytes[OWNER_END..CHECK],
                    ProcessIdentity::current(),
                    _disk,
                ) =>
            {
                Ok(Some(Previous::Qualified(record)))
            }
            OwnerState::Unknown => {
                if identity.pid == 0 || identity.start == 0 {
                    return Ok(None);
                }
                #[cfg(unix)]
                if identity.boot == [0; 16] || identity.pid > i32::MAX as u32 {
                    return Ok(None);
                }
                #[cfg(target_os = "linux")]
                if identity.pid_namespace == 0 {
                    return Ok(None);
                }
                Ok(Some(Previous::Pending(record, identity)))
            }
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
        #[cfg(test)]
        if std::env::var("ITO_EXIT_CUT").as_deref() == Ok("partial") {
            platform::write(file, &self.0[..SIZE / 2])?;
            super::tests::cut("partial");
        }
        platform::write(file, &self.0)?;
        #[cfg(test)]
        super::tests::cut("write");
        #[cfg(test)]
        let file = super::tests::sync_target(file, "record")?;
        file.sync_all()?;
        Ok(())
    }
}
