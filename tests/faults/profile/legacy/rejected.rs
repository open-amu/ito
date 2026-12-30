//! Rejecting the only request clears its effect but never changes the
//! immutable layout that an old host used to assign the files.

use super::*;

#[test]
fn a_refused_choice_cannot_erase_the_layout_across_retirement() {
    let test = "profile::faults::legacy::rejected::a_refused_choice_cannot_erase_the_layout_across_retirement";
    let (db, root, first) = kill_legacy(test, true);
    let profile = reopen(&db.path(), root.path());
    let client = client(&profile);
    let accepted = verify_receipt(&client, &first);
    let task = accepted.task;
    if !crash::temp_exit_proof() {
        eventually(|| {
            client.task_view(task).expect("status").status.activity
                == Activity::Blocked(TaskBlocker::ExitProof)
        });
        let old = client.task_view(task).expect("previous writer").record;
        assert_eq!(active_execution(&db.path(), task), first.writer);
        assert!(old.latest_selection.is_some());
        assert!(old.selection.is_none());
        return;
    }
    eventually(|| {
        client.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MissingMetainfo)
    });
    let blocked = client.task_view(task).expect("no effective choice").record;
    assert_eq!(blocked.creation, CreationStage::Ready);
    assert_ne!(active_execution(&db.path(), task), first.writer);
    assert!(blocked.latest_selection.is_none());
    let before = db.totals();
    for count in [1, 3] {
        let (wrong, _) =
            Metainfo::extract(&crate::admission::metadata(count)).expect("other layout");
        assert_eq!(
            client.supply_metainfo(task, &wrong),
            Err(ProfileError::Storage(StoreFailure::StalePlan))
        );
    }
    assert_eq!(client.task_view(task).expect("unchanged").record, blocked);
    assert_eq!(db.totals(), before);
    let (info, _) = Metainfo::extract(&pieces::metadata()).expect("original layout");
    client
        .supply_metainfo(task, &info)
        .expect("matching layout");
    let selected = client
        .select(request(&client), task, accepted.control_version, &[file(2)])
        .expect("new choice on the old layout");
    let choice = client
        .task_view(task)
        .expect("chosen")
        .record
        .selection
        .expect("effective");
    assert_eq!(choice.key().manifest_id.get(), 71);
    eventually(|| {
        client.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MetainfoUnconfirmed)
    });
    client
        .remove(request(&client), task, selected.control_version)
        .expect("remove");
    eventually(|| client.task_view(task).expect("tombstone").record.released);
    assert_eq!(db.totals().claims, 0);
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
