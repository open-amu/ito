//! Defensive replay checks must hold even if a transport redelivers a stale projection.

use std::num::NonZeroU64;

use ito_domain::{ControlVersion, Desired, Revision};
use ito_ports::{
    acceptance::{Authorization, PrincipalId},
    store::{ProfileId, StoreEpoch},
    watch::CreationStage,
};

use super::*;

fn cursor(scanned: u64) -> Cursor {
    let scope = Scope {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("history"),
        principal: PrincipalId::new(1).expect("client"),
        authorization: Authorization::new(1).expect("grant"),
    };
    Cursor::new(scope, Filter::All, scanned)
}

#[test]
fn owned_deliveries_share_the_queued_projections_until_the_last_owner_drops() {
    let pending = Batch::new(
        cursor(0),
        Scan {
            scanned: 1,
            changes: vec![row(1, 1, 1, CreationStage::Ready)],
        },
    );
    let delivered = pending.clone();
    assert!(std::ptr::eq(pending.changes(), delivered.changes()));
    drop(pending);
    let mut view = View::new(cursor(0), vec![]);
    view.apply(&delivered).expect("apply after release");
    assert_eq!(view.cursor(), cursor(1));
    assert_eq!(view.rows(), delivered.changes());
}

fn row(task: u64, sequence: u64, revision: u64, creation: CreationStage) -> Projection {
    Projection {
        progress: None,
        sequence: NonZeroU64::new(sequence).expect("sequence"),
        task: TaskId::new(task).expect("task"),
        control_version: ControlVersion::INITIAL,
        revision: Revision::new(revision).expect("revision"),
        creation,
        latest_selection: None,
        selection_rejection: None,
        selection: None,
        desired: Desired::Run,
        frozen: false,
        recheck_requested: false,
        paused: false,
        released: false,
    }
}

#[test]
fn stale_or_equal_revisions_at_later_sequences_cannot_replace_a_newer_observation() {
    let current = row(1, 5, 3, CreationStage::Uncertain);
    let mut local = View::new(cursor(5), vec![current.clone()]);
    let delayed = Batch::new(
        cursor(5),
        Scan {
            scanned: 7,
            changes: vec![
                row(1, 6, 1, CreationStage::Ready),
                row(1, 7, 3, CreationStage::Dispatching),
            ],
        },
    );
    local.apply(&delayed).expect("consume stale rows");
    assert_eq!(local.rows(), &[current]);
    assert_eq!(local.cursor(), cursor(7));
}

#[test]
fn growing_a_full_replica_to_the_last_permitted_row_respects_the_byte_budget() {
    let full = u64::from(SNAPSHOT_ROWS);
    let existing = (1..full)
        .map(|task| row(task, task, 1, CreationStage::Ready))
        .collect();
    let mut local = View::new(cursor(full - 1), existing);
    let final_row = Batch::new(
        cursor(full - 1),
        Scan {
            scanned: full,
            changes: vec![row(full, full, 1, CreationStage::Ready)],
        },
    );
    local.apply(&final_row).expect("final addition");
    assert_eq!(local.rows().len(), usize::from(SNAPSHOT_ROWS));
    assert!(local.rows.capacity() * size_of::<Projection>() <= 1024 * 1024);
}

#[test]
fn exceeding_local_capacity_cannot_apply_just_the_earlier_rows_of_a_batch() {
    let full = u64::from(SNAPSHOT_ROWS);
    let existing = (1..=full)
        .map(|task| row(task, task, 1, CreationStage::Ready))
        .collect();
    let mut local = View::new(cursor(full), existing);
    let overflow = Batch::new(
        cursor(full),
        Scan {
            scanned: full + 2,
            changes: vec![
                row(1, full + 1, 2, CreationStage::Dispatching),
                row(full + 1, full + 2, 1, CreationStage::Ready),
            ],
        },
    );
    assert_eq!(
        local.apply(&overflow),
        Err(StoreFailure::QuotaExceeded.into())
    );
    assert_eq!(local.rows().len(), usize::from(SNAPSHOT_ROWS));
    assert_eq!(local.rows()[0], row(1, 1, 1, CreationStage::Ready));
    assert_eq!(local.cursor(), cursor(full));
}
