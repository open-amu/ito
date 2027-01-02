//! The driver outlives a killed host. SQLite must recover the precise next
//! missing slot and must not turn an incomplete stop into a release.

use super::*;
use ito_domain::TaskId;
use ito_ports::{
    acceptance::{Authorization, PrincipalId, Scope},
    checkpoint::CheckpointStore,
    control::{Child, Report},
    files::{FileRoot, PayloadRoot},
    store::StoreFailure,
};
use std::{
    env,
    io::{self, BufRead, BufReader, Write},
    num::NonZeroU64,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const PAGE_WIDTH: usize = 256;
const SLOTS: usize = 8193;
const DATABASE: &str = "ITO_STOP_PAGE_DB";
const TEST: &str = "stop::interrupted::a_killed_page_consumer_resumes_at_the_last_unseen_handle";

// Send just one terminal row. The driver has verified every fact in this
// row, and the consumer independently obtains the expected action and slot.
fn consume(path: &Path) {
    let host = Host::attach(path);
    let read = |key| {
        env::var(key)
            .expect("argument")
            .parse::<u64>()
            .expect("integer")
    };
    let task_id = TaskId::new(read("ITO_STOP_TASK")).expect("task");
    // Issuing a new grant here would revoke the request we need to replay.
    let scope = Scope {
        profile: host.history.profile,
        epoch: host.history.epoch,
        principal: PrincipalId::new(1).expect("owner"),
        authorization: Authorization::new(read("ITO_STOP_AUTH")).expect("grant"),
    };
    let task = host.snapshot(scope, task_id);
    let binding = task.writers().bindings().next().expect("writer");
    let view = host
        .store
        .control_snapshot(host.history, binding)
        .expect("pending stop");
    let Some(Pending::Inspect { action, offset }) = view.pending else {
        panic!("the first page must have committed");
    };
    assert_eq!(action.id.get(), read("ITO_STOP_ACTION"));
    assert_eq!(offset, PAGE_WIDTH);
    let outcome = Outcome::Stopping {
        offset,
        total: usize::try_from(read("ITO_STOP_COUNT")).expect("bounded total"),
        children: vec![Child {
            lifetime: BindingId::new(read("ITO_STOP_CHILD")).expect("lifetime"),
            native: NonZeroU64::new(read("ITO_STOP_NATIVE")).expect("slot"),
            stopped: true,
            closed: true,
            detached: true,
        }],
    };
    assert_eq!(
        host.store
            .finish_control(host.history, action, Report { action, outcome }),
        Ok(Progress::Paging)
    );
    println!("\nCOMMITTED");
    io::stdout().flush().expect("barrier");
    ito_contracts::crash::hold_until_killed()
}

fn kill_consumer(database: &Path, report: Report, grant: Authorization) {
    let Outcome::Stopping {
        children,
        offset,
        total,
    } = report.outcome
    else {
        panic!("missing page");
    };
    assert_eq!(offset, PAGE_WIDTH);
    assert_eq!(total, PAGE_WIDTH + 2);
    assert_eq!(children.len(), 1);
    let member = children[0];
    assert!(member.drained());
    let mut child = Command::new(env::current_exe().expect("test executable"))
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, database)
        .env("ITO_STOP_AUTH", grant.get().to_string())
        .env(
            "ITO_STOP_TASK",
            report
                .action
                .binding
                .attempt
                .execution
                .task
                .get()
                .to_string(),
        )
        .env("ITO_STOP_ACTION", report.action.id.to_string())
        .env("ITO_STOP_COUNT", total.to_string())
        .env("ITO_STOP_CHILD", member.lifetime.get().to_string())
        .env("ITO_STOP_NATIVE", member.native.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent host");
    let pipe = child.stdout.take().expect("output");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut lines = BufReader::new(pipe).lines();
        for line in lines.by_ref() {
            let line = line.expect("read commit barrier");
            if line == "COMMITTED" {
                let _ = send.send(());
                break;
            }
        }
        #[cfg(windows)]
        ito_contracts::crash::reject_normal_exit(lines);
    });
    let barrier = receive.recv_timeout(Duration::from_secs(60));
    if barrier.is_ok() {
        ito_contracts::crash::kill_at_barrier(&mut child);
    } else {
        ito_contracts::crash::reap(&mut child);
    }
    reader.join().expect("reader");
    barrier.expect("committed second page");
}

