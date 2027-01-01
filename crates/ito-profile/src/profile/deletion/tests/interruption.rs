//! The parent first observes the committed phase. Neither an intact
//! original nor an absent pair can stand in for an erase acknowledgement.

use super::*;
use crate::{ManagedProfile, PrincipalId, ProfileOptions, fixture::interruption};
use ito_ports::deletion::DeletionStore;
use std::{
    env,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const ROOT: &str = "ITO_DELETE_KILL_ROOT";
const CUT: &str = "ITO_DELETE_KILL_CUT";
const TEST: &str = "profile::deletion::tests::interruption::a_kill_before_and_after_each_change_spends_only_one_grant";

fn client(host: &ManagedProfile) -> ProfileClient {
    host.client(PrincipalId::new(1).expect("owner"))
        .expect("client")
}

// On issue the worker checks admission immediately before the call and
// again before confirming the result. Both see the same durable phase.
fn child(path: &Path) -> ! {
    let (phase, nth) = match env::var(CUT).expect("point").as_str() {
        "pending" => (DeletionPhase::Pending, 1),
        "before-isolation" => (DeletionPhase::Isolating, 1),
        "after-isolation" => (DeletionPhase::Isolating, 2),
        "before-erase" => (DeletionPhase::Erasing, 1),
        "after-erase" => (DeletionPhase::Erasing, 2),
        _ => panic!("unknown barrier"),
    };
    let host = ManagedProfile::open(ProfileOptions::new(
        path.join("db/tasks.db"),
        path.join("output"),
    ))
    .expect("open");
    let app = client(&host);
    let task = TaskId::new(
        env::var("ITO_DELETE_TASK")
            .expect("task")
            .parse()
            .expect("number"),
    )
    .expect("id");
    let review = app.deletion_review(task).expect("review");
    let store = Arc::clone(&app.shared.store);
    let seen = AtomicUsize::new(0);
    assert!(
        app.shared
            .cleanup_check
            .set(Box::new(move || {
                if let Some((row, _)) = store
                    .next_deletion(store.history(), None)
                    .expect("read phase")
                    && row.task == task
                    && matches!(row.member.key(), DeletionKey::Payload(_))
                    && row.phase == phase
                    && seen.fetch_add(1, Ordering::SeqCst) + 1 == nth
                {
                    interruption::hold();
                }
            }))
            .is_ok()
    );
    host.delete(&review).expect("confirm");
    finished(&app, task, 3);
    panic!("missed barrier");
}

#[test]
fn a_kill_before_and_after_each_change_spends_only_one_grant() {
    if let Some(path) = env::var_os(ROOT) {
        child(Path::new(&path));
    }
    use DeletionPhase::*;
    for (cut, expected, present_at_kill) in [
        ("pending", Removed, true),
        ("before-isolation", Skipped, true),
        ("after-isolation", Removed, false),
        ("before-erase", Skipped, false),
        ("after-erase", Unknown, false),
    ] {
        let (_guard, temp, host, app) = profile();
        let task = add(&app, 1).task;
        let saved = app.files(task).expect("files")[0]
            .saved_path
            .clone()
            .expect("file");
        let key = DeletionKey::Payload(FileId::new(1).expect("file"));
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        interruption::kill(
            Command::new(env::current_exe().expect("binary"))
                .args(["--exact", TEST, "--nocapture"])
                .env(ROOT, temp.path())
                .env("ITO_DELETE_TASK", task.get().to_string())
                .env(CUT, cut),
        );
        assert_eq!(saved.exists(), present_at_kill, "{cut}");
        for _ in 0..2 {
            let reopened = interruption::reopen_after_kill(temp.path());
            let current = client(&reopened);
            finished(&current, task, 3);
            let rows = current.deletion_status(task).expect("results");
            assert!(rows.contains(&(key, expected)), "{cut}: {rows:?}");
            assert_eq!(saved.exists(), cut == "before-isolation", "{cut}");
            if saved.exists() {
                assert_eq!(fs::read(&saved).expect("original"), b"");
            }
            assert_eq!(reopened.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        }
    }
}
