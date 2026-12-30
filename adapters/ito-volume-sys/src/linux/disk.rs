//! A device number can be reused after detach. Pair each block device with
//! the sequence of its whole disk and reject incomplete observations.

#[cfg(test)]
mod tests;

use super::{BTRFS, EXT4, FilesystemInfo, XFS, filesystem_info};
use rustix::fs::{Dir, Mode, OFlags, fstatfs, major, makedev, minor, open};
use std::{
    ffi::OsStr,
    fmt::Write,
    fs::File,
    io::{ErrorKind, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

// linux/magic.h. Containers may mask /sys or individual attributes.
const SYSFS_MAGIC: u32 = 0x6265_6572;

/// All block devices of one mounted filesystem, comparable within a boot.
///
/// ```
/// use ito_volume_sys::DiskIdentity;
/// fn inspect(disks: &DiskIdentity) { let _ = disks.devices(); }
/// ```
/// ```compile_fail
/// use ito_volume_sys::DiskIdentity;
/// let _ = DiskIdentity(Vec::new());
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskIdentity(Vec<(u64, u64)>);

impl DiskIdentity {
    /// Pairs of Linux device number and disk sequence, ordered by device.
    /// Partitions of the same disk share a sequence but keep distinct numbers.
    pub fn devices(&self) -> &[(u64, u64)] {
        &self.0
    }
}

/// Observe a borrowed regular file or directory on ext4, XFS or Btrfs.
/// Return no identity if any device or sequence cannot be verified. All
/// sysfs handles close before return. The caller retains the original file.
pub fn disk_identity(file: &File) -> Option<DiskIdentity> {
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() && !metadata.is_dir() {
        return None;
    }
    let kind = fstatfs(file).ok()?.f_type as u32;
    let info = if kind == BTRFS {
        Some(filesystem_info(file).ok()?)
    } else {
        None
    };
    let sys = Sysfs {
        root: Path::new("/sys"),
        magic: SYSFS_MAGIC,
    };
    let result = sys.observe(kind, metadata.dev(), info.as_ref())?;
    if let Some(before) = info {
        // Reject a membership change visible across the sysfs walk.
        let after = filesystem_info(file).ok()?;
        if !same_header(&before, &after) {
            return None;
        }
    }
    Some(result)
}

fn same_header(a: &FilesystemInfo, b: &FilesystemInfo) -> bool {
    a.uuid == b.uuid && a.num_devices == b.num_devices && a.max_id == b.max_id
}

struct Sysfs<'a> {
    root: &'a Path,
    magic: u32,
}

impl Sysfs<'_> {
    fn observe(
        &self,
        kind: u32,
        device: u64,
        info: Option<&FilesystemInfo>,
    ) -> Option<DiskIdentity> {
        match kind {
            EXT4 | XFS => {
                let name = format!("dev/block/{}:{}", major(device), minor(device));
                let found = self.block(&self.root.join(name))?;
                (found.0 == device).then(|| DiskIdentity(vec![found]))
            }
            BTRFS => self.btrfs(info?),
            _ => None,
        }
    }

    fn btrfs(&self, info: &FilesystemInfo) -> Option<DiskIdentity> {
        let expected = device_count(info.num_devices)?;
        if info.uuid == [0; 16] {
            return None;
        }
        let mut uuid = String::with_capacity(36);
        for (i, byte) in info.uuid.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                uuid.push('-');
            }
            write!(uuid, "{byte:02x}").ok()?;
        }
        let path = self.root.join("fs/btrfs").join(uuid).join("devices");
        let entries = Dir::read_from(self.open(&path)?).ok()?;
        let mut devices = Vec::new();
        for entry in entries {
            let entry = entry.ok()?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            if devices.len() == expected {
                return None;
            }
            devices.push(self.block(&path.join(OsStr::from_bytes(name)))?);
        }
        devices.sort_unstable();
        if devices.len() != expected || devices.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        Some(DiskIdentity(devices))
    }

    fn block(&self, link: &Path) -> Option<(u64, u64)> {
        let path = link.canonicalize().ok()?;
        if !path.starts_with(self.root.join("devices")) {
            return None;
        }
        let device = parse_device(&self.attribute(&path.join("dev"))?)?;
        let partition = path.join("partition");
        let disk = match partition.symlink_metadata() {
            Ok(_) => {
                positive(&self.attribute(&partition)?)?;
                path.parent()?
            }
            Err(error) if error.kind() == ErrorKind::NotFound => &path,
            Err(_) => return None,
        };
        let sequence = positive(&self.attribute(&disk.join("diskseq"))?)?;
        Some((device, sequence))
    }

    fn open(&self, path: &Path) -> Option<File> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = File::from(open(path, flags, Mode::empty()).ok()?);
        (fstatfs(&file).ok()?.f_type as u32 == self.magic).then_some(file)
    }

    fn attribute(&self, path: &Path) -> Option<String> {
        // Even u64::MAX occupies only 20 decimal digits and a newline.
        let mut text = String::new();
        self.open(path)?.take(33).read_to_string(&mut text).ok()?;
        if text.len() > 32 || text.pop()? != '\n' {
            return None;
        }
        Some(text)
    }
}

fn positive(text: &str) -> Option<u64> {
    let number = text.parse::<u64>().ok()?;
    (number != 0 && number.to_string() == text).then_some(number)
}

fn parse_device(text: &str) -> Option<u64> {
    let (left, right) = text.split_once(':')?;
    let major = left.parse::<u32>().ok()?;
    let minor = right.parse::<u32>().ok()?;
    // Kernel dev_t has a 12-bit major and 20-bit minor. Major zero is
    // reserved for anonymous devices, including Btrfs subvolumes.
    if !(1..4096).contains(&major) || minor >= 1 << 20 || format!("{major}:{minor}") != text {
        return None;
    }
    Some(makedev(major, minor))
}

fn device_count(count: u64) -> Option<usize> {
    let count = u16::try_from(count).ok()?;
    (count != 0).then_some(usize::from(count))
}
