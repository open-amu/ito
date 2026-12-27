//! Hold one control call inside its driver while a second session pauses,
//! closes its real writer and releases only its own group of files.

use super::{Capacity, Database, Delivery, EngineService, Service, mpsc, scheduler, thread};
use ito_contracts::{managed, managed_root};
use ito_domain::{Binding, BindingId, CreateAttempt, Desired, Download, Session};
use ito_fs::WriteHandle;
use ito_ports::{
    control::{
        Action, ActionKind, Child, ControlDriver, Outcome, Progress, Report, StopPageRequest,
    },
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, Manifest},
    session::DriverSession,
    sources::ContentId,
};
use ito_runtime::{Controls, Files, SystemClock};
use std::{cell::Cell, num::NonZeroU64};

struct Driver {
    session: Session,
    binding: Cell<Option<Binding>>,
    writer: Cell<Option<WriteHandle>>,
    paused: Cell<bool>,
    gate: Option<(mpsc::SyncSender<()>, mpsc::Receiver<()>)>,
}

impl Driver {
    fn new(session: Session) -> Self {
        Self {
            session,
            binding: Cell::new(None),
            writer: Cell::new(None),
            paused: Cell::new(false),
            gate: None,
        }
    }
}

impl DriverSession for Driver {
    fn session(&self) -> Session {
        self.session
    }
}

impl CreateDriver for Driver {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("managed tasks require file pins")
    }

    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("create completed")
    }
}

impl ManagedDriver<WriteHandle> for Driver {
    fn content_id(&self) -> Option<ContentId> {
        None
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        _: Download,
        _: &Manifest,
        writer: WriteHandle,
    ) -> CreateEvidence {
        assert_eq!(attempt.execution.session, self.session);
        let binding = Binding {
            attempt,
            id: BindingId::new(self.session.instance.get()).expect("one lifetime per instance"),
        };
        assert!(self.binding.replace(Some(binding)).is_none());
        assert!(self.writer.replace(Some(writer)).is_none());
        CreateEvidence::Bound(binding)
    }
}

impl ControlDriver for Driver {
    fn control(&self, action: Action, _: StopPageRequest) -> Report {
        assert_eq!(self.binding.get(), Some(action.binding));
        let outcome = match action.kind {
            ActionKind::Pause => {
                if let Some((started, wait)) = &self.gate {
                    started.send(()).expect("entered the first driver");
                    let _ = wait.recv();
                }
                assert!(!self.paused.replace(true), "pause sent once");
                Outcome::Applied
            }
            ActionKind::Stop => {
                assert!(self.paused.get(), "pause was applied first");
                self.writer
                    .take()
                    .expect("stop sent once")
                    .close()
                    .expect("flush");
                Outcome::stopping(vec![Child {
                    lifetime: action.binding.id,
                    native: NonZeroU64::MIN,
                    stopped: true,
                    closed: true,
                    detached: true,
                }])
            }
            ActionKind::Resume | ActionKind::Select(_) => panic!("unexpected control"),
        };
        Report { action, outcome }
    }

    fn inspect_control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("both drivers return definitive replies")
    }
}

fn claims(db: &Database, binding: Binding) -> u64 {
    db.reader()
        .query_row(
            "SELECT count(*) FROM file_claims WHERE execution_id=?1",
            [binding.attempt.execution.id.get()],
            |row| row.get(0),
        )
        .expect("committed group claims")
}

#[test]
fn one_stalled_pause_allows_another_session_to_pause_stop_and_release_its_files() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (_dir, root) = managed_root(host.history.profile);
    let scheduler = scheduler(8, 64 * 1024, 1);
    let store = host.store.as_ref();
    let history = host.history;
    let files = Files::per_task(store, history, &root, &scheduler, &SystemClock);
    let tasks = Service::per_task(host.store.clone(), &scheduler);
    let snapshot = |task| tasks.task(client.scope, task).expect("read").expect("task");
    let dispatch = |request| {
        let receipt = files.create(request, &managed::targets()).expect("group");
        let session = snapshot(receipt.task).execution().session;
        let driver = Driver::new(session);
        Delivery::new(store, history, &driver, &scheduler)
            .dispatch_files(receipt.task, &root)
            .expect("dispatch");
        let binding = driver.binding.get().expect("bound");
        (receipt, driver, binding)
    };
    let (first, mut held, blocked) = dispatch(client.create(1, 10, 20));
    let (second, driver, other) = dispatch(client.create(2, 11, 21));
    assert_ne!(held.session.instance, driver.session.instance);
    tasks
        .submit(client.pause(3, first.task, first.control_version))
        .expect("first pause");
    thread::scope(|threads| {
        let (started, receive) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let shared = &scheduler;
        held.gate = Some((started, wait));
        let stalled = threads.spawn(move || {
            let progress = Controls::new(store, history, &held, shared).drive(blocked);
            // Drop the sender even when an early error skipped the driver.
            (progress, held.writer.into_inner().expect("first writer"))
        });
        receive.recv().expect("first pause in flight");
        let waiting = snapshot(first.task);
        assert_eq!(waiting.writers().binding_paused(blocked), Some(false));
        let occupied = scheduler.usage().expect("one active call");
        assert_eq!(occupied.messages, 1);
        let controls = Controls::new(store, history, &driver, &scheduler);
        let receipt = tasks
            .submit(client.pause(4, second.task, second.control_version))
            .expect("second pause");
        let pending = snapshot(second.task);
        let before = db.totals();
        assert_eq!(pending.writers().binding_paused(other), Some(false));
        assert_eq!(controls.drive(other), Ok(Progress::Applied));
        let confirmed = snapshot(second.task);
        assert_eq!(confirmed.desired(), Desired::Paused);
        assert_eq!(confirmed.writers().binding_paused(other), Some(true));
        assert_eq!(confirmed.revision().get(), pending.revision().get() + 1);
        assert_eq!(db.totals().events, before.events + 1);
        tasks
            .submit(client.remove(5, second.task, receipt.control_version))
            .expect("remove while first driver is stalled");
        assert_eq!(db.stops(), [other.id.get()]);
        assert_eq!(files.release(second.task), Ok(false));
        assert_eq!(claims(&db, other), 2);
        assert_eq!(controls.drive(other), Ok(Progress::Drained));
        assert_eq!(files.release(second.task), Ok(true));
        assert!(snapshot(second.task).is_released());
        assert_eq!(claims(&db, other), 0);
        assert_eq!(claims(&db, blocked), 2);
        assert_eq!(db.totals().claims, 1);
        assert_eq!(snapshot(first.task), waiting);
        assert_eq!(scheduler.usage(), Ok(occupied));
        assert!(!stalled.is_finished());
        release.send(()).expect("let the first pause finish");
        let (reply, writer) = stalled.join().expect("join");
        assert_eq!(reply, Ok(Progress::Applied));
        writer.close().expect("flush");
    });
    assert!(snapshot(first.task).writers().all_paused());
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
