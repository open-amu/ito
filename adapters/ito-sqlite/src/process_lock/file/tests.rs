//! Pass the same open file description through exec. The inheritor keeps
//! an otherwise idle descriptor until the supervisor explicitly lets it go.

mod reopen;

use super::super::tests::{Fixed, finish};
use super::*;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::ExitStatusExt,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const TEST: &str =
    "process_lock::file::tests::an_inherited_descriptor_blocks_handoff_after_the_owner_is_killed";
const ROLE: &str = "ITO_LIFETIME_CHILD";
const READY: &str = "INHERITED";
const RETURNED: &str = "RETURNED";
const LIMIT: Duration = Duration::from_secs(30);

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

pub(crate) fn cut(point: &str) {
    if env::var("ITO_EXIT_CUT").as_deref() == Ok(point) {
        println!("\n{READY}");
        io::stdout().flush().expect("barrier");
        let _ = io::stdin().read_exact(&mut [0]);
        panic!("expected SIGKILL");
    }
}

// SIGKILL alone cannot detect a missing sync. At the selected write,
// let the real sync syscall fail on a pipe after the bytes have landed.
thread_local! {
    static FAIL_SYNC: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

pub(super) fn sync_target(file: &File, point: &str) -> io::Result<File> {
    if FAIL_SYNC.get() == Some(point) {
        FAIL_SYNC.set(None);
        let (read, _) = io::pipe()?;
        return Ok(std::os::fd::OwnedFd::from(read).into());
    }
    file.try_clone()
}
