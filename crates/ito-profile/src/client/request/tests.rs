//! A persisted request has to remain readable across process restarts and
//! must never silently acquire a different history through truncation.

use super::ProfileRequest;
use crate::{ProfileId, WindowId};
use ito_ports::store::{History, StoreEpoch};
use std::num::NonZeroU64;

#[test]
fn the_original_window_and_its_request_key_survive_a_round_trip() {
    let window = WindowId {
        history: History {
            profile: ProfileId::new(17).expect("profile"),
            epoch: StoreEpoch::new(23).expect("history"),
        },
        serial: NonZeroU64::new(511).expect("window"),
    };
    let expected = [
        0, 0, 0, 0, 0, 0, 0, 17, 0, 0, 0, 0, 0, 0, 0, 23, 0, 0, 0, 0, 0, 0, 1, 255,
    ];
    let key = ProfileRequest::from_window(window).expect("key");
    assert_eq!(key.to_bytes(), expected);
    assert_eq!(ProfileRequest::from_bytes(expected), Some(key));
}

#[test]
fn zero_fields_and_values_outside_the_request_key_space_are_rejected() {
    let mut original = [0; 24];
    original[7] = 1;
    original[15] = 2;
    original[23] = 3;
    for position in [7, 15, 23] {
        let mut malformed = original;
        malformed[position] = 0;
        assert_eq!(ProfileRequest::from_bytes(malformed), None);
    }
    for position in [12, 19] {
        let mut malformed = original;
        malformed[position] = 0x80;
        assert_eq!(ProfileRequest::from_bytes(malformed), None);
    }
}
