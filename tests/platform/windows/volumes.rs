//! The runner independently identifies each backing store. External paths
//! are checked only through existing objects, even if a refusal regresses.

use std::{env, fs, io::ErrorKind, path::PathBuf};

use ito_winfs_sys::{
    Failure, classify,
    open::{Kind, child, entry_exists, volume_root},
};

use super::*;

#[test]
fn a_substituted_drive_cannot_replace_the_volume_root() {
    let drive = env::var("ITO_SUBST_DRIVE").expect("temporary alias");
    let path = PathBuf::from(env::var_os("ITO_SUBST_PARENT").expect("original directory"));
    let alias = PathBuf::from(format!("{drive}\\"));
    assert_eq!(
        handles::identity(&pin(&alias)).expect("alias"),
        handles::identity(&pin(&path)).expect("physical directory")
    );
    let error = volume_root(drive.as_bytes()[0]).expect_err("not a real volume root");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(classify(&error), Failure::Unauthorized);
    assert_eq!(
        Root::create_and_register(&alias.join("managed"), profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read_dir(&path).expect("no side effects").count(), 0);
}

fn fixture() -> PathBuf {
    PathBuf::from(env::var_os("ITO_WINDOWS_FIXTURE").expect("verified fixture"))
}

#[test]
fn a_mapped_network_drive_is_unavailable_before_traversal() {
    let path = fixture();
    assert!(path.is_dir());
    let drive = path.as_os_str().as_encoded_bytes()[0];
    let error = volume_root(drive).expect_err("remote device");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.raw_os_error(), None, "drive query must succeed");
    assert_eq!(classify(&error), Failure::Unavailable);
}

fn refused_directory() {
    let path = fixture();
    let parent = pin(path.parent().expect("containing directory"));
    let name = path.file_name().expect("fixture component");
    assert!(entry_exists(&parent, name).expect("existing directory"));
    let error = child(&parent, name, Kind::Directory).expect_err("no traversal");
    assert_eq!(
        error.raw_os_error(),
        None,
        "reject the object after opening"
    );
    assert_eq!(classify(&error), Failure::Unauthorized);
}

#[test]
fn a_mounted_volume_cannot_redirect_a_directory_open() {
    refused_directory();
}

#[test]
fn a_cloud_placeholder_cannot_supply_a_managed_directory() {
    refused_directory();
}
