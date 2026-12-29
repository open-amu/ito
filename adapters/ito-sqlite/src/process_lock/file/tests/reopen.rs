//! Hold a bound execution without a seal in another process. Vary the observed
//! device at that end only, or drop just the descriptor without ending the owner.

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
    println!("\n{READY}");
    io::stdout().flush()?;
    let _ = io::stdin().read_exact(&mut [0]);
    panic!("owner must die at the barrier");
}

fn killed(path: &Path, mode: &str, check: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut owner = Command::new(env::current_exe()?)
        .args(["--exact", HOLDER, "--nocapture"])
        .env(PATH, path)
        .env(mode, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let pipe = owner.stdout.take().expect("barrier");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            if line.expect("owner output") == READY {
                send.send(()).expect("one marker");
            }
        }
    });
    let ready = receive.recv_timeout(LIMIT);
    let result = if ready.is_ok() { check() } else { Ok(()) };
    let _gate = owner.stdin.take().expect("no EOF");
    owner.kill()?;
    assert_eq!(owner.wait()?.signal(), Some(9));
    reader.join().expect("reader");
    ready.expect("writer bound before kill");
    result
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
#[ignore = "the old stamp binds exit proof to a device number"]
fn killed_owner_can_be_recovered_after_the_device_number_changes() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("killed.db");
    killed(&path, "ITO_TEST_REMOUNT_DEVICE", || Ok(()))?;
    recovered(&path)
}

#[test]
#[ignore = "the old stamp certifies a living process after lock loss"]
fn a_live_owner_without_its_descriptor_blocks_open_until_killed() -> Result<()> {
    if !ProcessLock::is_supported() {
        return Ok(());
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("lost.db");
    let sidecar = path.with_extension("db.ito-life");
    let mut observed = None;
    killed(&path, "ITO_TEST_LOSE_DESCRIPTOR", || {
        let free = File::open(&sidecar)?;
        free.try_lock().expect("the descriptor really was closed");
        drop(free);
        let bytes = std::fs::read(&sidecar)?;
        observed = match ProcessLock::open(&path, None, Fixed) {
            Err(StoreError::Busy) => None,
            Err(other) => return Err(other),
            Ok((store, lock)) => Some(proof(&store, &lock)?),
        };
        assert_eq!(std::fs::read(&sidecar)?, bytes);
        Ok(())
    })?;
    assert_eq!(
        observed, None,
        "expected Busy, open returned exit proof status"
    );
    recovered(&path)
}
