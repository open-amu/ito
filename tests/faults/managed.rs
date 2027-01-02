//! T05. Host death does not close the sibling writer. Neither a stale reply
//! nor apparent driver completion may bypass the actual locks on the data.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]

#[path = "managed/metainfo.rs"]
mod metainfo;
#[path = "restart/peer.rs"]
mod peer;
#[path = "managed/process_lock.rs"]
mod process_lock;
#[path = "managed/sources.rs"]
mod sources;

use std::{
    fs,
    num::{NonZeroU16, NonZeroU64},
    sync::Mutex,
    time::Duration,
};

use ito_contracts::{Database, Offline, Totals, fake, managed};
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Creation, Desired, Download, Generation, Session,
};
use ito_engine::PlanError;
use ito_fs::Root;
use ito_ports::{
    acceptance::EngineService,
    control::{Child, ControlStore, Outcome, Progress, Proposal, Report},
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{FileRoot, FileStore},
    session::DriverSession,
    store::StoreFailure,
    watch::Filter,
};
use ito_runtime::{ServiceError, Watch, WorkerError};
use peer::Peer;

struct Sibling {
    session: Session,
    process: Mutex<Peer>,
}

impl DriverSession for Sibling {
    fn session(&self) -> Session {
        self.session
    }
}

impl Sibling {
    fn request(&self, command: &str) -> String {
        self.process.lock().expect("pipe").request(command)
    }
}

impl CreateDriver for Sibling {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("duplicate dispatch")
    }
    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        assert_eq!(
            self.request(&format!("inventory {}", fake::key(attempt))),
            "bound 90"
        );
        Ok(ito_contracts::writer(attempt, 90))
    }
}

