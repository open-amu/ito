//! Preserve the Unix owner layout and both existing checksum domains.

use super::*;
use std::os::unix::fs::FileExt;

pub(super) const OWNER_BYTES: usize = 44;
pub(super) const FORMAT: &[u8] = if cfg!(target_os = "linux") {
    b"ito-process-lock-v3"
} else {
    b"ito-process-lock-v2"
};

pub(super) fn encode(bytes: &mut [u8; SIZE], owner: ProcessIdentity) {
    bytes[OWNER..72].copy_from_slice(&owner.boot);
    bytes[72..76].copy_from_slice(&owner.pid.to_be_bytes());
    bytes[76..84].copy_from_slice(&owner.start.to_be_bytes());
    bytes[84..92].copy_from_slice(&owner.pid_namespace.to_be_bytes());
    bytes[92..OWNER_END].copy_from_slice(&owner.boottime_offset_ns.to_be_bytes());
}

pub(super) fn decode(bytes: &[u8; SIZE]) -> Result<ProcessIdentity> {
    Ok(ProcessIdentity {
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
    })
}

pub(super) fn read(file: &File, bytes: &mut [u8]) -> std::io::Result<()> {
    file.read_exact_at(bytes, 0)
}

pub(super) fn write(file: &File, bytes: &[u8]) -> std::io::Result<()> {
    file.write_all_at(bytes, 0)
}
