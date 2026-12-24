//! The Darwin response contains exactly a 32-bit size and one 16-byte UUID.

use super::*;

#[test]
fn truncated_or_extended_attributes_cannot_yield_a_partial_identity() {
    for length in [0, 4, 16, 19, 21, u32::MAX] {
        let reply = Reply {
            length,
            uuid: [1; 16],
        };
        let error = reply.decode().expect_err("malformed attribute buffer");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn a_complete_uuid_retains_the_volume_byte_order() -> io::Result<()> {
    let uuid = *b"0123456789abcdef";
    assert_eq!(Reply { length: 20, uuid }.decode()?, uuid);
    Ok(())
}

#[test]
fn only_local_owner_enforcing_apfs_and_journaled_hfs_can_supply_a_managed_identity() {
    let local = libc::MNT_LOCAL as u32;
    let journaled = libc::MNT_JOURNALED as u32;
    let ignored = libc::MNT_IGNORE_OWNERSHIP as u32;
    for (kind, flags, allowed) in [
        (b"apfs".as_slice(), local, true),
        (b"apfs", local | ignored, false),
        (b"apfs", 0, false),
        (b"hfs", local | journaled, true),
        (b"hfs", local | journaled | ignored, false),
        (b"hfs", local, false),
        (b"exfat", local, false),
        (b"msdos", local, false),
        (b"smbfs", local, false),
    ] {
        assert_eq!(check_mount(kind, flags).is_ok(), allowed);
    }
}
