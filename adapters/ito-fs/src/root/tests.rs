//! A child between fork and exec can retain the registration descriptor.
//! Returning the host lock must not release any surviving file group.

use super::*;
use ito_ports::{files::FileKind, store::StoreFailure};
use std::{fs, path::PathBuf};

impl Root {
    pub(crate) fn use_relative_limit(&mut self) {
        // Exercise the independent portable limit even on a short-path host.
        Arc::get_mut(&mut self.anchor)
            .expect("before pinning")
            .payload_bytes = ito_ports::files::MAX_PATH_BYTES;
    }
}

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
fn a_root_stamp_without_a_seal_is_never_reported_as_an_unused_directory() {
    for downloads in [false, true] {
        let scratch = Scratch::new();
        let profile = ProfileId::new(1).expect("profile");
        let original = if downloads {
            Root::register_downloads(&scratch.0, profile)
        } else {
            Root::register(&scratch.0, profile)
        }
        .expect("first registration");
        let token = original.identity().expect("root token");
        original.close();
        if downloads {
            fs::remove_dir(scratch.0.join(owner::INTERNAL)).expect("lose internals");
        }
        fs::remove_file(scratch.0.join(owner::MARKER)).expect("lose owner");
        assert_eq!(
            Root::open_downloads(&scratch.0).err(),
            Some(StoreFailure::Unauthorized)
        );
        let directory = File::open(&scratch.0).expect("unchanged directory");
        assert_eq!(stamp::root_token(&directory), Ok(token));
        assert_eq!(fs::read_dir(&scratch.0).expect("untouched").count(), 0);
    }
}

#[test]
fn losing_a_seal_does_not_permit_a_fresh_root_inside_the_old_one() {
    let scratch = Scratch::new();
    let profile = ProfileId::new(1).expect("profile");
    Root::register_downloads(&scratch.0, profile)
        .expect("first registration")
        .close();
    fs::remove_file(scratch.0.join(owner::MARKER)).expect("lose owner");
    let nested = scratch.0.join("new");
    assert_eq!(
        Root::register_downloads(&nested, profile).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(
        !nested
            .try_exists()
            .expect("parent is not available for registration")
    );
    assert!(scratch.0.join(owner::INTERNAL).is_dir());
}

#[test]
fn a_partial_root_stamp_blocks_registration_before_creating_any_file() {
    let scratch = Scratch::new();
    let directory = File::open(&scratch.0).expect("private root");
    os::create_stamp(&directory, os::StampKind::Root, b"x").expect("torn root stamp");
    let profile = ProfileId::new(1).expect("profile");
    assert_eq!(
        Root::register_downloads(&scratch.0, profile).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        fs::read_dir(&scratch.0).expect("no partial owner").count(),
        0
    );
    assert_eq!(
        Root::register(&scratch.0, profile).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        fs::read_dir(&scratch.0).expect("still untouched").count(),
        0
    );
    let mut bytes = [0];
    os::read_stamp(&directory, os::StampKind::Root, &mut bytes).expect("original stamp");
    assert_eq!(bytes, *b"x");
}

#[test]
fn an_empty_directory_with_an_artifact_stamp_is_not_a_new_download_root() {
    let scratch = Scratch::new();
    let directory = File::open(&scratch.0).expect("private root");
    os::create_stamp(&directory, os::StampKind::Artifact, b"artifact").expect("old artifact");
    assert_eq!(
        Root::open_downloads(&scratch.0).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read_dir(&scratch.0).expect("no seal").count(), 0);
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

#[test]
fn a_container_survey_rechecks_every_lease_stamp_and_extra_entry() {
    let scratch = Scratch::new();
    let profile = ProfileId::new(1).expect("profile");
    let root = Root::register_downloads(&scratch.0, profile).expect("registered");
    let make = || {
        root.prepare(&[Target {
            path: "item".into(),
            kind: FileKind::Payload,
        }])
        .expect("managed group")
    };
    let group = make();
    let extra = make();
    let survey = || root.check_containers([&group, &extra].into_iter());
    assert_eq!(survey(), Ok(true));
    assert_eq!(root.check_containers([&group].into_iter()), Ok(false));
    assert_eq!(
        root.check_containers([&group, &group].into_iter()),
        Ok(false)
    );
    let read = root.reader(&extra, 0).expect("old handle");
    assert_eq!(survey(), Err(StoreFailure::Busy));
    read.close().expect("release reader");
    let home = scratch.0.join(owner::INTERNAL);
    let original = home.join(extra.name());
    let other = scratch.0.join("old");
    fs::rename(&original, &other).expect("move stamped directory");
    fs::create_dir(&original).expect("empty replacement");
    assert!(survey().is_err());
    fs::remove_dir(&original).expect("still empty");
    fs::rename(&other, &original).expect("put back original");
    assert_eq!(survey(), Ok(true));
}
