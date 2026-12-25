//! Tombstones describe old objects. Only live claims exclude another
//! execution from the same container or any of its individual members.

use super::*;
use ito_ports::files::FileIdentity;

#[test]
fn live_claims_exclude_both_container_and_file_tokens_but_history_never_does() {
    let (db, host, client, _dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let other = host
        .service
        .submit(client.create(3, 4, 5))
        .expect("independent claim");
    let execution = host.snapshot(client.scope, other.task).execution().id.get();
    let mut conn = Connection::open(db.path()).expect("constraint probe");
    conn.pragma_update(None, "foreign_keys", true)
        .expect("foreign keys");
    let member = group.artifacts[0].identity;
    let fresh = root.prepare(&targets()).expect("independent tokens");
    let mut probe = |container: FileIdentity, artifact: FileIdentity| {
        // Probe inside a rolled-back transaction. Other never receives a
        // managed manifest or authority to open the first task's files.
        let txn = conn.transaction().expect("transaction");
        let container = container.get().to_be_bytes();
        let artifact = artifact.get().to_be_bytes();
        txn.execute(
            "INSERT INTO file_manifests(execution_id,root_token,container_token,file_count)
             VALUES(?1,?2,?3,1)",
            rusqlite::params![execution, group.root.get().to_be_bytes(), container],
        )
        .expect("immutable history permits tokens");
        txn.execute(
            "INSERT INTO artifacts(execution_id,ordinal,path,comparison_key,kind,file_token)
             VALUES(?1,0,'item','item','payload',?2)",
            rusqlite::params![execution, artifact],
        )
        .expect("member");
        let result = txn.execute(
            "INSERT INTO file_claims(execution_id,ordinal,file_token,container_token)
             VALUES(?1,0,?2,?3)",
            rusqlite::params![execution, artifact, container],
        );
        txn.rollback().expect("discard probe");
        result
    };
    for conflict in [
        probe(group.container, fresh.artifacts[0].identity),
        probe(fresh.container, member),
    ] {
        assert_eq!(
            conflict.expect_err("live exclusion").sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }
    remove(&host, client, first);
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    assert_eq!(
        probe(group.container, member).expect("no permanent claim"),
        1
    );
    assert_eq!(counts(&db), (1, 2, 0));
}

#[test]
fn new_root_at_the_same_path_cannot_replay_or_release_the_old_group() {
    let (db, host, client, dir, root) = setup();
    let (first, manifest) = accepted(&host, client, &root);
    let original = root.identity().expect("registered");
    root.close();
    let parent = tempfile::tempdir().expect("sibling");
    let saved = parent.path().join("original");
    fs::rename(dir.path(), &saved).expect("move root");
    ito_contracts::create_private_directory(dir.path()).expect("replacement");
    let fresh = Root::register(dir.path(), host.history.profile).expect("register");
    assert_ne!(fresh.identity(), Ok(original));
    assert_eq!(
        host.files(&fresh)
            .create(client.create(1, 2, 3), &targets()),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    remove(&host, client, first);
    assert!(host.files(&fresh).release(first.task).is_err());
    assert_eq!(counts(&db), (1, 2, 2));
    let moved = Root::register(&saved, host.history.profile).expect("original root");
    assert_eq!(moved.identity(), Ok(manifest.root));
    assert_eq!(host.files(&moved).release(first.task), Ok(true));
    assert_eq!(counts(&db), (1, 2, 0));
}
