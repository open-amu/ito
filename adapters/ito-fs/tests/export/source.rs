//! A clone can save data writes only under shared custody of the original
//! group. Independently verified bytes still decide the expected digest.

use super::*;
use ito_ports::files::{FileId, FileKind, FileRoot, PayloadRoot, Target};

#[test]
fn a_live_writer_or_overlong_payload_cannot_supply_a_copy_and_a_copy_is_independent() {
    let scratch = Scratch::new();
    let target = scratch.target();
    let root = Root::register_downloads(
        &scratch.0.join("source"),
        ProfileId::new(8).expect("profile"),
    )
    .expect("source");
    let base = root
        .prepare(&[Target {
            path: "control".into(),
            kind: FileKind::Control,
        }])
        .expect("base");
    let mut writer = root.write_handle(&base).expect("writer");
    let file_id = FileId::new(7).expect("payload");
    let guard = root.guard_payloads(&base).expect("admission");
    let files = root
        .prepare_payloads(&base, &[file_id], None)
        .expect("reserve");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("install");
    guard.close();
    writer.write_payload_at(file_id, 0, COPY).expect("download");
    let stage = |length| target.stage_from(token(), &root, &base, &files, file_id, length);
    let length = COPY.len() as u64;
    assert_eq!(stage(length).err(), Some(StoreFailure::Busy));
    writer.close().expect("retire");
    assert!(stage(length - 1).is_err());
    let mut interrupted = stage(length).expect("private candidate");
    interrupted.append(&COPY[..3]).expect("partial grant");
    interrupted
        .cancel()
        .expect("release only the cloned sibling");
    assert_eq!(
        fs::read_dir(scratch.0.join("out")).expect("clean").count(),
        0
    );
    let bad_copy = ExportTarget::open(
        &scratch.path().with_file_name("oversize"),
        &scratch.database(),
    )
    .expect("independent target");
    let mut oversized = bad_copy
        .stage_from(
            ExportTarget::new_token().expect("other"),
            &root,
            &base,
            &files,
            file_id,
            length,
        )
        .expect("other trial");
    oversized.append(COPY).expect("all reported bytes");
    assert_eq!(oversized.append(b"x"), Err(StoreFailure::OutOfRange));
    assert_eq!(oversized.finish(), Err(StoreFailure::InvalidPlan));
    assert_eq!(
        bad_copy
            .stage_from(token(), &root, &base, &files, file_id, length)
            .err(),
        Some(StoreFailure::RequestConflict)
    );
    assert!(!scratch.path().exists());
    let mut copy = stage(length).expect("same volume");
    copy.append(COPY).expect("verified bytes");
    let proof = copy.finish().expect("sync");
    assert_eq!(
        target.inspect(&proof, || Ok(())),
        Ok(ExportLocation::Prepared)
    );
    target
        .publish(&proof, || Ok(()), || Ok(()))
        .expect("publish");
    assert_eq!(fs::read(scratch.path()).expect("export"), COPY);
    fs::write(scratch.path(), b"changed").expect("edit published copy");
    let mut writer = root.write_handle(&base).expect("write lock returned");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("original"))
        .expect("install");
    let mut read = vec![0; COPY.len()];
    writer
        .read_payload_at(file_id, 0, &mut read)
        .expect("source");
    assert_eq!(read, COPY);
    writer.close().expect("close");
    root.drain(&base).expect("no surviving group").close();
    root.close();
}
