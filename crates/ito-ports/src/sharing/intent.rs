//! Use the same canonical argument for application requests, receipt
//! comparison and stored policies. Unused fields must be zero.

use crate::store::StoreFailure;
use ito_domain::{SharingCondition, SharingGoal, SharingPolicy, SharingRule};

const DISABLED: u8 = 0;
const DURING_DOWNLOAD: u8 = 1;
const SEED: u8 = 2;
const ALWAYS: u8 = 3;

/// Fixed-width policy argument. A valid host policy can still be
/// unsupported for managed admission. No policy confers a send grant.
///
/// ```
/// use ito_ports::sharing::SharingIntent;
/// assert!(SharingIntent::default().managed());
/// ```
/// ```compile_fail
/// use ito_ports::sharing::SharingIntent;
/// let invalid = SharingIntent([255; 35]);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharingIntent([u8; 35]);

impl Default for SharingIntent {
    fn default() -> Self {
        Self([0; 35])
    }
}

impl SharingIntent {
    /// Store only normalized, positive operands in big-endian order.
    pub fn new(policy: &SharingPolicy) -> Self {
        let (phase, goal) = match policy {
            SharingPolicy::Disabled => return Self::default(),
            SharingPolicy::DuringDownload(goal) => (DURING_DOWNLOAD, goal),
            SharingPolicy::Seed(goal) => (SEED, goal),
            SharingPolicy::Always(goal) => (ALWAYS, goal),
        };
        let (rule, conditions): (u8, &[_]) = match goal.rule() {
            SharingRule::ManualStop => (1, &[]),
            SharingRule::Continuous => (2, &[]),
            SharingRule::Any(items) => (3, items),
            SharingRule::All(items) => (4, items),
        };
        let mut out = [0; 35];
        out[0] = phase;
        out[1] = rule;
        for condition in conditions {
            match condition {
                SharingCondition::WantedComplete => out[2] = 1,
                SharingCondition::UploadedBytes(n) => out[3..11].copy_from_slice(&n.to_be_bytes()),
                SharingCondition::ActiveMillis(n) => out[11..19].copy_from_slice(&n.to_be_bytes()),
                SharingCondition::Ratio {
                    uploaded,
                    downloaded,
                } => {
                    out[19..27].copy_from_slice(&uploaded.to_be_bytes());
                    out[27..35].copy_from_slice(&downloaded.to_be_bytes());
                }
            }
        }
        Self(out)
    }

    /// Accept one representation only, including for equivalent ratios.
    pub fn from_bytes(raw: [u8; 35]) -> Result<Self, StoreFailure> {
        let intent = Self::new(&decode(&raw)?);
        if intent.0 != raw {
            return Err(StoreFailure::Corrupt);
        }
        Ok(intent)
    }

    /// Canonical bytes for storage and replay.
    pub fn bytes(self) -> [u8; 35] {
        self.0
    }

    /// Reconstruct the accepted policy. Only the checked constructors
    /// can populate the bytes. Never enable sharing on a codec defect.
    pub fn policy(self) -> SharingPolicy {
        decode(&self.0).unwrap_or_default()
    }

    /// The managed host cannot grant sharing beyond selection completion.
    pub fn managed(self) -> bool {
        matches!(self.0[0], DISABLED | DURING_DOWNLOAD)
    }
}

fn decode(raw: &[u8; 35]) -> Result<SharingPolicy, StoreFailure> {
    if raw[0] == DISABLED {
        return Ok(SharingPolicy::Disabled);
    }
    let goal = match raw[1] {
        1 => SharingGoal::MANUAL_STOP,
        2 => SharingGoal::CONTINUOUS,
        3 | 4 => thresholds(raw)?,
        _ => return Err(StoreFailure::Corrupt),
    };
    match raw[0] {
        DURING_DOWNLOAD => Ok(SharingPolicy::DuringDownload(goal)),
        SEED => Ok(SharingPolicy::Seed(goal)),
        ALWAYS => Ok(SharingPolicy::Always(goal)),
        _ => Err(StoreFailure::Corrupt),
    }
}

fn thresholds(raw: &[u8; 35]) -> Result<SharingGoal, StoreFailure> {
    let mut terms = alloc::vec::Vec::with_capacity(4);
    if raw[2] == 1 {
        terms.push(SharingCondition::WantedComplete);
    }
    let number = |bytes: &[u8]| {
        bytes
            .try_into()
            .map(u64::from_be_bytes)
            .map_err(|_| StoreFailure::Corrupt)
    };
    let bytes = number(&raw[3..11])?;
    if bytes != 0 {
        terms.push(SharingCondition::UploadedBytes(bytes));
    }
    let active = number(&raw[11..19])?;
    if active != 0 {
        terms.push(SharingCondition::ActiveMillis(active));
    }
    let uploaded = number(&raw[19..27])?;
    let downloaded = number(&raw[27..35])?;
    if uploaded != 0 || downloaded != 0 {
        terms.push(SharingCondition::Ratio {
            uploaded,
            downloaded,
        });
    }
    if raw[1] == 3 {
        SharingGoal::any(&terms)
    } else {
        SharingGoal::all(&terms)
    }
    .map_err(|_| StoreFailure::Corrupt)
}
