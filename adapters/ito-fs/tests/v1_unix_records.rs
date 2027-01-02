//! Read the original Unix bytes independently so a matching change to the
//! writer and verifier cannot silently invalidate existing roots.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{
    fs::{self, DirBuilder, File},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use ito_fs::Root;
use ito_ports::{
    files::{FileId, FileKind, FileRoot, PayloadRoot, Target},
    store::ProfileId,
};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn inode(path: &Path) -> [u8; 8] {
    path.metadata().expect("metadata").ino().to_be_bytes()
}

fn check_attribute(path: &Path, name: &str, expected: &[u8]) {
    let file = File::open(path).expect("stamped object");
    let mut bytes = vec![0; expected.len() + 1];
    let length = rustix::fs::fgetxattr(&file, name, bytes.as_mut_slice()).expect("attribute");
    assert_eq!(&bytes[..length], expected);
}

fn check_stamp(path: &Path, text: &str) {
    let mut bytes = inode(path).to_vec();
    bytes.extend(text.as_bytes());
    check_attribute(path, "user.ito.artifact.v1", &bytes);
}

#[test]
fn registering_a_root_and_extending_a_group_preserve_the_unix_v1_records() {
    let nonce = getrandom::u64().expect("temporary name");
    let path = std::env::temp_dir().join(format!("ito-v1-{nonce:016x}"));
    DirBuilder::new().mode(0o700).create(&path).expect("root");
    let scratch = Scratch(path);
    let path = &scratch.0;
    let profile = ProfileId::new(0x0102_0304_0506_0708).expect("profile");
    let root = Root::register(path, profile).expect("register");
    let token = root.identity().expect("root identity").get();
    check_attribute(path, "user.ito.root.v1", &token.to_be_bytes());

    let seal = path.join(".ito-owner");
    let volume = ito_volume_sys::volume_id(&File::open(path).expect("root")).expect("volume");
    let mut owner = b"ito-root-v1".to_vec();
    owner.extend(profile.get().to_be_bytes());
    owner.extend(volume.uuid());
    if let Some(tree) = volume.subvolume() {
        owner.extend(tree.get().to_be_bytes());
    }
    owner.extend(token.to_be_bytes());
    owner.extend(inode(path));
    owner.extend(inode(&seal));
    assert_eq!(fs::read(seal).expect("seal"), owner);

    let targets = [
        ("Meta/Café.bin", FileKind::Control, "control"),
        ("edge", FileKind::Boundary, "boundary"),
    ];
    let base = root
        .prepare(&targets.map(|(path, kind, _)| Target {
            path: path.into(),
            kind,
        }))
        .expect("base");
    let name = format!("{:032x}", base.container.get());
    let container = path.join(&name);
    check_stamp(&container, &format!("container/{token:032x}/{name}"));

    let lease = path.join(format!(".ito-lease-{name}"));
    let mut record = b"ito-group-v1".to_vec();
    record.extend(inode(&lease));
    record.extend(token.to_be_bytes());
    for (index, (relative, _, role)) in targets.into_iter().enumerate() {
        let token = base.artifacts[index].identity.get();
        let line = format!("{name}/2/{index}/{role}/{token:032x}/{relative}");
        check_stamp(&container.join(relative), &line);
        record.extend(line.as_bytes());
        record.push(b'\n');
    }
    assert_eq!(fs::read(&lease).expect("lease"), record);

    let guard = root.guard_payloads(&base).expect("guard");
    let files = root
        .prepare_payloads(&base, &[FileId::new(17).expect("file ID")], None)
        .expect("selection");
    let token = files[0].artifact.identity.get();
    let payload = format!("payload-{token:032x}");
    check_stamp(
        &container.join(&payload),
        &format!("payload/{name}/17/{token:032x}/{payload}"),
    );
    assert_eq!(fs::read(lease).expect("immutable lease"), record);
    guard.close();
    root.close();
}
