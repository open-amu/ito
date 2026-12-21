//! An abrupt exit must not accidentally give the child a chance to
//! process EOF, flush data or unwind its file leases before termination.

use std::process::Child;

/// Kill a live child at a pipe barrier and prove the termination signal.
/// Keep stdin outside Child because wait closes any pipe it owns first.
pub fn kill_at_barrier(child: &mut Child) {
    assert!(child.try_wait().expect("live child status").is_none());
    let _gate = child.stdin.take().expect("hold the parent gate");
    child.kill().expect("terminate child at barrier");
    let status = child.wait().expect("reap killed child");
    assert!(!status.success(), "child shut down cleanly");
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "expected SIGKILL");
    }
}

/// Best effort on teardown, including after a failed assertion. This path
/// never certifies a crash and must also tolerate an already reaped child.
pub fn reap(child: &mut Child) {
    let _gate = child.stdin.take();
    let _ = child.kill();
    let _ = child.wait();
}