#[test]
fn remove_during_create_survives_restart() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let scope = client.scope;
    let path = db.path().with_extension("files");
    ito_contracts::create_private_directory(&path).expect("dedicated root");
    let path = path.canonicalize().expect("physical path");
    let root = Root::register(&path, host.history.profile).expect("register");
    let create = client.create(10, 20, 30);
    let targets = managed::targets();
    let mut view = Watch::new(host.store.as_ref())
        .snapshot(scope, Filter::All)
        .expect("initial snapshot")
        .into_view(scope)
        .expect("view");
    host.files(&root)
        .create(create.clone(), &targets)
        .expect("lost receipt");
    let first = host
        .files(&root)
        .create(create.clone(), &targets)
        .expect("replay");
    assert_eq!(
        host.files(&root)
            .create(client.create(10, 21, 30), &targets),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(db.totals(), Totals::created(1));
    let manifest = host.store.manifest(host.history, first.task).expect("held");
    let initial = host.snapshot(scope, first.task);
    let writer = Sibling {
        session: host.session,
        process: Mutex::new(Peer::start("managed-writer", &path)),
    };
    root.close();
    host.close();

    let mut engine = Peer::start(
        "managed-engine",
        &db.path().canonicalize().expect("database"),
    );
    let command = engine.request(&format!(
        "{} {}",
        scope.authorization.get(),
        client.window.serial
    ));
    let number = db
        .reader()
        .query_row(
            "SELECT last_attempt FROM outbox WHERE kind='create' AND state='dispatching'",
            [],
            |r| r.get(0),
        )
        .expect("dispatch before first byte");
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
    assert_eq!(writer.request(&command), "bound 90");
    assert_eq!(engine.request("remove"), "removed 3");
    assert_eq!(db.totals().receipts, 2);
    engine.crash();
    let key = fake::key(attempt);
    assert_eq!(writer.request(&format!("append {key}")), "ok");

    let host = db.reopen_after_kill();
    let root = ito_contracts::crash::register_after_kill(&path, host.history.profile);
    let files = host.files(&root);
    let uncertain = host.snapshot(scope, first.task);
    assert_eq!(uncertain.desired(), Desired::Removed);
    assert_eq!(uncertain.creation(), Creation::Uncertain(attempt.number));
    assert_eq!(uncertain.revision().get(), 4);
    assert!(matches!(
        root.write_handle(&manifest),
        Err(StoreFailure::Busy)
    ));
    assert_eq!(
        files.create(client.create(12, 21, 30), &targets),
        Err(ServiceError::Planning(PlanError::OutputOccupied))
    );
    assert_eq!(files.release(first.task), Ok(false));
    let delivery = host.delivery(&writer);
    assert_eq!(delivery.pending(first.task), Ok(vec![attempt]));
    assert_eq!(delivery.inventory(attempt), Ok(true));
    let binding = Binding {
        attempt,
        id: BindingId::new(90).expect("lifetime"),
    };
    let bound = host.snapshot(scope, first.task);
    assert_eq!(
        bound.creation(),
        Creation::Bound(attempt.number, binding.id)
    );
    assert_eq!(bound.desired(), Desired::Removed);
    assert_eq!(db.stops(), [90]);
    let mut foreign = binding;
    foreign.attempt.execution.generation = Generation::new(2).expect("old generation");
    assert_eq!(
        delivery.observe(CreateEvidence::Bound(foreign)),
        Err(WorkerError::UnmatchedEvidence)
    );
    assert_eq!(delivery.observe(CreateEvidence::Bound(binding)), Ok(false));
    assert_eq!(host.snapshot(scope, first.task), bound);

    let proposal = Proposal::for_binding(&bound, binding).expect("stop");
    let action = host
        .store
        .begin_control(host.history, proposal)
        .expect("issued");
    let children = [91, 92].map(|raw| Child {
        lifetime: BindingId::new(raw).expect("child"),
        native: NonZeroU64::new(raw).expect("native"),
        stopped: true,
        closed: true,
        detached: true,
    });
    let report = Report {
        action,
        outcome: Outcome::stopping(children.to_vec()),
    };
    let mut wrong = report.clone();
    wrong.action.binding.id = BindingId::new(99).expect("unrelated");
    assert_eq!(
        host.store.record_control(host.history, wrong),
        Err(StoreFailure::UnmatchedReply)
    );
    assert_eq!(db.totals().claims, 1);
    // Even a matching but premature report cannot evict a living writer.
    assert_eq!(
        host.store.record_control(host.history, report.clone()),
        Ok(Progress::Drained)
    );
    assert_eq!(host.recovery(&Offline).release(first.task), Ok(false));
    assert_eq!(files.release(first.task), Ok(false));
    assert_eq!(writer.request(&format!("stop {key}")), "drained");
    assert_eq!(
        host.store.record_control(host.history, report),
        Ok(Progress::Drained)
    );
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(db.totals().claims, 0);
    for target in &targets {
        assert_eq!(
            fs::read(path.join(manifest.name()).join(&target.path)).expect("kept"),
            b"first\nsurvived\n"
        );
    }
    assert_eq!(files.create(create, &targets), Ok(first));
    let removed = host
        .service
        .submit(client.remove(11, first.task, first.control_version))
        .expect("receipt");
    assert_eq!((removed.sequence.get(), removed.revision.get()), (3, 3));
    let watch = Watch::new(host.store.as_ref());
    let mut stream = watch
        .subscribe(scope, view.cursor(), NonZeroU16::MAX)
        .expect("resume");
    let batch = stream
        .next_batch(scope, Duration::ZERO)
        .expect("scan")
        .expect("durable changes");
    assert_eq!(batch.changes().len(), 6);
    view.apply(batch).expect("replay");
    view.apply(batch).expect("duplicate");
    let rebuilt = watch
        .snapshot(scope, Filter::All)
        .expect("snapshot")
        .into_view(scope)
        .expect("rebuilt");
    assert_eq!(view.rows(), rebuilt.rows());
    assert_eq!(view.cursor(), rebuilt.cursor());
    assert!(host.snapshot(scope, first.task).is_released());
    stream.close();
    drop(stream);
    root.close();
    host.close();
}
