//! Each revision owns its own summary. Replaying after a later selection
//! must neither infer confirmation nor disclose any physical file mapping.

mod restart;

use std::num::NonZeroU16;

use ito_ports::{
    acceptance::{Authorization, PrincipalId, Scope},
    store::{ProfileId, StoreEpoch},
    watch::Filter,
};
use rusqlite::Connection;

use super::*;
use crate::{OpenMode, open, watch::read};

fn log() -> Result<(crate::fixture::TempDir, Connection, Scope)> {
    let directory = crate::fixture::tempdir()?;
    let scope = Scope {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("epoch"),
        principal: PrincipalId::new(1).expect("owner"),
        authorization: Authorization::new(1).expect("grant"),
    };
    let db = open::writer(
        &directory.path().join("history.db"),
        OpenMode::Create {
            profile: scope.profile,
            epoch: scope.epoch,
        },
    )?;
    db.execute_batch(
        "INSERT INTO principals VALUES(1,1,1);
         INSERT INTO tasks(task_id,source_id,output_id,desired,control_version,revision,updated_seq)
         VALUES(1,1,1,'run',3,6,6);
         INSERT INTO operations VALUES(1,1,1,'create');
         UPDATE event_cursor SET high_water=6,retained_after=2;
         INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,
                            manifest_id,selection_version,selection_status,latest_selection_version)
         VALUES (3,1,3,1,'bound','run','bound',0,NULL,NULL,NULL,NULL),
                (4,1,4,2,'select','run','bound',0,42,1,'pending',1),
                (5,1,5,2,'selection_confirmed','run','bound',0,42,1,'confirmed',1),
                (6,1,6,3,'select','run','bound',0,42,2,'pending',2);",
    )?;
    Ok((directory, db, scope))
}

#[test]
fn replay_keeps_earlier_confirmations_distinct_from_the_latest_pending_choice() -> Result<()> {
    let (_directory, db, scope) = log()?;
    let scan = read::scan(&db, scope, Filter::All, 2, NonZeroU16::MAX)?;
    let (head, _) = read::snapshot(&db, scope, Filter::All, 200, 1)?;
    assert_eq!(scan.scanned, head.high_water);
    assert_eq!(head.rows, &scan.changes[3..]);
    let first = SelectionKey {
        manifest_id: ManifestId::new(42).expect("manifest"),
        selection_version: SelectionVersion::INITIAL,
    };
    let second = SelectionKey {
        selection_version: SelectionVersion::new(2).expect("second selection"),
        ..first
    };
    assert_eq!(
        scan.changes
            .iter()
            .map(|event| event.selection)
            .collect::<Vec<_>>(),
        [
            None,
            Some(SelectionStatus::Pending(first)),
            Some(SelectionStatus::Confirmed(first)),
            Some(SelectionStatus::Pending(second))
        ]
    );
    Ok(())
}

#[test]
fn an_incomplete_or_mislabeled_selection_cannot_enter_history() -> Result<()> {
    let (_directory, db, scope) = log()?;
    for patch in [
        "manifest_id=NULL",
        "latest_selection_version=NULL",
        "rejected_version=1",
        "kind='selection_rejected'",
        "selection_version=NULL",
        "selection_version=2",
        "selection_status=NULL",
        "selection_status='unknown'",
        "selection_status='confirmed'",
        "kind='selection_confirmed'",
        "manifest_id=NULL,selection_version=NULL,selection_status=NULL",
    ] {
        let sql = format!("UPDATE events SET {patch} WHERE seq=4");
        assert!(db.execute(&sql, []).is_err(), "{patch}");
    }
    db.execute_batch(
        "PRAGMA ignore_check_constraints=ON;
         UPDATE events SET manifest_id=NULL WHERE seq=4;",
    )?;
    assert!(matches!(
        read::scan(&db, scope, Filter::All, 2, NonZeroU16::MAX),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn task_edits_need_the_exact_event_and_the_receipts_kind() -> Result<()> {
    let (_directory, db, scope) = log()?;
    let scan = read::scan(&db, scope, Filter::All, 5, NonZeroU16::MAX)?;
    let projection = &scan.changes[0];
    let digest = setting::setting_digest(projection)?;
    for (kind, command, expected) in [
        ("configure_task", "configure_task", true),
        ("configure_sharing", "configure_sharing", true),
        ("configure_task", "configure_sharing", false),
        ("configure_sharing", "configure_task", false),
        ("select", "configure_task", false),
        ("configure_task", "select", false),
    ] {
        let mut stmt = db.prepare(
            "SELECT ?1 AS kind,?2 AS setting_digest,?3 AS setting_command,
                    e.*,NULL AS declined,NULL AS refusal FROM events e WHERE seq=6",
        )?;
        let mut rows = stmt.query(rusqlite::params![kind, digest, command])?;
        let event = decode(rows.next()?.expect("current event"));
        if expected {
            assert_eq!(event.expect("authenticated edit"), *projection);
        } else {
            assert!(
                matches!(event, Err(StoreError::Corrupt)),
                "{kind} / {command}"
            );
        }
    }
    Ok(())
}
