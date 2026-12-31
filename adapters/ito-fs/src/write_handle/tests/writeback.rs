//! Exercise the real pin, audit and retirement paths with a controlled
//! result on the worker thread. The owner still calls the real sync.

use std::{io, os::windows::fs::FileExt, sync::mpsc::sync_channel};

use ito_ports::{
    files::{FileId, FileKind, FileRoot, ManagedWrite, PayloadRoot, Target},
    store::{ProfileId, StoreFailure::OutcomeUnknown},
};

use super::super::writeback::Writeback;
use crate::{Root, os::identity};

const BATCH: usize = 8 * 1024 * 1024;

fn registered() -> (tempfile::TempDir, Root) {
    let temp = tempfile::tempdir().expect("temporary parent");
    let profile = ProfileId::new(7).expect("profile");
    let root = Root::create_and_register(&temp.path().join("r"), profile).expect("private root");
    (temp, root)
}

fn edge(name: &str) -> Target {
    Target {
        path: name.into(),
        kind: FileKind::Boundary,
    }
}

#[test]
fn a_writeback_handle_can_flush_but_cannot_read_payload_or_boundary_data() {
    let (temp, root) = registered();
    let group = root.prepare(&[edge("edge")]).expect("base");
    let id = FileId::new(3).expect("id");
    let files = root.prepare_payloads(&group, &[id], None).expect("files");
    let mut writer = root.write_handle(&group).expect("writer");
    let pins = root.pin_payloads(&group, &files).expect("selection");
    writer.install_payloads(pins).expect("install");
    let (report, calls) = sync_channel(2);
    writer.writeback = Writeback::with_flush(move |file| {
        file.sync_all()?;
        let read = file.seek_read(&mut [0], 0).map_err(|error| error.kind());
        report.send(read).expect("report access");
        Ok(())
    });

    let data = vec![7; BATCH];
    writer.write_payload_at(id, 0, &data).expect("payload");
    writer.write_boundary_at(0, 0, &data).expect("boundary");
    assert_eq!(writer.payload_length(id), Ok(Some(BATCH as u64)));
    assert_eq!(writer.boundary_length(0), Ok(Some(BATCH as u64)));
    writer.flush().expect("owner sync and audit");
    let mut bytes = [0; 1];
    writer
        .read_payload_at(id, 0, &mut bytes)
        .expect("read payload");
    assert_eq!(bytes, [7]);
    bytes.fill(0);
    writer
        .read_boundary_at(0, 0, &mut bytes)
        .expect("read boundary");
    assert_eq!(bytes, [7]);
    writer.close().expect("release pins");
    let reads: Vec<_> = calls.try_iter().collect();
    assert_eq!(reads, [Err(io::ErrorKind::PermissionDenied); 2]);
    root.close();
    temp.close().expect("release pins");
}

#[test]
fn only_successful_positional_bytes_on_the_same_file_start_early_flushes() {
    let (temp, root) = registered();
    let group = root.prepare(&[edge("left"), edge("right")]).expect("base");
    let mut writer = root.write_handle(&group).expect("writer");
    let (report, calls) = sync_channel(4);
    writer.writeback = Writeback::with_flush(move |file| {
        report
            .send(identity(file).expect("object"))
            .expect("record");
        Ok(())
    });

    let data = vec![1; BATCH - 1];
    writer.write_boundary_at(0, 0, &data).expect("left");
    writer.write_boundary_at(1, 0, &data).expect("right");
    assert!(writer.write_boundary_at(0, u64::MAX, b"x").is_err());
    writer.write_all(1, b"x").expect("legacy append");
    writer.flush().expect("partial batches");
    assert!(calls.try_recv().is_err());

    writer.write_boundary_at(1, 0, b"xy").expect("right batch");
    writer.write_boundary_at(0, 0, b"x").expect("left batch");
    writer
        .write_boundary_at(1, 1, &data)
        .expect("carry one byte");
    writer.close().expect("collect last batch");
    let objects: Vec<_> = calls.try_iter().collect();
    assert_eq!(objects.len(), 3);
    assert!(objects[0] != objects[1]);
    assert!(objects[0] == objects[2]);
    root.close();
    temp.close().expect("release pins");
}

