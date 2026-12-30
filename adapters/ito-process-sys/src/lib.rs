//! Observe one process on this system. A free lock alone cannot
//! establish that an owner on a forcibly unmounted volume stopped.
#![cfg(any(unix, windows))]

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::ProcessIdentity;

/// A recorded observation. The caller must separately check the record's
/// integrity, the lock and the identity of the files it covers.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessIdentity {
    /// Kernel boot session UUID in display order.
    pub boot: [u8; 16],
    /// Process number in the recorded namespace.
    pub pid: u32,
    /// Start time in Linux clock ticks or Darwin microseconds.
    pub start: u64,
    /// Linux PID namespace inode, zero on Darwin.
    pub pid_namespace: u64,
    /// Signed Linux boot clock offset in nanoseconds, zero on Darwin.
    pub boottime_offset_ns: i64,
}

/// Liveness of the process described by the record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OwnerState {
    /// Keep the record intact and retry the open later.
    Alive,
    /// The recorded process has ended. Check inherited handles separately.
    Gone,
    /// No evidence of exit. Do not certify the previous owner.
    Unknown,
}

#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "macos")]
use darwin as platform;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(unix)]
impl ProcessIdentity {
    /// Read the calling process. Without a complete identity the caller
    /// must disable exit evidence for this opening.
    pub fn current() -> Option<Self> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return platform::current();
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        None
    }

    /// Inspect the previous owner once. No handle survives the observation.
    /// Reacquire the lock and observe again on a later open after contention.
    pub fn observe(&self) -> OwnerState {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return self.classify(Self::current(), platform::lookup);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        OwnerState::Unknown
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl ProcessIdentity {
    fn classify(
        &self,
        current: Option<Self>,
        lookup: impl FnOnce(u32) -> std::io::Result<Option<u64>>,
    ) -> OwnerState {
        let Some(current) = current else {
            return OwnerState::Unknown;
        };
        if self.pid == 0 || self.pid > i32::MAX as u32 || self.start == 0 || self.boot == [0; 16] {
            return OwnerState::Unknown;
        }
        if self.boot != current.boot {
            return OwnerState::Gone;
        }
        // Linux reports start ticks relative to the observer's time
        // namespace. A different offset could look like PID reuse.
        if self.pid_namespace != current.pid_namespace
            || self.boottime_offset_ns != current.boottime_offset_ns
        {
            return OwnerState::Unknown;
        }
        // The caller is already observed. A second lookup could fail, for
        // instance when the kernel cannot allocate another descriptor.
        if self == &current {
            return OwnerState::Alive;
        }
        match lookup(self.pid) {
            Ok(Some(start)) if start == self.start => OwnerState::Alive,
            Ok(Some(_)) | Ok(None) => OwnerState::Gone,
            Err(_) => OwnerState::Unknown,
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn boot_uuid(text: &[u8]) -> Option<[u8; 16]> {
    if text.len() != 36 || [8, 13, 18, 23].iter().any(|&i| text[i] != b'-') {
        return None;
    }
    let mut bytes = [0; 16];
    let mut digits = text.iter().copied().filter(|&b| b != b'-');
    for byte in &mut bytes {
        let high = char::from(digits.next()?).to_digit(16)?;
        let low = char::from(digits.next()?).to_digit(16)?;
        *byte = (high * 16 + low) as u8;
    }
    (bytes != [0; 16]).then_some(bytes)
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;
