//! A valid digest cannot substitute for the named parent or the original
//! stamp, including after a caller stops part way through staging.

use super::*;

#[cfg(unix)]
#[test]
fn a_change_during_authorization_stays_under_the_private_name() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    let staged = scratch.staged();
    let result = target.publish(
        &proof,
        || Ok(()),
        || {
            fs::write(&staged, b"tampered copy").expect("changed after last block");
            fs::OpenOptions::new()
                .write(true)
                .open(&staged)
                .expect("fixture")
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .expect("distinct even on coarse storage");
            Ok(())
        },
    );
    assert_eq!(result, Err(StoreFailure::RequestConflict));
    assert!(!scratch.path().exists());
    assert_eq!(fs::read(staged).expect("retained"), b"tampered copy");
}

#[test]
fn a_withdrawn_publication_cannot_rename_after_a_block_or_final_authorization() {
    for withdraw in 0..3 {
        let scratch = Scratch::new();
        let target = scratch.target();
        let mut stage = target.stage(token()).expect("stage");
        let bytes = vec![0x5a; 64 * 1024 + 1];
        stage.append(&bytes).expect("two blocks");
        let proof = stage.finish().expect("complete");
        let mut checks = 0;
        let mut authorized = false;
        let result = target.publish(
            &proof,
            || {
                checks += 1;
                if withdraw == 0 && checks == 3 {
                    return Err(StoreFailure::Closed);
                }
                Ok(())
            },
            || {
                authorized = true;
                if withdraw == 1 {
                    return Err(StoreFailure::Unauthorized);
                }
                Ok(())
            },
        );
        assert_eq!(authorized, withdraw != 0);
        match withdraw {
            0 => assert_eq!(result, Err(StoreFailure::Closed)),
            1 => assert_eq!(result, Err(StoreFailure::Unauthorized)),
            _ => assert_eq!(result, Ok(())),
        }
        assert_eq!(scratch.path().exists(), withdraw == 2);
        if withdraw != 2 {
            assert_eq!(fs::read(scratch.staged()).expect("still private"), bytes);
        }
    }
}

#[test]
fn changing_staged_bytes_after_inspection_cannot_publish_the_damaged_copy() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    let staged = scratch.staged();
    fs::write(&staged, b"tampered copy").expect("same object and length");
    assert_eq!(
        target.publish(&proof, || Ok(()), || Ok(())),
        Err(StoreFailure::RequestConflict)
    );
    assert!(!scratch.path().exists());
    assert_eq!(fs::read(staged).expect("left in place"), b"tampered copy");
}

#[test]
fn a_replaced_stage_with_the_same_bytes_never_becomes_the_published_file() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    let staged = scratch.staged();
    let original = scratch.0.join("original");
    fs::rename(&staged, &original).expect("move original");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    fs::write(&staged, COPY).expect("substitute");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    assert!(target.publish(&proof, || Ok(()), || Ok(())).is_err());
    assert!(!scratch.path().exists());
    assert_eq!(fs::read(staged).expect("substitute untouched"), COPY);
    assert_eq!(fs::read(original).expect("original untouched"), COPY);
}

#[test]
fn a_sibling_cannot_borrow_the_proof_and_a_changed_token_or_digest_cannot_pass() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    let other = ExportTarget::open(&scratch.path().with_file_name("other"), &scratch.database())
        .expect("sibling");
    assert_ne!(target.destination(), other.destination());
    assert_eq!(target.parent(), other.parent());
    assert_eq!(
        other.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    assert!(other.publish(&proof, || Ok(()), || Ok(())).is_err());
    let mut invalid = proof.clone();
    invalid.digest[0] ^= 1;
    assert_eq!(
        target.inspect(&invalid, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    invalid = proof.clone();
    invalid.inode ^= 1;
    assert!(target.publish(&invalid, || Ok(()), || Ok(())).is_err());
    invalid = proof.clone();
    invalid.token = ExportTarget::new_token().expect("independent token");
    assert!(target.publish(&invalid, || Ok(()), || Ok(())).is_err());
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
}

#[test]
fn abandoning_a_stage_keeps_it_unpublished_and_does_not_allow_truncation() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let mut stage = target.stage(token()).expect("exclusive stage");
    stage.append(b"prefix").expect("partial write");
    drop(stage);
    assert!(target.stage(token()).is_err());
    for _ in 0..3 {
        let token = ExportTarget::new_token().expect("fresh attempt");
        assert_eq!(
            scratch.target().stage(token).err(),
            Some(StoreFailure::RequestConflict)
        );
    }
    assert!(!scratch.path().exists());
    assert_eq!(fs::read(scratch.staged()).expect("preserved"), b"prefix");
}

#[test]
fn an_empty_file_still_requires_a_fresh_stamp_and_independent_read() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = target
        .stage(token())
        .expect("empty")
        .finish()
        .expect("sync");
    assert_eq!(proof.length, 0);
    assert_eq!(proof.digest, <[u8; 32]>::from(Sha256::digest([])));
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    target
        .publish(&proof, || Ok(()), || Ok(()))
        .expect("publish");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Published)
    );
    assert!(fs::read(scratch.path()).expect("empty").is_empty());
}

