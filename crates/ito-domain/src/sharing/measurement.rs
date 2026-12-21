//! A decreasing native counter begins a new baseline. Losing an interval
//! never erases confirmed totals or makes a later total exact again.

use crate::TransitionError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Measurement {
    Exact(u64),
    LowerBound(u64),
}

impl Measurement {
    pub(super) const ZERO: Self = Self::Exact(0);

    pub(super) fn total(self) -> u64 {
        match self {
            Self::Exact(total) | Self::LowerBound(total) => total,
        }
    }

    pub(super) fn is_complete(self) -> bool {
        matches!(self, Self::Exact(_))
    }

    pub(super) fn with_gap(self) -> Self {
        Self::LowerBound(self.total())
    }

    pub(super) fn advance(self, before: u64, after: u64) -> Result<Self, TransitionError> {
        let Some(delta) = after.checked_sub(before) else {
            return Ok(self.with_gap());
        };
        let total = self
            .total()
            .checked_add(delta)
            .ok_or(TransitionError::CounterOverflow)?;
        Ok(match self {
            Self::Exact(_) => Self::Exact(total),
            Self::LowerBound(_) => Self::LowerBound(total),
        })
    }
}
