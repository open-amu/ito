//! The receiver has no tracker or second peer. Its fresh picker can only
//! learn bytes by asking the managed listener at its advertised local port.

use super::{Trial, poll};
use crate::layout;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    time::Instant,
};

#[derive(Clone, Copy)]
pub(super) enum Request {
    Plaintext,
    Blocked,
    Boundary,
    Refused,
    Corrupt,
    CorruptNeighbor,
    Interior,
    Complete,
}

pub(super) struct Receiver {
    child: Child,
    directory: tempfile::TempDir,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        ito_contracts::crash::reap(&mut self.child);
    }
}

impl Receiver {
    pub(super) fn concurrent(port: u16) -> Self {
        Self::launch(port, "receive")
    }

    fn launch(port: u16, purpose: &str) -> Self {
        let directory = tempfile::tempdir().expect("receiver workspace");
        assert_ne!(port, 0);
        let child = Command::new(std::env::var_os("ITO_LT_SEED").expect("run with native fixture"))
            .arg(directory.path())
            .arg("v1")
            .arg(purpose)
            .arg(port.to_string())
            .current_dir(directory.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn receiver");
        Self { child, directory }
    }

    fn evidence(&mut self) -> String {
        let mut output = BufReader::new(self.child.stdout.take().expect("receiver reply"));
        let mut result = String::new();
        output.read_line(&mut result).expect("receiver evidence");
        result
    }

    pub(super) fn finish(mut self, expected: u64) {
        let status = poll("second receiver completion", || {
            self.child.try_wait().expect("receiver status")
        });
        assert!(status.success(), "receiver exited with {status}");
        assert_eq!(
            self.evidence()
                .trim()
                .parse::<u64>()
                .expect("verified payload"),
            expected
        );
        layout::check_receiver(self.directory.path());
    }
}

pub(super) fn request<D>(trial: &Trial<D>, kind: Request, expected: u64) {
    let start = Instant::now();
    let snapshot = || {
        trial
            .driver
            .swarm(trial.binding)
            .expect("read upload counters")
    };
    let before = poll("previous receiver retired", || {
        let now = snapshot();
        (now.incoming_peers == 0).then_some(now)
    });
    let purpose = match kind {
        Request::Plaintext => "clear",
        Request::Blocked | Request::Refused | Request::Corrupt => "blocked",
        Request::CorruptNeighbor => "blocked-next",
        Request::Boundary => "boundary",
        Request::Interior => "piece",
        Request::Complete => "observed",
    };
    let mut worker = Receiver::launch(before.listen_port, purpose);
    let mut incoming = false;
    let exit = poll("receiver exit", || {
        trial.driver.pump(trial.binding).expect("disk work");
        let now = snapshot();
        let denial = match kind {
            Request::Corrupt | Request::CorruptNeighbor => now.upload_fault,
            Request::Refused => before.upload_enabled && !now.upload_enabled,
            Request::Blocked | Request::Boundary => now.upload_rejected > before.upload_rejected,
            Request::Plaintext | Request::Interior | Request::Complete => false,
        };
        if denial && let Some(mut gate) = worker.child.stdin.take() {
            gate.write_all(b"denied\n")
                .expect("signal rejected request");
        }
        if matches!(kind, Request::Complete)
            && now.incoming_peers > 0
            && let Some(mut gate) = worker.child.stdin.take()
        {
            assert_eq!(now.uploaded_bytes, before.uploaded_bytes);
            gate.write_all(b"observed\n").expect("release picker");
            incoming = true;
        }
        worker.child.try_wait().expect("child status")
    });
    assert!(exit.success(), "receiver exited with {exit}");
    let result = worker.evidence();
    match kind {
        Request::Plaintext => assert_eq!(result.trim(), "rejected"),
        Request::Blocked | Request::Boundary => {
            assert_eq!(result.trim(), "0");
            assert!(snapshot().upload_rejected > before.upload_rejected);
        }
        Request::Refused | Request::Corrupt | Request::CorruptNeighbor => {
            assert_eq!(result.trim(), "0");
            assert!(!snapshot().upload_enabled);
        }
        Request::Interior | Request::Complete => {
            assert_eq!(
                result.trim().parse::<u64>().expect("verified payload"),
                expected
            );
            if matches!(kind, Request::Interior) {
                layout::check_interior_piece(worker.directory.path());
            } else {
                assert!(incoming);
                layout::check_receiver(worker.directory.path());
                // Even with an initial one-second quota, the full payload
                // cannot arrive in less than the remaining rate interval.
                let limit = u64::from(before.upload_limit.expect("finite upload"));
                assert!(expected <= limit * (start.elapsed().as_secs() + 2));
            }
        }
    }
    let after = poll("upload counters", || {
        let now = snapshot();
        assert!(now.uploaded_bytes <= before.uploaded_bytes + expected);
        (now.upload_pending == 0 && now.uploaded_bytes == before.uploaded_bytes + expected)
            .then_some(now)
    });
    let damaged = matches!(kind, Request::Corrupt | Request::CorruptNeighbor);
    assert_eq!(after.upload_fault, damaged);
    assert_eq!(
        after.upload_enabled,
        before.upload_enabled && !damaged && !matches!(kind, Request::Refused)
    );
}
