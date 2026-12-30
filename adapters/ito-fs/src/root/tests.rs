//! A child between fork and exec can retain the registration descriptor.
//! Returning the host lock must not release any surviving file group.

use super::*;
use ito_ports::{files::FileKind, store::StoreFailure};
use std::{fs, path::PathBuf};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = getrandom::u64().expect("temporary name");
        let path = std::env::temp_dir().join(format!("ito-registration-{nonce:016x}"));
        create_private_directory(&path).expect("private root");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_lingering_registration_descriptor_cannot_delay_reopening_or_release_live_files() {
    let scratch = Scratch::new();
    let profile = ProfileId::new(1).expect("profile");
    let register = || Root::register(&scratch.0, profile);
    let root = register().expect("first host");
    let original = root.identity().expect("seal");
    let group = root
        .prepare(&[Target {
            path: "item".into(),
            kind: FileKind::Payload,
        }])
        .expect("group");
    let writer = root.write_handle(&group).expect("writer");
    let reader = root.reader(&group, 0).expect("reader");
    let inherited = root
        ._registration
        .file()
        .try_clone()
        .expect("inherited description");
    assert_eq!(register().err(), Some(StoreFailure::Busy));
    root.close();
    let next = register().expect("immediate handoff while the descriptor survives");
    assert_eq!(next.identity(), Ok(original));
    drop(inherited);
    assert_eq!(register().err(), Some(StoreFailure::Busy));
    assert_eq!(next.write_handle(&group).err(), Some(StoreFailure::Busy));
    assert_eq!(next.drain(&group).err(), Some(StoreFailure::Busy));
    writer.close().expect("stop writer");
    assert_eq!(next.drain(&group).err(), Some(StoreFailure::Busy));
    reader.close().expect("release reader");
    next.drain(&group).expect("all pins gone").close();
    let inherited = next
        ._registration
        .file()
        .try_clone()
        .expect("second description");
    drop(next);
    let last = register().expect("drop also hands off the root");
    assert_eq!(last.identity(), Ok(original));
    drop(inherited);
    assert_eq!(register().err(), Some(StoreFailure::Busy));
}

#[test]
fn rejecting_a_foreign_owner_returns_the_registration_even_with_a_lingering_descriptor() {
    let scratch = Scratch::new();
    let profile = ProfileId::new(1).expect("profile");
    let other = ProfileId::new(2).expect("other");
    let root = Root::register(&scratch.0, profile).expect("seal");
    let original = root.identity().expect("identity");
    root.close();
    let marker = scratch.0.join(owner::MARKER);
    let saved = fs::read(&marker).expect("original seal");
    assert_eq!(
        Root::register(&scratch.0, other).err(),
        Some(StoreFailure::Unauthorized)
    );

    // Hold an alias at the seal check, after taking the host lock but
    // before a Root exists. Failure must release that lock on its own.
    let lineage = os::open_lineage(&scratch.0, owner::MARKER).expect("lineage");
    let registration = os::registration(&lineage).expect("registration");
    let inherited = registration
        .file()
        .try_clone()
        .expect("inherited description");
    assert_eq!(
        Anchor::open(lineage, other).err(),
        Some(StoreFailure::Unauthorized)
    );
    drop(registration);
    let next = Root::register(&scratch.0, profile).expect("owner after refused startup");
    assert_eq!(next.identity(), Ok(original));
    assert_eq!(fs::read(marker).expect("unchanged seal"), saved);
    drop(inherited);
    assert_eq!(
        Root::register(&scratch.0, profile).err(),
        Some(StoreFailure::Busy)
    );
}
