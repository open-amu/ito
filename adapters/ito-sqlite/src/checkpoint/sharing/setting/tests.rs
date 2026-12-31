//! Damage to the fixed-width setting must be reported as corruption even
//! when SQLite would otherwise coerce a flag or fail an array conversion.

use super::*;

fn setting() -> Setting {
    Setting {
        task_id: 1,
        issued_epoch: 2,
        execution_id: 3,
        binding_id: 4,
        manifest_id: 5,
        selection_version: 6,
        control_version: 7,
        serial: 8,
        policy: SharingIntent::new(&SharingPolicy::Always(ito_domain::SharingGoal::CONTINUOUS))
            .bytes(),
        enabled: Some(true),
        needs_recheck: false,
    }
}

// Read a synthetic row so damaged fields reach the decoder even when a
// normal insert would be rejected by the schema.
fn read(
    policy: &[u8],
    digest: &[u8],
    enabled: Option<i64>,
    needs_recheck: i64,
) -> Result<SharingPolicy> {
    let db = Connection::open_in_memory()?;
    let mut query = db.prepare(
        "SELECT 1 AS task_id,2 AS issued_epoch,3 AS execution_id,4 AS binding_id,
                5 AS manifest_id,6 AS selection_version,7 AS control_version,8 AS serial,
                ?1 AS policy,?2 AS digest,?3 AS enabled,?4 AS needs_recheck",
    )?;
    let mut rows = query.query(params![policy, digest, enabled, needs_recheck])?;
    let entry = rows.next()?.expect("one synthetic setting");
    Setting::read(entry).map(|(_, policy)| policy)
}

#[test]
fn a_short_or_oversized_policy_or_digest_is_corruption() {
    let record = setting();
    let digest = record.digest();
    assert_eq!(
        read(&record.policy, &digest, Some(1), 0).expect("intact policy"),
        SharingPolicy::Always(ito_domain::SharingGoal::CONTINUOUS)
    );
    for width in [0, 34, 36] {
        assert!(matches!(
            read(&vec![0; width], &digest, Some(1), 0),
            Err(StoreError::Corrupt)
        ));
    }
    for width in [0, 31, 33] {
        assert!(matches!(
            read(&record.policy, &vec![0; width], Some(1), 0),
            Err(StoreError::Corrupt)
        ));
    }
}

#[test]
fn non_binary_flags_cannot_reuse_the_digest_of_a_true_flag() {
    let record = setting();
    let suspect = Setting {
        enabled: None,
        needs_recheck: true,
        ..setting()
    };
    assert!(read(&suspect.policy, &suspect.digest(), None, 1).is_ok());
    for invalid in [-1, 2, i64::MAX] {
        assert!(matches!(
            read(&record.policy, &record.digest(), Some(invalid), 0),
            Err(StoreError::Corrupt)
        ));
        assert!(matches!(
            read(&suspect.policy, &suspect.digest(), None, invalid),
            Err(StoreError::Corrupt)
        ));
    }
}
