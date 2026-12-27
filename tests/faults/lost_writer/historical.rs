//! A deliberately false absence proof retires a delayed handoff. When
//! the real writer surfaces, stopping it must not settle its successor.

#[path = "historical/contender.rs"]
mod contender;

use super::*;
use ito_domain::{ControlEffect, NonExecution, NonExecutionProof};
use ito_ports::{delivery::CreateDriver, files::Manifest};

fn park(
    role: &str,
    db: &Database,
    request: &str,
    initial: &Task,
    group: &Manifest,
) -> (peer::Peer, CreateAttempt) {
    let mut child = peer::Peer::start(role, &db.path().canonicalize().expect("database"));
    let command = child.request(request);
    let number = db
        .reader()
        .query_row(
            "SELECT last_attempt FROM outbox WHERE kind='create' AND state='dispatching'",
            [],
            |row| row.get(0),
        )
        .expect("committed dispatch");
    let attempt = CreateAttempt {
        execution: initial.execution(),
        number: Attempt::new(number).expect("attempt"),
    };
    assert_eq!(
        command,
        format!(
            "{} {}",
            fake::create(attempt, initial.download()),
            managed::encode(group)
        )
    );
    (child, attempt)
}

#[test]
fn a_historical_native_writer_is_drained_after_host_death_without_releasing_the_newer_attempt() {
    if let Some(path) = env::var_os(contender::DATABASE) {
        contender::hold(Path::new(&path));
    }
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let scope = client.scope;
    let path = db.path().with_extension("files");
    ito_contracts::create_private_directory(&path).expect("dedicated root");
    let path = path.canonicalize().expect("physical root");
    let root = Root::register(&path, scope.profile).expect("root");
    let (info, _) =
        ito_libtorrent::sources::Metainfo::extract(&pieces::metadata()).expect("fixture metainfo");
    let task = host
        .files(&root)
        .create_with_metainfo(client.create(10, 20, 30), &targets(), info.metainfo_bytes())
        .expect("claim")
        .task;
    let initial = host.snapshot(scope, task);
    let group = host.store.manifest(host.history, task).expect("claimed");
    let driver = register(&host, &initial, info.metainfo_bytes().bytes(), 64);
    root.close();
    host.close();

    let request = dispatch_request(client, &driver);
    let (first, earlier) = park("boundary-engine", &db, &request, &initial, &group);
    first.crash();
    let host = db.reopen_after_kill();
    let lost = host.snapshot(scope, task);
    assert_eq!(lost.creation(), Creation::Uncertain(earlier.number));
    // Inject a faulty inventory at the host boundary. Libtorrent itself
    // never certifies non-execution of a request still in transit.
    let ready = host.observe(
        &lost,
        CreateEvidence::NotApplied(NonExecution {
            attempt: earlier,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    assert_eq!(ready.creation(), Creation::Ready);
    host.close();

    let (mut second, later) = park("historical-engine", &db, &request, &initial, &group);
    assert!(later.number.get() > earlier.number.get());
    // Deliver the first request only. The second never reaches a writer.
    let pins = WriteHandle::attach(&path, scope.profile, &group).expect("physical group");
    let actual = driver.create_files(earlier, initial.download(), &group, pins);
    let CreateEvidence::Bound(binding) = actual else {
        panic!("missing writer")
    };
    assert_eq!(binding.attempt, earlier);
    assert_eq!(driver.inventory(earlier), Ok(actual));
    assert_eq!(
        driver.inventory(later),
        Ok(CreateEvidence::OutcomeUnknown(later))
    );
    let reply = format!("{} {}", fake::key(binding.attempt), binding.id.get());
    assert_eq!(second.request(&reply), "historical");
    assert_eq!(second.request("remove"), "removed 7");
    assert_eq!(db.stops(), [binding.id.get()]);
    second.crash();

    // Registration for the same session cannot recover the first
    // process's live binding or acquire a second set of write handles.
    let blocked = contender::interrupt(&db, later);
    let host = db.reopen_after_kill();
    assert_eq!(db.totals(), blocked);
    let root = ito_contracts::crash::register_after_kill(&path, scope.profile);
    let frozen = host.snapshot(scope, task);
    assert!(frozen.is_frozen());
    assert_eq!(frozen.revision().get(), 8);
    assert_eq!(frozen.desired(), Desired::Removed);
    assert_eq!(frozen.creation(), Creation::Uncertain(later.number));
    assert_eq!(frozen.writers().historical(), &[binding]);
    assert!(frozen.writers().quarantined().is_empty());
    assert_eq!(frozen.binding_action(binding), Some(ControlEffect::Stop));
    let delivery = host.delivery(&driver);
    assert_eq!(delivery.pending(task), Ok(vec![earlier, later]));
    assert_eq!(delivery.observe(actual), Ok(false));
    assert!(matches!(root.write_handle(&group), Err(StoreFailure::Busy)));
    assert_eq!(host.files(&root).release(task), Ok(false));
    wait(|| {
        let state = driver.pump(binding).expect("live physical writer");
        assert_eq!(state.network_bytes, 0);
        (state.checked && state.idle).then_some(())
    });

    let step = wait(|| {
        let mut hint = None;
        let page = host
            .recovery(&driver)
            .recover_page_with_progress(None, NonZeroU16::MIN, |writer, next| {
                assert_eq!(writer, binding);
                assert_eq!(hint.replace(next), None);
            })
            .expect("recover historical stop");
        assert_eq!(
            page,
            [Recovered {
                task,
                state: Ok(RecoveryState::Frozen)
            }]
        );
        let next = hint.expect("writer progress");
        (!matches!(
            next,
            Progress::Uncertain | Progress::Stopping | Progress::Paging
        ))
        .then_some(next)
    });
    assert_eq!(step, Progress::Drained);
    assert_eq!(driver.pump(binding), Err(DriverError::Closed));
    drop(root.drain(&group).expect("no pins left"));
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Idle));
    assert_eq!(host.files(&root).release(task), Ok(false));
    assert_eq!(host.snapshot(scope, task), frozen);
    assert_eq!(db.stops(), [binding.id.get()]);
    let totals = db.totals();
    assert_eq!((totals.claims, totals.receipts, totals.events), (1, 2, 8));
    driver.close().expect("joined");
    root.close();
    host.close();
}
