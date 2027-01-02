//! The child can die after both claims are committed but before either
//! writer starts. Replaying in reverse order must never allocate more files.

use super::*;
use crate::HostTaskId;
use ito_ports::recovery::RecoveryStore;
use std::{env, num::NonZeroU16, process::Command};

const ROOT: &str = "ITO_OUTPUT_ROOTS_KILL";
const TEST: &str =
    "profile::tests::roots::interruption::a_kill_before_dispatch_preserves_each_original_output";

fn child(base: &Path) -> ! {
    let host = ManagedProfile::open(options(base, "output", "second")).expect("open");
    let app = client(&host);
    for (key, name, piece) in [(1, "output", b"a"), (2, "second", b"b")] {
        let row = app
            .add(
                HostTaskId::from_bytes([key; 16]),
                &torrent(),
                paused(base, name),
            )
            .expect("accepted");
        assert_eq!(app.task(row.task).expect("queued").last_attempt(), None);
        fs::write(saved(&app, row, &base.join(name)), piece).expect("distinguish payloads");
    }
    fixture::interruption::hold()
}

#[test]
fn a_kill_before_dispatch_preserves_each_original_output() {
    if let Some(base) = env::var_os(ROOT) {
        child(Path::new(&base));
    }
    let (_sessions, temp, host, _app) = create();
    let base = temp.path();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    fixture::interruption::kill(
        Command::new(env::current_exe().expect("binary"))
            .args(["--exact", TEST, "--nocapture"])
            .env(ROOT, base),
    );
    let reversed = options(base, "second", "output");
    let mut previous = None;
    for after_shutdown in [false, true] {
        let host = if after_shutdown {
            ManagedProfile::open(reversed.clone())
        } else {
            crate::barrier::retry_busy(
                || ManagedProfile::open(reversed.clone()),
                |error| *error == ProfileError::Storage(StoreFailure::Busy),
            )
        }
        .expect("reopen");
        assert_eq!(host.shared.store.previously_clean(), after_shutdown);
        let app = client(&host);
        let claimed = app
            .shared
            .store
            .recovery_page(
                app.scope().history(),
                None,
                NonZeroU16::new(3).expect("limit"),
            )
            .expect("committed before replay");
        assert_eq!(claimed.len(), 2);
        let next = fixture::next_window(&app);
        let rows = [(2, "second", b"b"), (1, "output", b"a")].map(|(key, name, piece)| {
            let row = app
                .add(
                    HostTaskId::from_bytes([key; 16]),
                    &torrent(),
                    paused(base, name),
                )
                .expect("recover receipt");
            let current = app.task(row.task).expect("still queued");
            assert_eq!(current.last_attempt(), None);
            assert_eq!(current.revision(), row.revision);
            let root = base.join(name);
            assert_eq!(fs::read(saved(&app, row, &root)).expect("preserved"), piece);
            assert!(!root.join("x(1)").exists());
            (row, token(&app, row))
        });
        assert_eq!(fixture::window(&app), next);
        assert_eq!(claimed, [rows[1].0.task, rows[0].0.task]);
        assert_ne!(rows[0].1, rows[1].1);
        if let Some(old) = previous.replace(rows) {
            assert_eq!(old, rows);
        }
        assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    }
}
