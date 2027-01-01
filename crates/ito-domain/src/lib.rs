//! Pure control rules for a managed download. Callers supply every identity.
//!
//! A task owns its snapshots. Applying a change returns a new value and cannot
//! mutate the snapshot that a concurrent planner may still be using.
//!
//! IDs with the same numeric value still identify different kinds of objects.
//!
//! ```
//! use ito_domain::{RequestId, TaskId};
//! assert!(TaskId::new(0).is_none());
//! let task = TaskId::new(7).expect("valid task");
//! let request = RequestId::new(7).expect("valid request");
//! assert_eq!(task.get(), request.get());
//! ```
//!
//! ```compile_fail
//! use ito_domain::{RequestId, TaskId};
//! assert!(TaskId::new(0).is_none());
//! let task = TaskId::new(7).expect("valid task");
//! let request = RequestId::new(7).expect("valid request");
//! assert_eq!(task.get(), request.get());
//! let _: TaskId = request;
//! ```
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod address;
mod error;
mod execution;
mod id;
mod manifest;
mod network;
mod range;
mod selection;
mod sharing;
mod task;
mod version;

pub use address::{AddressRule, AddressScope};
pub use error::DomainError;
pub use execution::{Binding, CreateAttempt, Execution, Session};
pub use id::{
    Attempt, BindingId, CheckpointSerial, ExecutionId, FileId, Generation, InstanceEpoch,
    InstanceId, ManifestId, OutputId, RejectionCode, RequestId, SourceId, TaskId,
};
pub use manifest::{FileManifest, FileSpan, LayoutEntry};
pub use network::{
    EffectiveNetwork, NetworkCapabilities, NetworkCapability, NetworkConditions, NetworkContext,
    NetworkDenial, NetworkLimits, NetworkPolicy, NetworkSettings, NetworkVersion, PeerOrigin,
    SourcePrivacy, TaskLimits,
};
pub use range::{ByteRange, PieceMap, PieceSlice};
pub use selection::{
    Completion, ConfirmedSelection, FileProgress, Selection, SelectionKey, SelectionProgress,
    SelectionVersion,
};
pub use sharing::{
    SharingCondition, SharingDecision, SharingEnd, SharingGaps, SharingGoal, SharingInterval,
    SharingPolicy, SharingRule, SharingSample, SharingStats, SharingTotals,
};
pub use task::{
    BindingAction, ControlEffect, CreateOutcome, CreateRejection, Creation, Desired, Download,
    NonExecution, NonExecutionProof, QuarantineAction, Recheck, Removal, RetirementCompletion,
    SelectionHistory, SelectionStatus, Start, Task, Writers,
};
pub use version::{ControlVersion, Revision};
