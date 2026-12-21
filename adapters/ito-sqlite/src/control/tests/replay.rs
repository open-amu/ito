//! A terminal reply proves only its own version. Replays can neither
//! authorize a newer set nor hide a conflicting readback.

use super::*;

#[test]
fn incorrect_key_padding_and_length_are_retained_independently_of_the_live_selection() -> Result<()>
{
    let (db, action) = issued()?;
    let before = task(&db);
    for other in [
        SelectionKey {
            manifest_id: ManifestId::new(9).expect("other layout"),
            ..key(action)
        },
        SelectionKey {
            selection_version: SelectionVersion::new(2).expect("other version"),
            ..key(action)
        },
        SelectionKey {
            selection_version: SelectionVersion::new(u64::MAX).expect("too wide"),
            ..key(action)
        },
    ] {
        let wrong = Action {
            kind: ActionKind::Select(other),
            ..action
        };
        assert_eq!(record(&db, Some(action), wrong, selected())?, None);
        assert_eq!(record(&db, None, wrong, selected())?, None);
    }
    assert_eq!(count(&db, "unmatched_controls"), 3);
    for enabled in [
        vec![true, false],
        vec![true, false, false, false],
        vec![true, true, false],
        vec![false, false, true],
    ] {
        let bad = Outcome::Selected { enabled };
        assert_eq!(record(&db, None, action, bad.clone())?, None);
        assert_eq!(record(&db, Some(action), action, bad)?, None);
    }
    assert_eq!(count(&db, "unmatched_controls"), 7);
    assert_eq!(task(&db), before);
    assert_eq!(count(&db, "events"), 0);
    assert_eq!(
        pending(&db, action)?,
        Some(Pending::Inspect { action, offset: 0 })
    );
    assert_eq!(
        record(&db, None, action, selected())?,
        Some(Progress::Applied)
    );
    assert_eq!(pending(&db, action)?, None);
    assert_eq!(count(&db, "events"), 1);
    Ok(())
}

#[test]
fn a_previous_version_can_only_replay_its_own_readback_while_a_new_version_is_pending() -> Result<()>
{
    let (db, first) = issued()?;
    assert_eq!(
        record(&db, None, first, selected())?,
        Some(Progress::Applied)
    );
    db.execute_batch(
        "INSERT INTO operations VALUES(3,1,1,'select');
         INSERT INTO selections VALUES(4,8,2,3,1);
         INSERT INTO payloads VALUES(4,x'000000000000000c',x'00000000000000000000000000000005');
         INSERT INTO payload_claims VALUES(4,x'00000000000000000000000000000005');
         INSERT INTO selection_members VALUES(4,2,x'000000000000000c');
         UPDATE selection_heads SET selection_version=2,pending_version=2;
         UPDATE tasks SET control_version=3, revision=6, updated_seq=6;
         UPDATE event_cursor SET high_water=6;",
    )?;
    let second = issue(&db, first.history, first.binding)?;
    assert_ne!(first.id, second.id);
    assert_eq!(key(second).selection_version.get(), 2);
    let before = task(&db);
    let new = Outcome::Selected {
        enabled: vec![false, false, true],
    };
    for late in [selected(), Outcome::Unknown, Outcome::Applied] {
        assert_eq!(
            record(&db, Some(first), first, late)?,
            Some(Progress::Applied)
        );
    }
    assert_eq!(record(&db, None, first, new.clone())?, None);
    assert_eq!(record(&db, None, second, selected())?, None);
    assert_eq!(pending(&db, second)?, Some(Pending::Dispatching));
    assert_eq!(task(&db), before);
    assert_eq!(count(&db, "events"), 1);
    assert_eq!(count(&db, "unmatched_controls"), 2);
    assert_eq!(
        record(&db, None, second, new.clone())?,
        Some(Progress::Applied)
    );
    assert_eq!(
        record(&db, Some(second), second, new)?,
        Some(Progress::Applied)
    );
    assert_eq!(
        task(&db).selection(),
        Some(SelectionStatus::Confirmed(key(second)))
    );
    assert_eq!(count(&db, "events"), 2);
    assert_eq!(count(&db, "payload_claims"), 2);
    Ok(())
}

#[test]
fn a_driver_refusal_retires_the_choice_and_a_late_success_cannot_resurrect_it() -> Result<()> {
    let (db, first) = issued()?;
    let before = task(&db);
    for expected in [Some(first), None] {
        assert_eq!(
            record(&db, expected, first, Outcome::NotApplied)?,
            Some(Progress::NotApplied)
        );
        assert_eq!(pending(&db, first)?, None);
        assert!(matches!(
            issue(&db, first.history, first.binding),
            Err(StoreError::StalePlan)
        ));
    }
    let after = task(&db);
    assert_eq!(after.selection(), None);
    assert_eq!(after.latest_selection(), Some(key(first)));
    assert_eq!(after.control_version(), before.control_version());
    assert_eq!(after.revision().get(), before.revision().get() + 1);
    assert_eq!(record(&db, None, first, selected())?, None);
    assert_eq!(task(&db), after);
    assert_eq!(count(&db, "events"), 1);
    assert_eq!(count(&db, "unmatched_controls"), 1);
    assert_eq!(count(&db, "selection_rejections"), 1);
    assert_eq!(count(&db, "payload_claims"), 1);
    assert!(
        db.prepare(
            "SELECT 1 FROM events WHERE kind='selection_rejected'
               AND rejected_version=1 AND latest_selection_version=1 AND selection_version IS NULL"
        )?
        .exists([])?
    );
    crate::selection::validate(&db)?;
    Ok(())
}

#[test]
fn a_failed_rejection_event_rolls_back_the_action_the_choice_and_the_observation() -> Result<()> {
    let (db, first) = issued()?;
    let before = task(&db);
    db.execute_batch(
        "CREATE TEMP TRIGGER skip_rejection BEFORE INSERT ON events
        WHEN NEW.kind='selection_rejected' BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert!(matches!(
        record(&db, Some(first), first, Outcome::NotApplied),
        Err(StoreError::Corrupt)
    ));
    assert_eq!(task(&db), before);
    assert_eq!(pending(&db, first)?, Some(Pending::Dispatching));
    assert_eq!(count(&db, "selection_rejections"), 0);
    assert_eq!(count(&db, "events"), 0);
    db.execute_batch("DROP TRIGGER skip_rejection")?;
    assert_eq!(
        record(&db, Some(first), first, Outcome::NotApplied)?,
        Some(Progress::NotApplied)
    );
    assert_eq!(task(&db).selection(), None);
    Ok(())
}
