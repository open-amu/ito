//! All admitted lifetimes are consecutive within one binding. Once closed,
//! this immutable count reproduces every page without retaining descriptors.

use ito_domain::BindingId;
use ito_ports::control::{Child, Outcome, StopPageRequest};
use std::num::NonZeroU64;

pub(super) fn page(total: usize, request: StopPageRequest) -> Outcome {
    let offset = request.offset;
    if offset >= total || request.limit == 0 {
        return Outcome::Unknown;
    }
    let count = request
        .limit
        .min(ito_ports::files::MAX_TARGETS)
        .min(total - offset);
    let Some(end) = offset.checked_add(count) else {
        return Outcome::Unknown;
    };
    let mut children = Vec::with_capacity(end - offset);
    for rank in offset..end {
        let Ok(id) = u64::try_from(rank + 1) else {
            return Outcome::Unknown;
        };
        let (Some(native), Some(lifetime)) = (NonZeroU64::new(id), BindingId::new(id)) else {
            return Outcome::Unknown;
        };
        children.push(Child {
            lifetime,
            native,
            stopped: true,
            closed: true,
            detached: true,
        });
    }
    Outcome::Stopping {
        total,
        offset,
        children,
    }
}
