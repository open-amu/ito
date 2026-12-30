//! A yielding download keeps the first of two boundary pieces. Kill the
//! managed owner either before or after its successor takes the slot.

#[path = "queueing/custody.rs"]
mod custody;

use super::*;
use ito_domain::{Completion, SelectionProgress};
use ito_profile::{ReadStatus, WaitReason};
use std::{fs, process::Stdio};

const TIMEOUT: Duration = Duration::from_secs(10);
const PREFIX: usize = 16_381;

fn add(app: &ProfileClient) -> Receipt {
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let created = app.create(request(app), &info, &sources).expect("create");
    app.select(
        request(app),
        created.task,
        created.control_version,
        &[file(2)],
    )
    .expect("select")
}

fn check(view: &TaskView, selected: Receipt) {
    let task = &view.record;
    assert_eq!(task.desired, Desired::Run);
    assert_eq!(task.control_version, selected.control_version);
    assert!(!task.released);
    let first = SelectionProgress::new(Completion::Incomplete, 16_384, 16_391).expect("prefix");
    assert_eq!(task.progress, Some(first));
    assert_eq!(view.status.verified, Some(first.into()));
}

pub(super) fn compete(database: &Path, path: &Path, selected: Receipt, reassigned: bool) -> ! {
    let profile = reopen(database, path);
    let app = client(&profile);
    let task = selected.task;
    let view = || app.task_view(task).expect("first download");
    eventually(|| running(&view()));
    let before = view();
    check(&before, selected);
    let first = active_execution(database, task);
    // Protect the seven smaller pickers with readers. Only the partially
    // verified download can yield to the ninth task's playback request.
    let others = [(); 7].map(|()| {
        let other = add(&app);
        eventually(|| running(&app.task_view(other.task).expect("other")));
        other.task
    });
    let ninth = add(&app);
    let waiting = |task_id| {
        app.task_view(task_id).expect("waiting").status.activity
            == Activity::Waiting(WaitReason::Capacity)
    };
    eventually(|| waiting(ninth.task));
    // Start all leases after setup. A slow registration on another task
    // must not consume the first reader's idle allowance.
    let protected = others.map(|id| (id, app.open_reader(id, file(2), TIMEOUT).expect("watch")));
    let reader = app
        .open_reader(ninth.task, file(2), TIMEOUT)
        .expect("preempt the unwatched incomplete download");
    eventually(|| running(&app.task_view(ninth.task).expect("ninth writer")));
    eventually(|| waiting(task));
    let yielded = view();
    check(&yielded, selected);
    assert_eq!(yielded.record.creation, CreationStage::Ready);
    assert_eq!(
        yielded.record.latest_selection,
        before.record.latest_selection
    );
    let successor = active_execution(database, task);
    assert_ne!(first, successor);
    for (other, _) in &protected {
        assert!(running(&app.task_view(*other).expect("still watching")));
    }
    if reassigned {
        reader.cancel();
        app.pause(request(&app), ninth.task, ninth.control_version)
            .expect("return slot");
        eventually(|| running(&view()));
        read(&app, task);
        check(&view(), selected);
        assert_eq!(active_execution(database, task), successor);
    }
    // Identify the exact handoff in both cases. The supervisor separately
    // checks whether that execution had received a grant before the kill.
    owner::publish(selected, successor)
}