#[test]
fn changing_bytes_already_hashed_during_the_last_authority_check_withholds_delivery() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    target
        .publish(&proof, || Ok(()), || Ok(()))
        .expect("publish");
    let mut checks = 0;
    let count = target.inspect(&proof, || {
        checks += 1;
        Ok(())
    });
    assert_eq!(count, Ok(ExportLocation::Published));
    assert!(checks >= 3);
    let observed = target.inspect(&proof, || {
        checks -= 1;
        if checks == 0 {
            fs::write(scratch.path(), b"tampered copy").expect("same size edit");
            fs::OpenOptions::new()
                .write(true)
                .open(scratch.path())
                .expect("fixture")
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .expect("distinct timestamp even on coarse storage");
        }
        Ok(())
    });
    assert_eq!(observed, Ok(ExportLocation::Conflict));
}

#[test]
fn racing_sibling_reservations_and_publications_each_have_only_one_winner() {
    use std::{sync::Barrier, thread};
    let scratch = Scratch::new();
    let target = scratch.target();
    let start = Barrier::new(2);
    let reserve = |token| {
        start.wait();
        target.stage(token)
    };
    let (one, two) = thread::scope(|scope| {
        let handle = scope.spawn(|| reserve(token()));
        let two = reserve(ExportTarget::new_token().expect("different"));
        (handle.join().expect("first"), two)
    });
    assert_ne!(one.is_ok(), two.is_ok());
    let mut stage = one.or(two).expect("winner");
    stage.append(COPY).expect("bytes");
    let proof = stage.finish().expect("complete");
    let mut loser = proof.clone();
    loser.token = ExportTarget::new_token().expect("other");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    assert_eq!(
        target.inspect(&loser, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    let publish = || {
        start.wait();
        target.publish(&proof, || Ok(()), || Ok(()))
    };
    let (one, two) = thread::scope(|scope| {
        let handle = scope.spawn(publish);
        let two = publish();
        (handle.join().expect("first"), two)
    });
    assert_ne!(one.is_ok(), two.is_ok());
    assert_eq!(fs::read(scratch.path()).expect("winner"), COPY);
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Published)
    );
    assert_eq!(
        target.inspect(&loser, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    assert_eq!(
        fs::read_dir(scratch.0.join("out"))
            .expect("siblings")
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn a_swapped_parent_or_symlink_cannot_redirect_staging_or_publication() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    let folder = scratch.0.join("out");
    let moved = scratch.0.join("moved");
    fs::rename(&folder, &moved).expect("move folder");
    symlink(&moved, &folder).expect("alias");
    assert!(ExportTarget::open(&scratch.path(), &scratch.database()).is_err());
    assert!(target.publish(&proof, || Ok(()), || Ok(())).is_err());
    fs::remove_file(&folder).expect("remove alias");
    create_private_directory(&folder).expect("foreign folder");
    let replacement = scratch.target();
    assert_eq!(replacement.destination(), target.destination());
    assert_ne!(replacement.parent(), target.parent());
    assert!(
        target
            .stage(ExportTarget::new_token().expect("new"))
            .is_err()
    );
    assert!(target.publish(&proof, || Ok(()), || Ok(())).is_err());
    assert!(
        fs::read_dir(folder)
            .expect("foreign folder")
            .next()
            .is_none()
    );
    assert!(!moved.join("episode").exists());
}
