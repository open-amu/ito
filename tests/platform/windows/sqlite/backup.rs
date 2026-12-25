//! The destination needs its own privacy check before any staging file
//! exists. A published backup must be complete and never overwritten.

use super::*;
use ito_winfs_sys::handles::identity;

#[test]
fn a_backup_into_an_untrusted_directory_leaves_no_files_behind() {
    let source = ManagedDir::new().expect("private source");
    let dir = ManagedDir::new().expect("destination");
    untrust(dir.path());
    let store =
        SqliteStore::open(&source.path().join("other.db"), create(), Fixed).expect("source");
    let result = store.backup(&dir.path().join("copy.db"));
    assert!(
        matches!(result, Err(StoreError::Configuration)),
        "{result:?}"
    );
    store.close().expect("close source");
    assert_eq!(fs::read_dir(dir.path()).expect("unchanged").count(), 0);
}

#[test]
fn a_published_backup_stands_alone_survives_a_collision_and_reopens_after_restore() {
    let source = ManagedDir::new().expect("private source");
    let dir = ManagedDir::new().expect("private destination");
    let copy = dir.path().join("copy.db");
    let store =
        SqliteStore::open(&source.path().join("state.db"), create(), Fixed).expect("source");
    store.backup(&copy).expect("publish");
    protected(&copy);
    let object = identity(&pin(&copy)).expect("published identity");
    let bytes = fs::read(&copy).expect("published bytes");
    assert!(matches!(
        store.backup(&copy),
        Err(StoreError::AlreadyExists)
    ));
    store.close().expect("close source");
    assert_eq!(identity(&pin(&copy)).expect("same file"), object);
    assert_eq!(fs::read(&copy).expect("preserved"), bytes);
    assert_eq!(
        fs::read_dir(dir.path()).expect("no staging files").count(),
        1
    );

    let restore = OpenMode::Restore {
        profile: profile(),
        previous: store_epoch(1),
        epoch: store_epoch(2),
    };
    let restored = SqliteStore::open(&copy, restore, Fixed).expect("restore");
    restored.close().expect("close restore");
    let next = SqliteStore::open(&copy, existing(2), Fixed).expect("reopen");
    next.close().expect("close");
    dir.close().expect("all handles released");
}
