//! An abrupt exit must not accidentally give the child a chance to
//! process EOF, flush data or unwind its file leases before termination.

use std::process::Child;

/// Final stdout frame on normal return. Windows has no separate signal
/// status, so the reader must reject this frame after a forced exit.
#[cfg(windows)]
pub const NORMAL_EXIT: &str = "ITO_FIXTURE_NORMAL_EXIT";

/// Kill a live child at a pipe barrier and prove the termination status.
/// Keep stdin outside Child because wait closes any pipe it owns first.
pub fn kill_at_barrier(child: &mut Child) {
    assert!(child.try_wait().expect("live child status").is_none());
    let _gate = child.stdin.take().expect("hold the parent gate");
    child.kill().expect("terminate child at barrier");
    let status = child.wait().expect("reap killed child");
    assert!(!status.success(), "child shut down cleanly");
    #[cfg(windows)]
    assert_eq!(status.code(), Some(1), "expected a forced termination");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "expected SIGKILL");
    }
}

/// Windows can release file locks after the process handle signals exit.
/// Retry only contention, and only at explicit crash handoff points.
pub fn retry_busy<T, E>(
    mut acquire: impl FnMut() -> Result<T, E>,
    busy: impl Fn(&E) -> bool,
) -> Result<T, E> {
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};

        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match acquire() {
                Err(error) if busy(&error) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = busy;
        acquire()
    }
}

/// Recapture a registered root after its previous host was killed.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn register_after_kill(
    path: &std::path::Path,
    profile: ito_ports::store::ProfileId,
) -> ito_fs::Root {
    retry_busy(
        || ito_fs::Root::register(path, profile),
        |error| *error == ito_ports::store::StoreFailure::Busy,
    )
    .expect("recapture root after forced exit")
}

/// Best effort on teardown, including after a failed assertion. This path
/// never certifies a crash and must also tolerate an already reaped child.
pub fn reap(child: &mut Child) {
    let _gate = child.stdin.take();
    let _ = child.kill();
    let _ = child.wait();
}
