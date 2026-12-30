//! Exercise the Linux block links and attributes without depending on the
//! runner's device layout or changing a real mount.

mod btrfs;

use super::*;
use std::{env, fs, io, os::unix::fs::symlink, path::PathBuf};

struct Tree(tempfile::TempDir);

impl Tree {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("dev/block"))?;
        Ok(Self(root))
    }

    fn sysfs(&self) -> io::Result<Sysfs<'_>> {
        let root = self.0.path();
        Ok(Sysfs {
            root,
            magic: fstatfs(File::open(root)?)?.f_type as u32,
        })
    }

    fn node(&self, name: &str, device: &str) -> io::Result<PathBuf> {
        let dir = self.0.path().join("devices/block").join(name);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("dev"), format!("{device}\n"))?;
        symlink(
            Path::new("../../devices/block").join(name),
            self.0.path().join("dev/block").join(device),
        )?;
        Ok(dir)
    }
}

#[test]
fn xfs_and_ext4_keep_the_high_minor_bits_of_the_locked_device() -> io::Result<()> {
    let tree = Tree::new()?;
    let disk = tree.node("nvme0n1", "259:256")?;
    fs::write(disk.join("diskseq"), "18446744073709551615\n")?;
    let sys = tree.sysfs()?;
    for kind in [EXT4, XFS] {
        let id = sys.observe(kind, 0x11_0300, None).expect("whole disk");
        assert_eq!(id.devices(), &[(0x11_0300, u64::MAX)]);
    }
    assert!(sys.observe(0, 0x11_0300, None).is_none());
    let untrusted = Sysfs {
        magic: SYSFS_MAGIC,
        ..sys
    };
    assert!(untrusted.observe(EXT4, 0x11_0300, None).is_none());
    Ok(())
}

#[test]
fn a_partition_keeps_its_own_number_and_uses_the_parent_sequence() -> io::Result<()> {
    let tree = Tree::new()?;
    let disk = tree.node("sda", "8:0")?;
    let part = tree.node("sda/sda3", "8:3")?;
    fs::write(part.join("partition"), "3\n")?;
    fs::write(part.join("diskseq"), "999\n")?;
    let sys = tree.sysfs()?;
    assert!(sys.observe(XFS, 0x803, None).is_none());
    fs::write(disk.join("diskseq"), "27\n")?;
    let id = sys.observe(XFS, 0x803, None).expect("partition");
    assert_eq!(id.devices(), &[(0x803, 27)]);
    fs::write(part.join("partition"), "0\n")?;
    assert!(sys.observe(XFS, 0x803, None).is_none());
    Ok(())
}

#[test]
fn missing_wrong_or_unreadable_attributes_cannot_identify_a_disk() -> io::Result<()> {
    let tree = Tree::new()?;
    let sys = tree.sysfs()?;
    let missing = || assert!(sys.observe(EXT4, 0x800, None).is_none());
    missing();
    let disk = tree.node("sda", "8:0")?;
    missing();
    let seq = disk.join("diskseq");
    fs::create_dir(&seq)?;
    missing();
    fs::remove_dir(&seq)?;
    fs::write(disk.join("other"), "19\n")?;
    symlink("other", &seq)?;
    missing();
    fs::remove_file(&seq)?;
    fs::write(&seq, "19\n")?;
    fs::write(disk.join("dev"), "8:1\n")?;
    missing();
    fs::remove_file(disk.join("dev"))?;
    missing();
    Ok(())
}

#[test]
fn an_attribute_must_be_a_complete_bounded_kernel_value() -> io::Result<()> {
    let tree = Tree::new()?;
    let disk = tree.node("sda", "8:0")?;
    let sys = tree.sysfs()?;
    for bad in [
        "",
        "0\n",
        "+1\n",
        "01\n",
        " 1\n",
        "12",
        "1\n2\n",
        "18446744073709551616\n",
        "1\n                                 ",
    ] {
        fs::write(disk.join("diskseq"), bad)?;
        assert!(sys.observe(XFS, 0x800, None).is_none(), "{bad:?}");
    }
    let seq = disk.join("diskseq");
    fs::write(&seq, format!("{}\n", "1".repeat(32)))?;
    assert!(sys.attribute(&seq).is_none());
    Ok(())
}

#[test]
fn a_block_link_cannot_point_outside_the_device_tree() -> io::Result<()> {
    let tree = Tree::new()?;
    let root = tree.0.path();
    let other = root.join("devices-copy");
    fs::create_dir(&other)?;
    fs::write(other.join("dev"), "8:0\n")?;
    fs::write(other.join("diskseq"), "20\n")?;
    symlink(other, root.join("dev/block/8:0"))?;
    assert!(tree.sysfs()?.observe(EXT4, 0x800, None).is_none());
    Ok(())
}

#[test]
fn a_procfs_descriptor_cannot_identify_a_block_device() -> io::Result<()> {
    assert!(crate::disk_identity(&File::open("/proc/self/status")?).is_none());
    Ok(())
}

#[test]
fn a_locked_file_and_its_parent_report_the_same_live_devices() -> io::Result<()> {
    let Some(name) = env::var_os("ITO_TEST_DISK_FILE") else {
        return Ok(());
    };
    let path = Path::new(&name);
    let lock = File::open(path)?;
    lock.try_lock().expect("dedicated fixture");
    let parent = File::open(path.parent().expect("absolute path"))?;
    let identity = crate::disk_identity(&lock).expect("supported filesystem");
    assert_eq!(crate::disk_identity(&parent).as_ref(), Some(&identity));
    let devices = identity.devices();
    assert!(!devices.is_empty());
    assert!(devices.windows(2).all(|w| w[0].0 < w[1].0));
    assert!(devices.iter().all(|&(dev, seq)| dev != 0 && seq != 0));
    if let Ok(number) = env::var("ITO_TEST_DISKSEQ") {
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].1, number.parse::<u64>().expect("diskseq"));
    }
    File::open(path)?.try_lock().expect_err("lock still held");
    Ok(())
}
