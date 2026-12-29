//! A changed UAPI layout must fail locally before it can identify a directory.

use super::*;

#[test]
fn a_kernel_without_the_volume_ioctl_reports_unsupported() -> io::Result<()> {
    // procfs rejects these requests with ENOTTY even on a kernel with
    // all three filesystems enabled.
    let directory = File::open("/proc")?;
    for query in [xfs, ext4, btrfs] {
        assert_eq!(
            query(&directory).expect_err("unsupported ioctl").kind(),
            io::ErrorKind::Unsupported
        );
    }
    Ok(())
}

#[test]
fn a_failed_volume_ioctl_preserves_io_and_access_errors() {
    for error in [Errno::IO, Errno::ACCESS, Errno::PERM, Errno::INVAL] {
        assert_eq!(
            ioctl_error(error).raw_os_error(),
            Some(error.raw_os_error())
        );
    }
}

#[test]
fn the_reply_offsets_and_lengths_match_the_linux_abis() {
    assert_eq!(std::mem::offset_of!(Geometry, uuid), 64);
    assert_eq!(
        size_of::<Geometry>(),
        108_usize.next_multiple_of(align_of::<u64>())
    );
    assert_eq!(std::mem::offset_of!(ExtUuid, uuid), 8);
    assert_eq!(size_of::<ExtUuid>(), 24);
    assert_eq!(std::mem::offset_of!(FilesystemInfo, uuid), 16);
    assert_eq!(size_of::<FilesystemInfo>(), 1024);
    assert_eq!(size_of::<SubvolumeInfo>(), 504);
}

#[test]
fn ext4_rejects_unrecognized_lengths_and_flags() {
    for (length, flags) in [(0, 0), (15, 0), (17, 0), (u32::MAX, 0), (16, 1)] {
        let reply = ExtUuid {
            length,
            flags,
            uuid: [1; 16],
        };
        assert_eq!(
            reply.decode().expect_err("invalid header").kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn a_btrfs_snapshot_with_matching_inodes_still_has_a_separate_identity() -> io::Result<()> {
    let original = VolumeId::new([1; 16], NonZeroU64::new(256))?;
    let snapshot = VolumeId::new([1; 16], NonZeroU64::new(257))?;
    assert_eq!(original.uuid(), snapshot.uuid());
    assert_ne!(original, snapshot);
    Ok(())
}
