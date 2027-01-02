//! A changed policy encoding cannot quietly weaken a compound goal.

mod admission;

use ito_domain::{SharingCondition::*, SharingGoal, SharingPolicy::*};
use ito_ports::{sharing::SharingIntent, store::StoreFailure};

#[test]
fn policy_roundtrips_preserve_all_operands_and_never_use_sqlites_signed_integer_range() {
    let terms = [
        ActiveMillis(u64::MAX),
        UploadedBytes(1 << 63),
        WantedComplete,
        Ratio {
            uploaded: u64::MAX,
            downloaded: u64::MAX - 1,
        },
    ];
    for goal in [
        SharingGoal::MANUAL_STOP,
        SharingGoal::CONTINUOUS,
        SharingGoal::any(&terms).expect("any"),
        SharingGoal::all(&terms).expect("all"),
    ] {
        for policy in [
            Disabled,
            DuringDownload(goal.clone()),
            Seed(goal.clone()),
            Always(goal.clone()),
        ] {
            let encoded = SharingIntent::new(&policy).bytes();
            assert_eq!(
                SharingIntent::from_bytes(encoded).expect("policy").policy(),
                policy
            );
        }
    }
    let policy = DuringDownload(
        SharingGoal::any(&[Ratio {
            uploaded: 6,
            downloaded: 4,
        }])
        .expect("ratio"),
    );
    let encoded = SharingIntent::new(&policy).bytes();
    assert_eq!(&encoded[..3], &[1, 3, 0]);
    assert_eq!(&encoded[3..19], &[0; 16]);
    assert_eq!(&encoded[19..27], &3u64.to_be_bytes());
    assert_eq!(&encoded[27..], &2u64.to_be_bytes());
}

#[test]
fn unknown_noncanonical_and_partial_thresholds_are_never_interpreted_as_continuous_sharing() {
    let invalid = [
        [0, 2, 0, 0, 0],
        [1, 0, 0, 0, 0],
        [4, 1, 0, 0, 0],
        [2, 5, 0, 0, 0],
        [2, 2, 1, 0, 0],
        [2, 1, 0, 1, 0],
        [3, 3, 0, 0, 0],
        [3, 4, 2, 1, 1],
        [3, 4, 0, 6, 4],
        [1, 3, 1, 1, 0],
        [1, 3, 0, 0, 1],
    ];
    for [phase, rule, completed, numerator, denominator] in invalid {
        let mut encoded = [0; 35];
        encoded[..3].copy_from_slice(&[phase, rule, completed]);
        encoded[26] = numerator;
        encoded[34] = denominator;
        assert!(matches!(
            SharingIntent::from_bytes(encoded),
            Err(StoreFailure::Corrupt)
        ));
    }
}
