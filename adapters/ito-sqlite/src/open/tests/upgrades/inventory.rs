//! Upgrades must recheck unresolved creates while retaining the profile-wide
//! barrier when pre-v5 history could be missing entire executions.

use ito_domain::{Attempt, CreateAttempt, TaskId};
use ito_ports::{
    clock::Clock,
    delivery::DeliveryStore,
    recovery::{ProfileInventory, RecoveryStore},
    store::{CommitPlan, History},
};

use super::super::{epoch, profile};
use super::{existing_mode, fixtures};
use crate::{Result, SqliteStore, StoreError};

struct Time;

impl Clock for Time {
    fn now(&self) -> u64 {
        150
    }
}

fn history() -> History {
    History {
        profile: profile(7),
        epoch: epoch(11),
    }
}

#[test]
fn a_legacy_suspension_can_resume_only_the_current_unresolved_create() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?.execute_batch(
        "UPDATE inventories SET status='suspended', lease=1 WHERE execution_id=1;
         UPDATE attempts SET was_uncertain=1 WHERE execution_id=2;
         UPDATE outbox SET state='uncertain' WHERE execution_id=2;
         UPDATE tasks SET revision=3,updated_seq=12 WHERE task_id=2;
         UPDATE event_cursor SET high_water=12;
         INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen)
            VALUES (12,2,3,1,'uncertain','run','uncertain',0);
         INSERT INTO inventories VALUES (2,1,'suspended',3,1,0);
         INSERT INTO evidence(execution_id,attempt,source,source_id,kind)
            SELECT execution_id,attempt,'inventory',lease,'no_progress' FROM inventories;",
    )?;

    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    let frozen = TaskId::new(1).expect("quarantined");
    let unresolved = TaskId::new(2).expect("uncertain");
    assert_eq!(store.pending(history(), frozen), Ok(vec![]));
    let keys = store.pending(history(), unresolved).expect("due");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].number.get(), 1);
    let ticket = store
        .claim_inventory(history(), keys[0])
        .expect("claim inventory")
        .expect("reissued");
    assert_eq!((ticket.revision(), ticket.serial()), (3, 2));
    store.suspend_inventory(ticket)?;
    store.close()?;

    // A new completed lookup has a durable cooldown, even across restart.
    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    assert_eq!(store.pending(history(), unresolved), Ok(vec![]));
    assert_eq!(store.claim_inventory(history(), keys[0]), Ok(None));
    Ok(())
}

#[test]
fn prior_restore_requires_one_complete_survey_even_for_an_empty_v3_profile() -> Result<()> {
    for nonempty in [false, true] {
        for restored in [false, true] {
            let dir = crate::fixture::tempdir()?;
            let path = dir.path().join("state.db");
            let db = if nonempty {
                fixtures::v4_accepted_creation(&path)?
            } else {
                fixtures::v3_pending_reservation(&path)?
            };
            if restored {
                // Any current-epoch activity took place after activation.
                db.execute_batch(
                    "INSERT INTO store_epochs VALUES (8,NULL,'created');
                     UPDATE store_epochs SET reason='restored',previous_epoch=8 WHERE store_epoch=11;"
                )?;
            }
            drop(db);

            let store = SqliteStore::open(&path, existing_mode(), Time)?;
            let watermark = store.recovery_watermark(history()).expect("barrier");
            assert_eq!(watermark.is_some(), restored);

            let mut sessions = Vec::new();
            let mut dispatch = None;
            if nonempty {
                let id = TaskId::new((11 << 32) | 42).expect("accepted in v4");
                let snapshot = store
                    .delivery_snapshot(history(), id)
                    .expect("read")
                    .expect("exists");
                let task = snapshot.task;
                assert_eq!(snapshot.recovery_required, restored);
                assert!(!task.is_frozen());
                sessions.push(task.execution().session);
                let attempt = CreateAttempt {
                    execution: task.execution(),
                    number: Attempt::new(1).expect("first"),
                };
                let plan = CommitPlan::dispatch(&task, attempt).expect("eligible task");
                if restored {
                    assert!(matches!(
                        store.commit_transition(history(), plan.clone()),
                        Err(StoreError::RecoveryRequired)
                    ));
                }
                dispatch = Some(plan);
            }
            if let Some(mark) = watermark {
                let external = ProfileInventory {
                    history: history(),
                    sessions,
                    writers: vec![],
                };
                assert_eq!(store.verify_inventory(history(), mark, external), Ok(true));
            }
            store.close()?;

            let store = SqliteStore::open(&path, existing_mode(), Time)?;
            assert_eq!(store.recovery_watermark(history()), Ok(None));
            if let Some(plan) = dispatch {
                store.commit_transition(history(), plan)?;
            }
        }
    }
    Ok(())
}
