//! Exercise all short legal histories and every combination of their counters.
//! Pruning the event log must never turn an impossible history into a task.

use super::*;
use crate::SelectionKey;
use alloc::collections::BTreeMap;

const REQUESTS: u64 = 4;
const CYCLES: u64 = 2;

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
struct Row {
    latest: u64,
    pending: u64,
    confirmed: u64,
    confirmations: u64,
    rejections: u64,
    cycles: u64,
    held: bool,
}

fn request(version: u64) -> Selection {
    let manifest_id = ManifestId::new(1).expect("manifest");
    let [a, b] = [1, 2].map(|n| FileId::new(n).expect("payload"));
    let slots = [a, b].map(|file_id| LayoutEntry::Payload { file_id, bytes: 1 });
    let manifest = FileManifest::new(manifest_id, 4, &slots).expect("layout");
    let file = if version % 2 == 1 { a } else { b };
    Selection::rebuild(
        &manifest,
        SelectionVersion::new(version).expect("choice"),
        &[file],
    )
    .expect("set")
}

fn visit(seen: &mut BTreeMap<Row, Task>, row: Row, task: Task) {
    if let Some(prior) = seen.insert(row, task.clone()) {
        assert_eq!(prior, task);
        return;
    }
    if row.held {
        if row.cycles < CYCLES {
            let verified = task.verify_restore(&[]).expect("verified");
            visit(
                seen,
                Row {
                    cycles: row.cycles + 1,
                    held: false,
                    ..row
                },
                verified,
            );
        }
        return;
    }
    // Restoration retains the pending request first. Any earlier fallback
    // is untrusted even when the replacement has never reached the driver.
    let held = task.freeze_after_restore().expect("hold");
    let pending = if row.pending != 0 {
        row.pending
    } else {
        row.confirmed
    };
    visit(
        seen,
        Row {
            held: true,
            confirmed: 0,
            pending,
            ..row
        },
        held,
    );
    if row.pending == 0 {
        if row.latest < REQUESTS {
            let next = row.latest + 1;
            let selected = task
                .select(
                    task.execution().task,
                    task.control_version(),
                    &request(next),
                )
                .expect("select");
            visit(
                seen,
                Row {
                    pending: next,
                    latest: next,
                    ..row
                },
                selected,
            );
        }
        return;
    }
    let writer = binding(&task);
    let choice = request(row.pending);
    let manifest = choice.manifest();
    let priorities = choice.priorities(manifest).expect("priorities");
    let proof = choice
        .confirm(manifest, choice.selection_version(), &priorities)
        .expect("proof");
    let accepted = task
        .confirm_selection(writer, &proof)
        .expect("writer")
        .expect("confirmed");
    visit(
        seen,
        Row {
            pending: 0,
            confirmed: row.pending,
            confirmations: row.confirmations + 1,
            ..row
        },
        accepted,
    );
    let refused = task
        .reject_selection(writer, choice.key())
        .expect("writer")
        .expect("rejected");
    visit(
        seen,
        Row {
            pending: 0,
            rejections: row.rejections + 1,
            ..row
        },
        refused,
    );
}

fn rebuild(row: Row) -> Result<Task, DomainError> {
    let latest = SelectionKey {
        manifest_id: ManifestId::new(1).expect("manifest"),
        selection_version: SelectionVersion::new(row.latest).expect("choice"),
    };
    let history = SelectionHistory::rebuild(
        latest,
        SelectionVersion::new(row.pending),
        SelectionVersion::new(row.confirmed),
        row.confirmations,
        row.rejections,
    )?;
    let task = bound()
        .rebuild_intent(
            ControlVersion::INITIAL,
            ControlVersion::new(row.latest + 1).expect("commands"),
            Desired::Run,
            0,
            0,
            None,
        )?
        .rebuild_progress(row.cycles, 0, &[], false)?;
    let task = if row.held {
        task.freeze_after_restore()?
    } else {
        task
    };
    task.rebuild_selection(history, row.cycles, None)
}

// Exercise every outcome count through the first impossible value,
// both sides of each survey, and one out-of-bounds version per field.
fn check_outcomes(seen: &BTreeMap<Row, Task>, head: Row) {
    for confirmations in 0..=head.latest + CYCLES + 1 {
        for rejections in 0..=head.latest + 1 {
            for cycles in 0..=CYCLES {
                for held in [false, true] {
                    let row = Row {
                        confirmations,
                        rejections,
                        cycles,
                        held,
                        ..head
                    };
                    let expected = seen.get(&row).ok_or(DomainError::InvalidSelection);
                    assert_eq!(rebuild(row).as_ref().map_err(|e| *e), expected, "{row:?}");
                }
            }
        }
    }
}

#[test]
fn only_reachable_selection_histories_rebuild_and_their_revisions_match() {
    let mut seen = BTreeMap::new();
    visit(&mut seen, Row::default(), bound());
    for latest in 1..=REQUESTS {
        for pending in 0..=latest + 1 {
            for confirmed in 0..=latest + 1 {
                let head = Row {
                    latest,
                    pending,
                    confirmed,
                    ..Row::default()
                };
                check_outcomes(&seen, head);
            }
        }
    }
}

#[test]
fn superseded_choices_cannot_supply_a_readback_refusal_or_restore_fallback() {
    let latest = request(3).key();
    let rebuild = |pending, confirmed, confirmations, rejections| {
        SelectionHistory::rebuild_after_preselection(
            latest,
            SelectionVersion::new(pending),
            SelectionVersion::new(confirmed),
            confirmations,
            rejections,
            latest.selection_version,
        )
    };
    for (pending, confirmed, confirmations, rejections) in
        [(3, 0, 0, 0), (0, 3, 1, 0), (0, 0, 0, 1), (3, 0, 1, 0)]
    {
        assert!(rebuild(pending, confirmed, confirmations, rejections).is_ok());
    }
    for (pending, confirmed, confirmations, rejections) in [
        (2, 0, 0, 0),
        (3, 1, 1, 0),
        (0, 2, 1, 0),
        (0, 0, 0, 2),
        (3, 0, 0, 1),
        (0, 3, 0, 0),
    ] {
        assert_eq!(
            rebuild(pending, confirmed, confirmations, rejections),
            Err(DomainError::InvalidSelection)
        );
    }
}

#[test]
fn outcome_counts_never_wrap_and_a_removed_command_cannot_count_as_a_choice() {
    let key = choice().key();
    assert_eq!(
        SelectionHistory::rebuild(key, None, None, u64::MAX, 1),
        Err(DomainError::InvalidSelection)
    );
    let removed = super::super::remove(&bound()).expect("removed").0;
    let history = SelectionHistory::rebuild(key, None, None, 0, 1).expect("refusal");
    assert_eq!(
        removed.rebuild_selection(history, 0, None),
        Err(DomainError::InvalidSelection)
    );
}
