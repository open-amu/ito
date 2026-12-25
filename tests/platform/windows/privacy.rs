//! A grant may spare the parent yet expose its children. Exercise the
//! effective permissions on real directories, seals, leases and payloads.

use std::{fs, io::ErrorKind, process::Command};

use ito_contracts::{ManagedDir, create_private_directory};
use ito_winfs_sys::{check_private, check_private_parent, check_protected};

use super::*;

fn permissions(path: &Path, args: &[&str]) {
    let output = Command::new("icacls.exe")
        .arg(path)
        .args(args)
        .output()
        .expect("change fixture permissions");
    assert!(output.status.success(), "{output:?}");
}

fn refused_before_sealing(path: &Path) {
    assert_eq!(
        Root::register(path, profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read_dir(path).expect("no seal").count(), 0);
    let mut stamp = path.as_os_str().to_owned();
    stamp.push(":ito.root.v1:$DATA");
    assert_eq!(
        File::open(stamp).expect_err("no root stamp").kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn inherit_only_write_access_cannot_reach_managed_children() {
    let temp = ManagedDir::new().expect("private parent");
    let path = temp.path();
    // The null SID names no account, but its write grant violates the
    // policy as soon as a child inherits it.
    permissions(path, &["/grant", "*S-1-0-0:(OI)(CI)(IO)W"]);
    check_private(&pin(path)).expect("no current write grant");
    assert_eq!(
        check_private_parent(&pin(path))
            .expect_err("inheritable write grant")
            .kind(),
        ErrorKind::PermissionDenied
    );
    let ordinary = path.join("ordinary");
    // Keep the owner constant even when the elevated token would
    // otherwise assign ownership of a new directory to Administrators.
    create_private_directory(&ordinary).expect("owner is the current user");
    check_protected(&pin(&ordinary)).expect("unaffected by parent grants");
    permissions(&ordinary, &["/inheritance:e"]);
    assert_eq!(
        check_private(&pin(&ordinary))
            .expect_err("inherited write grant")
            .kind(),
        ErrorKind::PermissionDenied
    );
    refused_before_sealing(&ordinary);
    fs::remove_dir(ordinary).expect("empty parent");

    let root = Root::register(path, profile()).expect("protected creation");
    let group = root.prepare(&[payload("dir/video")]).expect("prepare");
    let name = group.name();
    let container = path.join(&name);
    for object in [
        path.join(".ito-owner"),
        path.join(format!(".ito-lease-{name}")),
        container.join("dir/video"),
        container.join("dir"),
        container,
    ] {
        check_protected(&pin(&object)).expect("protected child");
    }
    root.close();
    temp.close().expect("all pins released");
}

fn lower_integrity(path: &Path) {
    check_private(&pin(path)).expect("initially private");
    permissions(path, &["/setintegritylevel", "L"]);
    assert_eq!(
        check_private(&pin(path)).expect_err("low integrity").kind(),
        ErrorKind::PermissionDenied
    );
}

#[test]
fn a_low_integrity_root_is_rejected_before_sealing() {
    let temp = ManagedDir::new().expect("private root");
    lower_integrity(temp.path());
    refused_before_sealing(temp.path());
    temp.close().expect("no residual handles");
}

#[test]
fn a_low_integrity_payload_cannot_be_reopened() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let reader = root.reader(&group, 0).expect("original reader");
    lower_integrity(&temp.path().join(group.name()).join("video"));
    assert_eq!(reader.close(), Err(StoreFailure::Unauthorized));
    assert_eq!(
        root.reader(&group, 0).err(),
        Some(StoreFailure::Unauthorized)
    );
    root.close();
    temp.close().expect("all pins released");
}
