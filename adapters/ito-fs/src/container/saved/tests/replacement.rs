//! A failed pin grants no authority to adopt a substitute, even when
//! a user explicitly asks to redownload a missing member.

use super::*;
use ito_ports::files::DrainLease;
use sha2::{Digest, Sha256};

#[test]
fn a_private_group_without_names_can_be_rechecked_but_never_recreated() {
    let (scratch, base, root) = output();
    let files = root
        .prepare_payloads(&base, &[FileId::new(1).expect("member")], None)
        .expect("private");
    let check = || {
        DrainLease::acquire(&root, base.clone())
            .expect("exclusive")
            .replace_missing(files.clone(), &[])
    };
    let intact = check().expect("existing unnamed group");
    assert!(intact.verified().2 == intact.verified().3);
    drop(intact);
    let original = scratch
        .0
        .join(".ito")
        .join(base.name())
        .join(&files[0].artifact.target.path);
    fs::remove_file(&original).expect("missing");
    assert_eq!(check().err(), Some(StoreFailure::Unauthorized));
    assert!(!original.exists());
}

#[test]
fn a_moved_member_gets_a_fresh_stamp_but_a_renamed_sibling_keeps_its_bytes() {
    let (scratch, base, root) = output();
    let chosen = reserve(&root, &base, None, &[(1, "Album/a"), (2, "Album/b")]).expect("group");
    let album = scratch.0.join("Album");
    let original = scratch.0.join("away");
    fs::write(album.join("a"), b"old bytes").expect("seed");
    fs::write(album.join("b"), b"retained").expect("seed");
    fs::rename(album.join("a"), &original).expect("move");
    fs::rename(album.join("b"), album.join("new")).expect("rename");
    assert_eq!(
        root.pin_payloads(&base, &chosen).err(),
        Some(StoreFailure::Unauthorized)
    );
    let reader = root.read_group(&base, &chosen[1..]).expect("retained");
    assert_eq!(root.drain(&base).err(), Some(StoreFailure::Busy));
    drop(reader);
    let lease = DrainLease::acquire(&root, base.clone())
        .expect("exclusive")
        .replace_missing(chosen.clone(), &[])
        .expect("replace");
    lease.check_pins().expect("pinned");
    let (_, _, before, after) = lease.verified();
    assert!(before == chosen && before[1] == after[1]);
    assert!(after[0].artifact == before[0].artifact);
    assert!(
        after[0].saved.as_ref().expect("new").identity
            != before[0].saved.as_ref().expect("old").identity
    );
    assert_eq!(paths(after), ["Album/a", "Album/b"]);
    assert_eq!(root.write_handle(&base).err(), Some(StoreFailure::Busy));
    assert_eq!(
        root.read_group(&base, after).err(),
        Some(StoreFailure::Busy)
    );
    let committed = after.to_vec();
    drop(lease);
    assert!(fs::read(album.join("a")).expect("empty").is_empty());
    assert_eq!(fs::read(album.join("new")).expect("unchanged"), b"retained");
    fs::rename(&original, album.join("returned")).expect("return");
    assert_eq!(
        fs::read(album.join("returned")).expect("original"),
        b"old bytes"
    );
    assert_eq!(
        root.locate(&base, &committed).expect("scan"),
        [Some("Album/a".into()), Some("Album/new".into())]
    );
    drop(root.pin_payloads(&base, &committed).expect("after commit"));
    fs::remove_file(album.join("a")).expect("lose replacement");
    assert_eq!(
        root.locate(&base, &committed).expect("old object denied")[0],
        None
    );
}

