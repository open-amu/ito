//! Lost paths must not strand claims or hide a surviving descriptor.

use super::*;

#[cfg(windows)]
fn assert_delete_blocked(tree: &std::path::Path) {
    let error =
        fs::remove_file(tree.join("data/payload")).expect_err("reader denies delete sharing");
    assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
}

#[test]
fn removing_the_tree_does_not_hide_open_handles_or_block_later_reuse() {
    let (db, host, client, dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let reader = root.reader(&group, 0).expect("pin");
    let writer = root.write_handle(&group).expect("pin");
    let tree = dir.path().join(group.name());
    #[cfg(unix)]
    fs::remove_dir_all(&tree).expect("delete tree");
    #[cfg(windows)]
    assert_delete_blocked(&tree);
    remove(&host, client, first);
    for handle in [Some(writer), None] {
        assert_eq!(host.files(&root).release(first.task), Ok(false));
        assert_eq!(counts(&db), (1, 2, 2));
        drop(handle);
    }
    drop(reader);
    #[cfg(windows)]
    fs::remove_dir_all(&tree).expect("delete tree after both pins close");
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    assert_eq!(counts(&db), (1, 2, 0));
    let fresh = host
        .files(&root)
        .create(client.create(3, 4, 3), &targets())
        .expect("reuse output");
    let next = host
        .store
        .manifest(host.history, fresh.task)
        .expect("manifest");
    assert_ne!(next.container, group.container);
    assert_ne!(next.artifacts[0].identity, group.artifacts[0].identity);
    assert_eq!(counts(&db), (2, 4, 2));
}

#[test]
fn a_detached_or_hardlinked_payload_is_never_followed_on_release() {
    for hardlink in [true, false] {
        let (db, host, client, dir, root) = setup();
        let (first, group) = accepted(&host, client, &root);
        let leaf = dir.path().join(group.name()).join("data/payload");
        let moved = dir.path().join("moved");
        fs::write(&leaf, b"preserve").expect("write");
        if hardlink {
            fs::hard_link(&leaf, &moved).expect("alias");
        } else {
            fs::rename(&leaf, &moved).expect("move");
        }
        remove(&host, client, first);
        assert_eq!(host.files(&root).release(first.task), Ok(true));
        assert_eq!(counts(&db), (1, 2, 0));
        assert_eq!(fs::read(&moved).expect("untouched"), b"preserve");
    }
}

#[test]
fn a_lost_container_still_needs_both_the_stop_receipt_and_final_handle_close() {
    let (db, host, client, dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("write");
    let files = host.files(&root);
    let reader = files.reader(client.scope, first.task, 0).expect("reader");
    remove(&host, client, first);
    driver.stop();
    let tree = dir.path().join(group.name());
    #[cfg(unix)]
    fs::remove_dir_all(&tree).expect("discard");
    #[cfg(windows)]
    assert_delete_blocked(&tree);
    drained(&host, client, attempt);
    assert_eq!(files.release(first.task), Ok(false));
    assert_eq!(counts(&db), (1, 2, 2));
    #[cfg(unix)]
    assert!(reader.close().is_err());
    #[cfg(windows)]
    {
        reader.close().expect("still pinned to the original file");
        fs::remove_dir_all(&tree).expect("discard after close");
    }
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(counts(&db), (1, 2, 0));
}

#[test]
fn an_exclusive_lock_without_a_verified_stop_cannot_release_a_missing_tree() {
    let (db, host, client, dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("write");
    remove(&host, client, first);
    driver.stop();
    fs::remove_dir_all(dir.path().join(group.name())).expect("discard");
    assert_eq!(host.files(&root).release(first.task), Ok(false));
    assert_eq!(counts(&db), (1, 2, 2));
    drained(&host, client, attempt);
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    assert_eq!(counts(&db), (1, 2, 0));
}
