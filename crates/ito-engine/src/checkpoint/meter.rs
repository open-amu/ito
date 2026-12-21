//! Account only the native deltas on this writer. After a handoff the
//! preceding sample must also prove the original writer had drained.

use crate::PlanError;
use ito_domain::{Binding, DomainError, SharingSample, SharingStats};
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
    let sample = SharingSample {
        binding,
        monotonic_ms,
        downloaded_bytes: capture.downloaded_bytes,
        uploaded_bytes: capture.uploaded_bytes,
    };
    Ok(stats.observe_meter(sample, capture.active_ms)?)
}

fn baseline(binding: Binding, previous: Option<&MeterBaseline>) -> Result<SharingStats, PlanError> {
    let baseline = SharingSample {
        binding,
        monotonic_ms: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    Ok(match previous {
        Some(prior) if prior.stats().last_sample().binding == binding => prior.stats().clone(),
        Some(MeterBaseline::Drained(prior)) => prior.restart(baseline)?,
        Some(MeterBaseline::Open(prior)) => prior.restart_with_gap(baseline)?,
        None if binding.attempt.execution.generation.get() == 1 => SharingStats::new(baseline),
        None => return Err(DomainError::InvalidSharingHistory.into()),
    })
}
