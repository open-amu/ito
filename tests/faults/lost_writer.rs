//! A killed host lost the answer from a live native writer. Recovery must
//! discover that writer without gaining a second send right.

#[path = "lost_writer/historical.rs"]
mod historical;
#[path = "lost_writer/motion.rs"]
mod motion;
#[path = "lost_writer/reconnect.rs"]
mod reconnect;
#[path = "lost_writer/refusal.rs"]
mod refusal;
#[path = "lost_writer/restore.rs"]
mod restore;

use super::*;
use ito_contracts::{fake, managed};
use ito_domain::{Attempt, CreateAttempt, Creation, Desired};
use ito_ports::{
    delivery::CreateEvidence,
    files::{FileRoot, FileStore, ManagedDriver},
    sources::ContentId,
    store::StoreFailure,
    watch::Filter,
};
use ito_runtime::{Recovered, RecoveryState, Watch};
use std::{env, fs, num::NonZeroU16, path::Path};

// The writer lives in this process. The dispatching child must see its
// actual registration independently of the envelope it replays from SQLite.
fn dispatch_request(client: Client, driver: &Libtorrent<WriteHandle>) -> String {
    let Some(ContentId::V1(hash)) = driver.content_id() else {
        panic!("expected the registered v1 fixture")
    };
    format!(
        "{} {} {}",
        client.scope.authorization.get(),
        client.window.serial,
        hash.map(|byte| byte.to_string()).join(".")
    )
}

