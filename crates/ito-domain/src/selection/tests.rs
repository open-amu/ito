//! Selection commands refer to durable identities. Only the current manifest
//! may translate them into an exact, ordered priority vector.

mod completion;
mod files;
mod layout;
mod recheck;

use super::*;
use crate::{DomainError::*, LayoutEntry};

fn id(n: u64) -> FileId {
    FileId::new(n).expect("fixture file")
}

fn manifest_id(n: u64) -> ManifestId {
    ManifestId::new(n).expect("fixture content")
}

fn payload(n: u64, bytes: u64) -> LayoutEntry {
    LayoutEntry::Payload {
        file_id: id(n),
        bytes,
    }
}

fn content() -> FileManifest {
    FileManifest::new(
        manifest_id(7),
        4,
        &[
            payload(91, 2),
            LayoutEntry::Padding { bytes: 1 },
            payload(4, 3),
            payload(8, 5),
        ],
    )
    .expect("ordered layout")
}

fn request(manifest: &FileManifest, files: &[FileId]) -> Selection {
    Selection::new(manifest, manifest.manifest_id(), files).expect("fixture request")
}

#[test]
fn commands_cannot_guess_files_from_slots_or_accept_a_stale_manifest() {
    let manifest = content();
    let chosen = request(&manifest, &[id(4)]);
    let key = manifest.manifest_id();
    let version = chosen.selection_version();
    for (files, error) in [
        (&[][..], InvalidSelection),
        (&[id(8), id(8)], InvalidSelection),
        (&[id(4), id(3)], ManifestChanged),
        (&[id(91); 5], InvalidSelection),
    ] {
        assert_eq!(Selection::new(&manifest, key, files), Err(error));
        assert_eq!(chosen.replace(key, version, files), Err(error));
        assert_eq!(
            Selection::after_rejection(&manifest, chosen.key(), files),
            Err(error)
        );
    }
    assert_eq!(
        Selection::new(&manifest, manifest_id(6), &[id(4)]),
        Err(ManifestChanged)
    );
    assert_eq!(
        chosen.replace(manifest_id(6), version, &[id(8)]),
        Err(ManifestChanged)
    );
    let foreign = SelectionKey {
        manifest_id: manifest_id(6),
        ..chosen.key()
    };
    assert_eq!(
        Selection::after_rejection(&manifest, foreign, chosen.files()),
        Err(ManifestChanged)
    );
    assert_eq!(chosen, request(&manifest, &[id(4)]));
}

#[test]
fn a_set_change_advances_once_and_reverting_cannot_revalidate_a_late_reply() {
    let manifest = content();
    let key = manifest.manifest_id();
    let initial = request(&manifest, &[id(91), id(4)]);
    let v1 = SelectionVersion::INITIAL;
    assert_eq!(initial.selection_version(), v1);
    assert_eq!(initial.files(), &[id(4), id(91)]);
    let reordered = initial
        .replace(key, v1, &[id(4), id(91)])
        .expect("same set");
    assert_eq!(initial, reordered);
    let second = initial.replace(key, v1, &[id(8)]).expect("new set");
    assert_eq!(second.selection_version().get(), 2);
    assert_eq!(
        second.replace(key, v1, second.files()),
        Err(SelectionConflict)
    );
    let reverted = second
        .replace(key, second.selection_version(), initial.files())
        .expect("revert");
    assert_eq!(reverted.selection_version().get(), 3);
    let late = initial.priorities(&manifest).expect("initial map");
    assert_eq!(reverted.priorities(&manifest), Ok(late.clone()));
    assert_eq!(
        reverted.confirm(&manifest, v1, &late),
        Err(SelectionConflict)
    );
    assert_eq!(initial.selection_version(), v1);
}

#[test]
fn exhaustion_rejects_changes_without_invalidating_an_idempotent_request() {
    let manifest = content();
    let mut final_set = request(&manifest, &[id(4)]);
    let version = SelectionVersion::new(u64::MAX).expect("last version");
    final_set.selection_version = version;
    let key = final_set.manifest_id();
    assert_eq!(
        final_set.replace(key, version, &[id(8)]),
        Err(VersionExhausted)
    );
    assert_eq!(
        Selection::after_rejection(&manifest, final_set.key(), final_set.files()),
        Err(VersionExhausted)
    );
    assert_eq!(
        final_set.replace(key, version, &[id(4)]),
        Ok(final_set.clone())
    );
}

#[test]
fn priority_readback_must_match_every_slot_including_padding() {
    let manifest = content();
    let choice = request(&manifest, &[id(8), id(91)]);
    let version = choice.selection_version();
    let enabled = [true, false, false, true];
    assert_eq!(choice.priorities(&manifest).expect("map"), enabled);
    for observed in [
        &[true, false, false][..],
        &[true, false, false, true, false],
        &[true, true, false, true],
        &[true, false, true, true],
        &[false, false, false, true],
    ] {
        assert_eq!(
            choice.confirm(&manifest, version, observed),
            Err(UnconfirmedSelection)
        );
    }
    let ack = choice
        .confirm(&manifest, version, &enabled)
        .expect("exact readback");
    assert_eq!(ack.selection(), &choice);
    assert_eq!(ack.file(id(8)), manifest.file(id(8)));
    assert_eq!(ack.file(id(4)), Err(InvalidSelection));
}

#[test]
fn even_an_identical_priority_vector_cannot_confirm_a_different_layout() {
    let original = content();
    let choice = request(&original, &[id(91)]);
    let enabled = choice.priorities(&original).expect("map");
    let pad = LayoutEntry::Padding { bytes: 1 };
    let slots = [payload(91, 2), pad, payload(4, 3), payload(8, 5)];
    for (key, width, entries) in [
        (8, 4, slots),
        (7, 3, slots),
        (7, 4, [payload(91, 2), pad, payload(8, 3), payload(4, 5)]),
        (7, 4, [payload(91, 2), pad, payload(4, 4), payload(8, 4)]),
    ] {
        let changed = FileManifest::new(manifest_id(key), width, &entries).expect("changed");
        assert_eq!(choice.priorities(&changed), Err(ManifestChanged));
        assert_eq!(
            choice.confirm(&changed, choice.selection_version(), &enabled),
            Err(ManifestChanged)
        );
    }
}
