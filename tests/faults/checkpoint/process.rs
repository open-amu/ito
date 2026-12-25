//! The test supervisor owns both pipes and all temporary data. A child
//! cannot leave a live torrent, held database lock or blocked reader behind.

#[path = "closing.rs"]
mod closing;

use super::{Format, Source, capture::capture, poll, restart::restart};
use ito_domain::TaskId;
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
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
const SOURCE: &str = "ITO_CHECKPOINT_TEST_SOURCE";
const FORMAT: &str = "ITO_CHECKPOINT_TEST_FORMAT";
const DRAINED: &str = "ITO_CHECKPOINT_TEST_DRAINED";
const ROLE: &str = "ITO_CHECKPOINT_TEST_ROLE";

#[derive(Clone, Copy, Debug)]
pub(super) enum Origin {
    Pause,
    Periodic,
    Sharing,
    SharingShutdown,
    Shutdown,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Cut {
    Bound,
    Paused,
    Selecting,
    Submitted,
    Verified,
}

#[derive(Clone, Copy)]
pub(super) enum Role {
    Capture(Origin),
    Interrupt(Cut),
    Restart,
    Seed,
    Reseed,
    Closing,
    Metadata,
}

impl Role {
    pub(super) fn client(self, host: &ito_contracts::Host) -> ito_contracts::Client {
        if matches!(self, Self::Closing) {
            return closing::client(host);
        }
        host.client(1)
    }

    fn argument(self) -> &'static str {
        match self {
            Self::Capture(Origin::Pause) => "capture",
            Self::Capture(Origin::Periodic) => "periodic",
            Self::Capture(Origin::Shutdown) => "shutdown",
            Self::Capture(Origin::Sharing) => "sharing",
            Self::Capture(Origin::SharingShutdown) => "sharing-shutdown",
            Self::Interrupt(Cut::Bound) => "bound",
            Self::Interrupt(Cut::Paused) => "paused",
            Self::Interrupt(Cut::Selecting) => "selecting",
            Self::Interrupt(Cut::Submitted) => "submitted",
            Self::Interrupt(Cut::Verified) => "verified",
            Self::Restart => "restart",
            Self::Seed => "seed",
            Self::Reseed => "reseed",
            Self::Closing => "closing",
            Self::Metadata => "metadata",
        }
    }
}

pub(super) struct Launch<'a> {
    pub(super) drained: bool,
    pub(super) database: &'a Path,
    pub(super) directory: &'a Path,
    pub(super) task: TaskId,
    pub(super) source: Source,
    pub(super) magnet: &'a str,
    pub(super) format: Format,
}

pub(super) fn worker() -> bool {
    let Some(database) = env::var_os(DATABASE) else {
        return false;
    };
    let directory = PathBuf::from(env::var_os(ROOT).expect("root"));
    let launch = Launch {
        drained: env::var(DRAINED)
            .expect("original fence")
            .parse()
            .expect("drained"),
        database: Path::new(&database),
        directory: &directory,
        task: TaskId::new(env::var(TASK).expect("task").parse().expect("number")).expect("nonzero"),
        source: Source::parse(&env::var(SOURCE).expect("source")),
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
        Ok("sharing") => capture(launch, Origin::Sharing),
        Ok("sharing-shutdown") => capture(launch, Origin::SharingShutdown),
        Ok("bound") => restart(launch, Some(Cut::Bound)),
        Ok("paused") => restart(launch, Some(Cut::Paused)),
        Ok("selecting") => restart(launch, Some(Cut::Selecting)),
        Ok("submitted") => restart(launch, Some(Cut::Submitted)),
        Ok("verified") => restart(launch, Some(Cut::Verified)),
        Ok("restart") => restart(launch, None),
        Ok("seed") => super::seeding::capture(&launch),
        Ok("reseed") => super::seeding::restart(&launch),
        Ok("closing") => closing::capture(&launch),
        Ok("metadata") => super::metadata::hold(&launch),
        _ => panic!("unknown host role"),
    }
    #[cfg(windows)]
    {
        println!("\n{}", ito_contracts::crash::NORMAL_EXIT);
        io::stdout().flush().expect("normal worker exit");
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
        self.spawn_with(role, |_| {})
    }

    fn spawn_with(&self, role: Role, configure: impl FnOnce(&mut Command)) -> Worker {
        let mut cmd = Command::new(env::current_exe().expect("peer test executable"));
        configure(&mut cmd);
        let mut child = cmd
            .current_dir(self.directory)
            .args(["--exact", TEST, "--nocapture"])
            .env(DATABASE, self.database)
            .env(DRAINED, self.drained.to_string())
            .env(ROOT, self.directory)
            .env(TASK, self.task.get().to_string())
            .env(SOURCE, self.source.argument())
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
            // Child processes share stderr. Route timing through each private
            // pipe so concurrent hosts cannot interleave parts of a number.
            let mut reported = false;
            for line in BufReader::new(pipe).lines() {
                let line = line.expect("host output");
                #[cfg(windows)]
                if line == ito_contracts::crash::NORMAL_EXIT {
                    send.try_send(line).expect("final worker frame");
                    continue;
                }
                if let Some(stage) = line.strip_prefix("CHECKPOINT ") {
                    send.try_send(stage.to_owned())
                        .expect("one outstanding barrier per host");
                } else if let Some(sample) = line.strip_prefix("RECHECK ") {
                    assert!(!reported, "duplicate recheck sample");
                    reported = true;
                    eprintln!("{sample}");
                }
            }
            assert_eq!(reported, matches!(role, Role::Restart));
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

    pub(super) fn kill(
        mut self,
        path: &Path,
        profile: ito_ports::store::ProfileId,
        group: &ito_ports::files::Manifest,
    ) {
        ito_contracts::crash::kill_at_barrier(&mut self.child);
        self.join();
        #[cfg(windows)]
        {
            assert_eq!(
                self.messages.try_recv(),
                Err(mpsc::TryRecvError::Disconnected),
                "killed worker returned from its barrier"
            );
            let root = ito_contracts::crash::register_after_kill(path, profile);
            ito_contracts::crash::drain_after_kill(&root, group);
            root.close();
        }
        #[cfg(unix)]
        let _ = (path, profile, group);
    }

    pub(super) fn proceed(&mut self) {
        self.child
            .stdin
            .as_mut()
            .expect("release pipe")
            .write_all(b"R")
            .expect("allow resume");
    }

    pub(super) fn finish(mut self) {
        self.proceed();
        let status = poll("restarted host exit", || {
            self.child.try_wait().expect("restart status")
        });
        assert!(status.success(), "restart exited with {status}");
        self.join();
        #[cfg(windows)]
        assert_eq!(
            self.messages.try_recv().expect("normal exit frame"),
            ito_contracts::crash::NORMAL_EXIT
        );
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
        ito_contracts::crash::reap(&mut self.child);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
