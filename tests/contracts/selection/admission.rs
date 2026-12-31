//! Reject incompatible metadata and stale edits before reserving even an
//! unclaimed file. A replay must match the entire original request.

#[path = "admission/add.rs"]
mod add;

use super::*;
use ito_domain::{Attempt, DomainError, InstanceEpoch, InstanceId, SelectionVersion};
use ito_engine::PlanError;
use ito_ports::files::{FileStore, MAX_SLOTS, MAX_TARGETS};
use std::{collections::BTreeSet, ffi::OsString, fs};

fn members(t: &Trial) -> BTreeSet<OsString> {
    let group = t
        .host
        .store
        .manifest(t.host.history, t.binding.attempt.execution.task)
        .expect("base");
    fs::read_dir(t._dir.path().join(group.name()))
        .expect("container")
        .map(|entry| entry.expect("member").file_name())
        .collect()
}

fn assert_unchanged(t: &Trial, exercise: impl FnOnce()) {
    let before = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let names = members(t);
    let calls = || (t.driver.sends.get(), t.driver.inspections.get());
    let previous_calls = calls();
    exercise();
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), counts);
    assert_eq!(members(t), names);
    assert_eq!(calls(), previous_calls);
}

#[test]
fn padding_counts_toward_the_slot_limit_but_only_selected_payloads_consume_handles() {
    let t = Trial::new();
    let manifest_id = ManifestId::new(i64::MAX as u64).expect("largest stored manifest");
    let files: Vec<_> = (1..=257).map(file).collect();
    // Leave the first payload unselected and place a selected file in the
    // final slot. Only an extra padding slot crosses the metadata budget.
    let mut entries: Vec<_> = files[..256]
        .iter()
        .map(|&file_id| LayoutEntry::Payload { file_id, bytes: 1 })
        .collect();
    entries.resize(8191, LayoutEntry::Padding { bytes: 1 });
    entries.push(LayoutEntry::Payload {
        file_id: files[256],
        bytes: 1,
    });
    let manifest = FileManifest::new(manifest_id, 16, &entries).expect("8192 slots");
    entries.push(LayoutEntry::Padding { bytes: 1 });
    let oversized = FileManifest::new(manifest_id, 16, &entries).expect("8193 slots");
    assert_eq!((MAX_SLOTS, MAX_TARGETS), (8192, 256));
    let selected = &files[1..];
    assert_unchanged(&t, || {
        for (layout, set) in [(&oversized, selected), (&manifest, files.as_slice())] {
            let choice = Selection::new(layout, manifest_id, set).expect("valid domain selection");
            assert_eq!(
                SelectionInput::new(t.binding, choice).err(),
                Some(StoreFailure::OutOfRange)
            );
        }
    });
    let before = members(&t).len();
    let choice = Selection::new(&manifest, manifest_id, selected).expect("256 selected");
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(2),
        t.input(choice),
        Ok,
    );
    assert_eq!(t.counts(), (1, 256, 256, 1));
    assert_eq!(members(&t).len(), before + 256);
    let mut enabled = vec![false; MAX_SLOTS];
    enabled[1..256].fill(true);
    enabled[8191] = true;
    assert_eq!(t.driver.report().outcome, Outcome::Selected { enabled });
    assert_eq!(t.driver.sends.get(), 1);
}

#[test]
fn signed_storage_keys_reject_the_first_unrepresentable_value_before_admission() {
    let t = Trial::new();
    let maximum = i64::MAX as u64;
    let entries = [LayoutEntry::Payload {
        file_id: file(u64::MAX),
        bytes: u64::MAX,
    }];
    let input = |manifest_number, selection_number| {
        let manifest_id = ManifestId::new(manifest_number).expect("manifest");
        let manifest = FileManifest::new(manifest_id, 16, &entries).expect("unsigned payload");
        let selection_version = SelectionVersion::new(selection_number).expect("selection version");
        let choice =
            Selection::rebuild(&manifest, selection_version, &[file(u64::MAX)]).expect("selection");
        SelectionInput::new(t.binding, choice)
    };
    assert_unchanged(&t, || {
        assert!(input(maximum, maximum).is_ok());
        assert_eq!(input(maximum + 1, maximum), Err(StoreFailure::OutOfRange));
        assert_eq!(input(maximum, maximum + 1), Err(StoreFailure::OutOfRange));
    });
}

