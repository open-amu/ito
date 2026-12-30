//! Use explicit offsets on the locking handle. Windows rejects reads of
//! the locked range even through a second open in the same process.

use super::*;
use std::{io, os::windows::fs::FileExt};

pub(super) const OWNER_BYTES: usize = 12;
pub(super) const FORMAT: &[u8] = b"ito-process-lock-windows-v1";

pub(super) fn encode(bytes: &mut [u8; SIZE], owner: ProcessIdentity) {
    bytes[OWNER..OWNER + 4].copy_from_slice(&owner.pid.to_be_bytes());
    bytes[OWNER + 4..OWNER_END].copy_from_slice(&owner.start.to_be_bytes());
}

pub(super) fn decode(bytes: &[u8; SIZE]) -> Result<ProcessIdentity> {
    Ok(ProcessIdentity {
        pid: u32::from_be_bytes(
            bytes[OWNER..OWNER + 4]
                .try_into()
                .map_err(|_| StoreError::Corrupt)?,
        ),
        start: u64::from_be_bytes(
            bytes[OWNER + 4..OWNER_END]
                .try_into()
                .map_err(|_| StoreError::Corrupt)?,
        ),
    })
}

pub(super) fn read(file: &File, bytes: &mut [u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let read = file.seek_read(&mut bytes[offset..], offset as u64)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        offset += read;
    }
    Ok(())
}

pub(super) fn write(file: &File, bytes: &[u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let written = file.seek_write(&bytes[offset..], offset as u64)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        offset += written;
    }
    Ok(())
}
