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
        let unlimited = 0x8000_0000;
        let rates = [
            0,
            1,
            edge - 1,
            edge,
            unlimited - 1,
            unlimited,
            unlimited + 1,
            u32::MAX,
        ];
        let valid = |n| (1..edge).contains(&n) || n == unlimited;
        let ceiling = |n| (n != unlimited).then_some(n);
        for download in rates {
            for upload in rates {
                let raw = Actual {
                    connections,
                    download,
                    upload,
                };
                let limits = (connections, download, upload);
                let expected = if limits == (0, 0, 0) {
                    Ok(None)
                } else if (1..=cap).contains(&connections) && valid(download) && valid(upload) {
                    Ok(Some((connections, ceiling(download), ceiling(upload))))
                } else {
                    Err(NativeError::Protocol)
                };
                assert_eq!(raw.decode().map(Transport::limits), expected, "{limits:?}");
            }
        }
    }
}
