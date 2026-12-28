//! Admission needs only approved metadata. Neither source credentials
//! nor the host's working directory can supply a storage location.
#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, TorrentSession, TorrentSlot};

#[cfg(unix)]
const METADATA: &[u8] =
    b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";

#[cfg(target_os = "macos")]
#[test]
fn a_worker_short_of_descriptors_is_refused_or_ready_before_load() {
    use std::{env, fs, process};

    const CHILD: &str = "ITO_TEST_WORKER_LIMIT";
    if env::var_os(CHILD).is_some() {
        let mut held = Vec::new();
        loop {
            assert!(held.len() < 256, "descriptor limit missing");
            match fs::File::open("/dev/null") {
                Ok(file) => held.push(file),
                Err(error) => {
                    assert_eq!(error.raw_os_error(), Some(24), "expected EMFILE");
                    break;
                }
            }
        }
        // On macOS three descriptors can start the worker but leave
        // none for interface enumeration. Only constrain reservation.
        held.truncate(held.len() - 3);
        let reserved = TorrentSlot::reserve(64);
        drop(held);
        match reserved {
            Err(NativeError::Failed) => {}
            Ok(slot) => {
                let mut session = slot.load(METADATA).expect("authorized load");
                session.inspect().expect("no failure left from startup");
                session.close().expect("retire");
            }
            Err(error) => panic!("unexpected reservation error {error:?}"),
        }
        let mut slots: Vec<_> = (0..8)
            .map(|_| TorrentSlot::reserve(64).expect("all slots reusable"))
            .collect();
        assert!(matches!(TorrentSlot::reserve(64), Err(NativeError::Busy)));
        let mut session = slots.pop().expect("slot").load(METADATA).expect("retry");
        session.inspect().expect("healthy worker");
        session.close().expect("retire retry");
        println!("verified worker startup");
        return;
    }
    let limit = r#"current=$(ulimit -S -n) || exit 1
if [ "$current" = unlimited ] || [ "$current" -gt 256 ]; then
    ulimit -S -n 256 || exit 1
fi
exec "$@""#;
    let child = process::Command::new("/bin/sh")
        .args(["-c", limit, "ito-test"])
        .arg(env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "a_worker_short_of_descriptors_is_refused_or_ready_before_load",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .expect("isolated descriptor limit");
    assert!(child.status.success(), "{child:?}");
    assert!(String::from_utf8_lossy(&child.stdout).contains("verified worker startup"));
}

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
        let mut session = slot
            .load(METADATA)
            .expect("load without a working directory");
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
