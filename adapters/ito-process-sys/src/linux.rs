//! Only the kernel can distinguish a hidden PID from an absent one.
//! A zombie group leader can still have other threads using the files.

use super::{ProcessIdentity, boot_uuid};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{PROC_SUPER_MAGIC, fstatfs},
    io::Errno,
    process::{Pid, PidfdFlags, pidfd_open},
};
use std::{
    fs::{self, File},
    io::{self, ErrorKind::InvalidData, Read},
    os::unix::fs::MetadataExt,
    process,
};

pub(super) fn current() -> Option<ProcessIdentity> {
    let pid = process::id();
    let boot = read_proc("/proc/sys/kernel/random/boot_id").ok()?;
    let status = read_proc("/proc/self/status").ok()?;
    if !local_pids(&status, pid) {
        return None;
    }
    Some(ProcessIdentity {
        boot: boot_uuid(boot.strip_suffix(b"\n")?)?,
        pid,
        start: start(pid).ok()?,
        pid_namespace: namespace("/proc/self/ns/pid")?,
        time_namespace: namespace("/proc/self/ns/time")?,
    })
}

fn namespace(path: &str) -> Option<u64> {
    let inode = fs::metadata(path).ok()?.ino();
    (inode != 0).then_some(inode)
}

fn read_proc(path: &str) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    // A container may substitute its own boot ID. Never infer a reboot
    // from a regular file mounted over the kernel's UUID.
    if fstatfs(&file)?.f_type != PROC_SUPER_MAGIC {
        return Err(InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(65_536).read_to_end(&mut bytes)?;
    Ok(bytes)
}

// A procfs mount inherited from an ancestor can name a different process
// under the local PID, even if our own two numbers happen to coincide.
fn local_pids(status: &[u8], pid: u32) -> bool {
    let Some(numbers) = status
        .split(|&b| b == b'\n')
        .find_map(|line| line.strip_prefix(b"NStgid:"))
    else {
        return false;
    };
    numbers.trim_ascii() == pid.to_string().as_bytes()
}

// Hold this process descriptor across the stat read and zero-time poll.
// It is closed on every return and never passed back to a caller.
pub(super) fn lookup(pid: u32) -> io::Result<Option<u64>> {
    let number = Pid::from_raw(pid as i32).ok_or(InvalidData)?;
    let fd = match pidfd_open(number, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(Errno::SRCH) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // An ENOENT from stat may just be hidepid. Only process-wide pidfd
    // readiness proves exit while the PID is still assigned.
    let observed = start(pid);
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    poll(&mut fds, Some(&Timespec::default()))?;
    observed_start(fds[0].revents(), observed)
}

fn observed_start(events: PollFlags, observed: io::Result<u64>) -> io::Result<Option<u64>> {
    if events.intersects(PollFlags::ERR | PollFlags::NVAL) {
        return Err(InvalidData.into());
    }
    if events.intersects(PollFlags::IN | PollFlags::HUP) {
        return Ok(None);
    }
    observed.map(Some)
}

fn start(pid: u32) -> io::Result<u64> {
    let data = read_proc(&format!("/proc/{pid}/stat"))?;
    parse_stat(&data, pid).ok_or_else(|| InvalidData.into())
}

fn parse_stat(data: &[u8], pid: u32) -> Option<u64> {
    // comm can contain spaces, parentheses, line breaks and non-UTF-8.
    // The remaining fields start with state (3) and starttime is 22.
    let data = data
        .strip_suffix(b"\n")?
        .strip_prefix(pid.to_string().as_bytes())?
        .strip_prefix(b" (")?;
    let end = data.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(data.get(end..)?.strip_prefix(b") ")?).ok()?;
    let ticks: u64 = rest.split_ascii_whitespace().nth(19)?.parse().ok()?;
    (ticks != 0).then_some(ticks)
}

#[cfg(test)]
mod tests;
