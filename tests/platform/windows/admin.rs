//! Only an opted-in CI runner creates symbolic links. Each link must resolve
//! to the intended private object before the managed path rejects it.

use std::{
    env, fs,
    io::ErrorKind,
    os::windows::fs::{symlink_dir, symlink_file},
};

use super::*;
use ito_contracts::{ManagedDir, create_private_directory, managed_root};

fn require_admin_fixture() {
    assert_eq!(env::var("GITHUB_ACTIONS").expect("CI runner"), "true");
    assert_eq!(env::var("ITO_WINDOWS_ADMIN").expect("admin fixture"), "1");
}

fn assert_link_reaches(link: &Path, target: &Path) {
    assert!(link.is_symlink());
    assert_eq!(
        handles::identity(&pin(link)).expect("follow link"),
        handles::identity(&pin(target)).expect("original object")
    );
}

#[test]
fn a_directory_symlink_cannot_register_a_private_root() {
    require_admin_fixture();
    let temp = ManagedDir::new().expect("private parent");
    let real = temp.path().join("real");
    let link = temp.path().join("alias");
    create_private_directory(&real).expect("empty root");
    symlink_dir(&real, &link).expect("directory symlink privilege");
    assert_link_reaches(&link, &real);
    assert_eq!(
        Root::register(&link, profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        Root::create_and_register(&link.join("nested"), profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read_dir(&real).expect("no seal or child").count(), 0);
    let mut stamp = real.as_os_str().to_owned();
    stamp.push(":ito.root.v1:$DATA");
    assert_eq!(
        File::open(stamp).expect_err("no root stamp").kind(),
        ErrorKind::NotFound
    );
    fs::remove_dir(&link).expect("remove directory link");
    Root::register(&real, profile()).expect("real root").close();
    temp.close().expect("no leaked handles");
}

#[test]
fn a_file_symlink_to_the_original_member_cannot_grant_a_lease() {
    require_admin_fixture();
    let (temp, root) = managed_root(profile());
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let mut writer = root.write_handle(&group).expect("original writer");
    writer.write_all(0, b"original").expect("write member");
    writer.close().expect("flush");

    let member = temp.path().join(group.name()).join("video");
    let saved = member.with_file_name("saved");
    fs::rename(&member, &saved).expect("preserve member and stamp");
    symlink_file(&saved, &member).expect("file symlink privilege");
    assert_link_reaches(&member, &saved);
    assert_eq!(
        root.reader(&group, 0).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        root.write_handle(&group).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read(&saved).expect("unchanged member"), b"original");
    fs::remove_file(&member).expect("remove file link");
    fs::rename(&saved, &member).expect("restore original member");
    root.write_handle(&group)
        .expect("original lease available")
        .close()
        .expect("unchanged identity");
    root.close();
    temp.close().expect("no leaked handles");
}
