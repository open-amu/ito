//! The profile owns the desired network policy. A durable policy is never
//! evidence of an applied setting, a connection grant or a completed revocation.

mod barrier;
mod families;
mod hold;
mod proxy;
mod readback;
mod session;
mod stage;
mod tracker;

pub use families::PeerFamilies;
pub use hold::NetworkHold;
pub use proxy::ProxyEndpoint;
pub use tracker::{
    Announce, MAX_TRACKER_PEERS, TrackerClient, TrackerDriver, TrackerError, TrackerEvent,
    TrackerIdentity, TrackerKey, TrackerProtocol, TrackerReply, TrackerSlot, TrackerSources,
};

pub use barrier::OtherBindings;
pub use stage::NetworkStage;

pub use readback::{NetworkConnections, NetworkDriver, NetworkInspection, NetworkReadback};
pub use session::{
    NetworkAction, NetworkPhase, NetworkRecord, NetworkSequence, NetworkSessionSnapshot,
    NetworkSessionStore, NetworkStatus, SessionPlan, TransferSettings,
};

use crate::store::{CommitPlan, History, StoreFailure};
use ito_domain::NetworkPolicy;

/// A host-only replacement of one profile's policy. No task write, delivery
/// grant, user receipt or task revision can be obtained through this type.
///
/// ```
/// use ito_ports::network::NetworkPlan;
/// use ito_ports::store::CommitPlan;
/// fn commit(_: &CommitPlan) {}
/// fn task(plan: &CommitPlan) { commit(plan); }
/// ```
/// ```compile_fail
/// use ito_ports::network::NetworkPlan;
/// use ito_ports::store::CommitPlan;
/// fn commit(_: &CommitPlan) {}
/// fn task(plan: &CommitPlan) { commit(plan); }
/// fn profile(plan: &NetworkPlan) { commit(plan); }
/// ```
pub type NetworkPlan = CommitPlan<NetworkPolicy, History>;

/// Short profile operations. Do not keep a transaction open across driver calls.
/// The desired state survives a normal restart. A backup activation starts closed.
pub trait NetworkStore {
    /// Read the latest host intent, including conditions, for this exact history.
    fn network_policy(&self, history: History) -> Result<NetworkPolicy, StoreFailure>;

    /// Check the active history and complete predecessor before one atomic
    /// replacement. On conflict or unknown outcome, read back before replanning.
    fn commit_network(&self, plan: &NetworkPlan) -> Result<(), StoreFailure>;

    /// False until the store has reconciled the profile. Revocation remains
    /// necessary while closed. True alone never authorizes a network action.
    fn network_ready(&self, history: History) -> Result<bool, StoreFailure>;
}
