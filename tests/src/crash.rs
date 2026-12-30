//! An abrupt exit must not accidentally give the child a chance to
//! process EOF, flush data or unwind its file leases before termination.

use std::process::Child;

/// Final stdout frame on normal return. Windows has no separate signal
/// status, so the reader must reject this frame after a forced exit.
#[cfg(windows)]
pub const NORMAL_EXIT: &str = "ITO_FIXTURE_NORMAL_EXIT";

/// Keep a native fixture at its final barrier. Signal even an unexpected
/// EOF on Windows before unwinding could release the writer's locks.
#[cfg(feature = "native")]
pub fn hold_until_killed() -> ! {
    use std::io::{self, Read};

    let resumed = io::stdin().read_exact(&mut [0]);
    #[cfg(windows)]
    {
        use std::io::Write;

        println!("\n{NORMAL_EXIT}");
        io::stdout()
            .flush()
            .expect("unexpected return from barrier");
    }
    resumed.expect("hold writer");
    panic!("the supervisor must kill the blocked writer")
}

/// Whether a managed writer in the default temporary directory can leave
/// process exit evidence. Probe the directory independently so that a
/// missing stamp cannot make the positive handoff cases vacuously pass.
pub fn temp_exit_proof() -> bool {
    if !ito_sqlite::ProcessLock::is_supported() {
        return false;
    }
    #[cfg(windows)]
    let parent = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(std::env::temp_dir())
            .expect("test volume")
    };
    #[cfg(not(windows))]
    let parent = std::fs::File::open(std::env::temp_dir()).expect("test volume");
    match ito_volume_sys::volume_id(&parent) {
        Ok(_) => true,
        #[cfg(not(windows))]
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => false,
        Err(error) => panic!("volume identity lookup failed: {error}"),
    }
}

/// Drain the pipe after the barrier so a normal return cannot pass as a kill.
#[cfg(all(windows, feature = "native"))]
pub fn reject_normal_exit(lines: impl Iterator<Item = std::io::Result<String>>) {
    for line in lines {
        assert_ne!(
            line.expect("read exit frame"),
            NORMAL_EXIT,
            "writer resumed"
        );
    }
}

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

/// Verify exclusive access to a killed native writer's entire file group.
#[cfg(feature = "native")]
pub fn drain_after_kill(root: &ito_fs::Root, group: &ito_ports::files::Manifest) {
    use ito_ports::{files::FileRoot, store::StoreFailure};

    retry_busy(|| root.drain(group), |error| *error == StoreFailure::Busy)
        .expect("group unlocked after forced exit")
        .close();
}

/// Best effort on teardown, including after a failed assertion. This path
/// never certifies a crash and must also tolerate an already reaped child.
pub fn reap(child: &mut Child) {
    let _gate = child.stdin.take();
    let _ = child.kill();
    let _ = child.wait();
}
