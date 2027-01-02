//! A temporary loss of audit access cannot release the original handles
//! or certify a different root. Only the same owner can finish the audit.

#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "../src/guard/children.rs"]
mod children;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use ito_fs::{Root, create_private_directory};
use ito_ports::{
    files::{
        ClosedGroup, FileId, FileKind, FileRoot, GroupClosure, ManagedPayload, ManagedRead,
        ManagedWrite, PayloadExchange, PayloadInstallation, PayloadRoot, ReadHandle, Target,
    },
    store::{ProfileId, StoreFailure},
};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

enum Outage {
    Descriptors,
    Root,
    Lease,
}

impl Outage {
    fn during<T>(&self, path: &Path, lease: &Path, action: impl FnOnce() -> T) -> T {
        let saved = path.with_file_name("saved");
        match self {
            Self::Descriptors => {
                let limit = getrlimit(Resource::Nofile);
                setrlimit(
                    Resource::Nofile,
                    Rlimit {
                        current: Some(0),
                        ..limit
                    },
                )
                .expect("limit");
                let result = action();
                setrlimit(Resource::Nofile, limit).expect("restore limit");
                result
            }
            Self::Root => {
                fs::rename(path, &saved).expect("move root");
                create_private_directory(path).expect("foreign root");
                let result = action();
                fs::remove_dir(path).expect("foreign root untouched");
                fs::rename(&saved, path).expect("return root");
                result
            }
            Self::Lease => {
                fs::rename(lease, &saved).expect("move lease");
                fs::copy(&saved, lease).expect("copy without the original identity");
                let result = action();
                assert_eq!(
                    fs::read(&saved).expect("original"),
                    fs::read(lease).expect("copy")
                );
                fs::rename(&saved, lease).expect("return lease");
                result
            }
        }
    }
}

