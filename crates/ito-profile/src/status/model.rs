//! A task has one activity. Tracker discovery can fail independently
//! while an existing peer continues transferring bytes.

use super::{TaskAction, TaskBlocker};
use ito_ports::watch::Projection;
use ito_runtime::VerifiedBytes;
use std::time::Duration;

/// One visible revision and the best available observation of that intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskView {
    /// Original cleaned title. Retained after release. Older tasks can lack a title.
    pub title: Option<crate::TaskTitle>,
    /// Durable facts. Its sequence identifies the revision, not a resume cursor.
    pub record: Projection,
    /// Live observations carry no authority to read files or send data.
    pub status: TaskStatus,
}

/// A replaceable observation. New fields may be added independently.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct TaskStatus {
    /// Current work or the reason it cannot proceed.
    pub activity: Activity,
    /// Eligibility on the last matching network review. Inspect each
    /// capability with `denial`. Absent until a current review is available.
    /// This grants no permission and does not attest a physical connection.
    pub network: Option<crate::EffectiveNetwork>,
    /// Discovery on the current route, independent of active transfers.
    pub discovery: Discovery,
    /// Live verified pieces, otherwise the last seal for this selection.
    /// Absent only while unknown. Recheck work is counted in Activity::Checking.
    pub verified: Option<VerifiedBytes>,
    /// Latest traffic measurement on this writer.
    pub traffic: Option<Traffic>,
}

/// What the host can expect from the current intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Activity {
    /// Paused, finished or released. A retired writer need not be bound.
    Idle,
    /// The coordinator will continue without another command.
    Waiting(WaitReason),
    /// Starting a session or installing priorities.
    Starting,
    /// Logical candidate bytes inspected, including misses.
    Checking(VerifiedBytes),
    /// Downloading or looking for peers on the authorized route.
    Transferring,
    /// The writer has enabled sharing.
    Sharing,
    /// Pause or removal was accepted but has not settled.
    Stopping,
    /// An obstacle requires a change in circumstances or user action.
    Blocked(TaskBlocker),
}

/// The profile schedules the next attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WaitReason {
    /// No free session slot.
    Capacity,
    /// A temporary failure delayed this task.
    Retry,
}

/// A tracker failure does not imply the loss of existing peers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Discovery {
    /// No current route.
    Off,
    /// Discovery is enabled.
    Active,
    /// Time until a replacement route may request fresh peers.
    Waiting(Duration),
    /// No site succeeded on the current route.
    Failed(DiscoveryIssue),
}

/// Failure of the current discovery attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DiscoveryIssue {
    /// The tracker could not supply peers.
    Site,
    /// The platform could not verify HTTPS.
    Trust,
    /// Credentials are unavailable.
    Keys,
}

impl DiscoveryIssue {
    /// Suggested next step while the current transfer can continue.
    pub fn action(self) -> TaskAction {
        match self {
            Self::Site => TaskAction::Wait,
            Self::Trust => TaskAction::CheckTrust,
            Self::Keys => TaskAction::UnlockKeys,
        }
    }
}

/// Payload counters include previous writers and can be lower bounds
/// after a crash. Speeds are measured between observations on this writer.
/// When files or space block the task, or the sample is at least three
/// seconds old at delivery, speeds are zero and the peer count is absent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Traffic {
    /// Cumulative received payload, excluding recheck and offline submissions.
    pub downloaded_bytes: u64,
    /// Cumulative sent payload.
    pub uploaded_bytes: u64,
    /// Received payload per second, zero before the second sample.
    pub download_bytes_per_second: u64,
    /// Sent payload per second, zero before the second sample.
    pub upload_bytes_per_second: u64,
    /// Connected peers, absent when the driver has no swarm observation.
    pub peers: Option<u32>,
}
