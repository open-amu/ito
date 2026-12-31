//! A listener reservation survives withdrawal until the exact driver joins.

#[cfg(test)]
mod tests;

use crate::{ProfileError, ProfileId, SESSIONS, Session, StoreFailure};

// Use only the durable profile ID. A restored store has a new epoch.
pub(super) fn default_first(profile: ProfileId) -> Result<u16, ProfileError> {
    const FIRST: u16 = 20_000;
    let starts = 32_001 - FIRST - u16::from(SESSIONS.get());
    let offset = profile.get() % u64::from(starts);
    let offset = u16::try_from(offset).map_err(|_| StoreFailure::OutOfRange)?;
    FIRST
        .checked_add(offset)
        .ok_or(StoreFailure::OutOfRange.into())
}

/// One position per possible download in this open profile. Cancellation
/// leaves its reservation intact until the original registration joins.
pub(super) struct ListenerPorts {
    downloads: [Option<Session>; SESSIONS.get() as usize],
}

// Keep the session limit independent of the array lengths with Default.
impl Default for ListenerPorts {
    fn default() -> Self {
        Self {
            downloads: std::array::from_fn(|_| None),
        }
    }
}

impl ListenerPorts {
    // A hole left by an earlier join must not move any surviving session.
    // Offset zero remains reserved even while seeding is unavailable.
    pub(super) fn reserve(&mut self, first: u16, session: Session) -> Result<u16, ProfileError> {
        let index = self
            .downloads
            .iter()
            .position(|&owner| owner == Some(session))
            .or_else(|| self.downloads.iter().position(Option::is_none))
            .ok_or(StoreFailure::Busy)?;
        let port = index
            .checked_add(1)
            .and_then(|offset| u16::try_from(offset).ok())
            .and_then(|offset| first.checked_add(offset))
            .ok_or(StoreFailure::OutOfRange)?;
        self.downloads[index] = Some(session);
        Ok(port)
    }

    pub(super) fn joined(&mut self, session: Session) {
        if let Some(index) = self
            .downloads
            .iter()
            .position(|&owner| owner == Some(session))
        {
            self.downloads[index] = None;
        }
    }
}
