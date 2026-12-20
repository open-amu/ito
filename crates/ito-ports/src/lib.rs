//! Values crossing the engine boundary. These contracts perform no I/O.
//!
//! ```
//! use ito_domain::{ControlVersion, RequestId, TaskId};
//! use ito_ports::service::Remove;
//!
//! let command = Remove {
//!     request: RequestId::new(10).expect("valid request"),
//!     task: TaskId::new(3).expect("valid task"),
//!     expected: ControlVersion::INITIAL,
//! };
//! assert_eq!(command.task.get(), 3);
//! ```
#![no_std]
#![forbid(unsafe_code)]

pub mod clock;
pub mod driver;
pub mod service;
pub mod store;
