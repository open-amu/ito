//! Sibling process with synchronous pipe barriers. Deadlines only detect hangs.

use std::{
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

/// Owns one child and its pipes. The single reader forwards complete lines
/// to an unbounded channel, with one request outstanding at a time. Killing
/// and reaping the child on crash or drop closes stdout and ends the reader.
pub(super) struct Peer {
    process: Child,
    incoming: Receiver<Option<String>>,
}

impl Peer {
    pub(super) fn start(role: &str, path: &Path) -> Self {
        Self::launch(Path::new(env!("CARGO_BIN_EXE_restart_fixture")), role, path)
    }

    pub(super) fn launch(program: &Path, role: &str, path: &Path) -> Self {
        let mut process = Command::new(program)
            .arg(role)
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("launch isolated process");
        let output = process.stdout.take().expect("response pipe");
        Self {
            process,
            incoming: responses(output),
        }
    }

    pub(super) fn request(&mut self, line: &str) -> String {
        self.exchange(Some(line))
    }

    /// Send a command or close the parent pipe. EOF must produce a final
    /// acknowledgement and relinquish process ownership before reopening.
    pub(super) fn exchange(&mut self, line: Option<&str>) -> String {
        if let Some(command) = line {
            let input = self.process.stdin.as_mut().expect("command pipe");
            writeln!(input, "{command}").expect("write command");
        } else {
            drop(self.process.stdin.take());
        }
        let answer = self
            .incoming
            .recv_timeout(Duration::from_secs(15))
            .unwrap_or_else(|error| panic!("no reply to {line:?}: {error}"))
            .expect("read response");
        if line.is_none() {
            assert!(self.process.wait().expect("parent EOF shutdown").success());
            #[cfg(windows)]
            assert_eq!(
                self.incoming
                    .recv_timeout(Duration::from_secs(15))
                    .expect("normal exit frame")
                    .expect("read exit frame"),
                ito_contracts::crash::NORMAL_EXIT
            );
        }
        answer
    }

    pub(super) fn crash(mut self) {
        ito_contracts::crash::kill_at_barrier(&mut self.process);
        #[cfg(windows)]
        assert!(
            ended(&self.incoming),
            "crash must end the pipe without a normal exit frame"
        );
    }
}

fn responses(output: impl io::Read + Send + 'static) -> Receiver<Option<String>> {
    let (sender, incoming) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { return };
            if sender.send(Some(line)).is_err() {
                return;
            }
        }
        // A read failure or a panicking thread can disconnect the channel.
        // Only the reader that reached EOF may certify the end of the pipe.
        let _ = sender.send(None);
    });
    incoming
}

#[cfg(windows)]
fn ended(incoming: &Receiver<Option<String>>) -> bool {
    matches!(incoming.recv_timeout(Duration::from_secs(15)), Ok(None))
}

impl Drop for Peer {
    fn drop(&mut self) {
        ito_contracts::crash::reap(&mut self.process);
    }
}

#[cfg(windows)]
#[test]
fn a_broken_response_cannot_certify_a_crash() {
    assert!(ended(&responses(&b""[..])));
    assert!(!ended(&responses(&b"\xff\n"[..])));
    assert!(!ended(&responses(&b"ITO_FIXTURE_NORMAL_EXIT\n"[..])));
}