#[test]
fn a_killed_page_consumer_resumes_at_the_last_unseen_handle() {
    if let Some(path) = env::var_os(DATABASE) {
        return consume(Path::new(&path));
    }
    let mut trial = Trial::new(admission::metadata(SLOTS), 64);
    assert_eq!(trial.manifest.slot_count(), SLOTS);
    let mut files = (1..=PAGE_WIDTH as u64).map(file).collect::<Vec<_>>();
    files.push(file(SLOTS as u64));
    SelectionInput::new(trial.binding, trial.choose(&files)).expect("multi-page selection");
    let request = trial.request(2);
    let task = trial.confirm(&files[1..]);
    let receipt = trial
        .host
        .service
        .receipt(request.scope, request.command.id())
        .expect("query")
        .expect("selection receipt");
    let task_id = task.execution().task;
    let (choice, group, payloads) = trial
        .host
        .store
        .group(trial.host.history, &task)
        .expect("files");
    assert_eq!(choice.files(), &files[1..]);
    assert_eq!(payloads.len(), PAGE_WIDTH);
    let input = SelectionInput::new(trial.binding, choice).expect("full selection");
    let last_pin = trial
        .root
        .pin_payloads(&group, &payloads[..1])
        .expect("independent pin");
    trial
        .host
        .service
        .submit(trial.client.remove(3, task_id, task.control_version()))
        .expect("remove");
    let stop = Proposal::for_binding(&trial.snapshot(), trial.binding).expect("stop");
    let action = trial
        .host
        .store
        .begin_control(trial.host.history, stop)
        .expect("grant");
    let first = StopPageRequest {
        offset: 0,
        limit: PAGE_WIDTH,
    };
    let answer = trial.driver.control(action, first);
    let Outcome::Stopping {
        total,
        offset,
        children,
    } = &answer.outcome
    else {
        panic!("not sealed");
    };
    assert_eq!(
        (*total, *offset, children.len()),
        (PAGE_WIDTH + 2, 0, PAGE_WIDTH)
    );
    for (rank, child) in children.iter().enumerate() {
        assert_eq!(child.lifetime.get(), rank as u64 + 1);
        assert_eq!(child.native.get(), child.lifetime.get());
        assert!(child.drained());
    }
    assert_eq!(
        trial
            .host
            .store
            .finish_control(trial.host.history, action, answer.clone()),
        Ok(Progress::Paging)
    );
    assert_eq!(trial.host.files(&trial.root).release(task_id), Ok(false));
    let second = StopPageRequest {
        offset: PAGE_WIDTH,
        limit: 1,
    };
    let page = trial.driver.inspect_control(action, second);
    trial.host.close();
    // Keep the file owner alive while the next page consumer exits.
    kill_consumer(&trial.db.path(), page.clone(), request.scope.authorization);
    trial.host = trial.db.reopen_after_kill();
    // Replaying the exact request reconstructs the layout, members and held
    // claims without granting another selection or advancing the stop cursor.
    let before = trial.db.totals();
    assert_eq!(
        trial
            .host
            .files(&trial.root)
            .select(request.clone(), input.clone()),
        Ok(receipt)
    );
    trial.client = trial.host.client(1);
    assert_eq!(
        trial.host.files(&trial.root).select(request, input),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(trial.db.totals(), before);
    let view = trial
        .host
        .store
        .control_snapshot(trial.host.history, trial.binding)
        .expect("pending");
    assert_eq!(
        view.pending,
        Some(Pending::Inspect {
            action,
            offset: PAGE_WIDTH + 1
        })
    );
    assert_eq!(trial.driver.inspect_control(action, first), answer);
    assert_eq!(trial.driver.inspect_control(action, second), page);
    assert_eq!(trial.host.files(&trial.root).release(task_id), Ok(false));
    assert_eq!(trial.drive(), Progress::Drained);
    assert!(matches!(trial.root.drain(&group), Err(StoreFailure::Busy)));
    assert_eq!(trial.host.files(&trial.root).release(task_id), Ok(false));
    assert!(!trial.snapshot().is_released());
    last_pin.close().expect("last pin");
    assert_eq!(trial.host.files(&trial.root).release(task_id), Ok(true));
    trial.driver.close().expect("joined driver");
}
