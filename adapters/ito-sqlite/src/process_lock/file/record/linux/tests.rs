//! The fallback compares a whole attachment set within a single boot.
//! A missing observation must never compare equal to another missing one.

use super::*;
use std::os::unix::fs::FileExt;

fn owner() -> ProcessIdentity {
    ProcessIdentity {
        boot: [1; 16],
        pid: 4,
        start: 15,
        pid_namespace: 7,
        boottime_offset_ns: 0,
    }
}

#[test]
fn only_a_complete_owner_on_the_observed_boot_can_use_the_disk() {
    let old = owner();
    let now = ProcessIdentity {
        pid_namespace: 8,
        ..old
    };
    let saved = digest(&[(5, 60)]);
    let permits = |old: ProcessIdentity, now| continuous(&old, &saved, now, || Some(saved));
    assert!(permits(old, Some(now)));
    assert!(!permits(old, None));
    assert!(!permits(
        old,
        Some(ProcessIdentity {
            boot: [2; 16],
            ..now
        })
    ));
    let invalid = ProcessIdentity {
        boot: [0; 16],
        ..old
    };
    assert!(!permits(invalid, Some(invalid)));
    for invalid in [
        ProcessIdentity { pid: 0, ..old },
        ProcessIdentity {
            pid: 1 << 31,
            ..old
        },
        ProcessIdentity { start: 0, ..old },
        ProcessIdentity {
            pid_namespace: 0,
            ..old
        },
    ] {
        assert!(!permits(invalid, Some(now)), "{invalid:?}");
    }
}

#[test]
fn every_device_number_and_sequence_must_match_and_both_readings_must_exist() {
    let original = [(3, 50), (5, 50), (8, 60)];
    let saved = digest(&original);
    let permits = |saved: &[u8], observed| continuous(&owner(), saved, Some(owner()), || observed);
    assert!(permits(&saved, Some(saved)));
    assert!(!permits(&saved, None));
    assert!(!permits(&[0; 32], None));
    assert!(!permits(&[0; 32], Some([0; 32])));
    assert!(!permits(&[0; 32], Some(saved)));
    assert!(!permits(&saved, Some(digest(&original[..2]))));
    for index in 0..original.len() {
        let mut changed = original;
        changed[index].0 += 1;
        assert!(!permits(&saved, Some(digest(&changed))));
        changed = original;
        changed[index].1 += 1;
        assert!(!permits(&saved, Some(digest(&changed))));
    }
}

#[test]
fn an_old_record_or_a_torn_disk_identity_yields_no_prior_coverage() -> Result<()> {
    let file = tempfile::tempfile()?;
    let record = Record::new(0, [2; 16], [3; 32], owner(), Some([4; 32]));
    let mut legacy = record.0[..OWNER_END].to_vec();
    let checksum = Sha256::new()
        .chain_update(b"ito-process-lock-v2")
        .chain_update(&legacy)
        .finalize();
    legacy.extend(checksum);
    file.write_all_at(&legacy, 0)?;
    assert!(Record::previous(&file)?.is_none());
    record.write(&file)?;
    assert!(Record::read(&file)?.as_ref() == Some(&record));
    file.write_all_at(&[5], OWNER_END as u64)?;
    assert!(Record::read(&file)?.is_none());
    Ok(())
}

#[test]
fn only_an_unknown_owner_can_depend_on_the_current_disk_set() -> Result<()> {
    let file = tempfile::tempfile()?;
    file.try_lock().expect("own the record");
    let now = ProcessIdentity::current().expect("current process");
    let other = ProcessIdentity {
        pid_namespace: now.pid_namespace ^ 1,
        ..now
    };
    let mut previous_boot = now;
    previous_boot.boot[0] ^= 1;
    let observed = disk(&file);
    let mut changed = observed.unwrap_or([1; 32]);
    changed[0] ^= 1;
    for saved in [None, Some(changed), observed] {
        let write = |owner| Record::new(0, [1; 16], [2; 32], owner, saved).write(&file);
        write(now)?;
        assert!(matches!(Record::previous(&file), Err(StoreError::Busy)));
        write(previous_boot)?;
        assert!(matches!(
            Record::previous(&file)?,
            Some(Previous::Qualified(_))
        ));
        write(other)?;
        assert_eq!(
            matches!(Record::previous(&file)?, Some(Previous::Qualified(_))),
            saved.is_some() && saved == observed
        );
    }
    Ok(())
}
