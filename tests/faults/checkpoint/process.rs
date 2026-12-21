//! The test supervisor owns both pipes and all temporary data. A child
//! cannot leave a live torrent, held database lock or blocked reader behind.

use super::{Format, capture::capture, poll, restart::restart};
use ito_domain::TaskId;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const TEST: &str = "checkpoint::interrupted_transfers_rehash_saved_pieces_before_resuming";
const DATABASE: &str = "ITO_CHECKPOINT_TEST_DATABASE";
const ROOT: &str = "ITO_CHECKPOINT_TEST_ROOT";
const TASK: &str = "ITO_CHECKPOINT_TEST_TASK";
const MAGNET: &str = "ITO_CHECKPOINT_TEST_MAGNET";
const PORT: &str = "ITO_CHECKPOINT_TEST_PORT";
const FORMAT: &str = "ITO_CHECKPOINT_TEST_FORMAT";
const ROLE: &str = "ITO_CHECKPOINT_TEST_ROLE";

#[derive(Clone, Copy, Debug)]
pub(super) enum Origin {
    Pause,
    Periodic,
    Shutdown,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Cut {
    Submitted,
    Verified,
}

#[derive(Clone, Copy)]
pub(super) enum Role {
    Capture(Origin),
    Interrupt(Cut),
    Restart,
}

impl Role {
    fn argument(self) -> &'static str {
        match self {
            Self::Capture(Origin::Pause) => "capture",
            Self::Capture(Origin::Periodic) => "periodic",
            Self::Capture(Origin::Shutdown) => "shutdown",
            Self::Interrupt(Cut::Submitted) => "submitted",
            Self::Interrupt(Cut::Verified) => "verified",
            Self::Restart => "restart",
        }
    }
}

pub(super) struct Launch<'a> {
    pub(super) database: &'a Path,
    pub(super) directory: &'a Path,
    pub(super) task: TaskId,
    pub(super) port: u16,
    pub(super) magnet: &'a str,
    pub(super) format: Format,
}

pub(super) fn worker() -> bool {
    let Some(database) = env::var_os(DATABASE) else {
        return false;
    };
    let directory = PathBuf::from(env::var_os(ROOT).expect("root"));
    let launch = Launch {
        database: Path::new(&database),
        directory: &directory,
        task: TaskId::new(env::var(TASK).expect("task").parse().expect("number")).expect("nonzero"),
        port: env::var(PORT).expect("port").parse().expect("TCP port"),
        magnet: &env::var(MAGNET).expect("source"),
        format: match env::var(FORMAT).as_deref() {
            Ok("v1") => Format::V1,
            Ok("v2") => Format::V2,
            Ok("hybrid") => Format::Hybrid,
            _ => panic!("unknown format"),
        },
    };
    match env::var(ROLE).as_deref() {
        Ok("capture") => capture(launch, Origin::Pause),
        Ok("periodic") => capture(launch, Origin::Periodic),
        Ok("shutdown") => capture(launch, Origin::Shutdown),
        Ok("submitted") => restart(launch, Some(Cut::Submitted)),
        Ok("verified") => restart(launch, Some(Cut::Verified)),
        Ok("restart") => restart(launch, None),
        _ => panic!("unknown host role"),
    }
    true
}

pub(super) fn barrier(message: &str) {
    println!("\nCHECKPOINT {message}");
    io::stdout().flush().expect("publish result");
    let mut reply = [0u8];
    io::stdin()
        .read_exact(&mut reply)
        .expect("parent permission");
    assert_eq!(reply, *b"R");
}

pub(super) struct Worker {
    child: Child,
    messages: mpsc::Receiver<String>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Launch<'_> {
    pub(super) fn spawn(&self, role: Role) -> Worker {
        let mut child = Command::new(env::current_exe().expect("peer test executable"))
            .args(["--exact", TEST, "--nocapture"])
            .env(DATABASE, self.database)
            .env(ROOT, self.directory)
            .env(TASK, self.task.get().to_string())
            .env(PORT, self.port.to_string())
            .env(MAGNET, self.magnet)
            .env(FORMAT, self.format.argument())
            .env(ROLE, role.argument())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn isolated host");
        let pipe = child.stdout.take().expect("host output");
        let (send, messages) = mpsc::sync_channel(1);
        let reader = thread::spawn(move || {
            for line in BufReader::new(pipe).lines() {
                if let Some(stage) = line.expect("host output").strip_prefix("CHECKPOINT ") {
                    send.try_send(stage.to_owned())
                        .expect("one barrier per host");
                }
            }
        });
        Worker {
            child,
            messages,
            reader: Some(reader),
        }
    }
}

impl Worker {
    pub(super) fn expect(&self, stage: &str) {
        let message = self
            .messages
            .recv_timeout(Duration::from_secs(120))
            .expect("host barrier");
        assert_eq!(message, stage);
    }

    pub(super) fn kill(mut self) {
        assert!(self.child.try_wait().expect("capture status").is_none());
        // Child::wait closes the stdin it owns before waiting. Keep the
        // gate open until SIGKILL has taken effect so the worker cannot
        // observe EOF, unwind and release a lock before the crash.
        let _gate = self.child.stdin.take().expect("hold the parent gate");
        self.child.kill().expect("kill host at barrier");
        assert_eq!(self.child.wait().expect("reap host").signal(), Some(9));
        self.join();
    }

    pub(super) fn finish(mut self) {
        self.child
            .stdin
            .take()
            .expect("release pipe")
            .write_all(b"R")
            .expect("allow resume");
        let status = poll("restarted host exit", || {
            self.child.try_wait().expect("restart status")
        });
        assert!(status.success(), "restart exited with {status}");
        self.join();
    }

    fn join(&mut self) {
        self.reader
            .take()
            .expect("reader")
            .join()
            .expect("result reader");
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _gate = self.child.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
