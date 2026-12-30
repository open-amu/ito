//! A rejected creation must leave both names free for use after the
//! temporary sync root has been unregistered by the fixture runner.

use std::{env, path::PathBuf};

use ito_fs::create_private_directory;
use ito_winfs_sys::open::{Kind, child};

use super::*;

fn paths() -> [PathBuf; 2] {
    let parent = PathBuf::from(env::var_os("ITO_SYNC_CHILD").expect("temporary sync fixture"));
    [parent.join("private"), parent.join("managed")]
}

#[test]
fn an_unmarked_sync_parent_refuses_creation_without_leaving_either_directory() {
    let [private, managed] = paths();
    // Neither component may fail the ordinary reparse check before admission.
    let parent = private.parent().expect("unmarked directory");
    let root = parent.parent().expect("temporary sync root");
    let scratch = pin(root.parent().expect("temporary directory"));
    let sync = child(&scratch, root.file_name().expect("root"), Kind::Directory).expect("root");
    let nested = child(&sync, parent.file_name().expect("child"), Kind::Directory).expect("child");
    assert_eq!(
        ito_winfs_sys::open::check_local_directory(&nested)
            .expect_err("inside sync root")
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );

    let first = create_private_directory(&private);
    let second = Root::create_and_register(&managed, profile()).err();
    assert_eq!(first, Err(StoreFailure::Unauthorized));
    assert_eq!(second, Some(StoreFailure::Unauthorized));
    assert_eq!(
        [private, managed].map(|path| path.try_exists().expect("inspect refused name")),
        [false, false]
    );
}

#[test]
fn unregistering_the_sync_root_allows_both_original_names() {
    let [private, managed] = paths();
    create_private_directory(&private).expect("same private name");
    Root::create_and_register(&managed, profile())
        .expect("same managed name")
        .close();
}
