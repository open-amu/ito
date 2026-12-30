//! A live Ito writer holds its open file description until exit. Across
//! PID namespaces that lock can speak for it only on the same attached disks.

use super::*;

#[cfg(test)]
mod tests;

pub(super) fn disk(file: &File) -> Option<[u8; 32]> {
    let identity = ito_volume_sys::disk_identity(file)?;
    Some(digest(identity.devices()))
}

// Fixed-width pairs in canonical order keep the synced record the same
// size when a device disappears or the next host cannot read sysfs.
fn digest(devices: &[(u64, u64)]) -> [u8; 32] {
    let mut hash = Sha256::new().chain_update(b"ito-linux-disks-v1");
    for (device, diskseq) in devices {
        hash.update(device.to_be_bytes());
        hash.update(diskseq.to_be_bytes());
    }
    hash.finalize().into()
}

pub(super) fn continuous(
    owner: &ProcessIdentity,
    saved: &[u8],
    current: Option<ProcessIdentity>,
    observe: impl FnOnce() -> Option<[u8; 32]>,
) -> bool {
    // Unknown also covers malformed owners and failure to observe ourselves.
    // Neither can establish the boot in which a disk sequence was assigned.
    owner.boot != [0; 16]
        && (1..=i32::MAX as u32).contains(&owner.pid)
        && owner.start != 0
        && owner.pid_namespace != 0
        && current.is_some_and(|now| now.boot == owner.boot)
        && saved != [0; 32]
        && observe().is_some_and(|disk| disk == saved)
}
