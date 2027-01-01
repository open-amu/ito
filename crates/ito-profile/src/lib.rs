//! Blocking host entry for one local database and its private save tree.
//! Enable `native` to build the managed libtorrent host. Applications choose a stable
//! key before adding a task and call `ManagedProfile::shutdown` explicitly.
//! Neither opening a profile nor creating a client authorizes networking.
#![forbid(unsafe_code)]
#![cfg(feature = "native")]

#[cfg(feature = "bindings")]
extern crate ito_uniffi as uniffi;
#[cfg(feature = "bindings")]
uniffi::setup_scaffolding!();
#[cfg(feature = "bindings")]
mod bindings;
#[cfg(feature = "bindings")]
pub use bindings::{LimitInputs, NetworkInputs, NetworkReceipt, OpenInputs, SharingInputs};

mod announce;
mod client;
mod coordinator;
mod error;
mod export;
pub use export::Export;
pub use ito_ports::export::ExportStatus;
// Reuse the contracts workspace's kill proof inside the unit test binary.
#[cfg(test)]
#[path = "../../../tests/src/crash/barrier.rs"]
pub mod barrier;
#[cfg(test)]
mod fixture;
mod info;
mod options;
mod playback;
mod profile;
mod reading;
mod resolver;
mod session;
mod shared;
mod status;
mod subscription;
mod torrent;
pub use torrent::{FileEntry, Torrent};

pub use client::{AddOptions, AddReceipt, FileChoice, ProfileClient, TaskEdit};
pub use error::{ErrorAction, ProfileError};
pub use info::{EngineInfo, info};
#[cfg(target_os = "android")]
pub use ito_credentials::AndroidContext;
#[cfg(target_os = "macos")]
pub use ito_credentials::Keychain;
pub use ito_credentials::{KeySlot, KeyStore, KeyVersion, SecretKey};
use ito_domain::Task;
pub use ito_domain::{
    Attempt, Binding, BindingId, Completion, ControlVersion, CreateAttempt, Desired, DomainError,
    EffectiveNetwork, Execution, ExecutionId, FileId, Generation, InstanceEpoch, InstanceId,
    NetworkCapabilities, NetworkCapability, NetworkConditions, NetworkDenial, NetworkLimits,
    NetworkSettings, NetworkVersion, OutputId, SelectionProgress, SelectionStatus, Session,
    SharingCondition, SharingDecision, SharingGaps, SharingGoal, SharingPolicy, SharingRule,
    SharingTotals, TaskId, TaskLimits,
};
pub use ito_engine::PlanError;
pub use ito_fs::create_private_directory;
pub use ito_libtorrent::ConnectedPeer;
use ito_libtorrent::sources::Metainfo;
#[cfg(test)]
use ito_ports::acceptance::Receipt;
pub use ito_ports::deletion::{DeletionKey, DeletionPhase};
pub use ito_ports::watch::{CreationStage, Projection, TaskRange};
pub use ito_ports::{
    acceptance::{HostTaskId, PrincipalId, QueueMove, Scope},
    network::{TrackerError, TrackerSlot},
    sources::{FileName, SourceError, TaskTitle},
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
pub use ito_runtime::VerifiedBytes;
pub use ito_runtime::{NetworkSnapshot, ServiceError, shutdown::ShutdownState};
pub use ito_sqlite::{ExitReview, HolderStart};
pub use ito_tracker::{MAX_DNS_ANSWERS, Resolver};
pub use options::ProfileOptions;
pub use playback::{PlaybackReader, ReadStatus};
pub use profile::{DeletionReview, ManagedProfile, RestoreReview};
use shared::Shared;
pub use status::{
    Activity, Discovery, DiscoveryIssue, Listening, Mapping, SharingView, TaskAction, TaskBlocker,
    TaskStatus, TaskView, TrackerStatus, Traffic, UploadState, WaitReason,
};
pub use subscription::{Filter, ListUpdate, Subscription};

const SESSIONS: std::num::NonZeroU8 = Session::MAX_DOWNLOADS;

type Driver = ito_libtorrent::Libtorrent<ito_fs::WriteHandle>;
