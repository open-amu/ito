//! Check every zero-field combination and both sides of each physical ceiling.

use super::*;
use core::mem::{offset_of, size_of};

#[test]
fn a_partial_or_out_of_range_receipt_never_decodes_as_closed() {
    assert_eq!(size_of::<Actual>(), 12);
    assert_eq!(offset_of!(Actual, download), 4);
    assert_eq!(offset_of!(Actual, upload), 8);
    let cap = Transport::MAX_SESSION_CONNECTIONS;
    for connections in [0, 1, cap, cap + 1, u32::MAX] {
        let edge = crate::Transport::MAX_RATE + 1;
        for download in [0, 1, edge - 1, edge, u32::MAX] {
            for upload in [0, 1, edge - 1, edge, u32::MAX] {
                let raw = Actual {
                    connections,
                    download,
                    upload,
                };
                let limits = (connections, download, upload);
                let expected = if limits == (0, 0, 0) {
                    Ok(None)
                } else if (1..=cap).contains(&connections)
                    && (1..edge).contains(&download)
                    && (1..edge).contains(&upload)
                {
                    Ok(Some(limits))
                } else {
                    Err(NativeError::Protocol)
                };
                assert_eq!(raw.decode().map(Transport::limits), expected, "{limits:?}");
            }
        }
    }
}
