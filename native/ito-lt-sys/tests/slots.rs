//! Exercise the process-wide slot limit in a separate test binary so no
//! concurrent session test can perturb the exact capacity boundary.

#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, NativeSession};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const CHILD: &str = "ITO_LT_SLOT_OWNER";
const TEST: &str = "a_killed_full_owner_leaves_all_slots_available_for_shutdown_and_drop";

fn interrupt() {
    let mut child = Command::new(env::current_exe().expect("test binary"))
        .args(["--exact", TEST, "--nocapture"])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent owner");
    // wait closes any stdin it still owns. Hold the pipe until the process
    // exits so EOF can never run normal cleanup on the success path.
    let _gate = child.stdin.take().expect("parent gate");
    let output = child.stdout.take().expect("owner ready");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if line == "SATURATED" {
                let _ = send.send(());
                break;
            }
        }
    });
    let held = receive.recv_timeout(Duration::from_secs(60));
    let killed = child.kill();
    let status = child.wait().expect("reap owner");
    reader.join().expect("observer");
    held.expect("all eight sessions held");
    killed.expect("terminate a live owner");
    assert!(!status.success());
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9));
    }
}

#[test]
fn a_killed_full_owner_leaves_all_slots_available_for_shutdown_and_drop() {
    let owner = env::var_os(CHILD).is_some();
    if !owner {
        interrupt();
    }
    let mut sessions: Vec<_> = (0..8)
        .map(|_| NativeSession::open(64).expect("available slot"))
        .collect();
    assert!(matches!(NativeSession::open(64), Err(NativeError::Busy)));
    if owner {
        println!("\nSATURATED");
        io::stdout().flush().expect("publish full capacity");
        io::stdin().read_exact(&mut [0]).expect("hold all sessions");
        panic!("owner must be killed while slots are in use");
    }

    let mut closed = sessions.pop().expect("eighth session");
    closed.close().expect("explicit shutdown");
    let mut reused = NativeSession::open(64).expect("reclaimed slot");
    assert_eq!(closed.close(), Err(NativeError::Stale));
    drop(closed);
    reused.post_stats().expect("replacement is live");
    assert!(matches!(NativeSession::open(64), Err(NativeError::Busy)));

    drop(reused);
    let mut last = NativeSession::open(64).expect("drop reclaimed slot");
    assert!(matches!(NativeSession::open(64), Err(NativeError::Busy)));
    assert!(last.poll(1).expect("fresh generation").alerts().is_empty());
    last.close().expect("last shutdown");
    for mut session in sessions {
        session.close().expect("other slots unaffected");
    }
}
