//! A layout is a necessary precondition, never a content proof. The one
//! attachment changes neither the task snapshot nor admission replay.

use super::{existing_mode, fixtures};
use crate::{Result, SqliteStore, StoreError, sources::metainfo};
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId, RequestId, TaskId};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Command, Create, PrincipalId, Request, Resume},
    clock::Clock,
    files::{FileIdentity, FileKind, FileStore, Target},
    sources::{ContentId, MetainfoBytes, MetainfoPlan, MetainfoStatus, MetainfoStore},
    store::{CommitPlan, StoreFailure},
};
use rusqlite::Connection;

struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> u64 {
        120
    }
}

fn layout(manifest_id: u64, bytes: u64) -> FileManifest {
    FileManifest::new(
        ManifestId::new(manifest_id).expect("manifest"),
        16_384,
        &[LayoutEntry::Payload {
            file_id: FileId::new(9).expect("file"),
            bytes,
        }],
    )
    .expect("layout")
}

#[test]
fn attaching_to_a_legacy_task_requires_the_owner_claim_root_and_confirmed_layout_once() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v13_released_create(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let scope = store.authorize(PrincipalId::new(3).expect("owner"))?;
    let other = store.authorize(PrincipalId::new(4).expect("another caller"))?;
    let task = TaskId::new((11 << 32) | 42).expect("live task");
    let before = store.task(scope, task).expect("owner").expect("live task");
    let content_id = ContentId::V2([9; 32]);
    let original = MetainfoBytes::new([1], content_id).expect("original");
    let plan = |scope, token, layout, metainfo| {
        MetainfoPlan::supply_metainfo(
            scope,
            FileIdentity::new(token).expect("root"),
            before.clone(),
            layout,
            metainfo,
        )
        .expect("live plan")
    };
    let matching = || layout(71, 32_768);
    let commit =
        |scope, token, layout| store.supply_metainfo(plan(scope, token, layout, original.clone()));
    assert_eq!(
        commit(other, 1, matching()),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        commit(scope, 2, matching()),
        Err(StoreFailure::Unauthorized)
    );
    for wrong in [layout(72, 32_768), layout(71, 32_767)] {
        assert_eq!(commit(scope, 1, wrong), Err(StoreFailure::StalePlan));
    }
    assert_eq!(
        store.metainfo_status(scope.history(), task),
        Ok(MetainfoStatus::Legacy)
    );
    assert_eq!(store.load_metainfo(scope, task), Ok(None));
    let db = Connection::open(&path)?;
    for registered in [None, Some(content_id)] {
        assert!(matches!(
            metainfo::check_registration(&db, task, registered),
            Err(StoreError::Unauthorized)
        ));
    }
    db.execute_batch(
        "CREATE TRIGGER skip_supply BEFORE UPDATE OF envelope ON task_metainfo
         BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(commit(scope, 1, matching()), Err(StoreFailure::Corrupt));
    assert_eq!(
        store.metainfo_status(scope.history(), task),
        Ok(MetainfoStatus::Legacy)
    );
    db.execute_batch("DROP TRIGGER skip_supply")?;
    assert_eq!(commit(scope, 1, matching()), Ok(()));
    let retry = |content_id| {
        store.supply_metainfo(plan(
            scope,
            1,
            matching(),
            MetainfoBytes::new([2], content_id).expect("other layer"),
        ))
    };
    assert_eq!(retry(content_id), Ok(()));
    assert_eq!(
        retry(ContentId::V2([8; 32])),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(store.load_metainfo(other, task), Ok(None));
    metainfo::check_registration(&db, task, Some(content_id))?;
    assert!(
        db.prepare(
            "SELECT 1 FROM claims JOIN file_claims USING(execution_id) WHERE task_id=?1
         AND (SELECT high_water FROM event_cursor)=19
         AND (SELECT count(*) FROM checkpoints)=2
         AND (SELECT count(*) FROM create_exits)=1"
        )?
        .exists([task.get()])?
    );
    drop(db);
    store.close()?;
    let reopened = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    assert_eq!(reopened.task(scope, task), Ok(Some(before.clone())));
    assert_eq!(
        reopened.load_metainfo(scope, task),
        Ok(Some(original.clone()))
    );
    assert_eq!(
        reopened.metainfo_status(scope.history(), task),
        Ok(MetainfoStatus::Supplied(content_id))
    );
    let request = RequestId::new(5).expect("original create");
    let receipt = reopened
        .receipt(scope, request)
        .expect("owner")
        .expect("legacy receipt");
    let replay = |content_id| {
        reopened.prepare_files(
            Request {
                scope,
                window: receipt.window,
                command: Command::Create(Create {
                    request,
                    download: before.download(),
                }),
            },
            FileIdentity::new(1).expect("root"),
            vec![Target {
                path: "edge".to_owned(),
                kind: FileKind::Boundary,
            }],
            content_id,
        )
    };
    assert_eq!(replay(None), Ok(Admission::Replay(receipt)));
    assert_eq!(replay(Some(content_id)), Err(StoreFailure::RequestConflict));
    reopened.revoke(scope.principal)?;
    assert_eq!(
        reopened.supply_metainfo(plan(scope, 1, matching(), original)),
        Err(StoreFailure::Unauthorized)
    );
    reopened.close()
}

#[test]
fn a_changed_snapshot_rejects_a_pending_supply_without_using_its_one_chance() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v13_released_create(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
    let scope = store.authorize(PrincipalId::new(3).expect("owner"))?;
    let task = TaskId::new((11 << 32) | 42).expect("live task");
    let before = store.task(scope, task).expect("owner").expect("live task");
    let metainfo = MetainfoBytes::new([3], ContentId::V1([5; 20])).expect("bounded");
    let attach = |snapshot| {
        MetainfoPlan::supply_metainfo(
            scope,
            FileIdentity::new(1).expect("root"),
            snapshot,
            layout(71, 32_768),
            metainfo.clone(),
        )
        .expect("eligible task")
    };
    let stale = attach(before.clone());
    let resume = Resume {
        request: RequestId::new(10).expect("new intent"),
        task,
        expected: before.control_version(),
    };
    let plan = CommitPlan::resume(&before, resume).expect("paused task");
    let request = Request {
        scope,
        window: store.issue_window(scope, std::num::NonZeroU32::MIN)?,
        command: Command::Resume(resume),
    };
    let receipt = store
        .commit(request, plan.clone())
        .expect("intent accepted");
    assert_eq!(store.supply_metainfo(stale), Err(StoreFailure::StalePlan));
    assert_eq!(
        store.metainfo_status(scope.history(), task),
        Ok(MetainfoStatus::Legacy)
    );
    assert_eq!(store.supply_metainfo(attach(plan.next().clone())), Ok(()));
    assert_eq!(store.task(scope, task), Ok(Some(plan.next().clone())));
    assert_eq!(store.receipt(scope, resume.request), Ok(Some(receipt)));
    assert_eq!(store.load_metainfo(scope, task), Ok(Some(metainfo)));
    store.close()
}