#[test]
fn a_failed_boundary_flush_blocks_the_old_payload_even_without_a_selection_change() {
    let (temp, root) = registered();
    let group = root.prepare(&[edge("edge")]).expect("base");
    let id = FileId::new(3).expect("id");
    let files = root.prepare_payloads(&group, &[id], None).expect("files");
    let mut writer = root.write_handle(&group).expect("writer");
    let pins = root.pin_payloads(&group, &files).expect("selection");
    writer.install_payloads(pins).expect("install");
    writer.write_payload_at(id, 0, b"old").expect("payload");
    writer.writeback = Writeback::with_flush(|_| Err(io::ErrorKind::Other.into()));
    writer
        .write_boundary_at(0, 0, &vec![7; BATCH])
        .expect("staged boundary");

    // Collect the pending failure without a checkpoint or pin exchange.
    assert_eq!(writer.writeback.drain(), Err(OutcomeUnknown));
    assert!(writer.has_payloads());
    let mut bytes = [9; 3];
    assert_eq!(
        writer.read_payload_at(id, 0, &mut bytes),
        Err(OutcomeUnknown)
    );
    assert_eq!(bytes, [0; 3]);
    assert_eq!(writer.write_payload_at(id, 0, b"new"), Err(OutcomeUnknown));
    assert_eq!(writer.flush(), Err(OutcomeUnknown));
    assert_eq!(writer.close(), Err(OutcomeUnknown));
    root.drain(&group).expect("no leaked locks").close();
    root.close();
    temp.close().expect("release pins");
}

#[test]
fn a_failed_early_flush_blocks_checkpoints_and_reselection_until_retirement() {
    let (temp, root) = registered();
    let group = root.prepare(&[edge("edge")]).expect("base");
    let id = FileId::new(3).expect("id");
    let files = root.prepare_payloads(&group, &[id], None).expect("files");
    let pins = || root.pin_payloads(&group, &files).expect("selection");
    let mut writer = root.write_handle(&group).expect("writer");
    writer.install_payloads(pins()).expect("install");
    writer.writeback = Writeback::with_flush(|_| Err(io::ErrorKind::Other.into()));
    writer
        .write_payload_at(id, 0, &vec![7; BATCH])
        .expect("batch");

    assert_eq!(writer.flush(), Err(OutcomeUnknown));
    assert_eq!(writer.flush(), Err(OutcomeUnknown));
    let mut bytes = [9; 2];
    assert_eq!(
        writer.read_payload_at(id, 0, &mut bytes),
        Err(OutcomeUnknown)
    );
    assert_eq!(bytes, [0; 2]);
    bytes.fill(9);
    assert_eq!(
        writer.read_boundary_at(0, 0, &mut bytes),
        Err(OutcomeUnknown)
    );
    assert_eq!(bytes, [0; 2]);
    assert_eq!(writer.write_all(0, b"x"), Err(OutcomeUnknown));
    assert_eq!(writer.write_payload(id, b"x"), Err(OutcomeUnknown));
    assert_eq!(writer.write_boundary_at(0, 0, b"x"), Err(OutcomeUnknown));
    assert_eq!(writer.write_payload_at(id, 0, b"x"), Err(OutcomeUnknown));
    assert_eq!(writer.install_payloads(pins()), Err(OutcomeUnknown));
    assert!(!writer.has_payloads());
    assert_eq!(writer.detach_payloads(), Err(OutcomeUnknown));
    assert_eq!(writer.close(), Err(OutcomeUnknown));
    root.drain(&group).expect("no leaked locks").close();
    root.close();
    temp.close().expect("release pins");
}
