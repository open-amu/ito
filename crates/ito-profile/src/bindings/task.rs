//! A task grant always passes the original limit and identity checks,
//! even when its setting comes from generated code.

use super::invalid;
use crate::{QueueMove, TaskId, TaskLimits, TrackerSlot};
use std::num::NonZeroU16;

uniffi::checked_scalar!(NonZeroU16, u16, get, new, invalid());

#[uniffi::remote(Enum)]
enum QueueMove {
    Front,
    Back,
    Before(TaskId),
}

#[uniffi::remote(Enum)]
enum TrackerSlot {
    Initial(NonZeroU16),
    Metadata(NonZeroU16),
}

/// Leave a ceiling absent to inherit the profile share. Zero is invalid.
#[derive(uniffi::Record)]
pub struct LimitInputs {
    /// Maximum simultaneous connections.
    pub connections: Option<u32>,
    /// Maximum incoming payload bytes per second.
    pub download: Option<u32>,
    /// Maximum outgoing payload bytes per second.
    pub upload: Option<u32>,
}

uniffi::custom_type!(TaskLimits, LimitInputs, {
    remote,
    lower: |limits| LimitInputs {
        connections: limits.connections(),
        download: limits.download(),
        upload: limits.upload(),
    },
    try_lift: |input| TaskLimits::new(input.connections, input.download, input.upload)
        .ok_or_else(|| invalid().into()),
});
