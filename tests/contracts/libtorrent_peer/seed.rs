//! The peer lives in a separate process and directory. It may disclose only
//! a loopback port and exact topics, never paths or metainfo to the client.

use super::{layout::Format, poll};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, sync_channel},
    thread::{self, JoinHandle},
    time::Duration,
};
use tempfile::TempDir;

/// The gated seed advertises only this interior piece until the test asks
/// for the remainder. Slow CI machines cannot race a completed torrent.
pub(super) const FIRST_AVAILABLE: u32 = 4;

pub(super) enum Availability {
    Full,
    Gated,
    SecureA,
    SecureB,
    SecureFull,
}

pub(super) struct Seed {
    child: Child,
    replies: Receiver<String>,
    reader: Option<JoinHandle<()>>,
    _data: TempDir,
}

impl Seed {
    pub(super) fn launch(format: Format, availability: Availability) -> (Self, u16, String) {
        let path = std::env::var_os("ITO_LT_SEED").expect("run via tools/check.sh native");
        let data = tempfile::tempdir().expect("seed directory");
        let mut child = Command::new(path)
            .current_dir(data.path())
            .arg(data.path())
            .arg(format.argument())
            .arg(match availability {
                Availability::Full => "magnet",
                Availability::Gated => "gated",
                Availability::SecureA => "secure-a",
                Availability::SecureB => "secure-b",
                Availability::SecureFull => "secure-full",
            })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn probe_seed");
        let stdout = child.stdout.take().expect("seed pipe");
        let (tx, replies) = sync_channel(3);
        let reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let seed = Self {
            child,
            replies,
            reader: Some(reader),
            _data: data,
        };
        let port = seed.reply().parse().expect("TCP port");
        let magnet = seed.reply();
        format.check_topics(&magnet);
        (seed, port, magnet)
    }

    fn reply(&self) -> String {
        self.replies
            .recv_timeout(Duration::from_secs(45))
            .expect("seed readiness")
    }

    pub(super) fn uploaded(&mut self) -> u64 {
        self.child
            .stdin
            .as_mut()
            .expect("seed control")
            .write_all(b"uploaded\n")
            .expect("query payload upload");
        self.reply().parse().expect("payload counter")
    }

    pub(super) fn publish_remaining(&mut self) {
        self.child
            .stdin
            .as_mut()
            .expect("seed control")
            .write_all(b"complete\n")
            .expect("let the seed recheck all pieces");
        assert_eq!(self.reply(), "complete");
    }

    pub(super) fn close(mut self) {
        drop(self.child.stdin.take());
        let status = poll("seed exit", || self.child.try_wait().expect("seed status"));
        assert!(status.success(), "seed exited with {status}");
    }
}

impl Drop for Seed {
    fn drop(&mut self) {
        // An assertion failure or timeout must not leave a listener behind.
        ito_contracts::crash::reap(&mut self.child);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