fn read(app: &ProfileClient, task: TaskId) {
    let reader = app.open_reader(task, file(2), TIMEOUT).expect("rechecked");
    let mut bytes = vec![9; PREFIX];
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, vec![b'a'; PREFIX]);
    let mut tail = [9; 3];
    assert_eq!(
        reader.read_at(16_381, &mut tail, Duration::from_millis(100)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(tail, [9; 3]);
    reader.cancel();
}

fn recover(
    db: &Database,
    root: &ManagedDir,
    barrier: &Barrier,
    reassigned: bool,
    lose_proof: bool,
) {
    custody::retirement(db, barrier, reassigned);
    custody::claims(db, root, barrier, reassigned);
    if lose_proof {
        custody::lose_exit_proof(db);
    }
    let task = barrier.task;
    let mut dispatched = reassigned;
    let mut receipt = None;
    for round in 1..=2 {
        let prior = active_execution(&db.path(), task);
        let profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        let original = verify_receipt(&app, barrier);
        assert_eq!(*receipt.get_or_insert(original), original);
        assert_eq!(owner::replay(&app, Cut::Selected, original), Ok(original));
        let other = profile
            .client(PrincipalId::new(2).expect("second"))
            .expect("grant");
        assert_eq!(other.task_view(task).err(), Some(ProfileError::Missing));
        assert_eq!(
            other.open_reader(task, file(2), TIMEOUT).err(),
            Some(ProfileError::Missing)
        );
        read(&app, task);
        eventually(|| running(&app.task_view(task).expect("active")));
        check(&app.task_view(task).expect("retained"), original);
        // Only an already dispatched execution needs replacement.
        let live = active_execution(&db.path(), task);
        assert_eq!(live != prior, dispatched);
        let result = profile.shutdown(Duration::from_secs(20));
        assert_eq!(
            result,
            Ok(ShutdownState::Clean),
            "reassigned={reassigned}, round={round}"
        );
        assert_ne!(active_execution(&db.path(), task), live);
        custody::claims(db, root, barrier, reassigned);
        if lose_proof {
            custody::check_restarts(db, task);
        }
        dispatched = false;
    }
}

// The downloaded part of the selected file is still byte-for-byte intact.
// One changed byte of the unselected neighbor must invalidate the whole piece.
fn damage_boundary(db: &Database, root: &ManagedDir, barrier: &Barrier) {
    let payload = completion::payload(db, root.path(), barrier);
    fs::write(payload.with_file_name("edge"), b"XY!").expect("change boundary while closed");
    let profile = reopen(&db.path(), root.path());
    let app = client(&profile);
    let selected = verify_receipt(&app, barrier);
    let task = selected.task;
    let reader = app.open_reader(task, file(2), TIMEOUT).expect("repair");
    let mut bytes = [9; 3];
    assert_eq!(
        reader.read_at(0, &mut bytes, Duration::from_millis(100)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(bytes, [9; 3]);
    let empty =
        SelectionProgress::new(Completion::Incomplete, 0, 16_391).expect("no verified piece");
    eventually(|| app.task_view(task).expect("rechecked").record.progress == Some(empty));
    reader.cancel();
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(
        fs::read(payload).expect("undamaged file"),
        vec![b'a'; PREFIX]
    );
}

fn isolated(test: &str, check: impl FnOnce()) {
    const SUPERVISOR: &str = "ITO_PROFILE_QUEUE_SUPERVISOR";
    if env::var_os(SUPERVISOR).is_none() {
        // Recovery needs all eight process-wide registrations too.
        let child = std::process::Command::new(env::current_exe().expect("test binary"))
            .args(["--exact", test, "--nocapture"])
            .env(SUPERVISOR, "1")
            .stderr(Stdio::inherit())
            .output()
            .expect("isolated supervisor");
        assert!(child.status.success());
        assert!(
            String::from_utf8(child.stdout)
                .expect("result")
                .lines()
                .any(|line| line == "QUEUE_OK")
        );
        return;
    }
    check();
    println!("\nQUEUE_OK");
}

fn supervise(test: &str, cuts: &[bool], lose_proof: bool) {
    isolated(test, || {
        if let Some(database) = env::var_os(DATABASE) {
            let root = env::var_os(ROOT).expect("root");
            let reassigned = env::var(CASE).expect("cut") == "1";
            commit(
                Path::new(&database),
                Path::new(&root),
                Step::Queueing(reassigned),
            );
        }
        for &reassigned in cuts {
            let db = Database::temporary();
            let root = ManagedDir::new().expect("root");
            let barrier = owner::kill(&db.path(), root.path(), test, usize::from(reassigned));
            recover(&db, &root, &barrier, reassigned, lose_proof);
            if reassigned {
                damage_boundary(&db, &root, &barrier);
            }
        }
    });
}

#[test]
fn a_kill_after_yield_or_reassignment_keeps_intent_and_the_verified_piece() {
    supervise(
        "profile::faults::steps::queueing::a_kill_after_yield_or_reassignment_keeps_intent_and_the_verified_piece",
        &[false, true],
        false,
    );
}

#[test]
fn without_exit_proof_eight_sealed_writers_can_restart_before_the_yielded_task_plays() {
    supervise(
        "profile::faults::steps::queueing::without_exit_proof_eight_sealed_writers_can_restart_before_the_yielded_task_plays",
        &[false],
        true,
    );
}

// A dead writer is still bound. Opening it cannot queue an ordinary
// unsent reader request until the reserved successor has taken custody.
#[test]
fn a_proven_exit_behind_eight_new_downloads_can_play_on_a_fresh_writer() {
    const CASE_NAME: &str = "profile::faults::steps::queueing::a_proven_exit_behind_eight_new_downloads_can_play_on_a_fresh_writer";
    isolated(CASE_NAME, || {
        if let Some(database) = env::var_os(DATABASE) {
            let root = env::var_os(ROOT).expect("root");
            commit(Path::new(&database), Path::new(&root), Step::BehindQueue);
        }
        if !crash::temp_exit_proof() {
            return;
        }
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let barrier = owner::kill(&db.path(), root.path(), CASE_NAME, 0);
        let task = barrier.task;
        let before = db.totals();
        assert_eq!((before.tasks, before.claims, before.executions), (9, 9, 9));
        let profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        let selected = verify_receipt(&app, &barrier);
        let reader = app
            .open_reader(task, file(2), TIMEOUT)
            .expect("settle exit and play");
        eventually(|| running(&app.task_view(task).expect("fresh")));
        let current = app.task_view(task).expect("new writer");
        assert_eq!(current.record.desired, Desired::Run);
        assert_eq!(current.record.control_version, selected.control_version);
        assert_ne!(active_execution(&db.path(), task), barrier.writer);
        reader.cancel();
        assert_eq!(
            profile.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        let after = db.totals();
        assert_eq!(after.claims, 9);
        assert_eq!(after.receipts, before.receipts);
        assert_eq!(after.operations, before.operations);
    });
}
