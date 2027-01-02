//! A legacy layout has no trustworthy content identity. Even a matching
//! picker format cannot skip the first independent scan after attachment.

use super::*;
use ito_engine::checkpoint::{plan_checkpoint, sample_capture};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointDriver, MeterBaseline},
    session::DriverSession,
    sources::{
        ContentId, MetainfoBytes, MetainfoLayout, MetainfoStatus, MetainfoStore, SourceError,
    },
};
use ito_runtime::{RecheckState, ServiceError};
use rusqlite::{Connection, config::DbConfig};

const SUPPLIED: ContentId = ContentId::V1([9; 20]);

fn legacy() -> (Trial, Checkpoint) {
    let (trial, saved) = restart::prepared();
    // The migration fixture has no live handles. Reproduce its legacy marker
    // on a real pinned layout, keeping all guards active on the store writer.
    let db = Connection::open(trial.db.path()).expect("independent fixture");
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .expect("fixture connection only");
    assert_eq!(
        db.execute(
            "UPDATE task_metainfo SET origin='legacy' WHERE origin='absent'",
            []
        )
        .expect("legacy marker"),
        1
    );
    (trial, saved)
}

struct Extraction<'a>(&'a FileManifest);

impl MetainfoLayout for Extraction<'_> {
    fn for_manifest(&self, _: ManifestId) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        Ok((MetainfoBytes::new([1], SUPPLIED)?, self.0.clone()))
    }
}

fn supply(trial: &Trial, saved: &Checkpoint) {
    let task = trial.snapshot();
    let task_id = task.execution().task;
    let host = &trial.host;
    let input = Extraction(saved.selection().manifest());
    let files = host.files(&trial.root);
    let supply = |manifest| files.supply_metainfo(trial.client.scope, task_id, manifest, &input);
    assert_eq!(
        supply(ManifestId::new(72).expect("another manifest")),
        Err(ito_runtime::SourceAdmissionError::Service(
            ServiceError::Storage(StoreFailure::InvalidPlan)
        ))
    );
    assert_eq!(supply(saved.selection().manifest_id()), Ok(()));
    assert_eq!(supply(saved.selection().manifest_id()), Ok(()));
    assert_eq!(trial.snapshot(), task);
    assert_eq!(
        host.store.metainfo_status(host.history, task_id),
        Ok(MetainfoStatus::Supplied(SUPPLIED))
    );
}

#[test]
fn missing_or_different_registration_cannot_replace_a_legacy_writer() {
    let (trial, saved) = legacy();
    let before = trial.snapshot();
    let totals = trial.db.totals();
    let host = &trial.host;
    let task = before.execution().task;
    let picker = || Picker::replacement(&trial, saved.selection(), "test/1");
    let refused = |driver: Picker<'_>| {
        assert_eq!(
            host.checkpoints(&driver)
                .restart(task, driver.session(), &trial.root),
            Err(WorkerError::Storage(StoreFailure::Unauthorized))
        );
        assert_eq!(driver.grants.get(), 0);
        assert_eq!(trial.snapshot(), before);
        assert_eq!(trial.db.totals(), totals);
        assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    };
    refused(picker());
    refused(picker().registered(SUPPLIED));
    supply(&trial, &saved);
    refused(picker());
    refused(picker().registered(ContentId::V1([8; 20])));
}

#[test]
fn supplied_metainfo_rechecks_even_unsaved_selected_pieces_before_sealing_a_partial_match() {
    let (trial, saved) = legacy();
    supply(&trial, &saved);
    let picker = Picker::replacement(&trial, saved.selection(), "test/1").registered(SUPPLIED);
    let binding = restart::handoff(&trial, &picker);
    let host = &trial.host;
    let mut worker = host.checkpoints(&picker);
    let before = trial.snapshot();
    let mut totals = trial.db.totals();
    assert!(!saved.verified()[1]);
    for _ in 0..6 {
        assert_eq!(worker.recheck(binding, None), Ok(false));
        assert_eq!(trial.snapshot(), before);
    }
    assert_eq!(&*picker.submitted.borrow(), &[1, 2, 6]);
    assert_eq!(worker.recheck(binding, None), Ok(true));
    let after = trial.snapshot();
    assert!(!after.rechecking());
    assert_eq!(after.revision().get(), before.revision().get() + 1);
    assert_eq!(after.control_version(), before.control_version());
    let fresh = host
        .store
        .checkpoint(host.history, &after)
        .expect("read")
        .expect("sealed");
    assert_eq!(fresh.binding(), binding);
    assert_eq!(
        fresh.verified(),
        [false, true, false, false, false, false, true]
    );
    totals.events += 1;
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_failed_scan_keeps_the_claim_and_pause_but_returns_the_budget_when_no_selected_piece_matches() {
    // Padding at index 3 and a previously selected file at 4 cannot prove
    // the current choice belongs to this torrent.
    for retained in [[false; 7], [false, false, false, true, true, false, false]] {
        let (trial, saved) = legacy();
        supply(&trial, &saved);
        let mut picker =
            Picker::replacement(&trial, saved.selection(), "test/1").registered(SUPPLIED);
        picker.retain_only(retained);
        let binding = restart::handoff(&trial, &picker);
        let before = trial.snapshot();
        let task = before.execution().task;
        let totals = trial.db.totals();
        let host = &trial.host;
        let mut worker = host.checkpoints(&picker);
        for _ in 0..6 {
            assert_eq!(worker.recheck(binding, None), Ok(false));
        }
        assert_eq!(host.scheduler.usage().expect("reserved").messages, 1);
        let cause = WorkerError::MetainfoUnconfirmed(task);
        for _ in 0..2 {
            assert_eq!(worker.recheck(binding, None), Err(cause.clone()));
            let report = worker.recheck_progress().expect("blocked");
            assert!(matches!(report.phase, RecheckState::Blocked { cause: e, .. } if e == cause));
            assert_eq!(report.checked_bytes, 9);
            assert_eq!(&*picker.submitted.borrow(), &[1, 2, 6]);
            assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
        }
        // A direct checkpoint plan still needs the same evidence inside
        // the transaction, even with a valid binding and a drained meter.
        let choice = saved.selection();
        let capture = picker
            .capture(host.history, binding, choice, true)
            .expect("drained");
        let stats = sample_capture(binding, &capture, 1, Some(saved.baseline())).expect("meter");
        let plan = plan_checkpoint(
            &before,
            choice.clone(),
            capture,
            MeterBaseline::Drained(stats),
            None,
        )
        .expect("valid snapshot")
        .expect("first checkpoint");
        assert_eq!(
            host.store.save_checkpoint(host.history, plan),
            Err(StoreFailure::InvalidPlan)
        );
        assert_eq!(
            host.service
                .submit(trial.client.resume(4, task, before.control_version())),
            Err(ServiceError::Planning(PlanError::Domain(
                DomainError::NotReady
            )))
        );
        assert_eq!(before.writers().binding_paused(binding), Some(true));
        assert_eq!(before.checkpoint_serial(), None);
        assert!(before.rechecking());
        assert_eq!(trial.snapshot(), before);
        assert_eq!(trial.db.totals(), totals);
        assert_eq!(trial.counts(), (2, 8, 4, 2));
    }
}
