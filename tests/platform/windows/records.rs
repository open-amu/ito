//! Decode the NTFS records and streams independently of the adapter's reader.

use std::fs;

use super::*;

fn id(path: &Path) -> [u8; 16] {
    handles::identity(&pin(path))
        .expect("file identity")
        .1
        .to_be_bytes()
}

fn stream(path: &Path, name: &str) -> Vec<u8> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(name);
    fs::read(stream).expect("named stream")
}

#[test]
fn an_ownerless_download_tree_with_a_root_stream_cannot_be_adopted() {
    let temp = ito_contracts::ManagedDir::new().expect("private root");
    let path = temp.path();
    let root = Root::register_downloads(path, profile()).expect("register");
    let token = root.identity().expect("token").get();
    root.close();
    fs::remove_dir(path.join(".ito")).expect("lose internals");
    fs::remove_file(path.join(".ito-owner")).expect("lose seal");
    let nested = path.join("new");
    assert_eq!(
        Root::register_downloads(&nested, profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(!nested.try_exists().expect("no nested downloads"));
    assert_eq!(
        Root::open_downloads(path).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        Root::register_downloads(path, profile()).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(fs::read_dir(path).expect("no repair").count(), 0);
    assert_eq!(stream(path, ":ito.root.v1:$DATA"), token.to_be_bytes());
}

#[test]
fn a_conflict_on_the_record_bytes_does_not_invalidate_the_seal() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let token = root.identity().expect("verified");
    let seal = File::open(temp.path().join(".ito-owner")).expect("seal");
    handles::lock(&seal, 0, true).expect("external lock");
    assert_eq!(root.identity(), Err(StoreFailure::Busy));
    drop(seal);
    assert_eq!(root.identity(), Ok(token));
}

#[test]
fn registration_uses_a_persistent_private_lock_for_the_full_identity() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let (volume, object) = handles::identity(&pin(temp.path())).expect("identity");
    let folder = handles::local_app_data()
        .expect("known folder")
        .join("Ito/fs-locks");
    ito_winfs_sys::check_private(&pin(&folder)).expect("private lock directory");
    let path = folder.join(format!("{volume:016x}-{object:032x}.lock"));
    let lock = File::open(&path).expect("lock file");
    ito_winfs_sys::check_private(&lock).expect("private lock file");
    handles::verify_exclusion(&lock).expect("registration byte");
    let original = id(&path);
    let ancestor = temp.path().parent().expect("parent");
    let (volume, object) = handles::identity(&pin(ancestor)).expect("ancestor");
    let shared = File::open(folder.join(format!("{volume:016x}-{object:032x}.lock")))
        .expect("ancestor lock");
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let reader = root.reader(&group, 0).expect("reader");
    root.close();
    handles::lock(&lock, 0, true).expect("registration released");
    assert_eq!(
        handles::lock(&shared, 0, true)
            .expect_err("child lease")
            .raw_os_error(),
        Some(33)
    );
    drop(reader);
    handles::lock(&shared, 0, true).expect("ancestor released");
    drop(shared);
    assert_eq!(
        Root::register(temp.path(), profile()).err(),
        Some(StoreFailure::Busy)
    );
    drop(lock);
    Root::register(temp.path(), profile())
        .expect("reopen")
        .close();
    assert_eq!(id(&path), original);
}

#[test]
fn a_conflicting_data_lock_clears_the_read_and_allows_reconciliation() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root
        .prepare(&[Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        }])
        .expect("prepare");
    let mut writer = root.write_handle(&group).expect("writer");
    writer.write_boundary_at(0, 0, b"data").expect("write");
    let file = File::open(temp.path().join(group.name()).join("edge")).expect("edge");
    handles::lock(&file, 0, true).expect("external lock");
    let mut data = [1; 4];
    assert_eq!(
        writer.read_boundary_at(0, 0, &mut data),
        Err(StoreFailure::Busy)
    );
    assert_eq!(data, [0; 4]);
    drop(file);
    writer.read_boundary_at(0, 0, &mut data).expect("retry");
    assert_eq!(&data, b"data");
    writer.close().expect("sync");
}

