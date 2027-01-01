//! Displacement needs a waiting task and a fresh observation from the writer.

use core::time::Duration;
use ito_domain::{ControlVersion, ExecutionId, Task};

/// Prefer the lowest rank among writers eligible for retirement.
/// The session must still check for a reader or a pending control.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum YieldOrder {
    /// An idle writer already qualifies for retirement under pressure.
    Idle,
    /// Ten minutes without new payload or newly verified data.
    Stalled,
    /// Among active downloads prefer the fewest verified logical bytes.
    Downloading(u64),
}

impl YieldOrder {
    /// Only playback or repair for a reader can interrupt an active download.
    pub fn allows(self, playback: bool) -> bool {
        match self {
            Self::Idle | Self::Stalled => true,
            Self::Downloading(_) => playback,
        }
    }
}

/// Admit the lowest rank first. Within the ordinary queue, use the saved
/// place before arrival time unless the task just yielded its slot.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum QueuePosition {
    /// Already dispatched. Settle a proven exit or restart from a seal.
    /// Reserve its original place before admitting new work.
    Restart,
    /// Opening an incomplete selection or repairing a damaged read.
    Playback,
    /// A download waiting for its turn.
    Waiting,
    /// A stalled download may take a free slot during its cooldown.
    Cooling,
    /// Recheck a file blocker only with spare capacity.
    Probe,
}

impl QueuePosition {
    /// Fresh playback demand takes precedence over an earlier cooldown.
    pub fn new(playback: bool, cooling: bool) -> Self {
        if playback {
            Self::Playback
        } else if cooling {
            Self::Cooling
        } else {
            Self::Waiting
        }
    }

    /// A cooling task never creates pressure on a running writer.
    pub fn can_displace(self, order: YieldOrder) -> bool {
        match self {
            Self::Playback => order.allows(true),
            Self::Restart | Self::Waiting => order.allows(false),
            Self::Cooling | Self::Probe => false,
        }
    }
}

/// Delay before another displacement after yielding for lack of progress.
/// Reset to the default on new data or changed intent.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Cooldown {
    /// No previous stall.
    #[default]
    None,
    /// First stall.
    TenMinutes,
    /// Second consecutive stall.
    TwentyMinutes,
    /// Third consecutive stall.
    FortyMinutes,
    /// Fourth and subsequent stalls.
    OneHour,
}

impl Cooldown {
    /// Advance once after the stalled writer has yielded its slot.
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::TenMinutes,
            Self::TenMinutes => Self::TwentyMinutes,
            Self::TwentyMinutes => Self::FortyMinutes,
            Self::FortyMinutes | Self::OneHour => Self::OneHour,
        }
    }

    /// Compare the interval since yielding without adding to an absolute clock.
    pub fn active(self, elapsed: Duration) -> bool {
        let seconds = match self {
            Self::None => 0,
            Self::TenMinutes => 600,
            Self::TwentyMinutes => 1_200,
            Self::FortyMinutes => 2_400,
            Self::OneHour => 3_600,
        };
        elapsed < Duration::from_secs(seconds)
    }
}

/// A session tracks progress from its first post-verification sample.
/// A new execution or run intent starts a new window.
///
/// ```
/// use ito_engine::drive::queue::Stall;
/// let stall = Stall::default();
/// assert!(!stall.advanced());
/// ```
///
/// ```compile_fail
/// use ito_engine::drive::queue::Stall;
/// let mut stall = Stall::default();
/// stall.window = None;
/// assert!(!stall.advanced());
/// ```
#[derive(Clone, Debug, Default)]
pub struct Stall {
    window: Option<Window>,
}

#[derive(Clone, Debug)]
struct Window {
    execution: ExecutionId,
    control_version: ControlVersion,
    peak: u64,
    received: u64,
    since: Duration,
    advanced: bool,
}

impl Stall {
    /// Rebase only after the store proved that every command since
    /// `previous` was a settings edit. Never carry an older window
    /// through a pause, a reselection or another writer.
    pub fn carry_settings(&mut self, task: &Task, previous: ControlVersion) {
        if let Some(window) = &mut self.window
            && window.execution == task.execution().id
            && window.control_version == previous
            && previous.get() < task.control_version().get()
        {
            window.control_version = task.control_version();
        }
    }

    /// Supply verified bytes for the confirmed, running selection in monotonic
    /// time order. Start with this execution's seal after any recheck, then
    /// use the filtered picker. A growing network payload counter also
    /// protects a slow peer between complete pieces. Count no bytes from
    /// local rechecks. Skip failed reads and superseded samples.
    pub fn observe(
        &mut self,
        task: &Task,
        verified: u64,
        received: u64,
        now: Duration,
    ) -> YieldOrder {
        let execution = task.execution().id;
        let control_version = task.control_version();
        if let Some(window) = &mut self.window
            && window.execution == execution
            && window.control_version == control_version
        {
            // A lower count changes the cost of another scan. Reaching the
            // same count again gives no evidence of additional data.
            if verified > window.peak || received > window.received {
                window.peak = window.peak.max(verified);
                window.received = window.received.max(received);
                window.since = now;
                window.advanced = true;
            } else if now.saturating_sub(window.since) >= Duration::from_secs(600) {
                return YieldOrder::Stalled;
            }
        } else {
            self.window = Some(Window {
                execution,
                control_version,
                peak: verified,
                received,
                since: now,
                advanced: false,
            });
        }
        YieldOrder::Downloading(verified)
    }

    /// Whether this execution has exceeded its baseline under the current intent,
    /// even if it has since stalled again.
    pub fn advanced(&self) -> bool {
        self.window.as_ref().is_some_and(|window| window.advanced)
    }
}

#[cfg(test)]
mod tests;
