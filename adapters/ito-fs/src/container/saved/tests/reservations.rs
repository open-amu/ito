//! Reservation is not write authority. Recovery must finish binding the
//! marked empty object before any data can reach it.

mod interruption;
pub(in crate::container::saved) use interruption::{after_creation, before_stamp, before_write};
mod pressure;
mod refusal;
use super::*;
use ito_ports::files::{ManagedRead, MaterializationStore, OPEN_FILES};
use std::{collections::BTreeMap, num::NonZeroU128, sync::Mutex};

const LAST_NONEMPTY: usize = 255;

#[derive(Default)]
struct Journal {
    entries: Mutex<BTreeMap<u128, NonZeroU128>>,
    fail: Mutex<Option<bool>>,
    observations: std::sync::atomic::AtomicUsize,
    read_error: Mutex<Option<StoreFailure>>,
}

impl MaterializationStore for Journal {
    fn materialize(
        &self,
        _base: &Manifest,
        payload: &Payload,
        observed: Option<NonZeroU128>,
    ) -> Result<Option<NonZeroU128>> {
        if observed.is_none() {
            self.observations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if observed.is_none()
            && let Some(error) = self.read_error.lock().expect("read fault").take()
        {
            return Err(error);
        }
        let id = payload.artifact.identity.get();
        let mut entries = self.entries.lock().expect("journal");
        if let Some(number) = observed {
            let interrupt = self.fail.lock().expect("interruption").take();
            if interrupt == Some(false) {
                return Err(StoreFailure::Full);
            }
            if entries.get(&id).is_some_and(|old| *old != number) {
                return Err(StoreFailure::Unauthorized);
            }
            entries.insert(id, number);
            if interrupt == Some(true) {
                return Err(StoreFailure::OutcomeUnknown);
            }
        }
        Ok(entries.get(&id).copied())
    }
}

fn reserved(root: &Root, base: &Manifest, count: usize) -> Vec<Payload> {
    let names = PayloadNames {
        reserved: Vec::new(),
        folder: None,
        files: (1..=count)
            .map(|i| FileName {
                file_id: FileId::new(i as u64).expect("id"),
                bytes: u64::from(i != count),
                path: format!("Album/{i}"),
            })
            .collect(),
    };
    let ids = names
        .files
        .iter()
        .map(|item| item.file_id)
        .collect::<Vec<_>>();
    root.prepare_payloads(base, &ids, Some(&names))
        .expect("reservations")
}

#[test]
fn no_creation_on_read_and_no_data_before_confirmation_even_after_lost_replies() {
    for committed in [false, true] {
        let (scratch, base, root) = output();
        let journal = Arc::new(Journal::default());
        root.configure_files(journal.clone(), crate::OpenFiles::new(0))
            .expect("small pool");
        let files = reserved(&root, &base, LAST_NONEMPTY + 2);
        let target = &files[LAST_NONEMPTY];
        let id = target.file_id;
        let saved = target.saved.as_ref().expect("reserved");
        assert_eq!(saved.inode, None);
        let path = scratch.0.join(&saved.path);
        assert!(!path.exists());
        assert!(
            scratch.0.join(paths(&files)[LAST_NONEMPTY + 1]).is_file(),
            "empty member"
        );
        let mut reader = root.read_group(&base, &files).expect("leased");
        assert_eq!(reader.payload_length(id), Ok(0));
        let mut byte = [1];
        assert_eq!(
            reader.read_payload_at(id, 0, &mut byte),
            Err(StoreFailure::Unavailable)
        );
        assert_eq!(byte, [0]);
        assert!(!path.exists());
        drop(reader);
        let install = || {
            let mut writer = root.write_handle(&base).expect("writer");
            writer
                .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
                .expect("select");
            assert!(root.pinned_payloads() <= 2);
            writer
        };
        let mut writer = install();
        *journal.fail.lock().expect("interrupt") = Some(committed);
        let expected = if committed {
            StoreFailure::OutcomeUnknown
        } else {
            StoreFailure::OutputFull
        };
        assert_eq!(writer.write_payload_at(id, 0, b"first"), Err(expected));
        drop(writer);
        assert_eq!(fs::read(&path).expect("empty stamped"), b"");
        let mut writer = install();
        writer.write_payload_at(id, 0, b"retry").expect("confirmed");
        writer.flush().expect("seal");
        drop(writer);
        assert_eq!(fs::read(&path).expect("stored"), b"retry");
        let mut reader = root.read_group(&base, &files).expect("stale manifest");
        assert_eq!(reader.payload_length(id), Ok(5));
        reader
            .read_payload_at(id, 2, &mut byte)
            .expect("normal reopen");
        assert_eq!(byte, *b"t");
        drop(reader);
        let mut writer = install();
        fs::rename(&path, scratch.0.join("old")).expect("unlinked claim");
        assert_eq!(
            writer.write_payload_at(id, 0, b"wrong"),
            Err(StoreFailure::Unauthorized)
        );
        assert!(!path.exists());
    }
}

#[test]
fn a_reserved_path_cannot_adopt_or_overwrite_an_existing_unmarked_file() {
    let (scratch, base, root) = output();
    let journal = Arc::new(Journal::default());
    root.configure_files(journal.clone(), crate::OpenFiles::new(0))
        .expect("minimum allowance");
    let files = reserved(&root, &base, LAST_NONEMPTY + 2);
    let target = &files[LAST_NONEMPTY];
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("select");
    let path = scratch.0.join(paths(&files)[LAST_NONEMPTY]);
    fs::write(&path, b"stranger").expect("occupy");
    assert_eq!(
        writer.write_payload_at(target.file_id, 0, b"never"),
        Err(StoreFailure::Unauthorized)
    );
    assert!(journal.entries.lock().expect("empty").is_empty());
    assert_eq!(fs::read(&path).expect("foreign"), b"stranger");
}

#[test]
fn pending_files_and_subdirectories_compete_for_the_same_spellings() {
    let (scratch, base, root) = output();
    root.configure_files(Arc::new(Journal::default()), crate::OpenFiles::new(0))
        .expect("configure");
    let mut names = vec!["Book/other"; LAST_NONEMPTY];
    names.extend([
        "Book/Name",
        "Book/name",
        "Book/Name/page",
        "Book/name(1)/page",
        "Book/Name/page",
    ]);
    let input = names
        .into_iter()
        .enumerate()
        .map(|(i, path)| (i as u64 + 1, path))
        .collect::<Vec<_>>();
    let files = reserve(&root, &base, None, &input).expect("reserve");
    let paths = paths(&files);
    assert_eq!(
        paths[LAST_NONEMPTY - 1],
        format!("Book/other({})", LAST_NONEMPTY - 1)
    );
    assert_eq!(
        paths[LAST_NONEMPTY..],
        [
            "Book/Name",
            "Book/name(1)",
            "Book/Name(2)/page",
            "Book/name(1)(1)/page",
            "Book/Name(2)/page(1)"
        ]
    );
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("select");
    for item in &files[LAST_NONEMPTY..] {
        writer
            .write_payload_at(item.file_id, 0, b"ok")
            .expect("distinct");
    }
    writer.close().expect("release");
    for path in &paths[LAST_NONEMPTY..] {
        assert_eq!(fs::read(scratch.0.join(path)).expect("contents"), b"ok");
    }
}

#[test]
fn a_flat_album_creates_only_the_initial_batch_and_empty_members_within_budget() {
    let (scratch, base, root) = output();
    root.configure_files(Arc::new(Journal::default()), crate::OpenFiles::new(0))
        .expect("configure");
    let total = 100_000;
    let start = std::time::Instant::now();
    let files = reserved(&root, &base, total);
    eprintln!("reserved {total} paths in {:?}", start.elapsed());
    assert_eq!(files.len(), total);
    assert_eq!(
        fs::read_dir(scratch.0.join("Album"))
            .expect("entries")
            .count(),
        17
    );
    assert_eq!(
        files
            .iter()
            .filter(|file| file.saved.as_ref().expect("claim").inode.is_some())
            .count(),
        17
    );
    let mut writer = root.write_handle(&base).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
        .expect("install");
    let last = files[total - 2].file_id;
    writer
        .write_payload_at(last, 0, b"x")
        .expect("first data at tail");
    assert!(root.pinned_payloads() <= 3);
    writer.close().expect("close");
    assert_eq!(
        fs::read_dir(scratch.0.join("Album"))
            .expect("entries")
            .count(),
        18
    );
}

#[test]
fn concurrent_roots_return_unused_grants_when_detached_or_cancelled() {
    let (_a, base, first) = output();
    let (_b, other, second) = output();
    let extra = crate::OpenFiles::new(8);
    for root in [&first, &second] {
        root.configure_files(Arc::new(Journal::default()), extra.clone())
            .expect("configured");
    }
    let files = reserved(&first, &base, 32);
    let more = reserved(&second, &other, 32);
    let mut writer = first.write_handle(&base).expect("writer");
    writer
        .install_payloads(first.pin_payloads(&base, &files).expect("select"))
        .expect("install");
    assert_eq!(first.pinned_payloads(), 10);
    let reader = second.read_group(&other, &more).expect("progress on floor");
    assert_eq!(second.pinned_payloads(), 2);
    drop(reader);
    writer.detach_payloads().expect("release credits");
    assert_eq!(first.pinned_payloads(), 0);
    let group = second.pin_payloads(&other, &more).expect("reclaimed");
    assert_eq!(second.pinned_payloads(), 10);
    drop(group);
    let old = first.pin_payloads(&base, &files[..6]).expect("old");
    let new = first.pin_payloads(&base, &files[6..]).expect("new");
    assert_eq!(first.pinned_payloads(), 12);
    writer.install_payloads(old).expect("install old");
    writer.install_payloads(new).expect("replace");
    assert_eq!(first.pinned_payloads(), 6);
    writer.close().expect("release all");
    let _reader = second
        .read_group(&other, &more)
        .expect("reclaimed after close");
    assert_eq!(second.pinned_payloads(), 10);
}

#[test]
fn two_storage_pages_are_created_together_while_larger_groups_defer_nonempty_files() {
    for total in [256, 257, 130] {
        let (scratch, base, root) = output();
        let journal = Arc::new(Journal::default());
        root.configure_files(journal.clone(), crate::OpenFiles::new(OPEN_FILES))
            .expect("pool");
        let files = reserved(&root, &base, total);
        let initial = if total <= 256 { total } else { 17 };
        assert_eq!(
            fs::read_dir(scratch.0.join("Album"))
                .expect("entries")
                .count(),
            initial,
            "{total}"
        );
        for (i, file) in files.iter().enumerate() {
            let created = total <= 256 || i < 16 || i + 1 == total;
            assert_eq!(file.saved.as_ref().expect("saved").inode.is_some(), created);
        }
        let mut writer = root.write_handle(&base).expect("writer");
        writer
            .install_payloads(root.pin_payloads(&base, &files).expect("pins"))
            .expect("install");
        assert!(root.pinned_payloads() < OPEN_FILES);
        writer
            .write_payload_at(files[total - 2].file_id, 0, b"x")
            .expect("tail");
        writer.close().expect("release");
        assert_eq!(
            journal.entries.lock().expect("journal").len(),
            usize::from(total == 257)
        );
        assert_eq!(root.pinned_payloads(), 0);
    }
}
