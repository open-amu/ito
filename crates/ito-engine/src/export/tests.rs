//! A missing reply can never grant another rename, even if only staging survives.

use super::{ExportDecision, reconcile_export};
use ito_ports::export::{ExportLocation as L, ExportPhase as P};

#[test]
fn both_names_are_reconciled_at_each_durable_cut() {
    use ExportDecision::*;
    for (phase, expected) in [
        (P::Prepared, [Issue, Conflict, Conflict]),
        (P::Publishing, [Conflict, Confirm, Conflict]),
        (P::Published, [Conflict, Readable, Conflict]),
    ] {
        assert_eq!(
            [L::Prepared, L::Published, L::Conflict].map(|fact| reconcile_export(phase, fact)),
            expected
        );
    }
}
