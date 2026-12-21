//! Canonical, fixed-width thresholds. A missing operand is zero and no
//! valid threshold can use that sentinel. Reject unused bytes on decode.

use crate::{Result, StoreError};
use ito_domain::{SharingCondition, SharingGoal, SharingPolicy, SharingRule};

pub(super) type Encoded = [u8; 35];

pub(super) fn encode(policy: &SharingPolicy) -> Encoded {
    let mut out = [0; 35];
    let (phase, goal) = match policy {
        SharingPolicy::Disabled => return out,
        SharingPolicy::DuringDownload(goal) => (1, goal),
        SharingPolicy::Seed(goal) => (2, goal),
        SharingPolicy::Always(goal) => (3, goal),
    };
    out[0] = phase;
    let (rule, conditions): (u8, &[_]) = match goal.rule() {
        SharingRule::ManualStop => (1, &[]),
        SharingRule::Continuous => (2, &[]),
        SharingRule::Any(items) => (3, items),
        SharingRule::All(items) => (4, items),
    };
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
    out
}

pub(super) fn decode(raw: &Encoded) -> Result<SharingPolicy> {
    if *raw == [0; 35] {
        return Ok(SharingPolicy::Disabled);
    }
    let mut terms = Vec::with_capacity(4);
    if raw[2] == 1 {
        terms.push(SharingCondition::WantedComplete);
    }
    let number = |bytes: &[u8]| {
        bytes
            .try_into()
            .map(u64::from_be_bytes)
            .map_err(|_| StoreError::Corrupt)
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
    let goal = match raw[1] {
        1 => SharingGoal::MANUAL_STOP,
        2 => SharingGoal::CONTINUOUS,
        3 => SharingGoal::any(&terms).map_err(|_| StoreError::Corrupt)?,
        4 => SharingGoal::all(&terms).map_err(|_| StoreError::Corrupt)?,
        _ => return Err(StoreError::Corrupt),
    };
    let policy = match raw[0] {
        1 => SharingPolicy::DuringDownload(goal),
        2 => SharingPolicy::Seed(goal),
        3 => SharingPolicy::Always(goal),
        _ => return Err(StoreError::Corrupt),
    };
    if encode(&policy) != *raw {
        return Err(StoreError::Corrupt);
    }
    Ok(policy)
}
