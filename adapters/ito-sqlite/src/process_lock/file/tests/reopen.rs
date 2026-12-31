//! Hold a bound execution without a seal in another process. Vary the observed
//! device at that end only, or drop just the descriptor without ending the owner.

mod coverage;
#[cfg(unix)]
mod handoff;
mod interruptions;
#[cfg(target_os = "linux")]
mod remount;
mod review;
#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;

use super::*;
use ito_domain::{InstanceEpoch, InstanceId, Session};
use ito_ports::recovery::RecoverySurvey;

const PATH: &str = "ITO_EXIT_TEST_DATABASE";
const HOLDER: &str = "process_lock::file::tests::reopen::hold_until_killed";

#[test]
fn hold_until_killed() -> Result<()> {
    let Some(path) = env::var_os(PATH) else {
        return Ok(());
    };
    if let Some(point) = env::var_os("ITO_EXIT_CUT") {
        if point == "before-review" || point == "after-review" {
            return review::confirm(Path::new(&path));
        }
        let (store, lock) = ProcessLock::open(Path::new(&path), None, Fixed)?;
        if point == "before-release" {
            store.close()?;
            lock.cancel_startup()?;
        }
        panic!("missed requested cut");
    }
    let (store, lock) = ProcessLock::create(Path::new(&path), Fixed)?;
    lock.register(Session {
        instance: InstanceId::new(7).expect("driver"),
        epoch: InstanceEpoch::new(8).expect("epoch"),
    })?;
    let (_, binding, _) = crate::commit::bound_task(&store);
    assert!(
        lock.after_execution_exit(store.history(), binding.attempt.execution)
            .is_none()
    );
    store.close()?;
    if env::var_os("ITO_TEST_LOSE_DESCRIPTOR").is_some() {
        // No clean handoff, and no ProcessLock::drop retaining the descriptor.
        drop(lock.held.lock().expect("owner").take().expect("held"));
    }
    barrier()
}

fn killed(path: &Path, mode: &str, check: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut command = Command::new(env::current_exe()?);
    if let Some(point) = mode.strip_prefix("cut-") {
        command.env("ITO_EXIT_CUT", point);
    } else if !mode.is_empty() {
        command.env(mode, "1");
    }
    let mut owner = command
        .args(["--exact", HOLDER, "--nocapture"])
        .env(PATH, path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let pipe = owner.stdout.take().expect("barrier");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("owner output through EOF");
            assert_ne!(line, "OWNER RETURNED");
            if line == READY {
                send.send(()).expect("one marker");
            }
        }
    });
    let ready = receive.recv_timeout(LIMIT);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if ready.is_ok() { check() } else { Ok(()) }
    }));
    let _gate = owner.stdin.take().expect("no EOF");
    assert!(owner.try_wait()?.is_none());
    owner.kill()?;
    #[cfg(windows)]
    assert_eq!(owner.wait()?.code(), Some(1));
    #[cfg(unix)]
    assert_eq!(owner.wait()?.signal(), Some(9));
    reader.join().expect("reader");
    ready.expect("writer bound before kill");
    #[cfg(windows)]
    {
        // A signalled process handle can precede asynchronous lock release.
        let deadline = std::time::Instant::now() + LIMIT;
        let file = File::open(path.with_extension("db.ito-life"))?;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    thread::yield_now()
                }
                Err(error) => panic!("lock after verified kill: {error}"),
            }
        }
    }
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn proof(store: &SqliteStore, lock: &ProcessLock) -> Result<bool> {
    let execution = store.read(|db| {
        let mut query = db.prepare("SELECT execution_id,task_id,generation,instance_id,instance_epoch FROM executions WHERE active=1")?;
        let mut rows = query.query([])?;
        crate::projection::execution(rows.next()?.expect("unsettled execution"))
    })?;
    Ok(lock
        .after_execution_exit(store.history(), execution)
        .is_some())
}

fn recovered(path: &Path) -> Result<()> {
    let (store, lock) = ProcessLock::open(path, None, Fixed)?;
    assert!(
        proof(&store, &lock)?,
        "the killed writer is still blocked without exit proof"
    );
    store.close()?;
    lock.cancel_startup()
}

#[test]
fn a_killed_owner_without_a_seal_can_be_recovered_twice() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("killed.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    recovered(&path)?;
    recovered(&path)
}

#[test]
fn a_live_owner_without_its_descriptor_blocks_open_until_killed() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("lost.db");
    let sidecar = path.with_extension("db.ito-life");
    killed(&path, "ITO_TEST_LOSE_DESCRIPTOR", || {
        let free = File::open(&sidecar)?;
        free.try_lock().expect("the descriptor really was closed");
        drop(free);
        let bytes = std::fs::read(&sidecar)?;
        let backup = dir.path().join("absent.bak");
        let blocked = |result: Result<()>| -> Result<()> {
            assert!(
                matches!(result, Err(StoreError::Busy)),
                "expected Busy, got {result:?}"
            );
            assert_eq!(std::fs::read(&sidecar)?, bytes);
            Ok(())
        };
        blocked(ProcessLock::open(&path, None, Fixed).map(|_| ()))?;
        blocked(SqliteStore::open(&path, None, Fixed).map(|_| ()))?;
        blocked(ProcessLock::restore(&path, &backup, None, Fixed).map(|_| ()))?;
        blocked(SqliteStore::restore(&path, &backup, None, Fixed).map(|_| ()))
    })?;
    recovered(&path)?;
    recovered(&path)
}
