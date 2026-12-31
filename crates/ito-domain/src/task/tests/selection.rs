//! Versioned choices and observed priorities have different authorities and
//! lifetimes. Rebuild must account for each accepted command and readback.

mod add;
mod checkpoint;
mod history;
mod rejection;

use super::{binding, new_task};
use crate::{
    BindingId, ControlVersion, Desired, DomainError, FileId, FileManifest, LayoutEntry, ManifestId,
    Selection, SelectionHistory,
    SelectionStatus::{Confirmed, Pending},
    SelectionVersion, Task,
};

fn bound() -> Task {
    let task = new_task();
    let writer = binding(&task);
    task.dispatch(writer.attempt)
        .expect("dispatch")
        .bind(writer)
        .expect("bind")
        .0
}

fn choice() -> Selection {
    let manifest_id = ManifestId::new(9).expect("manifest");
    let file_id = FileId::new(11).expect("payload");
    let manifest = FileManifest::new(
        manifest_id,
        4,
        &[LayoutEntry::Payload { file_id, bytes: 1 }],
    )
    .expect("layout");
    assert_eq!(
        manifest.entries(),
        [LayoutEntry::Payload { file_id, bytes: 1 }]
    );
    Selection::new(&manifest, manifest_id, &[file_id]).expect("selected")
}

#[test]
fn command_and_confirmation_have_independent_versions_and_idempotence() {
    let task = bound();
    let writer = binding(&task);
    let id = task.execution().task;
    let choice = choice();
    let key = choice.key();
    let pending = task
        .select(id, task.control_version(), &choice)
        .expect("initial");
    assert_eq!(pending.selection(), Some(Pending(key)));
    assert_eq!(pending.revision().get(), task.revision().get() + 1);
    assert_eq!(
        pending.control_version().get(),
        task.control_version().get() + 1
    );
    assert_eq!(
        pending.select(id, pending.control_version(), &choice),
        Err(DomainError::NotReady)
    );
    let proof = choice
        .confirm(choice.manifest(), key.selection_version, &[true])
        .expect("full");
    let other = crate::Binding {
        id: BindingId::new(10).expect("unknown"),
        ..writer
    };
    assert_eq!(
        pending.confirm_selection(other, &proof),
        Err(DomainError::StaleExecution)
    );
    let confirmed = pending
        .confirm_selection(writer, &proof)
        .expect("current")
        .expect("new");
    assert_eq!(confirmed.selection(), Some(Confirmed(key)));
    assert_eq!(confirmed.control_version(), pending.control_version());
    assert_eq!(confirmed.revision().get(), pending.revision().get() + 1);
    assert_eq!(confirmed.confirm_selection(writer, &proof), Ok(None));
    assert_eq!(
        confirmed.select(id, confirmed.control_version(), &choice),
        Err(DomainError::UnchangedIntent)
    );
    let removed = super::remove(&pending).expect("retired").0;
    assert_eq!(removed.confirm_selection(writer, &proof), Ok(None));
    let held = confirmed.freeze_after_restore().expect("restore");
    assert_eq!(held.selection(), Some(Pending(key)));
    assert_eq!(held.confirm_selection(writer, &proof), Ok(None));
    let verified = held.verify_restore(&[]).expect("survey");
    assert_eq!(verified.selection(), Some(Pending(key)));
}

#[test]
fn rebuild_rejects_phantom_choices_and_unearned_confirmations() {
    let key = choice().key();
    let invalid = Err(DomainError::InvalidSelection);
    let pending = || {
        SelectionHistory::rebuild(key, Some(key.selection_version), None, 0, 0)
            .expect("pending history")
    };
    let confirmed = |count| {
        SelectionHistory::rebuild(key, None, Some(key.selection_version), count, 0)
            .expect("confirmed history")
    };
    let one_command = |task: Task| {
        task.rebuild_intent(
            ControlVersion::INITIAL,
            ControlVersion::new(2).expect("one choice"),
            Desired::Run,
            0,
            0,
            None,
        )
        .expect("intent")
    };
    assert_eq!(
        one_command(new_task()).rebuild_selection(pending(), 0, None),
        invalid
    );
    assert_eq!(bound().rebuild_selection(pending(), 0, None), invalid);
    let task = one_command(bound());
    assert_eq!(
        SelectionHistory::rebuild(key, None, Some(key.selection_version), 0, 0),
        Err(DomainError::InvalidSelection)
    );
    assert_eq!(
        task.clone().rebuild_selection(confirmed(2), 0, None),
        invalid
    );
    assert_eq!(
        task.freeze_after_restore()
            .expect("restore")
            .rebuild_selection(confirmed(1), 0, None),
        invalid
    );
    let pending = task
        .clone()
        .rebuild_selection(pending(), 0, None)
        .expect("pending");
    assert_eq!(pending.rebuild_selection(confirmed(1), 0, None), invalid);
    let verified = task
        .rebuild_progress(1, 0, &[], false)
        .expect("one restore");
    let reconfirmed = verified
        .rebuild_selection(confirmed(2), 1, None)
        .expect("two observations");
    assert_eq!(reconfirmed.revision().get(), bound().revision().get() + 5);
}

#[test]
fn rebuilding_the_layout_preserves_empty_files_padding_and_canonical_order() {
    let id = ManifestId::new(4).expect("layout");
    let a = FileId::new(9).expect("first");
    let b = FileId::new(2).expect("second");
    let entries = [
        LayoutEntry::Payload {
            file_id: a,
            bytes: 0,
        },
        LayoutEntry::Padding { bytes: 2 },
        LayoutEntry::Payload {
            file_id: b,
            bytes: 5,
        },
    ];
    let manifest = FileManifest::new(id, 4, &entries).expect("layout");
    assert_eq!(manifest.entries(), entries);
    let version = SelectionVersion::new(3).expect("version");
    assert_eq!(
        Selection::rebuild(&manifest, version, &[a, b]),
        Err(DomainError::InvalidSelection)
    );
    let restored = Selection::rebuild(&manifest, version, &[b, a]).expect("ordered");
    assert_eq!(restored.selection_version(), version);
    assert_eq!(
        restored.priorities(&manifest).expect("priorities"),
        [true, false, true]
    );
}
