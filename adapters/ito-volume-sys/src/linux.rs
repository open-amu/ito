//! Select one stable UUID source per filesystem across kernel upgrades.
//! In particular XFS statfs returns the encoded block device in f_fsid.

#[cfg(target_os = "linux")]
pub(super) mod disk;
#[cfg(test)]
mod tests;

use std::{fs::File, io, num::NonZeroU64};

use rustix::{
    fs::fstatfs,
    io::Errno,
    ioctl::{Opcode, Updater, ioctl, opcode},
};

use super::VolumeId;

const XFS: u32 = 0x5846_5342;
const EXT4: u32 = 0xef53;
const BTRFS: u32 = 0x9123_683e;

pub(super) fn identify(file: &File) -> io::Result<VolumeId> {
    // Linux magic numbers are 32 bits, including on targets where f_type
    // is a signed long and BTRFS_SUPER_MAGIC has the sign bit set.
    match fstatfs(file)?.f_type as u32 {
        XFS => xfs(file),
        EXT4 => ext4(file),
        BTRFS => btrfs(file),
        _ => Err(io::ErrorKind::Unsupported.into()),
    }
}

// An older kernel can recognize the filesystem but lack its UUID or
// subvolume request. Do not hide errors while reading a supported volume.
fn ioctl_error(error: Errno) -> io::Error {
    match error {
        Errno::NOTTY => io::ErrorKind::Unsupported.into(),
        _ => error.into(),
    }
}

// xfs_fsop_geom_v1 in fs/xfs/libxfs/xfs_fs.h. Preserve the native u64
// alignment, which also determines the size encoded in the ioctl number.
#[repr(C)]
#[derive(Default)]
struct Geometry {
    sizes: [u32; 8],
    blocks: [u64; 4],
    uuid: [u8; 16],
    layout: [u32; 7],
}

fn xfs(file: &File) -> io::Result<VolumeId> {
    const GEOMETRY_V1: Opcode = opcode::read::<Geometry>(b'X', 100);
    let mut geometry = Geometry::default();
    // SAFETY: The caller lends a live directory. XFS_IOC_FSGEOMETRY_V1
    // writes one C-layout geometry into this exclusive, synchronous borrow.
    #[expect(unsafe_code, reason = "read the XFS superblock UUID by descriptor")]
    unsafe {
        ioctl(file, Updater::<GEOMETRY_V1, _>::new(&mut geometry)).map_err(ioctl_error)?;
    }
    VolumeId::new(geometry.uuid, None)
}

// EXT4_IOC_GETFSUUID encodes only the fixed fsuuid header. The buffer
// includes the flexible byte array whose capacity is passed in fsu_len.
#[repr(C)]
struct ExtUuid {
    length: u32,
    flags: u32,
    uuid: [u8; 16],
}

impl ExtUuid {
    fn decode(self) -> io::Result<VolumeId> {
        if self.length != 16 || self.flags != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        VolumeId::new(self.uuid, None)
    }
}

fn ext4(file: &File) -> io::Result<VolumeId> {
    const GET_UUID: Opcode = opcode::read::<[u32; 2]>(b'f', 44);
    let mut reply = ExtUuid {
        length: 16,
        flags: 0,
        uuid: [0; 16],
    };
    // SAFETY: The caller lends a live directory. The initialized C header
    // advertises exactly the writable tail of this exclusively borrowed
    // buffer. EXT4_IOC_GETFSUUID does not retain the pointer after return.
    #[expect(unsafe_code, reason = "read the ext4 superblock UUID by descriptor")]
    unsafe {
        ioctl(file, Updater::<GET_UUID, _>::new(&mut reply)).map_err(ioctl_error)?;
    }
    reply.decode()
}

// linux/btrfs.h defines fixed size replies. Keep unused fields zeroed,
// including all input feature flags.
#[repr(C)]
struct FilesystemInfo {
    max_id: u64,
    num_devices: u64,
    uuid: [u8; 16],
    remaining: [u8; 992],
}

#[repr(C)]
struct SubvolumeInfo {
    tree: u64,
    remaining: [u8; 496],
}

fn filesystem_info(file: &File) -> io::Result<FilesystemInfo> {
    const FS_INFO: Opcode = opcode::read::<FilesystemInfo>(0x94, 31);
    let mut fs = FilesystemInfo {
        max_id: 0,
        num_devices: 0,
        uuid: [0; 16],
        remaining: [0; 992],
    };
    // SAFETY: The caller lends a live descriptor. BTRFS_IOC_FS_INFO
    // borrows this aligned UAPI reply exclusively until ioctl returns.
    #[expect(
        unsafe_code,
        reason = "read the Btrfs filesystem UUID and device count"
    )]
    unsafe {
        ioctl(file, Updater::<FS_INFO, _>::new(&mut fs)).map_err(ioctl_error)?;
    }
    Ok(fs)
}

fn btrfs(file: &File) -> io::Result<VolumeId> {
    const SUBVOL_INFO: Opcode = opcode::read::<SubvolumeInfo>(0x94, 60);
    let fs = filesystem_info(file)?;
    let mut subvolume = SubvolumeInfo {
        tree: 0,
        remaining: [0; 496],
    };
    // SAFETY: The caller lends the same directory to both queries. The
    // kernel borrows the exact UAPI output exclusively during ioctl.
    #[expect(unsafe_code, reason = "read the Btrfs subvolume identity")]
    unsafe {
        ioctl(file, Updater::<SUBVOL_INFO, _>::new(&mut subvolume)).map_err(ioctl_error)?;
    }
    let tree = NonZeroU64::new(subvolume.tree).ok_or(io::ErrorKind::InvalidData)?;
    VolumeId::new(fs.uuid, Some(tree))
}
