//! Descriptor pressure belongs to one process. Keep every other test
//! outside the limit, including the parent's native workers.

mod budget;
mod pressure;

use super::*;
use std::{env, path::PathBuf, process::Command, sync::mpsc};

enum Child {
    Current,
    NativeStart,
}

fn test_binary(child: Child) -> PathBuf {
    // Linux UBSan needs a free descriptor to validate a virtual call during
    // startup. The first completion can also overlap that startup work.
    if cfg!(target_os = "linux")
        && option_env!("ITO_LT_SANITIZER") == Some("undefined")
        && matches!(child, Child::NativeStart)
    {
        let Some(binary) = option_env!("ITO_PROFILE_START_TEST") else {
            panic!("native checks must build the plain startup test");
        };
        return binary.into();
    }
    env::current_exe().expect("test binary")
}

fn isolated(case: &str, child: Child, run: impl FnOnce()) {
    const CHILD: &str = "ITO_TEST_LIMITED_FILES";
    if env::var(CHILD).as_deref() == Ok(case) {
        run();
        println!("\nverified {case}");
        return;
    }
    // Keep a tighter limit inherited from the test runner.
    let limit = r#"current=$(ulimit -S -n) || exit 1
if [ "$current" = unlimited ] || [ "$current" -gt 256 ]; then
    ulimit -S -n 256 || exit 1
fi
exec "$@""#;
    let child = Command::new("/bin/sh")
        .args(["-c", limit, "ito-test"])
        .arg(test_binary(child))
        .arg("--exact")
        .arg(format!("coordinator::tests::root::descriptors::{case}"))
        .arg("--nocapture")
        .env(CHILD, case)
        .output()
        .expect("isolated descriptor limit");
    assert!(child.status.success(), "{child:?}");
    let marker = format!("verified {case}");
    assert!(
        String::from_utf8_lossy(&child.stdout)
            .lines()
            .any(|line| line == marker),
        "missing {marker}: {child:?}"
    );
}

fn exhaust() -> Vec<fs::File> {
    let mut held = Vec::new();
    for _ in 0..256 {
        match fs::File::open("/dev/null") {
            Ok(file) => held.push(file),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(24), "expected EMFILE");
                return held;
            }
        }
    }
    panic!("descriptor limit missing");
}

#[test]
fn a_pause_waiting_for_a_descriptor_reports_files_until_the_same_writer_pauses() {
    isolated(
        "a_pause_waiting_for_a_descriptor_reports_files_until_the_same_writer_pauses",
        Child::Current,
        || pause_under_pressure(true),
    );
}

// The first seal can precede the end of native startup. Keep this earlier
// point as well as the live sample above, with identical pressure and checks.
#[test]
fn a_pause_at_first_completion_survives_startup_descriptor_exhaustion() {
    isolated(
        "a_pause_at_first_completion_survives_startup_descriptor_exhaustion",
        Child::NativeStart,
        || pause_under_pressure(false),
    );
}

fn pause_under_pressure(sampled: bool) {
    let (_sessions, _temp, host, app) = profile();
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| {
        let view = app.task_view(task).expect("sample");
        view.record.completion().is_some() && (!sampled || view.status.traffic.is_some())
    });
    let before = app.task(task).expect("running");
    let key = crate::fixture::next_window(&app);
    let held = exhaust();
    let paused = app.pause(task, Some(row.control_version)).expect("pause");
    wait_for_file_blocker(&app, task);
    let blocker = app.task_view(task).map(crate::status::obstacle);
    let waiting = app.task(task).expect("waiting");
    let completion = app.task_view(task).map(|view| view.record.completion());
    drop(held);
    assert_eq!(blocker, Ok(Some(crate::status::Files)));
    assert!(!waiting.writers().all_paused());
    assert_eq!(completion, Ok(before.completion()));
    eventually(|| {
        app.task(task).expect("paused").writers().all_paused()
            && app.task_view(task).map(crate::status::obstacle) == Ok(None)
    });
    let after = app.task(task).expect("same writer");
    assert_eq!(after.execution(), before.execution());
    assert_eq!(after.control_version(), paused);
    assert_eq!(
        crate::fixture::receipt(&app, key)
            .expect("original")
            .control_version,
        paused
    );
    assert_eq!(app.pause(task, None), Ok(paused));
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_granted_start_without_descriptors_recovers_its_selection_and_releases() {
    isolated(
        "a_granted_start_without_descriptors_recovers_its_selection_and_releases",
        Child::NativeStart,
        || {
            let (_sessions, _temp, host, app) = profile();
            let (send, receive) = mpsc::sync_channel(1);
            *app.shared.before_create.lock().expect("hook") = Some(Box::new(move || {
                send.send(exhaust()).expect("hold through native load");
            }));
            let row = add(&app, 1);
            let task = row.task;
            let held = receive
                .recv_timeout(Duration::from_secs(10))
                .expect("grant");
            wait_for_file_blocker(&app, task);
            let blocker = app.task_view(task).map(crate::status::obstacle);
            let before = app.task(task).expect("first binding");
            drop(held);
            assert_eq!(blocker, Ok(Some(crate::status::Files)));
            assert_eq!(before.writers().bindings().count(), 1);
            assert_eq!(before.confirmed_selection(), None);
            assert_eq!(before.checkpoint_serial(), None);
            eventually(|| {
                app.task_view(task)
                    .map(|view| view.record.completion())
                    .expect("sample")
                    .is_some_and(|c| c.wanted_complete())
            });
            let after = app.task(task).expect("recovered");
            assert_eq!(after.control_version(), row.control_version);
            assert_eq!(after.confirmed_selection(), before.latest_selection());
            assert!(!after.is_released());
            app.remove(task, Some(row.control_version)).expect("remove");
            eventually(|| app.task(task).expect("released").is_released());
            assert_eq!(
                host.shutdown(Duration::from_secs(10)),
                Ok(ShutdownState::Clean)
            );
        },
    );
}