fn audit(outage: Outage) {
    let _pins = children::Pins::enter();
    let nonce = getrandom::u64().expect("temporary name");
    let parent = env::temp_dir().join(format!("ito-audit-{nonce:016x}"));
    create_private_directory(&parent).expect("parent");
    let scratch = Scratch(parent);
    let path = scratch.0.join("original");
    create_private_directory(&path).expect("private root");
    let root = Root::register(&path, ProfileId::new(7).expect("profile")).expect("root");
    let group = root
        .prepare(&[
            Target {
                path: "edge".into(),
                kind: FileKind::Boundary,
            },
            Target {
                path: "control".into(),
                kind: FileKind::Control,
            },
        ])
        .expect("base");
    let file_id = FileId::new(1).expect("file");
    let files = root
        .prepare_payloads(&group, &[file_id], None)
        .expect("payloads");
    let pins = || root.pin_payloads(&group, &files).expect("candidate");
    let writer = root.write_handle(&group).expect("writer");
    let lease = path.join(format!(".ito-lease-{}", group.name()));
    let (sync_error, close_error) = match outage {
        Outage::Descriptors => (StoreFailure::Busy, StoreFailure::Busy),
        Outage::Root | Outage::Lease => (StoreFailure::Unavailable, StoreFailure::Unauthorized),
    };

    // The final audit follows a successful sync. Retain all descriptors until it passes.
    let closing = outage.during(&path, &lease, || writer.try_close_for_retirement());
    let GroupClosure::Pending(writer) = closing.expect("retain writer") else {
        panic!("unverified retirement");
    };
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    assert!(matches!(
        writer.try_close_for_retirement(),
        Ok(GroupClosure::Closed(ClosedGroup::Verified))
    ));

    let mut writer = root.write_handle(&group).expect("new writer");
    assert_eq!(
        writer.payload_length(file_id),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(writer.boundary_length(0), Ok(Some(0)));
    assert_eq!(writer.boundary_length(1), Err(StoreFailure::Unauthorized));
    assert_eq!(writer.boundary_length(2), Err(StoreFailure::OutOfRange));
    let (pending, syncing) = outage.during(&path, &lease, || {
        (writer.is_lease_pending(), writer.sync_pins())
    });
    assert!(pending);
    assert!(!writer.is_lease_pending());
    assert_eq!(syncing, Err(sync_error));
    writer.sync_pins().expect("sync under original lease");
    for installed in [false, true] {
        let candidate = pins();
        let result = outage.during(&path, &lease, || writer.try_install_payloads(candidate));
        let PayloadInstallation::Pending(candidate) = result.expect("retain pending pins") else {
            panic!("unverified installation");
        };
        assert_eq!(writer.has_payloads(), installed);
        assert!(matches!(
            writer.try_install_payloads(candidate),
            Ok(PayloadInstallation::Installed)
        ));
    }

    assert_eq!(writer.payload_length(file_id), Ok(Some(0)));
    assert_eq!(
        writer.payload_length(FileId::new(2).expect("other file")),
        Err(StoreFailure::Unauthorized)
    );
    writer.write_payload_at(file_id, 0, b"held").expect("data");
    writer
        .write_boundary_at(0, 1 << 20, b"x")
        .expect("sparse edge");
    outage.during(&path, &lease, || {
        // An unavailable path does not change EOF on the installed pins.
        assert_eq!(writer.payload_length(file_id), Ok(Some(4)));
        assert_eq!(writer.boundary_length(0), Ok(Some((1 << 20) + 1)));
        assert!(writer.check_pins().is_err());
    });
    writer.check_pins().expect("paths returned");
    let candidate = pins();
    let prepared = outage.during(&path, &lease, || match writer.prepare_exchange(candidate) {
        Ok(PayloadExchange::Pending(group)) => Some(group),
        _ => None,
    });
    assert!(writer.has_payloads());
    let exchange = prepared.expect("retain exchange");
    match writer.prepare_exchange(exchange).expect("exchange") {
        PayloadExchange::Ready(install) => install(),
        _ => panic!("exchange not ready"),
    }
    let mut data = [0; 4];
    writer.read_payload_at(file_id, 0, &mut data).expect("read");
    assert_eq!(&data, b"held");

    let unused = pins();
    let cancel = outage.during(&path, &lease, || unused.try_close_uninstalled());
    let unused = cancel.expect("retain unused group").expect("pending");
    writer.close().expect("writer");
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    assert!(unused.try_close_uninstalled().expect("cancel").is_none());
    root.drain(&group).expect("release").close();

    let mut reader = root.read_group(&group, &files).expect("reader");
    reader
        .read_payload_at(file_id, 0, &mut data)
        .expect("warm pin");
    outage.during(&path, &lease, || {
        assert!(reader.is_lease_pending());
        assert_eq!(reader.check_pins(), Err(sync_error));
        assert_eq!(reader.payload_length(file_id), Err(sync_error));
        assert_eq!(reader.boundary_length(0), Err(sync_error));
        assert_eq!(
            reader.read_payload_at(file_id, 0, &mut data),
            Err(sync_error)
        );
        assert_eq!(data, [0; 4]);
        let mut edge = [0xff];
        assert_eq!(
            reader.read_boundary_at(0, 1 << 20, &mut edge),
            Err(sync_error)
        );
        assert_eq!(edge, [0]);
        assert!(root.read_group(&group, &files).is_err());
    });
    assert!(!reader.is_lease_pending());
    reader
        .read_payload_at(file_id, 0, &mut data)
        .expect("original");
    assert_eq!(&data, b"held");
    assert_eq!(root.write_handle(&group).err(), Some(StoreFailure::Busy));
    assert_eq!(
        outage.during(&path, &lease, || reader.close()),
        Err(sync_error)
    );
    root.drain(&group)
        .expect("failed audit released all pins")
        .close();

    // A consuming close has no owner that could finish another audit.
    let writer = root.write_handle(&group).expect("writer");
    let closed = outage.during(&path, &lease, || writer.close_for_retirement());
    assert_eq!(closed, Err(close_error));
    root.drain(&group).expect("release").close();
}

#[test]
fn a_foreign_root_delays_exchange_and_retirement_until_the_original_returns() {
    audit(Outage::Root);
}

#[test]
fn a_copied_lease_cannot_complete_an_exchange_or_retirement() {
    audit(Outage::Lease);
}

#[test]
fn a_busy_lease_open_keeps_the_original_pins_through_retirement() {
    // A process-wide descriptor limit must never affect another test.
    const CHILD: &str = "ITO_TEST_BUSY_LEASE";
    if env::var_os(CHILD).is_some() {
        audit(Outage::Descriptors);
        println!("verified busy lease");
        return;
    }
    let child = children::output(
        Command::new(env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "a_busy_lease_open_keeps_the_original_pins_through_retirement",
                "--nocapture",
            ])
            .env(CHILD, "1"),
    );
    assert!(child.status.success(), "{child:?}");
    assert!(String::from_utf8_lossy(&child.stdout).contains("verified busy lease"));
}
