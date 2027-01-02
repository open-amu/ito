//! A rejected successor never gets a binding. Releasing it drops the live
//! claims but the inherited file identities must remain verifiable.

use super::*;
use ito_domain::{CreateAttempt, CreateRejection, RejectionCode};
use ito_ports::{
    delivery::DeliveryStore,
    files::WriteLease,
    sources::{ContentId, MetainfoBytes, MetainfoLayout, SourceError},
    store::CommitPlan,
};
use ito_sqlite::{OpenMode, SqliteStore, StoreError};
use rusqlite::{Connection, config::DbConfig};

fn retired() -> Trial {
    let t = installed();
    let sessions = Sessions::new(&t, None);
    let h = &t.host;
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    worker
        .retire(t.snapshot().execution().task, successor(&t), &t.root)
        .expect("retirement");
    t
}

fn reject_and_release(t: &Trial, content: Option<ContentId>) {
    let h = &t.host;
    let task = t.snapshot().execution().task;
    let ready = h
        .store
        .delivery_snapshot(h.history, task)
        .expect("read")
        .expect("ready");
    let attempt = CreateAttempt {
        execution: ready.task.execution(),
        number: ready.next.expect("fresh attempt"),
    };
    let group = h.store.manifest(h.history, task).expect("claimed");
    let lease = WriteLease::acquire(&t.root, group).expect("writer");
    let dispatch = CommitPlan::dispatch(&ready.task, attempt).expect("dispatch");
    h.store
        .dispatch_files(h.history, dispatch, &lease, content)
        .expect("grant");
    drop(lease);
    let rejection = CreateRejection {
        attempt,
        reason: RejectionCode::new(1).expect("refusal"),
    };
    let reject = CommitPlan::reject(&t.snapshot(), rejection).expect("reject");
    h.store.persist(h.history, reject, None).expect("rejected");
    let rejected = t.snapshot();
    assert!(matches!(rejected.creation(), Creation::Rejected(..)));
    assert_eq!(rejected.writers().bindings().count(), 0);
    h.service
        .submit(t.client.remove(5, task, rejected.control_version()))
        .expect("remove");
    assert_eq!(h.files(&t.root).release(task), Ok(true));
    assert_eq!(t.counts().2, 0);
    assert!(t.snapshot().is_released());
}

#[test]
fn an_inherited_choice_survives_release_after_a_rejected_dispatch() {
    let t = retired();
    reject_and_release(&t, None);
    let released = t.snapshot();
    t.host.store.close().expect("close");
    let reopened = t.db.reopen();
    assert_eq!(
        reopened.snapshot(t.client.scope, released.execution().task),
        released
    );
    reopened.close();

    // Even without claims, the inherited group must have no extra file.
    let db = Connection::open(t.db.path()).expect("fixture");
    db.execute(
        "INSERT INTO payloads(execution_id,file_id,file_token)
         VALUES(?1,x'ffffffffffffffff',x'00000000000000000000000000000042')",
        [released.execution().id.get()],
    )
    .expect("unexpected mapping");
    drop(db);
    let mode = OpenMode::Existing {
        profile: t.host.history.profile,
        epoch: t.host.history.epoch,
    };
    assert!(matches!(
        SqliteStore::open(&t.db.path(), mode, ito_runtime::SystemClock),
        Err(StoreError::Corrupt)
    ));
}

struct Layout;

const CONTENT: ContentId = ContentId::V1([9; 20]);

impl MetainfoLayout for Layout {
    fn for_manifest(&self, _: ManifestId) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        Ok((
            MetainfoBytes::new([1], CONTENT)?,
            choice(&[file(7)]).manifest().clone(),
        ))
    }
}

#[test]
fn an_explicit_replacement_replays_after_a_rejected_dispatch_and_release() {
    let t = retired();
    // Reproduce the legacy marker with a separate fixture connection.
    // Supply and replace through the live store with all guards active.
    let db = Connection::open(t.db.path()).expect("fixture");
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .expect("fixture only");
    assert_eq!(
        db.execute(
            "UPDATE task_metainfo SET origin='legacy' WHERE origin='absent'",
            []
        )
        .expect("legacy marker"),
        1
    );
    drop(db);
    let task = t.snapshot().execution().task;
    let files = t.host.files(&t.root);
    let manifest = choice(&[file(7)]).manifest_id();
    files
        .supply_metainfo(t.client.scope, task, manifest, &Layout)
        .expect("attach");
    let request = t.request(4);
    let input =
        SelectionInput::before_dispatch(&Layout, manifest, &[file(u64::MAX)]).expect("changed");
    let receipt = files
        .select(request.clone(), input.clone())
        .expect("replace");
    assert_eq!(t.counts().2, 2);
    reject_and_release(&t, Some(CONTENT));
    let released = t.snapshot();
    t.host.store.close().expect("close");
    let reopened = t.db.reopen();
    assert_eq!(reopened.snapshot(t.client.scope, task), released);
    assert_eq!(reopened.files(&t.root).select(request, input), Ok(receipt));
    reopened.close();
}
