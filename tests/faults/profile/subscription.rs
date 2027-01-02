//! Kill after delivery and before the implicit acknowledgment. A new grant
//! must include even the changes committed while the old list was on screen.

use super::*;
use ito_profile::{Filter, ListUpdate, Subscription};

const TEST: &str =
    "profile::faults::subscription::a_kill_after_delivery_rebuilds_the_latest_authorized_list";

fn full(stream: &Subscription) -> Vec<TaskView> {
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("initial list") else {
        panic!("first delivery must replace the entire list");
    };
    rows
}

pub(super) fn single(app: &ProfileClient, task: TaskId) -> TaskView {
    let stream = app.subscribe(Filter::Task(task)).expect("one task");
    let [row]: [TaskView; 1] = full(&stream).try_into().expect("one visible row");
    assert_eq!(row.record.task, task);
    row
}

fn receive(database: &Path, root: &Path) -> ! {
    let profile = ManagedProfile::create(ProfileOptions::new(database, root)).expect("create");
    let app = client(&profile);
    let updates = app.subscribe(Filter::All).expect("subscribe");
    assert!(full(&updates).is_empty());
    let torrent = torrent();
    let key = HostTaskId::from_bytes([27; 16]);
    let first = app.add(key, &torrent, only(1).paused()).expect("task");
    let Some(ListUpdate::Changed(rows)) = updates.next(Duration::ZERO).expect("creation") else {
        panic!("creation must follow the initial list");
    };
    let [created] = rows.as_slice() else {
        panic!("expected one creation");
    };
    assert_eq!(created.title.as_deref(), Some("test"));
    assert_eq!(created.record.task, first.task);
    assert_eq!(created.record.sequence, first.sequence);
    assert_eq!(created.record.revision, first.revision);
    assert_eq!(created.record.desired, Desired::Paused);
    assert!(matches!(
        created.record.selection,
        Some(SelectionStatus::Pending(_))
    ));

    // Never call next again. Neither the hidden creation nor the later
    // choice was in the change delivered before these three commits.
    let other = profile
        .client(PrincipalId::new(2).expect("other"))
        .expect("grant");
    let hidden = other.add(key, &torrent, only(1).paused()).expect("hidden");
    assert_ne!(hidden.task, first.task);
    let intermediate = app
        .select(first.task, Some(first.control_version), &[file(3)])
        .expect("intermediate choice");
    let selected = app
        .select(first.task, Some(intermediate), &[file(2)])
        .expect("choose before dispatch");
    let chosen = committed(database, first.task, selected);
    assert_eq!(chosen.revision.get(), created.record.revision.get() + 2);
    assert_eq!(
        app.task_view(first.task).expect("queued").record.creation,
        CreationStage::Ready
    );
    owner::publish(chosen, 0)
}

#[test]
fn a_kill_after_delivery_rebuilds_the_latest_authorized_list() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        receive(Path::new(&database), Path::new(&root));
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let barrier = owner::kill(&db.path(), root.path(), TEST, 0);
    let before = db.totals();
    assert_eq!((before.tasks, before.executions, before.claims), (2, 2, 2));
    assert_eq!(
        (before.operations, before.receipts, before.events),
        (4, 4, 4)
    );
    let mut prior = None;
    for _ in 0..2 {
        let host = reopen(&db.path(), root.path());
        let app = client(&host);
        let receipt = verify_receipt(&db, &app, &barrier);
        assert_eq!(
            owner::replay(&app, Cut::Queued, receipt),
            Ok(receipt.control_version)
        );
        let original = app
            .add(
                HostTaskId::from_bytes([27; 16]),
                &torrent(),
                only(1).paused(),
            )
            .expect("replay before later choices");
        assert_eq!(original.task, receipt.task);
        assert_eq!(original.control_version, ControlVersion::INITIAL);
        assert_eq!(original.revision.get(), 1);
        assert_eq!(original.sequence.get(), 1);
        let latest = app.task_view(receipt.task).expect("latest");
        assert_eq!(latest.title.as_deref(), Some("test"));
        let files = app.files(receipt.task).expect("committed names");
        assert_eq!(
            files
                .iter()
                .map(|f| (
                    f.file_id,
                    f.path.as_str(),
                    f.bytes,
                    f.selected,
                    f.verified_bytes
                ))
                .collect::<Vec<_>>(),
            [
                (file(1), "a", 3, false, None),
                (file(2), "b", 16384, true, None),
                (file(3), "c", 4, false, None)
            ]
        );
        assert_eq!(latest.record.sequence, receipt.sequence);
        assert_eq!(latest.record.revision, receipt.revision);
        assert_eq!(latest.record.desired, Desired::Paused);
        assert!(matches!(
            latest.record.selection,
            Some(SelectionStatus::Pending(_))
        ));
        assert_eq!(latest.status.activity, Activity::Idle);
        assert_eq!(*prior.get_or_insert_with(|| latest.clone()), latest);

        let old = app.subscribe(Filter::All).expect("rebuild");
        assert_eq!(full(&old).as_slice(), std::slice::from_ref(&latest));
        let renewed = client(&host);
        assert_eq!(
            old.next(Duration::ZERO).err(),
            Some(StoreFailure::Unauthorized.into())
        );
        assert_eq!(
            app.files(receipt.task).err(),
            Some(StoreFailure::Unauthorized.into())
        );
        let fresh = renewed.subscribe(Filter::All).expect("new grant");
        assert_eq!(full(&fresh), [latest]);
        assert_eq!(
            host.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(db.totals(), before);
    }
}
