//! A supported clone must avoid streaming the data without bringing the
//! source's stamp or unrelated attributes into the published file.

use super::*;
use crate::os::{StampKind, check_stamp_absent, create_stamp, identity, read_stamp};
use rustix::fs::{XattrFlags, fgetxattr_query, fsetxattr};
use std::{fs, io::Write, os::unix::fs::FileExt, path::PathBuf};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn supported(parent: &File, source: &File) -> bool {
    use rustix::fs::{CloneFlags, fclonefileat};
    match fclonefileat(source, parent, "probe", CloneFlags::NOOWNERCOPY) {
        Ok(()) => true,
        Err(Errno::NOTSUP | Errno::NOSYS) => false,
        Err(error) => panic!("unexpected clone refusal {error}"),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn supported(parent: &File, source: &File) -> bool {
    let file = create_file(parent, "probe").expect("probe");
    match rustix::fs::ioctl_ficlone(&file, source) {
        Ok(()) => true,
        Err(Errno::NOTTY | Errno::OPNOTSUPP | Errno::NOSYS | Errno::INVAL) => false,
        Err(error) => panic!("unexpected clone refusal {error}"),
    }
}

#[test]
fn a_capable_volume_clones_managed_data_and_never_exports_foreign_attributes() {
    let nonce = getrandom::u64().expect("private directory");
    let path = std::env::temp_dir().join(format!("ito-clone-{nonce:016x}"));
    crate::create_private_directory(&path).expect("private root");
    let scratch = Scratch(path);
    let parent = File::open(&scratch.0).expect("parent");
    let mut source = create_file(&parent, "source").expect("original");
    source.write_all(&[42; 8192]).expect("original data");
    create_stamp(&source, StampKind::Artifact, b"original").expect("stamp");
    source.sync_all().expect("stable source");
    let capable = supported(&parent, &source);
    let (first, cloned) = clone_or_create(&parent, "first", &source).expect("first");
    assert_eq!(cloned, capable);
    assert!(identity(&first).expect("clone") != identity(&source).expect("original"));
    check_stamp_absent(&first, StampKind::Artifact).expect("no original stamp");
    if cloned {
        let mut verified = [0; 8192];
        first.read_exact_at(&mut verified, 0).expect("clone");
        assert!(verified == [42; 8192]);
        first.write_all_at(b"other", 0).expect("private write");
        source.read_exact_at(&mut verified, 0).expect("original");
        assert!(verified == [42; 8192]);
    } else {
        assert_eq!(first.metadata().expect("new file").len(), 0);
    }
    let key = "user.ito.test";
    fsetxattr(&source, key, b"private", XattrFlags::CREATE).expect("foreign attribute");
    let (second, data_only) = clone_or_create(&parent, "second", &source).expect("second");
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    assert!(!data_only);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    assert_eq!(data_only, capable);
    if !data_only {
        assert_eq!(second.metadata().expect("stream target").len(), 0);
    }
    check_stamp_absent(&second, StampKind::Artifact).expect("no original stamp");
    assert!(fgetxattr_query(&second, key).is_err());
    assert_eq!(fgetxattr_query(&source, key), Ok(7));
    let mut stamp = [0; 8];
    read_stamp(&source, StampKind::Artifact, &mut stamp).expect("source stamp");
    assert_eq!(&stamp, b"original");
}