#[test]
fn windows_seal_lease_and_streams_bind_full_width_identities() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let path = temp.path();
    let token = root.identity().expect("token").get();
    let serial = handles::identity(&pin(path)).expect("root identity").0;
    assert_eq!(stream(path, ":ito.root.v1:$DATA"), token.to_be_bytes());
    let seal = path.join(".ito-owner");
    let mut expected = b"ito-root-win-v1".to_vec();
    expected.extend(profile().get().to_be_bytes());
    expected.extend(serial.to_be_bytes());
    expected.extend([1, 0, 0, 0, 0, 0, 0, 0]);
    expected.extend(token.to_be_bytes());
    expected.extend(id(path));
    expected.extend(id(&seal));
    assert_eq!(fs::read(&seal).expect("owner seal"), expected);

    let group = root.prepare(&[payload("dir/µ")]).expect("prepare");
    let name = group.name();
    let lease = path.join(format!(".ito-lease-{name}"));
    let mut record = b"ito-group-win-v1".to_vec();
    record.extend(id(&lease));
    record.extend(token.to_be_bytes());
    let text = format!(
        "{name}/1/0/payload/{:032x}/dir/µ",
        group.artifacts[0].identity.get()
    );
    record.extend(text.as_bytes());
    record.push(b'\n');
    assert_eq!(fs::read(lease).expect("lease"), record);
    let container = path.join(&name);
    for (object, stamp) in [
        (container.clone(), format!("container/{token:032x}/{name}")),
        (container.join("dir/µ"), text),
    ] {
        let mut expected = id(&object).to_vec();
        expected.extend(stamp.as_bytes());
        assert_eq!(stream(&object, ":ito.artifact.v1:$DATA"), expected);
    }
}

#[test]
fn replacement_with_copied_or_missing_stream_cannot_authorize_a_reader() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let path = temp.path().join(group.name()).join("video");
    let saved = path.with_file_name("saved");
    fs::rename(&path, &saved).expect("retain the original");
    fs::copy(&saved, &path).expect("copy including streams");
    let name = ":ito.artifact.v1:$DATA";
    assert_eq!(stream(&path, name), stream(&saved, name));
    assert_eq!(
        root.reader(&group, 0).err(),
        Some(StoreFailure::Unauthorized)
    );
    fs::remove_file(&path).expect("remove test copy");
    fs::write(&path, b"").expect("plain replacement");
    assert_eq!(
        root.reader(&group, 0).err(),
        Some(StoreFailure::Unauthorized)
    );
}

#[test]
fn a_live_pin_rejects_exclusive_access_and_a_busy_stamp_blocks_the_next_audit() {
    use ito_ports::files::{FileId, PayloadRoot};

    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root
        .prepare(&[Target {
            kind: FileKind::Boundary,
            path: "edge".into(),
        }])
        .expect("group");
    let selected = FileId::new(1).expect("file");
    let files = root
        .prepare_payloads(&group, &[selected], None)
        .expect("payload");
    let path = temp
        .path()
        .join(group.name())
        .join(&files[0].artifact.target.path);
    let mut writer = root.write_handle(&group).expect("writer");
    writer
        .install_payloads(root.pin_payloads(&group, &files).expect("pin"))
        .expect("install");
    writer
        .write_payload_at(selected, 0, b"before")
        .expect("initial audit");
    assert_eq!(
        File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .expect_err("original data pin")
            .raw_os_error(),
        Some(32)
    );

    // Sharing is per stream. The owner holds the data pin but must open
    // the stamp afresh at the flush and before any subsequent transfer.
    let mut stamp = path.as_os_str().to_owned();
    stamp.push(":ito.artifact.v1:$DATA");
    let held = File::options()
        .read(true)
        .share_mode(0)
        .open(stamp)
        .expect("exclusive stamp");
    assert_eq!(writer.flush(), Err(StoreFailure::Busy));
    assert_eq!(
        writer.write_payload_at(selected, 0, b"wrong!"),
        Err(StoreFailure::Busy)
    );
    assert_eq!(fs::read(&path).expect("no write"), b"before");
    drop(held);
    writer
        .write_payload_at(selected, 0, b"after!")
        .expect("fresh audit");
    writer.close().expect("close");
    assert_eq!(fs::read(&path).expect("verified path"), b"after!");
}

#[test]
fn dropping_only_the_named_stream_revokes_access_to_the_original_payload() {
    let (temp, root) = ito_contracts::managed_root(profile());
    let group = root.prepare(&[payload("video")]).expect("prepare");
    let mut writer = root.write_handle(&group).expect("writer");
    writer.write_all(0, b"original").expect("write member");
    writer.close().expect("flush");
    let path = temp.path().join(group.name()).join("video");
    let original = id(&path);
    let mut stamp = path.as_os_str().to_owned();
    stamp.push(":ito.artifact.v1:$DATA");
    assert!(fs::metadata(&stamp).expect("stamp").len() > 0);
    fs::remove_file(&stamp).expect("drop only the named stream");
    assert_eq!(id(&path), original);
    assert_eq!(
        root.reader(&group, 0).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert_eq!(
        root.write_handle(&group).err(),
        Some(StoreFailure::Unauthorized)
    );
    assert!(!Path::new(&stamp).try_exists().expect("stamp absent"));
    assert_eq!(fs::read(path).expect("unchanged contents"), b"original");
    root.close();
    temp.close().expect("no leaked handles");
}
