//! Pure control rules for a managed download. Callers supply every identity.
//!
//! A task owns its snapshots. Applying a change returns a new value and cannot
//! mutate the snapshot that a concurrent planner may still be using.
//!
//! ```
//! use ito_domain::{TaskId, RequestId};
//! assert!(TaskId::new(0).is_none());
//! assert_ne!(RequestId::new(7), RequestId::new(8));
//! ```
//!
//! IDs with the same numeric value still identify different kinds of objects.
//!
//! ```compile_fail
//! use ito_domain::{TaskId, RequestId};
//! let request = RequestId::new(7).expect("valid request");
//! let task: TaskId = request;
//! ```
#![no_std]
#![forbid(unsafe_code)]

mod execution;
mod id;
mod task;
mod version;

pub use execution::{Binding, CreateAttempt, Execution, Session};
pub use id::{
    Attempt, BindingId, ExecutionId, Generation, InstanceEpoch, InstanceId, OutputId, RequestId,
    SourceId, TaskId,
};
pub use task::{BindingAction, Creation, Desired, Download, Removal, Task, TransitionError};
pub use version::{ControlVersion, Revision};
