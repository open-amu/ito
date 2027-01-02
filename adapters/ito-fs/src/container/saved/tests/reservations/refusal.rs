//! Failed first transfers cannot grant a checkpoint or alter another
//! occupant. Invalid ranges never turn a reservation into a file.

use super::*;
use ito_ports::files::{ClosedGroup, ManagedWrite};

#[test]
fn invalid_offsets_and_empty_writes_do_not_materialize_a_reservation() {
    let (scratch, base, root) = output();
    let journal = Arc::new(Journal::default());
    root.configure_files(journal.clone(), crate::OpenFiles::new(0))
        .expect("configured");
    let files = reserved(&root, &base, LAST_NONEMPTY + 2);
    let id = files[LAST_NONEMPTY].file_id;
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("select"))
        .expect("install");
    assert_eq!(
        writer.write_payload_at(id, 0, b""),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(
        writer.write_payload_at(id, u64::MAX, b"x"),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(
        writer.read_payload_at(id, u64::MAX, &mut [0]),
        Err(StoreFailure::OutOfRange)
    );
    assert!(!scratch.0.join(paths(&files)[LAST_NONEMPTY]).exists());
    assert!(journal.entries.lock().expect("journal").is_empty());
}

#[test]
fn a_lost_confirmation_cannot_resume_from_a_nonempty_or_substituted_file() {
    for overwritten in [true, false] {
        let (scratch, base, root) = output();
        let journal = Arc::new(Journal::default());
        root.configure_files(journal.clone(), crate::OpenFiles::new(0))
            .expect("configured");
        let files = reserved(&root, &base, LAST_NONEMPTY + 2);
        let id = files[LAST_NONEMPTY].file_id;
        let path = scratch.0.join(paths(&files)[LAST_NONEMPTY]);
        let open = || {
            let mut writer = root.write_handle(&base).expect("writer");
            writer
                .install_payloads(root.pin_payloads(&base, &files).expect("select"))
                .expect("install");
            writer
        };
        *journal.fail.lock().expect("interrupt") = Some(false);
        assert_eq!(
            open().write_payload_at(id, 0, b"first"),
            Err(StoreFailure::OutputFull)
        );
        if !overwritten {
            fs::rename(&path, scratch.0.join("move")).expect("move");
        }
        fs::write(&path, b"external").expect("foreign bytes");
        let mut fresh = open();
        assert_eq!(
            fresh.write_payload_at(id, 0, b"next"),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(fresh.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
        assert_eq!(fs::read(path).expect("foreign"), b"external");
        assert!(journal.entries.lock().expect("unconfirmed").is_empty());
    }
}

#[test]
fn only_a_write_reports_output_pressure_and_preserves_an_unknown_result() {
    let (scratch, base, root) = output();
    let journal = Arc::new(Journal::default());
    root.configure_files(journal.clone(), crate::OpenFiles::new(0))
        .expect("configured");
    let files = reserved(&root, &base, LAST_NONEMPTY + 2);
    let id = files[LAST_NONEMPTY].file_id;
    let path = scratch.0.join(paths(&files)[LAST_NONEMPTY]);
    let open = || {
        let mut writer = root.write_handle(&base).expect("writer");
        writer
            .install_payloads(root.pin_payloads(&base, &files).expect("select"))
            .expect("install");
        writer
    };
    let read_fault = |cause| *journal.read_error.lock().expect("fault") = Some(cause);
    read_fault(StoreFailure::Full);
    assert_eq!(open().payload_length(id), Err(StoreFailure::Full));
    read_fault(StoreFailure::Full);
    assert_eq!(
        open().write_payload_at(id, 0, b"a"),
        Err(StoreFailure::OutputFull)
    );
    read_fault(StoreFailure::OutcomeUnknown);
    assert_eq!(
        open().write_payload_at(id, 0, b"a"),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert!(!path.exists());
    let mut next = open();
    next.write_payload_at(id, 0, b"x").expect("fresh claim");
    next.close().expect("close");
    assert_eq!(fs::read(path).expect("confirmed"), b"x");
}

#[test]
fn only_a_new_lease_can_adopt_a_renamed_member_after_eviction() {
    let (scratch, base, root) = output();
    root.configure_files(Arc::new(Journal::default()), crate::OpenFiles::new(0))
        .expect("floor");
    let files = reserved(&root, &base, 8);
    let id = files[0].file_id;
    let old = scratch.0.join(paths(&files)[0]);
    let new = scratch.0.join("Album/renamed");
    let open = || {
        let mut writer = root.write_handle(&base).expect("writer");
        writer
            .install_payloads(root.pin_payloads(&base, &files).expect("select"))
            .expect("install");
        writer
    };
    let mut writer = open();
    for file in &files[..6] {
        writer
            .write_payload_at(file.file_id, 0, b"a")
            .expect("rotate");
    }
    fs::rename(&old, &new).expect("rename closed file");
    assert_eq!(
        writer.write_payload_at(id, 0, b"b"),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read(&new).expect("untouched"), b"a");
    assert_eq!(writer.close_for_retirement(), Ok(ClosedGroup::ChangedPaths));
    assert_eq!(
        root.locate(&base, &files).expect("observe")[0].as_deref(),
        Some("Album/renamed")
    );
    let mut next = open();
    next.write_payload_at(id, 0, b"c").expect("new lease");
    next.close().expect("close");
    assert_eq!(fs::read(&new).expect("new path"), b"c");
    assert!(!old.exists());
}

#[test]
fn a_pending_reader_observes_one_snapshot_but_first_write_rechecks_claim() {
    use std::sync::atomic::Ordering;
    let (_scratch, base, root) = output();
    let journal = Arc::new(Journal::default());
    root.configure_files(journal.clone(), crate::OpenFiles::new(0))
        .expect("configured");
    let files = reserved(&root, &base, LAST_NONEMPTY + 2);
    let id = files[LAST_NONEMPTY].file_id;
    let mut reader = root.read_group(&base, &files).expect("shared lease");
    for _ in 0..3 {
        assert_eq!(reader.payload_length(id), Ok(0));
        assert_eq!(
            reader.read_payload_at(id, 0, &mut [0]),
            Err(StoreFailure::Unavailable)
        );
    }
    assert_eq!(journal.observations.load(Ordering::Relaxed), 1);
    drop(reader);
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("select"))
        .expect("install");
    assert_eq!(writer.payload_length(id), Ok(Some(0)));
    assert_eq!(writer.payload_length(id), Ok(Some(0)));
    assert_eq!(journal.observations.load(Ordering::Relaxed), 2);
    writer.write_payload_at(id, 0, b"x").expect("first");
    for item in &files[..6] {
        writer
            .write_payload_at(item.file_id, 0, b"a")
            .expect("rotate");
    }
    writer
        .write_payload_at(id, 0, b"b")
        .expect("reopen without another claim");
    writer.close().expect("lease");
    assert_eq!(journal.observations.load(Ordering::Relaxed), 3);
    let mut reader = root.read_group(&base, &files).expect("stale snapshot");
    assert_eq!(reader.payload_length(id), Ok(1));
    let mut out = [0];
    reader
        .read_payload_at(id, 0, &mut out)
        .expect("read confirmed");
    assert_eq!(out, *b"b");
    assert_eq!(journal.observations.load(Ordering::Relaxed), 4);
}
