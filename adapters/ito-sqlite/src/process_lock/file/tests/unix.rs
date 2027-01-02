//! An explicitly inherited Unix descriptor prevents handoff until the last close.

use super::super::super::tests::finish;
use super::*;
use std::time::Instant;

const TEST: &str = "process_lock::file::tests::unix::an_inherited_descriptor_blocks_handoff_after_the_owner_is_killed";
const ROLE: &str = "ITO_LIFETIME_CHILD";
const RETURNED: &str = "RETURNED";

fn child(role: &str) -> io::Result<Command> {
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["--exact", TEST, "--nocapture"])
        .env(ROLE, role);
    Ok(command)
}

fn hold(path: &Path) -> Result<()> {
    let (store, lock) = ProcessLock::create(path, Fixed)?;
    store.close()?;
    let inherited = lock.with_owner(|owner| Ok(owner.file.descriptor()?.try_clone()?))?;
    // stdin and stdout remain the supervisor's barrier. The child never
    // writes to stderr, which holds the inherited open file description.
    let _ = child("inheritor")?
        .stderr(Stdio::from(inherited))
        .status()?;
    panic!("the supervisor must kill the original owner")
}

fn markers(pipe: std::process::ChildStdout) -> (mpsc::Receiver<String>, thread::JoinHandle<()>) {
    let (send, receive) = mpsc::sync_channel(3);
    let reader = thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let line = line.expect("through EOF");
            if line == READY || line == RETURNED {
                send.try_send(line).expect("one barrier of each kind");
            }
        }
        send.try_send("EOF".to_owned()).expect("inheritor exited");
    });
    (receive, reader)
}

// Keep the duplicate in another process, past the normal close-on-exec
// boundary. The child uses only stdin and stdout as the two barriers.
pub(super) fn while_inherited(file: File, action: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut child = child("inheritor")?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(file))
        .spawn()?;
    let mut gate = child.stdin.take().expect("hold child");
    let pipe = child.stdout.take().expect("barrier pipe");
    let (receive, reader) = markers(pipe);
    let ready = receive.recv_timeout(LIMIT);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(ready.as_deref(), Ok(READY));
        action()
    }));
    let signal = gate.write_all(&[1]);
    drop(gate);
    let returned = receive.recv_timeout(LIMIT);
    if returned.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    reader.join().expect("through EOF");
    signal?;
    assert_eq!(returned.as_deref(), Ok(RETURNED));
    assert_eq!(receive.recv_timeout(LIMIT).as_deref(), Ok("EOF"));
    assert!(status.success());
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn inheritor() -> Result<()> {
    println!("\n{READY}");
    io::stdout().flush()?;
    let mut gate = [0];
    io::stdin().read_exact(&mut gate)?;
    assert_eq!(gate, [1]);
    println!("\n{RETURNED}");
    io::stdout().flush()?;
    Ok(())
}

#[test]
fn an_inherited_descriptor_blocks_handoff_after_the_owner_is_killed() -> Result<()> {
    match env::var(ROLE).as_deref() {
        Ok("owner") => return hold(Path::new(&env::var_os("ITO_LIFETIME_PATH").expect("path"))),
        Ok("inheritor") => return inheritor(),
        Ok(other) => panic!("unexpected role {other}"),
        Err(_) => {}
    }
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("inherited.db");
    let mut owner = child("owner")?
        .env("ITO_LIFETIME_PATH", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut gate = owner.stdin.take().expect("hold inherited stdin");
    let pipe = owner.stdout.take().expect("barrier pipe");
    let (receive, reader) = markers(pipe);
    let ready = receive.recv_timeout(LIMIT);
    let killed = owner.kill();
    let status = owner.wait()?;
    assert_eq!(ready.as_deref(), Ok(READY));
    killed?;
    assert_eq!(status.signal(), Some(9));
    let blocked = matches!(ProcessLock::open(&path, None, Fixed), Err(StoreError::Busy));
    gate.write_all(&[1])?;
    assert_eq!(receive.recv_timeout(LIMIT).as_deref(), Ok(RETURNED));
    assert_eq!(receive.recv_timeout(LIMIT).as_deref(), Ok("EOF"));
    reader.join().expect("observer");
    assert!(blocked, "inherited process lock was released early");
    // The kernel may close stdout before the inherited stderr descriptor.
    let deadline = Instant::now() + LIMIT;
    let (store, lock) = loop {
        match ProcessLock::open(&path, None, Fixed) {
            Err(StoreError::Busy) if Instant::now() < deadline => thread::yield_now(),
            result => break result?,
        }
    };
    finish(&store);
    lock.close()
}
