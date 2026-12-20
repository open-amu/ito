//! Sibling process with synchronous pipe barriers. Deadlines only detect hangs.

use std::{
    io::{BufRead, BufReader, Write},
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
    incoming: Receiver<String>,
}

impl Peer {
    pub(super) fn start(role: &str, path: &Path) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_restart_fixture"))
            .arg(role)
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("launch isolated process");
        let output = process.stdout.take().expect("response pipe");
        let (sender, incoming) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if sender.send(line.expect("read response")).is_err() {
                    break;
                }
            }
        });
        Self { process, incoming }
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
            .unwrap_or_else(|error| panic!("no reply to {line:?}: {error}"));
        if line.is_none() {
            assert!(self.process.wait().expect("parent EOF shutdown").success());
        }
        answer
    }

    pub(super) fn crash(mut self) {
        assert!(self.process.try_wait().expect("running engine").is_none());
        self.process.kill().expect("force process termination");
        let status = self.process.wait().expect("reap killed process");
        assert!(!status.success(), "engine shut down cleanly");
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(9), "engine must be killed");
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
