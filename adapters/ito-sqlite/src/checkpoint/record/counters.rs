//! The latest native readings and cumulative totals are independent u64
//! values. SQLite INTEGER cannot preserve their full range.

use crate::{Result, StoreError};
use ito_domain::{Binding, SharingGaps, SharingSample, SharingStats};

pub(super) fn encode(stats: &SharingStats) -> [u8; 49] {
    let last = stats.last_sample();
    let fields = [
        last.monotonic_ms,
        last.downloaded_bytes,
        last.uploaded_bytes,
        stats.downloaded_bytes(),
        stats.uploaded_bytes(),
        stats.active_ms(),
    ];
    let mut bytes = [0; 49];
    for (field, output) in fields.into_iter().zip(bytes.as_chunks_mut::<8>().0) {
        output.copy_from_slice(&field.to_be_bytes());
    }
    let gaps = stats.gaps();
    bytes[48] = u8::from(gaps.download)
        | (u8::from(gaps.upload) << 1)
        | (u8::from(gaps.active) << 2)
        | (u8::from(stats.clock_rebased()) << 3);
    bytes
}

pub(super) fn decode(binding: Binding, bytes: &[u8]) -> Result<SharingStats> {
    let (chunks, gaps) = bytes.as_chunks::<8>();
    let ([tick, download, upload, received, sent, active], [mask @ (0..=7 | 15)]) = (chunks, gaps)
    else {
        return Err(StoreError::Corrupt);
    };
    let last = SharingSample {
        binding,
        monotonic_ms: u64::from_be_bytes(*tick),
        downloaded_bytes: u64::from_be_bytes(*download),
        uploaded_bytes: u64::from_be_bytes(*upload),
    };
    let received = u64::from_be_bytes(*received);
    let sent = u64::from_be_bytes(*sent);
    let active = u64::from_be_bytes(*active);
    if *mask == 15 {
        return Ok(SharingStats::rebuild_restored(last, received, sent, active));
    }
    SharingStats::rebuild(
        last,
        received,
        sent,
        active,
        SharingGaps {
            download: mask & 1 != 0,
            upload: mask & 2 != 0,
            active: mask & 4 != 0,
        },
    )
    .map_err(|_| StoreError::Corrupt)
}
