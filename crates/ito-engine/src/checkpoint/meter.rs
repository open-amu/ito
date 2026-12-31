//! Account only the native deltas on this writer. After a handoff the
//! preceding sample must also prove the original writer had drained.

use crate::PlanError;
use ito_domain::{Binding, DomainError, SharingGaps, SharingSample, SharingStats, Task};
use ito_ports::checkpoint::{Capture, MeterBaseline};

/// Observe only downloads. Use the original binding and its closing
/// evidence under the same handoff rules as a complete capture.
/// Upload and active-time increments require independent sharing evidence.
pub fn sample(
    binding: Binding,
    downloaded_bytes: u64,
    monotonic_ms: u64,
    previous: Option<&MeterBaseline>,
) -> Result<SharingStats, PlanError> {
    let stats = baseline(binding, previous)?;
    let uploaded_bytes = stats.last_sample().uploaded_bytes;
    let sample = SharingSample {
        binding,
        monotonic_ms,
        downloaded_bytes,
        uploaded_bytes,
    };
    Ok(stats.observe_meter(sample, stats.active_counter_ms())?)
}

/// Observe all native counters together. Neither a checkpoint refresh nor
/// a transient eligibility check may infer time from the host poll rate.
pub fn sample_capture(
    binding: Binding,
    capture: &Capture,
    monotonic_ms: u64,
    previous: Option<&MeterBaseline>,
) -> Result<SharingStats, PlanError> {
    let stats = baseline(binding, previous)?;
    observe(&stats, capture, monotonic_ms)
}

/// Use the current task and the store's verified meter lineage. Pass None
/// only when the store proves no earlier seal exists. A retired writer may
/// have died before its first sample. Keep all three historical gaps while
/// counting new, witnessed deltas. Discard the reading on a task conflict.
pub fn sample_task_capture(
    task: &Task,
    binding: Binding,
    capture: &Capture,
    monotonic_ms: u64,
    previous: Option<&MeterBaseline>,
) -> Result<SharingStats, PlanError> {
    let key = task
        .confirmed_selection()
        .ok_or(DomainError::UnconfirmedSelection)?;
    task.check_capture(binding, key, task.rechecking())?;
    if previous.is_none() && task.checkpoint_serial().is_some() {
        return Err(DomainError::InvalidSharingHistory.into());
    }
    // An explicit first dispatch also uses a full scan. It has no
    // predecessor whose missing final sample could create a gap.
    if previous.is_some()
        || task.execution().generation == ito_domain::Generation::FIRST
        || !task.needs_full_recheck()
    {
        return sample_capture(binding, capture, monotonic_ms, previous);
    }
    let gaps = SharingGaps {
        download: true,
        upload: true,
        active: true,
    };
    let stats = SharingStats::rebuild(initial(binding), 0, 0, 0, gaps)?;
    observe(&stats, capture, monotonic_ms)
}

fn observe(
    stats: &SharingStats,
    capture: &Capture,
    monotonic_ms: u64,
) -> Result<SharingStats, PlanError> {
    let sample = SharingSample {
        binding: stats.last_sample().binding,
        monotonic_ms,
        downloaded_bytes: capture.downloaded_bytes,
        uploaded_bytes: capture.uploaded_bytes,
    };
    Ok(stats.observe_meter(sample, capture.active_ms)?)
}

fn initial(binding: Binding) -> SharingSample {
    SharingSample {
        binding,
        monotonic_ms: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    }
}

fn baseline(binding: Binding, previous: Option<&MeterBaseline>) -> Result<SharingStats, PlanError> {
    let baseline = initial(binding);
    Ok(match previous {
        Some(prior) if prior.stats().last_sample().binding == binding => prior.stats().clone(),
        Some(MeterBaseline::Drained(prior)) => prior.restart(baseline)?,
        Some(MeterBaseline::Open(prior)) => prior.restart_with_gap(baseline)?,
        None if binding.attempt.execution.generation.get() == 1 => SharingStats::new(baseline),
        None => return Err(DomainError::InvalidSharingHistory.into()),
    })
}
