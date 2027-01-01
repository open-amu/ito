//! An upload request can commit before the first writer exists. Reopening
//! or activating a backup retains intent without reviving an upload grant.

use super::*;
use ito_profile::{
    Filter, ListUpdate, SharingCondition, SharingGoal, SharingPolicy, TaskEdit, UploadState,
};

const CUT: &str = "profile::faults::sharing::a_kill_before_the_first_grant_preserves_the_policy_and_original_receipt";

fn policy() -> SharingPolicy {
    SharingPolicy::DuringDownload(
        SharingGoal::all(&[
            SharingCondition::ActiveMillis(7),
            SharingCondition::WantedComplete,
            SharingCondition::Ratio {
                uploaded: u64::MAX,
                downloaded: 3,
            },
            SharingCondition::UploadedBytes(42),
        ])
        .expect("all four conditions"),
    )
}

fn edit(database: &Path, root: &Path, key: HostTaskId) -> ! {
    let host = ManagedProfile::create(ProfileOptions::new(database, root)).expect("create");
    let app = client(&host);
    let stream = app.subscribe(Filter::All).expect("subscribe");
    assert_eq!(
        stream.next(Duration::ZERO),
        Ok(Some(ListUpdate::Full(vec![])))
    );
    let first = app
        .add(key, &torrent(), only(1).paused().sharing(policy()))
        .expect("paused");
    let task = first.task;
    let next = app
        .configure_task(
            task,
            TaskEdit::Sharing(SharingPolicy::Disabled),
            Some(first.control_version),
        )
        .expect("withdraw");
    let last = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    let current = app
        .configure_task(task, TaskEdit::Sharing(last.clone()), None)
        .expect("request");
    assert_eq!(
        app.configure_task(task, TaskEdit::Sharing(last.clone()), Some(current)),
        Ok(current)
    );
    assert_eq!(
        app.configure_task(task, TaskEdit::Sharing(last.clone()), Some(next))
            .expect_err("obsolete")
            .action(),
        ito_profile::ErrorAction::Refresh
    );
    let Some(ListUpdate::Changed(rows)) = stream.next(Duration::ZERO).expect("edits") else {
        panic!("three edits")
    };
    assert_eq!(rows.len(), 3);
    for (row, expected) in rows.iter().zip([policy(), SharingPolicy::Disabled, last]) {
        assert_eq!(row.status.sharing.policy(), expected);
        assert_eq!(row.record.desired, Desired::Paused);
        assert_eq!(row.record.control_version.get(), row.record.revision.get());
        assert_eq!(
            row.status.sharing.state,
            if expected == SharingPolicy::Disabled {
                UploadState::Disabled
            } else {
                UploadState::Paused
            }
        );
    }
    assert_eq!(rows[2], app.task_view(task).expect("same"));
    assert_eq!(
        rows[0].record.latest_selection,
        rows[2].record.latest_selection
    );
    stream.cancel();
    assert_eq!(stream.next(Duration::ZERO), Err(ProfileError::Cancelled));
    owner::publish(committed(database, task, current), 0)
}

#[test]
fn a_kill_before_the_first_grant_preserves_the_policy_and_original_receipt() {
    let key = HostTaskId::from_bytes([47; 16]);
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        edit(Path::new(&database), Path::new(&root), key);
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let barrier = owner::kill(&db.path(), root.path(), CUT, 0);
    let before = db.totals();
    assert_eq!(
        (
            before.operations,
            before.events,
            before.receipts,
            before.claims
        ),
        (3, 3, 3, 1)
    );
    let backup = db.path().with_extension("backup");
    let policy_now = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    for pass in 0..3 {
        let host = if pass == 2 {
            ManagedProfile::restore(ProfileOptions::new(db.path(), root.path()), &backup)
                .expect("restore")
        } else {
            reopen(&db.path(), root.path())
        };
        let app = client(&host);
        let task = barrier.task;
        if pass != 2 {
            verify_receipt(&db, &app, &barrier);
        }
        let view = subscription::single(&app, task);
        assert_eq!(view.status.sharing.policy(), policy_now);
        assert_eq!(view.status.sharing.state, UploadState::Paused);
        assert_eq!(view.record.control_version.get(), 3);
        assert_eq!(view.record.creation, CreationStage::Ready);
        assert_eq!(
            app.add(key, &torrent(), only(1).paused().sharing(policy()))
                .expect("first")
                .task,
            task
        );
        assert_eq!(
            app.add(
                key,
                &torrent(),
                only(1).paused().sharing(policy_now.clone())
            ),
            Err(StoreFailure::RequestConflict.into())
        );
        assert_eq!(
            app.configure_task(task, TaskEdit::Sharing(policy_now.clone()), None),
            Ok(view.record.control_version)
        );
        if pass == 1 {
            host.backup(&backup).expect("backup");
            app.configure_task(task, TaskEdit::Sharing(SharingPolicy::Disabled), None)
                .expect("displaced");
        }
        assert_eq!(
            host.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(
            app.configure_task(task, TaskEdit::Sharing(policy_now.clone()), None),
            Err(ProfileError::Closed)
        );
        if pass == 0 {
            assert_eq!(db.totals(), before);
        }
    }
}
