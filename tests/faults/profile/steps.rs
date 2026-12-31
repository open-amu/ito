//! A manual owner makes no further calls after the chosen commit. The
//! supervisor can kill it without racing an automatic delivery or seal.

#[path = "steps/completion.rs"]
mod completion;
#[path = "steps/direct.rs"]
mod direct;
#[path = "steps/inheritance.rs"]
mod inheritance;
#[path = "steps/queueing.rs"]
mod queueing;

use super::*;
use ito_contracts::{Client, Host, managed};
use ito_domain::{ControlEffect, ManifestId};
use ito_fs::Root;
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::{ControlStore, Progress},
    files::SelectionInput,
};
use ito_runtime::{Periodic, SystemClock};
use std::num::NonZeroU32;

const TEST: &str = "profile::faults::steps::a_kill_before_the_next_driver_call_preserves_the_exact_committed_intent";

// Count issued control actions, including the original selection. None
// marks the only step before dispatch, where no exit proof is needed.
const STEPS: [(Cut, Option<u64>); 6] = [
    (Cut::Selected, None),
    (Cut::Selected, Some(0)),
    (Cut::Confirmed, Some(1)),
    (Cut::Pause, Some(1)),
    (Cut::Resume, Some(2)),
    (Cut::Remove, Some(1)),
];

fn fresh(host: &Host, previous: Client) -> Client {
    Client {
        window: host
            .store
            .issue_window(previous.scope, NonZeroU32::new(60).expect("ttl"))
            .expect("window"),
        ..previous
    }
}

fn key(client: Client) -> u64 {
    ProfileRequest::from_window(client.window)
        .expect("request")
        .request_id()
        .get()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    BeforeDispatch,
    BehindQueue,
    Intent(Cut),
    BeforeSeal,
    AfterSeal,
    WritesAfterSeal,
    Inherited,
    Direct(bool),
    Queueing(bool),
}

