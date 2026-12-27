//! This benchmark has no test harness. Check the worker protocol before creating a file.

use super::{Workload, parse};

pub(super) fn verify() {
    explicit_batches_are_distinct_from_the_original_workloads();
    only_the_scattered_helper_accepts_a_supported_batch();
}

fn explicit_batches_are_distinct_from_the_original_workloads() {
    assert_eq!(parse("C 50"), Some(("C", 50, Workload::Append)));
    assert_eq!(
        parse("B 150 scattered"),
        Some(("B", 150, Workload::Scattered))
    );
    for rate in [50, 150] {
        for mib in [128, 32, 8] {
            let input = format!("B {rate} scattered {mib}");
            assert_eq!(parse(&input), Some(("B", rate, Workload::Batch(mib))));
        }
    }
}

fn only_the_scattered_helper_accepts_a_supported_batch() {
    for input in [
        "B 150 32",
        "A 150 scattered 32",
        "C 150 scattered 32",
        "B 151 scattered 32",
        "B 150 scattered 0",
        "B 150 scattered 16",
        "B 150 scattered 08",
        "B 150 scattered 32 8",
    ] {
        assert!(parse(input).is_none(), "{input}");
    }
}
