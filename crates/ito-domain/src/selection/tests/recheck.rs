//! Rechecking preserves the exact payload set but requires a fresh
//! priority readback, even when every priority is unchanged.

use super::*;

#[test]
fn rechecking_keeps_the_canonical_files_and_rejects_the_original_confirmation() {
    let manifest = content();
    let choice = request(&manifest, &[id(91), id(4)]);
    let enabled = choice.priorities(&manifest).expect("installed");
    let fresh = choice.for_recheck(choice.key()).expect("recheck");
    assert_eq!(choice.selection_version(), SelectionVersion::INITIAL);
    assert_eq!(fresh.selection_version().get(), 2);
    assert_eq!(fresh.manifest(), &manifest);
    assert_eq!(fresh.files(), &[id(4), id(91)]);
    assert_eq!(fresh.priorities(&manifest), Ok(enabled.clone()));
    assert_eq!(
        fresh.confirm(&manifest, choice.selection_version(), &enabled),
        Err(SelectionConflict)
    );
    assert!(
        fresh
            .confirm(&manifest, fresh.selection_version(), &enabled)
            .is_ok()
    );
}

#[test]
fn rechecking_rejects_foreign_and_stale_keys_and_never_wraps_the_last_version() {
    let manifest = content();
    let first = request(&manifest, &[id(8)]);
    let choice = first.for_recheck(first.key()).expect("second");
    let foreign = SelectionKey {
        manifest_id: manifest_id(6),
        ..choice.key()
    };
    assert_eq!(choice.for_recheck(foreign), Err(ManifestChanged));
    assert_eq!(choice.for_recheck(first.key()), Err(SelectionConflict));

    let penultimate = SelectionKey {
        selection_version: SelectionVersion::new(u64::MAX - 1).expect("penultimate"),
        ..choice.key()
    };
    let last = choice.for_recheck(penultimate).expect("last");
    assert_eq!(last.selection_version().get(), u64::MAX);
    assert_eq!(last.for_recheck(last.key()), Err(VersionExhausted));
    assert_eq!(choice.for_recheck(last.key()), Err(VersionExhausted));
    assert_eq!(choice.selection_version().get(), 2);
}