#[test]
fn an_occupied_spelling_and_an_uncommitted_candidate_never_supply_a_replacement() {
    let (scratch, base, root) = output();
    let files = reserve(&root, &base, None, &[(1, "movie.mp4")]).expect("file");
    let old = scratch.0.join("movie.mp4");
    fs::remove_file(&old).expect("delete");
    fs::write(&old, b"stranger").expect("replacement");
    let reserved = [Sha256::digest(b"movie(1).mp4").into()];
    let create = || {
        DrainLease::acquire(&root, base.clone())
            .expect("exclusive")
            .replace_missing(files.clone(), &reserved)
            .expect("spare name")
    };
    let pending = create();
    assert_eq!(paths(pending.verified().3), ["movie(2).mp4"]);
    let abandoned = pending.verified().3.to_vec();
    drop(pending);
    let orphan = scratch.0.join("movie(2).mp4");
    fs::write(&orphan, b"orphan").expect("candidate bytes");
    let next = create();
    let (_, _, _, admitted) = next.verified();
    assert_eq!(paths(admitted), ["movie(3).mp4"]);
    assert!(
        admitted[0].saved.as_ref().expect("current").identity
            != abandoned[0].saved.as_ref().expect("old").identity
    );
    let committed = admitted.to_vec();
    drop(next);
    fs::remove_file(scratch.0.join("movie(3).mp4")).expect("delete current");
    assert_eq!(root.locate(&base, &committed).expect("no adoption"), [None]);
    assert_eq!(fs::read(&old).expect("foreign bytes"), b"stranger");
    assert_eq!(fs::read(orphan).expect("left behind"), b"orphan");
    assert!(!scratch.0.join("movie(1).mp4").exists());
}

#[test]
fn a_return_before_exclusion_needs_no_replacement_and_the_audit_keeps_the_live_name() {
    let (scratch, base, root) = output();
    let selected = reserve(&root, &base, None, &[(1, "Album/a")]).expect("file");
    let original = scratch.0.join("Album/a");
    let returned = scratch.0.join("Album/restored");
    let temporary = scratch.0.join("away");
    fs::rename(&original, &temporary).expect("move");
    assert_eq!(root.locate(&base, &selected).expect("missing"), [None]);
    fs::rename(&temporary, &returned).expect("put back");
    let lease = DrainLease::acquire(&root, base.clone())
        .expect("exclusive")
        .replace_missing(selected.clone(), &[])
        .expect("unchanged");
    let (_, _, before, after) = lease.verified();
    assert!(before == after && after == selected);
    assert!(!original.exists());
    #[cfg(unix)]
    {
        fs::rename(&returned, &original).expect("rename behind the pin");
        assert_eq!(lease.check_pins(), Err(StoreFailure::Unauthorized));
    }
    drop(lease);
    drop(root.write_handle(&base).expect("released"));
}

#[test]
fn losing_the_original_parent_or_the_auxiliary_group_cannot_create_a_new_member() {
    let (scratch, base, root) = output();
    let selected = reserve(&root, &base, None, &[(1, "Album/a")]).expect("file");
    let album = scratch.0.join("Album");
    let holding = scratch.0.join("holding");
    fs::rename(&album, &holding).expect("move directory");
    fs::create_dir(&album).expect("foreign directory");
    let replace = || {
        DrainLease::acquire(&root, base.clone())
            .expect("exclusive")
            .replace_missing(selected.clone(), &[])
    };
    assert_eq!(replace().err(), Some(StoreFailure::Unauthorized));
    assert_eq!(fs::read_dir(&album).expect("foreign").count(), 0);
    fs::remove_dir(&album).expect("foreign empty");
    fs::rename(&holding, &album).expect("return directory");
    fs::remove_file(album.join("a")).expect("missing");
    let support = scratch.0.join(".ito").join(base.name()).join("edge");
    fs::remove_file(support).expect("lost boundary");
    assert!(replace().is_err());
    assert!(!album.join("a").exists());
}

#[test]
fn a_different_stamped_sibling_directory_cannot_supply_a_missing_parent() {
    let (scratch, base, root) = output();
    let selected = reserve(
        &root,
        &base,
        None,
        &[(1, "Album/first/a"), (2, "Album/second/b")],
    )
    .expect("file");
    let album = scratch.0.join("Album");
    fs::rename(album.join("first"), album.join("away")).expect("move original");
    fs::rename(album.join("second"), album.join("first")).expect("same task sibling");
    assert_eq!(
        DrainLease::acquire(&root, base.clone())
            .expect("exclusive")
            .replace_missing(selected[..1].to_vec(), &[])
            .err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(!album.join("first/a").exists());
    assert!(album.join("away/a").exists());
}