fn commit(database: &Path, path: &Path, step: Step) -> ! {
    let (store, lock) = ProcessLock::create(database, SystemClock).expect("create");
    let host = Host::from_store(store);
    let root = Root::register_downloads(path, host.history.profile).expect("root");
    let files = if step == Step::BehindQueue {
        ito_runtime::Files::per_task(&*host.store, host.history, &root, &host.scheduler)
    } else {
        host.files(&root)
    };
    let (info, _) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let admit = |source, output| {
        let creator = host.client(1);
        let created = files
            .create_with_metainfo(
                creator.create(key(creator), source, output),
                &managed::boundary_targets(),
                &info
                    .metainfo_bytes()
                    .clone()
                    .with_names(std::sync::Arc::new(info.names().expect("display names"))),
            )
            .expect("claim");
        let task_id = created.task;
        let chooser = fresh(&host, creator);
        let request = Request {
            scope: chooser.scope,
            window: chooser.window,
            command: Command::Select(Select {
                task: task_id,
                expected: created.control_version,
                request: ProfileRequest::from_window(chooser.window)
                    .expect("request")
                    .request_id(),
            }),
        };
        let input = SelectionInput::before_dispatch(
            &info,
            ManifestId::new(71).expect("layout"),
            &[file(2)],
        )
        .expect("choice");
        let choice = input.choice().key();
        let selected = files.select(request, input).expect("select");
        (creator, chooser, selected, choice)
    };
    if step == Step::BehindQueue {
        for number in 11..=18 {
            admit(number, number);
        }
    }
    let (creator, chooser, selected, choice) = admit(2, 3);
    let task_id = selected.task;
    let snapshot = || host.snapshot(creator.scope, task_id);
    let ready = snapshot();
    assert_eq!(ready.revision(), selected.revision);
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(ready.latest_selection(), Some(choice));
    assert_eq!(ready.confirmed_selection(), None);
    if step == Step::BeforeDispatch {
        owner::hold(selected, ready);
    }
    lock.register(ready.execution().session)
        .expect("register before construction");
    let driver = crate::register(&host, &ready, info.metainfo_bytes().bytes(), 64);
    let (binding, manifest) = crate::dispatch(&host, &driver, &root, creator, task_id);
    let unsent = |receipt: Receipt, effect: ControlEffect| {
        let facts = host
            .store
            .control_snapshot(host.history, binding)
            .expect("writer");
        assert!(!facts.retired);
        assert!(facts.pending.is_none());
        assert_eq!(facts.task.control_version(), receipt.control_version);
        assert_eq!(facts.task.binding_action(binding), Some(effect));
        if step != Step::Intent(Cut::Selected) {
            assert_eq!(facts.task.revision(), receipt.revision);
        }
        owner::hold(receipt, facts.task)
    };
    let pending = snapshot();
    assert_eq!(pending.confirmed_selection(), None);
    assert_eq!(pending.checkpoint_serial(), None);
    if step == Step::Intent(Cut::Selected) {
        unsent(selected, ControlEffect::Select(choice));
    }
    let controls = host.controls(&driver);
    assert_eq!(
        controls.drive_selection(binding, &root),
        Ok(Progress::Uncertain)
    );
    let applied = crate::wait(|| {
        let progress = controls.drive_selection(binding, &root).expect("inspect");
        (progress != Progress::Uncertain).then_some(progress)
    });
    assert_eq!(applied, Progress::Applied);
    let confirmed = snapshot();
    assert_eq!(confirmed.revision().get(), pending.revision().get() + 1);
    assert_eq!(confirmed.confirmed_selection(), Some(choice));
    assert_eq!(confirmed.checkpoint_serial(), None);
    if matches!(step, Step::Intent(Cut::Confirmed) | Step::BehindQueue) {
        owner::hold(selected, confirmed);
    }
    if matches!(
        step,
        Step::BeforeSeal | Step::AfterSeal | Step::Inherited | Step::Direct(_) | Step::Queueing(_)
    ) {
        completion::transfer(
            &host,
            &driver,
            binding,
            &manifest,
            &confirmed,
            !matches!(step, Step::Queueing(_)),
        );
        if step == Step::BeforeSeal {
            owner::hold(selected, confirmed);
        }
    }
    let sample = host
        .checkpoints(&driver)
        .periodic(binding)
        .expect("capture");
    assert!(matches!(sample, Periodic::Captured(_)));
    if matches!(step, Step::Inherited | Step::Direct(_) | Step::Queueing(_)) {
        let expected = if matches!(step, Step::Queueing(_)) {
            ito_domain::Completion::Incomplete
        } else {
            ito_domain::Completion::AllVerified
        };
        assert_eq!(snapshot().completion(), Some(expected));
        let ready = inheritance::retire(&host, &root, &lock, creator, driver, selected);
        if let Step::Queueing(reassigned) = step {
            use ito_ports::shutdown::ShutdownStore;
            assert_eq!(
                host.store
                    .finish_shutdown(host.history, Duration::from_secs(10)),
                Ok(true)
            );
            lock.close().expect("release profile");
            root.close();
            queueing::compete(database, path, selected, reassigned);
        }
        if let Step::Direct(damaged) = step {
            direct::read(&host, &root, path, creator, selected, damaged);
        }
        inheritance::dispatch(&host, &root, &lock, creator, ready, selected);
    }
    if step == Step::AfterSeal {
        // The barrier only needs the original task and writer identities.
        owner::hold(selected, confirmed);
    }
    assert_eq!(snapshot().checkpoint_serial().expect("first seal").get(), 1);
    let sealed = snapshot();
    assert_eq!(sealed.desired(), Desired::Run);
    assert_eq!(sealed.confirmed_selection(), sealed.latest_selection());
    assert!(!sealed.rechecking());
    assert_eq!(sealed.writers().binding_paused(binding), Some(false));
    if step == Step::WritesAfterSeal {
        // No capture or shutdown after these writes. Only the replacement
        // can publish them in a flushed checkpoint.
        completion::write_pieces(&driver, binding, &sealed);
        assert_eq!(snapshot(), sealed);
        owner::hold(selected, sealed);
    }
    let actor = fresh(&host, chooser);
    if step == Step::Intent(Cut::Remove) {
        let removed = host
            .service
            .submit(actor.remove(key(actor), task_id, selected.control_version))
            .expect("remove");
        unsent(removed, ControlEffect::Stop);
    }
    let paused = host
        .service
        .submit(actor.pause(key(actor), task_id, selected.control_version))
        .expect("pause");
    if step == Step::Intent(Cut::Pause) {
        unsent(paused, ControlEffect::Pause);
    }
    assert_eq!(step, Step::Intent(Cut::Resume));
    let progress = crate::wait(|| {
        let progress = controls.drive(binding).expect("pause writer");
        (progress != Progress::Uncertain).then_some(progress)
    });
    assert_eq!(progress, Progress::Applied);
    assert_eq!(snapshot().writers().binding_paused(binding), Some(true));
    assert!(driver.pump(binding).expect("physical pause").paused);
    let actor = fresh(&host, actor);
    let resumed = host
        .service
        .submit(actor.resume(key(actor), task_id, paused.control_version))
        .expect("resume");
    unsent(resumed, ControlEffect::Resume)
}

#[test]
fn a_kill_before_the_next_driver_call_preserves_the_exact_committed_intent() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let number: usize = env::var(CASE).expect("cut").parse().expect("index");
        let (cut, actions) = STEPS[number];
        let step = actions.map_or(Step::BeforeDispatch, |_| Step::Intent(cut));
        commit(Path::new(&database), Path::new(&root), step);
    }
    for (number, (cut, actions)) in STEPS.into_iter().enumerate() {
        if actions.is_some() && !crash::temp_exit_proof() {
            continue;
        }
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let barrier = owner::kill(&db.path(), root.path(), TEST, number);
        assert_eq!(db.totals().claims, 1);
        assert_eq!(barrier.writer == 0, actions.is_none());
        let calls: u64 = db
            .reader()
            .query_row("SELECT count(*) FROM control_actions", [], |row| row.get(0))
            .expect("sent actions");
        assert_eq!(calls, actions.unwrap_or_default(), "{cut:?}");
        verify_recovery(&db, &root, cut, &barrier);
    }
}