#[test]
fn changing_the_writer_attempt_or_session_rejects_both_new_choices_and_replays() {
    let t = Trial::new();
    let request = t.request(2);
    let initial = choice(&[file(7)]);
    let mut wrong_writer = t.binding;
    wrong_writer.id = BindingId::new(42).expect("other lifetime");
    let mut wrong_attempt = t.binding;
    wrong_attempt.attempt.number = Attempt::new(42).expect("other attempt");
    let mut wrong_instance = t.binding;
    wrong_instance.attempt.execution.session.instance =
        InstanceId::new(42).expect("other instance");
    let mut wrong_session = t.binding;
    wrong_session.attempt.execution.session.epoch = InstanceEpoch::new(42).expect("other session");
    let rejected = |failure: StoreFailure| {
        assert_unchanged(&t, || {
            for binding in [wrong_writer, wrong_attempt, wrong_instance, wrong_session] {
                let input = SelectionInput::new(binding, initial.clone()).expect("bounded");
                assert_eq!(
                    t.host.files(&t.root).select(request, input),
                    Err(failure.into())
                );
            }
        })
    };
    rejected(StoreFailure::UnmatchedBinding);
    let (receipt, _) = verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        request,
        t.input(initial.clone()),
        Ok,
    );
    rejected(StoreFailure::RequestConflict);
    assert_eq!(
        t.host.files(&t.root).select(request, t.input(initial)),
        Ok(receipt)
    );
}

#[test]
fn reusing_a_manifest_key_cannot_change_the_layout_on_replay_or_reselection() {
    let t = Trial::new();
    let request = t.request(2);
    let initial = choice(&[file(u64::MAX)]);
    let (receipt, _) = verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        request,
        t.input(initial.clone()),
        Ok,
    );
    let original = initial.manifest().entries();
    let mut reordered = original.clone();
    reordered.swap(0, 2);
    let mut padded = original.clone();
    padded[1] = LayoutEntry::Padding { bytes: 2 };
    let mut resized = original.clone();
    resized[2] = LayoutEntry::Payload {
        file_id: file(7),
        bytes: 6,
    };
    for (width, entries) in [(8, original), (4, reordered), (4, padded), (4, resized)] {
        let manifest_id = initial.manifest_id();
        let manifest = FileManifest::new(manifest_id, width, &entries).expect("different layout");
        let changed =
            Selection::new(&manifest, manifest_id, initial.files()).expect("same members");
        assert_eq!(changed.key(), initial.key());
        let edit = changed
            .replace(manifest_id, changed.selection_version(), &[file(7)])
            .expect("next choice");
        assert_unchanged(&t, || {
            let files = t.host.files(&t.root);
            assert_eq!(
                files.select(request, t.input(changed)),
                Err(StoreFailure::RequestConflict.into())
            );
            assert_eq!(
                files.select(t.request(3), t.input(edit)),
                Err(StoreFailure::StalePlan.into())
            );
        });
    }
    assert_eq!(
        t.host.files(&t.root).select(request, t.input(initial)),
        Ok(receipt)
    );
}

#[test]
fn a_pending_choice_blocks_edits_and_only_a_fresh_successor_can_follow_confirmation() {
    let t = Trial::new();
    let expected = t.snapshot().control_version();
    let stale = t.request(3);
    let initial = choice(&[file(7)]);
    let next = initial
        .replace(
            initial.manifest_id(),
            initial.selection_version(),
            &[file(u64::MAX)],
        )
        .expect("successor");
    let files = t.host.files(&t.root);
    let receipt = files
        .select(t.request(2), t.input(initial.clone()))
        .expect("pending");
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Pending(initial.key()))
    );
    let fresh = t.request(3);
    let rejected = |request, selection, reason| {
        assert_unchanged(&t, || {
            assert_eq!(
                files.select(request, t.input(selection)),
                Err(PlanError::Domain(reason).into())
            );
        })
    };
    let conflict = DomainError::VersionConflict {
        expected,
        actual: receipt.control_version,
    };
    rejected(stale, next.clone(), conflict);
    rejected(fresh, next.clone(), DomainError::NotReady);
    assert_eq!(t.counts(), (1, 1, 1, 0));
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    rejected(stale, next.clone(), conflict);
    rejected(fresh, initial, DomainError::UnchangedIntent);
    let skipped = next
        .replace(
            next.manifest_id(),
            next.selection_version(),
            &[file(7), file(u64::MAX)],
        )
        .expect("skipped version");
    rejected(fresh, skipped, DomainError::SelectionConflict);
    verify_selection(&t.host, &t.root, &t.driver, fresh, t.input(next), Ok);
    assert_eq!(t.counts(), (2, 2, 2, 2));
    assert_eq!(t.driver.sends.get(), 2);
}
