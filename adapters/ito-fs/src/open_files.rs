//! Desktop and mobile limits apply to a single owner. A host with a low
//! descriptor limit can also share only the surplus across its roots.

use crate::container::Container;
use ito_ports::files::OPEN_FILES;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// Share a profile's extra descriptor allowance across all managed roots.
/// Three files per group are accounted for separately by the host.
#[derive(Clone)]
pub struct OpenFiles {
    available: Arc<AtomicUsize>,
}

const MINIMUM: usize = 3;

impl OpenFiles {
    /// Construct a profile-wide pool. Zero still allows rotating on the
    /// per-group minimum. Clones share the same remaining allowance.
    pub fn new(extra: usize) -> Self {
        Self {
            available: Arc::new(AtomicUsize::new(extra)),
        }
    }

    fn take(&self, wanted: usize) -> Vec<Credit> {
        let mut free = self.available.load(Ordering::Relaxed);
        loop {
            let take = free.min(wanted);
            match self.available.compare_exchange_weak(
                free,
                free - take,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return (0..take).map(|_| Credit(self.clone())).collect(),
                Err(current) => free = current,
            }
        }
    }
}

// Tokens can move between the pending group and the writer without a
// release/reacquire gap. A failed open returns them automatically.
struct Credit(OpenFiles);

impl Drop for Credit {
    fn drop(&mut self) {
        self.0.available.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) struct Capacity {
    base: usize,
    minimum: usize,
    borrowed: Vec<Credit>,
}

impl Capacity {
    pub(super) fn reserve(
        container: &Container,
        base: usize,
        selected: usize,
        candidate: bool,
    ) -> Self {
        let offset = if candidate { base } else { 0 };
        let minimum = MINIMUM.saturating_sub(offset);
        let demand = base
            .saturating_add(selected)
            .min(OPEN_FILES)
            .saturating_sub(offset);
        let pool = container.registration().open_files();
        Self {
            base,
            minimum,
            borrowed: pool.take(demand.saturating_sub(minimum)),
        }
    }

    pub(super) fn limit(&self) -> usize {
        self.minimum + self.borrowed.len()
    }

    pub(super) fn detach(&mut self) {
        self.borrowed
            .truncate(self.base.saturating_sub(self.minimum));
    }

    pub(super) fn install(&mut self, pending: &mut Self) {
        self.borrowed.append(&mut pending.borrowed);
    }
}