#[test]
fn eight_starts_near_the_descriptor_limit_keep_their_choices_and_release() {
    isolated(
        "eight_starts_near_the_descriptor_limit_keep_their_choices_and_release",
        Child::NativeStart,
        || {
            use crate::{ManagedProfile, ProfileOptions};

            let (_sessions, temp, host, app) = profile();
            let torrent = crate::Torrent::parse(TORRENT).expect("torrent");
            let file = FileId::new(1).expect("empty file");
            // Queue the choices while paused so no worker can open its
            // native session before all eight tasks are ready to start.
            let mut starts = Vec::new();
            for _ in 0..8 {
                let row = app
                    .add(
                        crate::fixture::host_id(),
                        &torrent,
                        crate::AddOptions::new(crate::FileChoice::Only(vec![file])).paused(),
                    )
                    .expect("add paused");
                starts.push((None, row, app.task(row.task).expect("queued")));
            }
            // On macOS three descriptors can let the session open but leave
            // none for interface enumeration. Other systems can refuse it
            // earlier. Wait for every task without assuming which layer did.
            let mut held = exhaust();
            held.truncate(held.len().checked_sub(3).expect("descriptor budget"));
            for (control, row, _) in &mut starts {
                let request = crate::fixture::next_window(&app);
                let control_version = app
                    .resume(row.task, Some(row.control_version))
                    .expect("start");
                *control = Some((request, control_version));
            }
            eventually(|| {
                starts.iter().all(|(_, row, _)| {
                    app.task_view(row.task)
                        .map(crate::status::obstacle)
                        .expect("startup")
                        .is_some()
                })
            });
            drop(held);
            let timeout = Duration::from_secs(45);
            let resumed = std::time::Instant::now();
            for (_, row, _) in &starts {
                while !app
                    .task_view(row.task)
                    .map(|view| view.record.completion())
                    .expect("sample")
                    .is_some_and(|c| c.wanted_complete())
                {
                    assert!(
                        resumed.elapsed() < timeout,
                        "start stalled at {:?}",
                        app.task(row.task).expect("stalled").creation()
                    );
                    std::thread::yield_now();
                }
            }
            for (control, row, queued) in starts {
                let (request, control_version) = control.expect("resumed");
                let after = app.task(row.task).expect("recovered");
                assert_eq!(after.control_version(), control_version);
                assert_eq!(control_version.get(), row.control_version.get() + 1);
                assert_eq!(after.desired(), Desired::Run);
                assert!(
                    matches!(after.creation(), Creation::Bound(attempt, _) if attempt.get() == 1)
                );
                assert_eq!(after.execution(), queued.execution());
                assert_eq!(after.confirmed_selection(), queued.latest_selection());
                assert_eq!(
                    crate::fixture::receipt(&app, request)
                        .expect("receipt")
                        .control_version,
                    control_version
                );
                app.remove(row.task, Some(control_version)).expect("remove");
                eventually(|| app.task(row.task).expect("released").is_released());
            }
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
            let options =
                ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
            let reopened = ManagedProfile::open(options).expect("reopen in the same process");
            assert_eq!(reopened.shutdown(timeout), Ok(ShutdownState::Clean));
        },
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_worker_refused_before_dispatch_allows_clean_close_and_reopen() {
    isolated(
        "a_worker_refused_before_dispatch_allows_clean_close_and_reopen",
        Child::Current,
        || {
            use crate::{
                ManagedProfile, PrincipalId, ProfileOptions,
                coordinator::{Slots, finish},
                fixture,
            };
            let (temp, app, _) = fixture::unscheduled();
            let row = add(&app, 1);
            let shared = &app.shared;
            let task = row.task;
            let before = shared.task(task).expect("ready");
            assert_eq!(before.creation(), Creation::Ready);
            // Let close reach the already scheduled worker before it reads
            // the root. No dispatch or native load can have begun yet.
            let mut slots = Slots::default();
            let gate = shared.roots.lock().expect("hold first read");
            slots.spawn(shared, task).expect("start");
            let mut held = exhaust();
            held.truncate(held.len().checked_sub(3).expect("descriptor budget"));
            shared.stop();
            drop(gate);
            let joined = slots.join(shared);
            drop(held);
            shared.announcers.join().expect("announcers");
            assert_eq!(shared.task(task), Ok(before.clone()));
            assert_eq!(joined, Ok(()), "unused reservation prevented shutdown");
            finish::certify(shared, &mut slots).expect("no active writer");
            let next = ManagedProfile::open(ProfileOptions::new(
                temp.path().join("db/tasks.db"),
                temp.path().join("output"),
            ))
            .expect("reopen in the same process");
            let app = next
                .client(PrincipalId::new(1).expect("principal"))
                .expect("client");
            eventually(|| {
                app.task_view(task)
                    .map(|view| view.record.completion())
                    .expect("sample")
                    .is_some_and(|c| c.wanted_complete())
            });
            let after = app.task(task).expect("running");
            assert_eq!(after.execution(), before.execution());
            assert_eq!(after.confirmed_selection(), before.latest_selection());
            assert!(matches!(after.creation(), Creation::Bound(attempt, _) if attempt.get() == 1));
            assert_eq!(
                next.shutdown(Duration::from_secs(10)),
                Ok(ShutdownState::Clean)
            );
        },
    );
}
