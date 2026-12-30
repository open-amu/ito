//! Blocking host entry for one local database and its private save tree.
//! Enable `native` to build the managed libtorrent host. Applications persist
//! each request before submission and call `ManagedProfile::shutdown` explicitly.
//! Neither opening a profile nor creating a client authorizes networking.
#![forbid(unsafe_code)]
#![cfg(feature = "native")]

mod announce;
mod client;
mod coordinator;
mod error;
#[cfg(test)]
mod fixture;
mod options;
mod playback;
mod profile;
mod reading;
mod session;
mod shared;
mod status;
mod subscription;

pub use client::{ProfileClient, ProfileRequest};
pub use error::ProfileError;
pub use ito_credentials::{KeySlot, KeyStore, KeyVersion, SecretKey};
use ito_domain::Task;
pub use ito_domain::{
    Attempt, Binding, BindingId, Completion, ControlVersion, CreateAttempt, Desired, DomainError,
    Execution, ExecutionId, FileId, FileManifest, Generation, InstanceEpoch, InstanceId,
    LayoutEntry, NetworkCapabilities, NetworkCapability, NetworkConditions, NetworkLimits,
    NetworkSettings, OutputId, RequestId, SelectionProgress, SelectionStatus, Session, TaskId,
};
pub use ito_engine::PlanError;
pub use ito_fs::create_private_directory;
pub use ito_libtorrent::sources::Metainfo;
pub use ito_ports::watch::{CreationStage, Projection};
pub use ito_ports::{
    acceptance::{PrincipalId, Receipt, Scope, WindowId},
    network::TrackerError,
    recovery::{LiveWriter, PayloadCustody, ProfileInventory, RecoverySurvey},
    sources::{SourceError, SourceKind, SourceList},
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
pub use ito_runtime::VerifiedBytes;
pub use ito_runtime::{NetworkSnapshot, ServiceError, shutdown::ShutdownState};
pub use ito_tracker::{MAX_DNS_ANSWERS, Resolver};
pub use options::ProfileOptions;
pub use playback::{PlaybackReader, ReadStatus};
pub use profile::ManagedProfile;
use shared::Shared;
pub use status::{
    Activity, Discovery, DiscoveryIssue, StatusUpdate, TaskAction, TaskBlocker, TaskStatus,
    TaskView, Traffic, WaitReason,
};
pub use subscription::{Batch, Changes, Cursor, Filter, Subscription, View};

const SESSIONS: std::num::NonZeroU8 = std::num::NonZeroU8::new(8).expect("eight sessions");

type Driver = ito_libtorrent::Libtorrent<ito_fs::WriteHandle>;
