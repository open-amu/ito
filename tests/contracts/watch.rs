//! Snapshots and replay form one history even when other tasks or principals advance it.

#[path = "watch/access.rs"]
mod access;
#[path = "watch/current.rs"]
mod current;
#[path = "watch/limits.rs"]
mod limits;
#[path = "watch/partitions.rs"]
mod partitions;
#[path = "watch/retention.rs"]
mod retention;
#[path = "watch/sample.rs"]
mod sample;
#[path = "watch/wake.rs"]
mod wake;

use std::{num::NonZeroU16, thread, time::Duration};

use ito_contracts::{Client, Database, Host, writer};
use ito_domain::Desired;
use ito_ports::{
    acceptance::{EngineService, Receipt},
    delivery::CreateEvidence,
    store::StoreFailure,
    watch::{CreationStage, Filter},
};
use ito_runtime::{ServiceError::Storage, Watch, watch::View};
use ito_sqlite::SqliteStore;

const ONE: NonZeroU16 = NonZeroU16::MIN;
const ALL: NonZeroU16 = NonZeroU16::MAX;
const NOW: Duration = Duration::ZERO;

fn setup() -> (Database, Host, Client) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    (db, host, client)
}

fn create(host: &Host, client: Client, request: u64) -> Receipt {
    host.service
        .submit(client.create(request, request, request))
        .expect("create")
}

fn view(watch: &Watch<'_, SqliteStore>, client: Client) -> View {
    watch
        .snapshot(client.scope, Filter::All)
        .expect("snapshot")
        .into_view(client.scope)
        .expect("view")
}

#[test]
fn an_update_between_pages_preserves_the_original_watermark_and_replays_the_missing_suffix() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let first = create(&host, client, 1);
    let second = create(&host, client, 2);
    let watch = Watch::new(host.store.as_ref());
    let mut snapshot = watch.snapshot(scope, Filter::All).expect("snapshot");
    let mut local = view(&watch, client);
    assert_eq!(
        snapshot.next_page(scope, ONE).expect("first page")[0].task,
        first.task
    );
    thread::scope(|threads| {
        threads.spawn(|| {
            host.service
                .submit(client.pause(3, second.task, second.control_version))
                .expect("pause");
            host.service
                .submit(client.remove(4, first.task, first.control_version))
                .expect("remove");
        });
    });
    let page = snapshot.next_page(scope, ONE).expect("second page");
    assert_eq!(page[0].task, second.task);
    assert_eq!(page[0].desired, Desired::Run);
    assert_eq!(page[0].revision, second.revision);
    assert!(snapshot.next_page(scope, ONE).expect("end").is_empty());
    let cursor = snapshot.finish(scope).expect("read all pages");
    assert_eq!(cursor.scanned(), second.sequence.get());

    let mut stream = watch.subscribe(scope, cursor, ALL).expect("subscribe");
    let batch = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("suffix");
    assert_eq!(batch.changes().len(), 2);
    assert_eq!(batch.changes()[0].task, second.task);
    assert_eq!(batch.changes()[0].desired, Desired::Paused);
    assert_eq!(batch.changes()[1].task, first.task);
    assert_eq!(batch.changes()[1].desired, Desired::Removed);
    assert_eq!(batch.changes()[1].creation, CreationStage::Superseded);
    local.apply(batch).expect("apply");
    local.apply(batch).expect("duplicate");
    let applied = batch.cursor();
    stream.acknowledge(scope, applied).expect("save");
    assert_eq!(local, view(&watch, client));
    assert!(stream.next_batch(scope, NOW).expect("caught up").is_none());
    assert_eq!(db.totals().events, 4);
}

#[test]
fn filtered_scans_advance_even_when_every_examined_event_was_hidden() {
    let (_db, host, client) = setup();
    let other = host.client(2);
    let scope = client.scope;
    let first = create(&host, client, 1);
    let watch = Watch::new(host.store.as_ref());
    let mut local = watch
        .snapshot(scope, Filter::Task(first.task))
        .expect("one task")
        .into_view(scope)
        .expect("local");
    let start = local.cursor();
    let private = create(&host, other, 2);
    let unselected = create(&host, client, 3);
    let visible = host
        .service
        .submit(client.pause(4, first.task, first.control_version))
        .expect("pause");
    let mut stream = watch.subscribe(scope, start, ONE).expect("subscribe");
    for hidden in [private, unselected] {
        let page = stream
            .next_batch(scope, NOW)
            .expect("scan")
            .expect("filtered");
        assert!(page.changes().is_empty());
        assert_eq!(page.cursor().scanned(), hidden.sequence.get());
        local.apply(page).expect("advance over hidden row");
        stream
            .acknowledge(scope, local.cursor())
            .expect("save position");
    }
    let page = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("visible");
    assert_eq!(page.changes().len(), 1);
    assert_eq!(page.changes()[0].sequence, visible.sequence);
    local.apply(page).expect("advance");
    assert_eq!(local.rows().len(), 1);
    assert_eq!(local.rows()[0].desired, Desired::Paused);
    assert_eq!(view(&watch, client).rows().len(), 2);
    assert_eq!(view(&watch, other).rows()[0].task, private.task);
    let hidden = watch
        .snapshot(scope, Filter::Task(private.task))
        .expect("filtered")
        .into_view(scope)
        .expect("empty");
    assert!(hidden.rows().is_empty());
    assert_eq!(hidden.cursor().scanned(), visible.sequence.get());
}

#[test]
fn replay_uses_historical_revisions_even_when_the_task_is_already_frozen() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let mut local = view(&watch, client);
    let receipt = create(&host, client, 1);
    let ready = host.snapshot(scope, receipt.task);
    let (sent, attempt) = host.dispatch(&ready, 1);
    let uncertain = host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
    let bound = host.observe(&uncertain, writer(attempt, 1));
    host.observe(&bound, writer(attempt, 2));
    let mut stream = watch
        .subscribe(scope, local.cursor(), ALL)
        .expect("subscribe");
    let batch = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("five events");
    assert_eq!(batch.changes().len(), 5);
    let stages = [
        CreationStage::Ready,
        CreationStage::Dispatching,
        CreationStage::Uncertain,
        CreationStage::Bound,
        CreationStage::Quarantined,
    ];
    for (index, (change, stage)) in batch.changes().iter().zip(stages).enumerate() {
        assert_eq!(change.creation, stage);
        assert_eq!(change.revision.get(), index as u64 + 1);
        assert_eq!(change.control_version, receipt.control_version);
        assert_eq!(change.frozen, index == 4);
    }
    local.apply(batch).expect("apply");
    assert_eq!(local, view(&watch, client));
    assert_eq!(db.totals().events, 5);
}

#[test]
fn a_gap_or_filter_change_cannot_advance_the_local_view() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let mut local = view(&watch, client);
    let first = create(&host, client, 1);
    let mut single = watch
        .snapshot(scope, Filter::Task(first.task))
        .expect("single")
        .into_view(scope)
        .expect("single view");
    let mut stream = watch
        .subscribe(scope, local.cursor(), ONE)
        .expect("subscribe");
    create(&host, client, 2);
    stream.next_batch(scope, NOW).expect("skip first");
    let second = stream.next_batch(scope, NOW).expect("second").expect("row");
    for target in [&mut single, &mut local] {
        assert_eq!(
            target.apply(second),
            Err(Storage(StoreFailure::CursorExpired))
        );
    }
    assert_eq!(local.cursor().scanned(), 0);
    assert!(local.rows().is_empty());
    assert_eq!(single.cursor().scanned(), 1);
}
