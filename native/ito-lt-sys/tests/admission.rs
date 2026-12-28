//! Admission needs only approved metadata. Neither source credentials
//! nor the host's working directory can supply a storage location.
#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, TorrentSession, TorrentSlot};

#[cfg(unix)]
#[test]
fn a_reserved_slot_loads_without_resolving_the_hosts_working_directory() {
    use std::{env, fs, process};

    // Only the child may lose its working directory. All files belong
    // to the host's managed disk, so loading needs no path from it.
    const CHILD: &str = "ITO_TEST_UNLINKED_CWD";
    if env::var_os(CHILD).is_some() {
        let slot = TorrentSlot::reserve(64).expect("reservation");
        let path = env::temp_dir().join(format!("ito-load-{}", process::id()));
        fs::create_dir(&path).expect("empty working directory");
        env::set_current_dir(&path).expect("enter working directory");
        fs::remove_dir(path).expect("unlink empty working directory");
        assert!(env::current_dir().is_err());
        let raw =
            b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";
        let mut session = slot.load(raw).expect("load without a working directory");
        let layout = session.inspect().expect("original session");
        assert_eq!(layout.files.len(), 1);
        assert!(!layout.transferring);
        session.close().expect("retire");
        println!("verified pathless load");
        return;
    }
    let child = process::Command::new(env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "a_reserved_slot_loads_without_resolving_the_hosts_working_directory",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .expect("isolated load");
    assert!(child.status.success(), "{child:?}");
    assert!(String::from_utf8_lossy(&child.stdout).contains("verified pathless load"));
}

#[test]
fn a_source_bearing_envelope_is_rejected_in_both_load_paths_and_returns_its_slot() {
    let info = "4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrste";
    let raw = format!("d8:announce16:http://127.0.0.1{info}e");
    for _ in 0..5 {
        assert!(matches!(
            TorrentSession::open(64, raw.as_bytes()),
            Err(NativeError::Invalid)
        ));
        let slot = TorrentSlot::reserve(64).expect("reservation");
        assert!(matches!(
            slot.load(raw.as_bytes()),
            Err(NativeError::Invalid)
        ));
    }
    let mut session =
        TorrentSession::open(64, format!("d{info}e").as_bytes()).expect("clean envelope");
    session.close().expect("retire");
}
