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
    /// Local listener on this writer, independent of source authentication.
    pub listening: Listening,
    // Do not publish an inferred tracker protocol while another
    // source can already provide peers.
    pub(super) authenticating: bool,
    // Keep the sample clock through the last authorized read, then
    // discard these facts before handing the observation to the host.
    pub(super) sampled: Option<std::time::Instant>,
    pub(super) pex: bool,
    pub(super) families: Option<ito_ports::network::PeerFamilies>,
    /// Live verified pieces, otherwise the last seal for this selection.
    /// Absent only while unknown. Recheck work is counted in Activity::Checking.
    pub verified: Option<VerifiedBytes>,
    /// Upload policy, counters and eligibility at this revision.
    pub sharing: super::SharingView,
    /// Latest traffic measurement on this writer.
    pub traffic: Option<Traffic>,
}

/// The most recent matching listener observation. A local bind does not
/// establish public reachability, port forwarding or successful discovery.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum Listening {
    /// No current listener report for this intent and network policy.
    #[default]
    Off,
    /// Waiting for confirmation from the driver.
    Pending,
    /// No suitable local interface was found.
    Unavailable,
    /// The assigned port could not be opened. The session can retry.
    PortUnavailable,
    /// Confirmed by the driver on the current route.
    Active {
        /// Local TCP port.
        port: u16,
        /// Whether the same port also accepts uTP.
        utp: bool,
        /// NAT-PMP result on this listener and its current transports.
        mapping: Mapping,
    },
}

/// The latest mapping observation on a confirmed listener. A gateway
/// reply does not establish public reachability.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum Mapping {
    /// No mapping was requested.
    #[default]
    Off,
    /// No eligible IPv4 gateway was observed for the listening address.
    Unavailable,
    /// The attempt failed and cleanup is complete. The local listener remains open.
    Failed,
    /// The driver verified the mapping for every requested transport.
    Active,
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
    /// Remaining interval, or zero when waiting for bootstrap or
    /// an authorized PEX connection without a predicted deadline.
    Waiting(Duration),
    /// No source succeeded on the current route.
    Failed(DiscoveryIssue),
}

/// Failure of the current discovery attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DiscoveryIssue {
    /// The DHT service lacks a usable contact, failed to start or lost its interface.
    Dht,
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
            Self::Site | Self::Dht => TaskAction::Wait,
            Self::Trust => TaskAction::CheckTrust,
            Self::Keys => TaskAction::UnlockKeys,
        }
    }
}

/// Speeds are measured between observations on this writer.
/// When files or space block the task, or the sample is at least three
/// seconds old at delivery, speeds are zero and the peer count is absent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Traffic {
    /// Received payload per second, zero before the second sample.
    pub download_bytes_per_second: u64,
    /// Sent payload per second, zero before the second sample.
    pub upload_bytes_per_second: u64,
    /// Connected peers, absent when the driver has no swarm observation.
    pub peers: Option<u32>,
}
