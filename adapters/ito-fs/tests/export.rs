//! The temporary name grants no publication right. Every answer must come
//! from the same pinned parent, physical object and independently read bytes.

#[path = "export/cancel.rs"]
mod cancel;
#[path = "export/custody.rs"]
mod custody;
#[path = "export/source.rs"]
mod source;

use ito_fs::{ExportTarget, Root, create_private_directory};
use ito_ports::{
    export::{ExportLocation, ExportProof},
    files::FileIdentity,
    store::{ProfileId, StoreFailure},
};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

const COPY: &[u8] = b"verified copy";

fn token() -> FileIdentity {
    FileIdentity::new(37).expect("token")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = getrandom::u64().expect("random directory");
        let path = std::env::temp_dir().join(format!("ito-export-{nonce:016x}"));
        create_private_directory(&path).expect("private test parent");
        let scratch = Self(path);
        create_private_directory(&scratch.0.join("out")).expect("target parent");
        fs::write(scratch.database(), b"database").expect("state");
        scratch
    }

    fn database(&self) -> PathBuf {
        self.0.join("tasks.db")
    }

    fn path(&self) -> PathBuf {
        self.0.join("out").join("episode")
    }

    fn target(&self) -> ExportTarget {
        ExportTarget::open(&self.path(), &self.database()).expect("pinned parent")
    }

    fn staged(&self) -> PathBuf {
        let mut entries = fs::read_dir(self.0.join("out")).expect("staging parent");
        let path = entries.next().expect("only entry").expect("name").path();
        assert!(entries.next().is_none());
        assert_ne!(path, self.path());
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn prepare(target: &ExportTarget) -> ExportProof {
    let mut stage = target.stage(token()).expect("exclusive stage");
    stage.append(&COPY[..4]).expect("prefix");
    stage.append(&COPY[4..]).expect("tail");
    let proof = stage.finish().expect("synced stage");
    assert_eq!(proof.token, token());
    assert_ne!(proof.inode, 0);
    assert_eq!(proof.length, COPY.len() as u64);
    assert_eq!(proof.digest, <[u8; 32]>::from(Sha256::digest(COPY)));
    proof
}

#[test]
fn fresh_readback_distinguishes_a_preparation_from_a_published_or_damaged_copy() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    assert!(target.stage(token()).is_err());
    assert!(!scratch.path().exists());
    let reopened = scratch.target();
    assert_eq!(reopened.parent(), target.parent());
    assert_eq!(reopened.destination(), target.destination());
    assert_eq!(
        reopened.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    let staged = scratch.staged();
    reopened
        .publish(&proof, || Ok(()), || Ok(()))
        .expect("no-replace");
    assert!(!staged.exists());
    assert_eq!(fs::read(scratch.path()).expect("copy"), COPY);
    let again = scratch.target();
    assert_eq!(
        again.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Published)
    );
    assert!(again.publish(&proof, || Ok(()), || Ok(())).is_err());
    assert!(again.stage(token()).is_err());
    fs::write(scratch.path(), b"tampered copy").expect("same length damage");
    assert_eq!(
        again.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
}

#[test]
fn a_late_destination_or_second_name_cannot_win_publication_or_remove_a_file() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let proof = prepare(&target);
    let staged = scratch.staged();
    let alias = scratch.0.join("link");
    fs::hard_link(&staged, &alias).expect("another link");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    assert!(target.publish(&proof, || Ok(()), || Ok(())).is_err());
    assert!(!scratch.path().exists());
    fs::remove_file(&alias).expect("remove test link");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    fs::write(scratch.path(), b"winner").expect("late arrival");
    assert!(target.publish(&proof, || Ok(()), || Ok(())).is_err());
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Conflict)
    );
    assert_eq!(fs::read(scratch.path()).expect("winner"), b"winner");
    assert_eq!(fs::read(staged).expect("staged"), COPY);
}

#[test]
fn the_target_cannot_be_a_database_sibling_or_a_managed_directory() {
    let scratch = Scratch::new();
    let database = scratch.database();
    let root = scratch.0.join("downloads");
    Root::register_downloads(&root, ProfileId::new(1).expect("profile"))
        .expect("register")
        .close();
    for path in [
        scratch.0.join("tasks.db-journal"),
        root.join("episode"),
        root.join(".ito/episode"),
        scratch.0.join("out/../episode"),
        scratch.0.join("out/.ito-owner"),
        scratch.0.join("out/COM1.txt"),
        scratch.0.join("out/name:stream"),
        PathBuf::from("relative"),
    ] {
        assert!(ExportTarget::open(&path, &database).is_err());
    }
    assert_eq!(fs::read(database).expect("state"), b"database");
    assert_eq!(
        fs::read_dir(scratch.0.join("out")).expect("empty").count(),
        0
    );
}

#[test]
fn interruption_during_a_large_read_stops_with_the_original_proof_intact() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let mut stage = target.stage(token()).expect("exclusive stage");
    stage.append(&vec![5; 2 << 20]).expect("large write");
    let proof = stage.finish().expect("preparation");
    let mut calls = 0;
    let result = target.inspect(&proof, || {
        calls += 1;
        if calls == 3 {
            Err(StoreFailure::Closed)
        } else {
            Ok(())
        }
    });
    assert_eq!(result, Err(StoreFailure::Closed));
    assert_eq!(calls, 3);
    assert!(!scratch.path().exists());
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
}
