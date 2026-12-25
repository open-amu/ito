//! The fence retires one execution, never an entire session. A reported
//! predecessor remains an unexpected writer even when its empty session
//! would no longer be required for a complete inventory.

use super::restart_fixture::{FixedClock, Handoff, handoff};
use crate::{OpenMode, Result, SqliteStore, projection, recovery::survey::complete};
use ito_domain::{Binding, OutputId};
use ito_ports::{
    recovery::{LiveWriter, PayloadCustody, ProfileInventory, RecoveryStore},
    store::StoreEpoch,
};

fn live(binding: Binding) -> LiveWriter {
    LiveWriter {
        binding,
        output: OutputId::new(3).expect("claimed output"),
        paused: true,
        payloads: PayloadCustody::Detached,
    }
}

fn restore() -> Result<(crate::fixture::TempDir, SqliteStore, Binding, Binding)> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("restore.db");
    let Handoff {
        store,
        scope,
        retired,
        current,
    } = handoff(&directory.path().join("original.db"))?;
    store.backup(&path)?;
    store.close()?;
    let mode = OpenMode::Restore {
        profile: scope.profile,
        previous: scope.epoch,
        epoch: StoreEpoch::new(2).expect("new history"),
    };
    let restored = SqliteStore::open(&path, mode, FixedClock)?;
    Ok((directory, restored, retired, current))
}

#[test]
fn only_a_committed_handoff_allows_omitting_a_retired_empty_session() -> Result<()> {
    let (_dir, store, retired, current) = restore()?;
    let history = store.history;
    let watermark = store
        .recovery_watermark(history)
        .expect("watermark")
        .expect("hold");
    let survey = ProfileInventory {
        history,
        sessions: vec![current.attempt.execution.session],
        writers: vec![live(current)],
    };
    let mut both = survey.clone();
    both.sessions.push(retired.attempt.execution.session);
    assert!(store.read(|db| complete(db, &both))?);
    let mut missing = both.clone();
    missing.writers.clear();
    let mut unexpected = both;
    unexpected.writers.push(live(retired));
    let mut retained = survey.clone();
    retained.writers[0].payloads = PayloadCustody::Retained;
    for incomplete in [missing, unexpected, retained] {
        assert_eq!(
            store.verify_inventory(history, watermark, incomplete),
            Ok(false)
        );
        assert_eq!(store.recovery_watermark(history), Ok(Some(watermark)));
    }
    assert_eq!(store.verify_inventory(history, watermark, survey), Ok(true));
    assert_eq!(store.recovery_watermark(history), Ok(None));
    let task = store
        .read(|db| projection::task(db, current.attempt.execution.task))?
        .expect("owner");
    assert!(!task.frozen_after_restore());
    assert_eq!(task.writers().binding_paused(current), Some(true));
    assert!(!task.writers().contains(retired));
    store.close()
}

#[test]
fn a_handoff_cannot_excuse_an_unrelated_execution_in_the_same_session() -> Result<()> {
    let (_dir, store, retired, current) = restore()?;
    let mut survey = ProfileInventory {
        history: store.history,
        sessions: vec![current.attempt.execution.session],
        writers: vec![live(current)],
    };
    store.writer.transact(move |db| {
        let old = retired.attempt.execution.session;
        db.execute_batch(
            "INSERT INTO tasks(task_id,source_id,output_id,desired,control_version,revision,
                               updated_seq,frozen_after_restore) VALUES(2,2,5,'run',1,2,2,1);",
        )?;
        db.execute(
            "INSERT INTO executions VALUES(6,2,1,?1,?2,1)",
            [old.instance.get(), old.epoch.get()],
        )?;
        assert!(!complete(db, &survey)?);
        // An inactive flag by itself does not document a safe handoff.
        db.execute("UPDATE executions SET active=0 WHERE execution_id=6", [])?;
        assert!(!complete(db, &survey)?);
        survey.sessions.push(old);
        assert!(complete(db, &survey)?);
        Ok(())
    })?;
    store.close()
}
