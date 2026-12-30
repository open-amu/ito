//! The synthetic Btrfs st_dev and the maximum device ID say nothing about
//! how many block devices must be present in this filesystem's sysfs list.

use super::*;

const UUID: [u8; 16] = [
    0x01, 0xab, 0x23, 0xcd, 0x45, 0xef, 0x67, 0x89, 0x10, 0xba, 0x32, 0xdc, 0x54, 0xfe, 0x76, 0x98,
];

fn info(count: u64) -> FilesystemInfo {
    FilesystemInfo {
        max_id: 97,
        num_devices: count,
        uuid: UUID,
        remaining: [0; 992],
    }
}

fn members(tree: &Tree) -> io::Result<PathBuf> {
    let dir = tree
        .0
        .path()
        .join("fs/btrfs/01ab23cd-45ef-6789-10ba-32dc54fe7698/devices");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[test]
fn two_partitions_on_one_disk_and_another_disk_form_one_sorted_set() -> io::Result<()> {
    let tree = Tree::new()?;
    let dir = members(&tree)?;
    let disk = tree.node("sda", "8:0")?;
    fs::write(disk.join("diskseq"), "15\n")?;
    let other = tree.node("sdb", "8:16")?;
    fs::write(other.join("diskseq"), "14\n")?;
    symlink(other, dir.join("sdb"))?;
    for number in [2, 1] {
        let name = format!("sda{number}");
        let part = tree.node(&format!("sda/{name}"), &format!("8:{number}"))?;
        fs::write(part.join("partition"), format!("{number}\n"))?;
        symlink(part, dir.join(name))?;
    }
    let sys = tree.sysfs()?;
    let id = sys.observe(BTRFS, 42, Some(&info(3))).expect("all devices");
    assert_eq!(id.devices(), &[(0x801, 15), (0x802, 15), (0x810, 14)]);
    // After reattachment the first partition has a new number. The
    // membership directory still enumerates the same links in its own order.
    let block = tree.0.path().join("dev/block");
    fs::rename(block.join("8:1"), block.join("259:256"))?;
    fs::write(disk.join("sda1/dev"), "259:256\n")?;
    fs::write(disk.join("diskseq"), "16\n")?;
    let next = sys
        .observe(BTRFS, 99, Some(&info(3)))
        .expect("changed parent");
    assert_eq!(next.devices(), &[(0x802, 16), (0x810, 14), (0x11_0300, 16)]);
    Ok(())
}

#[test]
fn a_partial_extra_or_duplicated_list_cannot_cover_the_filesystem() -> io::Result<()> {
    let tree = Tree::new()?;
    let sys = tree.sysfs()?;
    let observe = |count| sys.observe(BTRFS, 42, Some(&info(count)));
    assert!(sys.observe(BTRFS, 42, None).is_none());
    assert!(observe(1).is_none());
    let dir = members(&tree)?;
    assert!(observe(0).is_none());
    let disk = tree.node("sda", "8:0")?;
    fs::write(disk.join("diskseq"), "1\n")?;
    symlink(&disk, dir.join("sda"))?;
    assert_eq!(observe(1).expect("one device").devices(), &[(0x800, 1)]);
    assert!(observe(2).is_none());
    symlink(&disk, dir.join("alias"))?;
    assert!(observe(2).is_none());
    fs::remove_file(dir.join("alias"))?;
    let other = tree.node("sdb", "8:16")?;
    symlink(&other, dir.join("sdb"))?;
    assert!(observe(2).is_none(), "missing diskseq");
    assert!(observe(1).is_none(), "unreadable entry cannot be skipped");
    fs::write(other.join("diskseq"), "2\n")?;
    assert!(observe(1).is_none(), "unexpected device");
    assert!(observe(2).is_some());
    fs::remove_file(other.join("dev"))?;
    assert!(observe(2).is_none());
    Ok(())
}

#[test]
fn invalid_filesystem_counts_are_rejected_before_enumeration() {
    assert_eq!(device_count(1), Some(1));
    assert_eq!(device_count(65_535), Some(65_535));
    for count in [0, 65_536, u64::MAX] {
        assert_eq!(device_count(count), None);
    }
}

#[test]
fn a_changed_filesystem_header_invalidates_the_device_walk() {
    let original = info(2);
    assert!(same_header(&original, &info(2)));
    assert!(!same_header(&original, &info(1)));
    let mut replaced = info(2);
    replaced.max_id += 1;
    assert!(!same_header(&original, &replaced));
    let mut other = info(2);
    other.uuid[0] ^= 1;
    assert!(!same_header(&original, &other));
}

#[test]
fn a_zero_uuid_cannot_select_even_a_complete_device_list() -> io::Result<()> {
    let tree = Tree::new()?;
    let dir = members(&tree)?;
    let disk = tree.node("sda", "8:0")?;
    fs::write(disk.join("diskseq"), "1\n")?;
    symlink(disk, dir.join("sda"))?;
    let empty = "00000000-0000-0000-0000-000000000000";
    let parent = dir.parent().expect("filesystem");
    fs::rename(parent, parent.with_file_name(empty))?;
    let mut missing = info(1);
    missing.uuid = [0; 16];
    assert!(tree.sysfs()?.observe(BTRFS, 42, Some(&missing)).is_none());
    Ok(())
}

#[test]
fn a_malformed_block_number_cannot_alias_another_disk() {
    assert_eq!(parse_device("259:256"), Some(0x11_0300));
    for raw in [
        "0:0",
        "0:1",
        "8:",
        "8:0:1",
        "8:01",
        "8: 0",
        "+8:0",
        "8:-1",
        "4096:0",
        "8:1048576",
    ] {
        assert_eq!(parse_device(raw), None, "{raw:?}");
    }
}
