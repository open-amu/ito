//! Keep one writer and one base locked across bounded batches. Report only
//! transfers verified through freshly opened pins after all batches detached.

use super::BLOCK;
use ito_contracts::ManagedDir;
use ito_fs::{Root, WriteHandle};
use ito_ports::{
    files::{
        FileId, FileKind, FileRoot, ManagedWrite, Manifest, Payload, PayloadNames, PayloadRoot,
        Target,
    },
    sources::FileName,
    store::{ProfileId, StoreFailure},
};
use sha2::{Digest, Sha256};
use std::{io::Read, time::Instant};

const BATCH: usize = 128;
const SECOND: u64 = BLOCK as u64;
const LENGTH: u64 = 2 * SECOND;

fn request() -> Result<(&'static str, usize), StoreFailure> {
    if std::env::args_os().len() != 2 {
        return Err(StoreFailure::InvalidPlan);
    }
    // One byte beyond the longest line distinguishes EOF from any trailer.
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take(13)
        .read_to_end(&mut input)
        .map_err(|_| StoreFailure::Unavailable)?;
    match input.as_slice() {
        b"normal 256\n" => Ok(("normal", 256)),
        b"audit 256\n" => Ok(("audit", 256)),
        b"normal 2000\n" => Ok(("normal", 2000)),
        b"audit 2000\n" => Ok(("audit", 2000)),
        _ => Err(StoreFailure::InvalidPlan),
    }
}

fn prepare(root: &Root, base: &Manifest, files: usize) -> Result<Vec<Payload>, StoreFailure> {
    let guard = root.guard_payloads(base)?;
    let mut payloads = Vec::with_capacity(files);
    let ids: Vec<_> = (1..=files as u64)
        .map(|slot| FileId::new(slot).expect("one-based slot"))
        .collect();
    let mut names = PayloadNames {
        files: Vec::with_capacity(BATCH),
        folder: None,
        reserved: Vec::with_capacity(files),
    };
    for (batch, missing) in ids.chunks(BATCH).enumerate() {
        names.files.clear();
        names.files.extend(missing.iter().map(|&file_id| FileName {
            file_id,
            path: format!("Album/{batch:02}/{:04}", file_id.get()),
            bytes: LENGTH,
        }));
        let allocated = root.prepare_payloads(base, missing, Some(&names))?;
        if allocated.len() != missing.len() {
            return Err(StoreFailure::Corrupt);
        }
        for (payload, name) in allocated.iter().zip(&names.files) {
            let saved = payload.saved.as_ref().ok_or(StoreFailure::Corrupt)?;
            if payload.file_id != name.file_id || saved.path != name.path {
                return Err(StoreFailure::Corrupt);
            }
            names
                .reserved
                .push(Sha256::digest(saved.path.as_bytes()).into());
        }
        names.reserved.sort_unstable();
        names.folder = Some("Album".into());
        payloads.extend(allocated);
    }
    guard.close();
    Ok(payloads)
}

fn block(file_id: FileId, offset: u64) -> [u8; BLOCK] {
    // Disjoint fields for the one-based slot, block offset and word index.
    let prefix = (file_id.get() << 32) | offset;
    let mut bytes = [0; BLOCK];
    for (index, word) in bytes.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        word.copy_from_slice(&(prefix | index as u64).to_le_bytes());
    }
    bytes
}

fn verify(writer: &mut WriteHandle, file_id: FileId) -> Result<(), StoreFailure> {
    if writer.payload_length(file_id)? != Some(LENGTH) {
        return Err(StoreFailure::Corrupt);
    }
    let mut bytes = [0; BLOCK];
    for offset in [0, SECOND] {
        writer.read_payload_at(file_id, offset, &mut bytes)?;
        if bytes != block(file_id, offset) {
            return Err(StoreFailure::Corrupt);
        }
    }
    Ok(())
}

fn measure() -> Result<(), StoreFailure> {
    let (arm, files) = request()?;
    let audit = arm == "audit";
    let cwd = std::env::current_dir().map_err(|_| StoreFailure::Unavailable)?;
    if cwd
        .read_dir()
        .map_err(|_| StoreFailure::Unavailable)?
        .next()
        .is_some()
    {
        return Err(StoreFailure::InvalidPlan);
    }
    let directory = ManagedDir::new_in(&cwd).map_err(|_| StoreFailure::Unavailable)?;
    let root = Root::register_downloads(directory.path(), ProfileId::new(1).expect("profile"))?;
    let base = root.prepare(&[Target {
        path: "control".into(),
        kind: FileKind::Control,
    }])?;
    let mut writer = root.write_handle(&base)?;
    let start = Instant::now();
    let payloads = prepare(&root, &base, files)?;
    let prepare_ns = start.elapsed().as_nanos();

    let mut first_ns = Vec::with_capacity(files);
    let mut second_ns = Vec::with_capacity(files);
    let batches = files.div_ceil(BATCH);
    let mut pin_ns = Vec::with_capacity(batches);
    let mut install_ns = Vec::with_capacity(batches);
    let mut detach_ns = Vec::with_capacity(batches);
    let mut reopen_ns = Vec::with_capacity(batches);
    for batch in payloads.chunks(BATCH) {
        let start = Instant::now();
        let pins = root.pin_payloads(&base, batch)?;
        pin_ns.push(start.elapsed().as_nanos());
        let start = Instant::now();
        writer.install_payloads(pins)?;
        install_ns.push(start.elapsed().as_nanos());
        for payload in batch {
            let file_id = payload.file_id;
            let first = block(file_id, 0);
            let second = block(file_id, SECOND);
            let start = Instant::now();
            writer.write_payload_at(file_id, 0, &first)?;
            first_ns.push(start.elapsed().as_nanos());
            if audit {
                writer.invalidate_payload_audit(file_id);
            }
            let start = Instant::now();
            writer.write_payload_at(file_id, SECOND, &second)?;
            second_ns.push(start.elapsed().as_nanos());
        }
        let start = Instant::now();
        writer.detach_payloads()?;
        detach_ns.push(start.elapsed().as_nanos());
    }

    let mut verified = 0_usize;
    for batch in payloads.chunks(BATCH) {
        let start = Instant::now();
        writer.install_payloads(root.pin_payloads(&base, batch)?)?;
        reopen_ns.push(start.elapsed().as_nanos());
        for payload in batch {
            verify(&mut writer, payload.file_id)?;
            verified = verified.checked_add(1).ok_or(StoreFailure::OutOfRange)?;
        }
        writer.detach_payloads()?;
    }
    writer.close()?;
    root.drain(&base)?.close();
    root.close();
    directory.close().map_err(|_| StoreFailure::Unavailable)?;
    println!(
        "{{\"arm\":\"{arm}\",\"files\":{files},\"batch\":{BATCH},\"block_bytes\":{BLOCK},\
         \"verified\":{verified},\"prepare_ns\":{prepare_ns},\"first_ns\":{first_ns:?},\
         \"second_ns\":{second_ns:?},\"pin_ns\":{pin_ns:?},\"install_ns\":{install_ns:?},\
         \"detach_ns\":{detach_ns:?},\"reopen_ns\":{reopen_ns:?}}}"
    );
    Ok(())
}

pub(super) fn run() {
    if let Err(error) = measure() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