#[test]
fn a_missing_driver_preserves_the_lost_create_until_the_original_writer_is_found_and_stopped() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let scope = client.scope;
    let foreign = host.client(2).scope;
    let path = db.path().with_extension("files");
    ito_contracts::create_private_directory(&path).expect("dedicated root");
    let path = path.canonicalize().expect("physical root");
    let root = Root::register(&path, host.history.profile).expect("root");
    let mut view = Watch::new(host.store.as_ref())
        .snapshot(scope, Filter::All)
        .expect("initial snapshot")
        .into_view(scope)
        .expect("view");
    let (info, _) =
        ito_libtorrent::sources::Metainfo::extract(&pieces::metadata()).expect("fixture metainfo");
    let first = host
        .files(&root)
        .create_with_metainfo(client.create(10, 20, 30), &targets(), info.metainfo_bytes())
        .expect("claim");
    let task = first.task;
    let manifest = host.store.manifest(host.history, task).expect("claimed");
    let initial = host.snapshot(scope, task);
    let driver = register(&host, &initial, info.metainfo_bytes().bytes(), 64);
    root.close();
    host.close();

    let database = db.path().canonicalize().expect("database");
    let mut engine = peer::Peer::start("boundary-engine", &database);
    let command = engine.request(&dispatch_request(client, &driver));
    let number = db
        .reader()
        .query_row(
            "SELECT last_attempt FROM outbox WHERE kind='create' AND state='dispatching'",
            [],
            |row| row.get(0),
        )
        .expect("committed before handoff");
    let attempt = CreateAttempt {
        execution: initial.execution(),
        number: Attempt::new(number).expect("attempt"),
    };
    assert_eq!(
        command,
        format!(
            "{} {}",
            fake::create(attempt, initial.download()),
            managed::encode(&manifest)
        )
    );
    let handle = WriteHandle::attach(&path, scope.profile, &manifest).expect("exclusive pins");
    let evidence = driver.create_files(attempt, initial.download(), &manifest, handle);
    let CreateEvidence::Bound(binding) = evidence else {
        panic!("native writer did not start")
    };
    assert_eq!(binding.attempt, attempt);
    assert_eq!(engine.request("remove"), "removed 3");
    engine.crash();
    wait(|| {
        let state = driver.pump(binding).expect("surviving writer");
        assert_eq!(state.network_bytes, 0);
        (state.checked && state.idle).then_some(())
    });

    // The first restart must run in a build that cannot load the driver.
    let executable = env::var_os("ITO_WITHOUT_DRIVER").expect("separate host build");
    let mut missing = peer::Peer::launch(Path::new(&executable), "without-driver", &database);
    let auth = format!("{} {}", scope.authorization.get(), client.window.serial);
    assert_eq!(
        missing.request(&auth),
        format!("pending {}", fake::key(attempt))
    );
    let before = db.totals();
    assert_eq!((before.claims, before.executions, before.events), (1, 1, 4));
    missing.crash();

    let host = db.reopen_after_kill();
    let root = ito_contracts::crash::register_after_kill(&path, scope.profile);
    let stalled = host.snapshot(scope, task);
    assert_eq!(host.service.task(scope, task), Ok(Some(stalled.clone())));
    assert_eq!(host.service.receipt(scope, first.request), Ok(Some(first)));
    let remove = client.remove(11, task, first.control_version);
    let last = host
        .service
        .receipt(scope, remove.command.id())
        .expect("query")
        .expect("accepted");
    assert_eq!(
        (last.task, last.sequence.get(), last.revision.get()),
        (task, 3, 3)
    );
    assert_eq!(host.service.receipt(foreign, first.request), Ok(None));
    assert_eq!(host.service.receipt(foreign, last.request), Ok(None));
    assert_eq!(host.service.task(foreign, task), Ok(None));
    assert_eq!(stalled.creation(), Creation::Uncertain(attempt.number));
    assert_eq!(stalled.desired(), Desired::Removed);
    assert_eq!(stalled.revision().get(), 4);
    assert_eq!(host.delivery(&driver).pending(task), Ok(vec![attempt]));
    assert_eq!(host.files(&root).release(task), Ok(false));
    assert!(matches!(
        root.write_handle(&manifest),
        Err(StoreFailure::Busy)
    ));
    assert_eq!(host.snapshot(scope, task), stalled);
    assert_eq!(db.totals(), before);

    reconnect::drain(&driver, binding, &host, scope, &stalled, &db);
    let bound = host.snapshot(scope, task);
    assert_eq!(
        bound.creation(),
        Creation::Bound(attempt.number, binding.id)
    );
    assert_eq!(bound.desired(), Desired::Removed);
    assert_eq!(host.delivery(&driver).observe(evidence), Ok(false));
    assert_eq!(host.snapshot(scope, task), bound);
    assert_eq!(db.totals().claims, 1);
    assert_eq!(host.files(&root).release(task), Ok(true));
    assert!(host.snapshot(scope, task).is_released());
    let after = db.totals();
    assert_eq!(
        (after.claims, after.executions, after.receipts, after.events),
        (0, 1, 2, 6)
    );
    assert_eq!(
        host.files(&root).create_with_metainfo(
            client.create(10, 20, 30),
            &targets(),
            info.metainfo_bytes()
        ),
        Ok(first)
    );
    assert_eq!(host.service.submit(remove), Ok(last));
    assert_eq!(db.totals(), after);
    let watch = Watch::new(host.store.as_ref());
    let mut stream = watch
        .subscribe(scope, view.cursor(), NonZeroU16::MAX)
        .expect("resume");
    let batch = stream
        .next_batch(scope, Duration::ZERO)
        .expect("durable scan")
        .expect("changes");
    assert_eq!(batch.changes().len(), 6);
    view.apply(batch).expect("replay");
    let cursor = view.cursor();
    let rows = view.rows().to_vec();
    view.apply(batch).expect("duplicate");
    assert_eq!(view.cursor(), cursor);
    assert_eq!(view.rows(), rows);
    let rebuilt = watch
        .snapshot(scope, Filter::All)
        .expect("current")
        .into_view(scope)
        .expect("rebuilt");
    assert_eq!(view.rows(), rebuilt.rows());
    assert_eq!(view.cursor(), rebuilt.cursor());
    stream.close();
    drop(stream);
    driver.close().expect("join");
    root.close();
    host.close();
}
