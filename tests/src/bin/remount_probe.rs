//! Independent processes must agree on the same sealed files after a remount.
//! An absent owner descriptor alone must never authorize recovery.

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "remount_probe/process_lock.rs"]
mod process_lock;

use std::{env, fs, io::Read, path::Path};

use ito_contracts::managed;
use ito_fs::Root;
use ito_ports::{
    files::FileRoot,
    store::{ProfileId, StoreFailure},
};

fn main() {
    let mut args = env::args_os().skip(1);
    let step = args.next().expect("probe phase");
    let path = args.next().expect("managed root");
    let path = Path::new(&path);
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if step == "owner" || step == "busy" || step == "recover" {
        assert!(args.next().is_none());
        return process_lock::check(&step, path);
    }
    let profile = ProfileId::new(1).expect("profile");
    if step == "unsupported" {
        assert_eq!(
            Root::register(path, profile).err(),
            Some(StoreFailure::Unavailable)
        );
        assert_eq!(fs::read_dir(path).expect("untouched").count(), 0);
        return;
    }
    let record = args.next().expect("manifest outside the mount");
    let uuid = args.next().expect("expected UUID");
    assert!(args.next().is_none());
    if step == "changed" {
        check_uuid(path, &uuid);
        let marker = path.join(".ito-owner");
        let original = fs::read(&marker).expect("original seal");
        assert_eq!(
            Root::register(path, profile).err(),
            Some(StoreFailure::Unauthorized)
        );
        assert_eq!(fs::read(marker).expect("preserved seal"), original);
        return;
    }
    let root = Root::register(path, profile).expect("register original root");
    if step == "first" {
        let manifest = root.prepare(&managed::targets()).expect("prepare");
        let mut handle = root.write_handle(&manifest).expect("open group");
        handle.write_all(0, b"first").expect("initial write");
        handle.close().expect("sync initial data");
        fs::write(record, managed::encode(&manifest)).expect("save manifest");
    } else {
        assert_eq!(step, "again");
        let manifest =
            managed::decode(&fs::read_to_string(record).expect("load original manifest"));
        assert_eq!(root.identity(), Ok(manifest.root));
        let mut handle = root.write_handle(&manifest).expect("reopen group");
        handle
            .write_all(0, b"+again")
            .expect("append after remount");
        handle.close().expect("sync after remount");
        let mut reader = root.reader(&manifest, 0).expect("read after remount");
        let mut data = Vec::new();
        reader.read_to_end(&mut data).expect("read payload");
        assert_eq!(data, b"first+again");
        reader.close().expect("close payload");
        root.drain(&manifest).expect("drain after remount").close();
        check_uuid(path, &uuid);
    }
    root.close();
}

fn check_uuid(path: &Path, uuid: &std::ffi::OsStr) {
    let directory = fs::File::open(path).expect("open directory");
    let actual = ito_volume_sys::volume_id(&directory).expect("volume UUID");
    let expected = uuid.to_str().expect("ASCII UUID").replace('-', "");
    assert_eq!(
        format!("{:032x}", u128::from_be_bytes(actual.uuid())),
        expected
    );
}
